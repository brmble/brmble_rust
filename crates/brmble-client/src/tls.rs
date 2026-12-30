//! Name lookup, TCP and TLS of one connection, as a task on the tokio runtime.

use std::fmt;
use std::future::poll_fn;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::Thread;
use std::time::{Duration, Instant};

use brmble_proto::{Fingerprint, Time};
use ring::digest;
use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf};
use tokio::net::{TcpSocket, TcpStream};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::coop::unconstrained;
use tokio::task::{JoinHandle, JoinSet, yield_now};
use tokio::time::{self, timeout_at};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::gate::{Gate, Ticket};
use crate::{Clock, Identity, ServerAddress};

/// Chunks that may wait for the network thread. After that the server has to wait.
const QUEUE: usize = 16;
/// Largest chunk, and the content of one TLS record.
const CHUNK: usize = 16 * 1024;
/// Head start of an address before the next one is tried as well.
const NEXT_ADDRESS: Duration = Duration::from_millis(250);
const MAX_ADDRESSES: usize = 8;
/// How long the last words may take when a connection closes. A server that reads needs a moment, and one
/// that does not must not hold up the end.
pub(crate) const LAST_WORDS: Duration = Duration::from_millis(100);

/// Why there is no connection to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionError {
    /// The name of the server could not be looked up.
    NameLookup(String),
    /// No address of the server accepted a connection.
    Unreachable(ErrorKind),
    /// Something answered, but not with TLS that we can use.
    Tls(String),
    /// The server closed the connection.
    Closed,
    /// The connection broke.
    Broken(ErrorKind),
    /// The server stopped reading what we send.
    Stalled,
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameLookup(error) => write!(f, "cannot find the server: {error}"),
            Self::Unreachable(kind) => write!(f, "cannot reach the server: {kind}"),
            Self::Tls(error) => write!(f, "no secure connection: {error}"),
            Self::Closed => f.write_str("the server closed the connection"),
            Self::Broken(kind) => write!(f, "the connection broke: {kind}"),
            Self::Stalled => f.write_str("the server stopped reading"),
        }
    }
}

impl std::error::Error for ConnectionError {}

pub(crate) enum TcpEvent {
    /// TLS is up. Nothing was sent after the handshake.
    Connected {
        certificate: Fingerprint,
        local: IpAddr,
        server: SocketAddr,
    },
    /// Not the certificate we expect. The handshake was broken off before our own certificate was
    /// sent.
    OtherCertificate(Fingerprint),
    Data {
        arrival: Time,
        bytes: Vec<u8>,
    },
    /// The last event. All data that arrived came before it.
    Lost(ConnectionError),
}

/// What a connection attempt needs to know.
pub(crate) struct Target {
    pub server: ServerAddress,
    pub identity: Identity,
    /// `None` accepts any certificate, for the first connection.
    pub certificate: Option<Fingerprint>,
    /// So many bytes can be on their way to us at once. `None` leaves it to the system, which takes far more.
    pub window: Option<u32>,
}

struct Message {
    bytes: Vec<u8>,
    /// For our voice, whether it may still leave.
    ticket: Option<Ticket>,
}

/// The network thread's side of the task.
pub(crate) struct TcpLink {
    events: mpsc::Receiver<TcpEvent>,
    outgoing: mpsc::UnboundedSender<Message>,
    /// Bytes handed over and not yet written.
    backlog: Arc<AtomicUsize>,
    /// When the last message was handed over.
    sent: Option<Instant>,
    task: JoinHandle<()>,
    /// Once it is dropped the task closes its socket and ends.
    stop: oneshot::Sender<()>,
    runtime: Handle,
}

impl TcpLink {
    /// Starts connecting, after `previous` has closed its socket.
    pub fn open(
        runtime: &Handle,
        target: Target,
        clock: Clock,
        gate: Arc<Gate>,
        network: Thread,
        previous: Option<JoinHandle<()>>,
    ) -> Self {
        let (sender, events) = mpsc::channel(QUEUE);
        let (outgoing, to_write) = mpsc::unbounded_channel();
        let backlog = Arc::new(AtomicUsize::new(0));
        let events_out = EventSender { sender, network };
        let written = backlog.clone();
        let (stop, stopped) = oneshot::channel();
        let work = async move {
            let end = match connect(target, &events_out).await {
                Ok(Some(stream)) => {
                    let write = Write {
                        queue: to_write,
                        written: &written,
                        gate: &gate,
                    };
                    transfer(stream, &events_out, write, clock).await
                }
                Ok(None) => return,
                Err(error) => error,
            };
            events_out.send(TcpEvent::Lost(end)).await;
        };
        let task = runtime.spawn(work_after(previous, stopped, work));
        Self {
            events,
            outgoing,
            backlog,
            sent: None,
            task,
            runtime: runtime.clone(),
            stop,
        }
    }

    pub fn try_recv(&mut self) -> Option<TcpEvent> {
        self.events.try_recv().ok()
    }

    pub fn send(&mut self, bytes: Vec<u8>) {
        self.enqueue(bytes, None);
    }

    /// Drops it if it still waits when it may not leave any more.
    pub fn send_voice(&mut self, bytes: Vec<u8>, ticket: Ticket) {
        self.enqueue(bytes, Some(ticket));
    }

    fn enqueue(&mut self, bytes: Vec<u8>, ticket: Option<Ticket>) {
        self.sent = Some(Instant::now());
        self.backlog.fetch_add(bytes.len(), Ordering::Relaxed);
        // Fails only if the connection is gone, which `Lost` reports.
        let _ = self.outgoing.send(Message { bytes, ticket });
    }

    pub fn backlog(&self) -> usize {
        self.backlog.load(Ordering::Relaxed)
    }

    /// Writes what waits, lets the server close first, and then closes the socket, all within
    /// [`LAST_WORDS`]. Voice still needs its permission for that. If there are no last words it closes at
    /// once. The task that is returned ends when the socket is closed.
    pub fn close(self) -> JoinHandle<()> {
        let deadline = time::Instant::now() + LAST_WORDS;
        // What was written a moment ago is perhaps not read yet, and can get lost too.
        let just_sent = self.sent.is_some_and(|at| at.elapsed() < LAST_WORDS);
        // Also while it still connects: before that is done nobody has anything to send.
        if self.backlog() == 0 && !just_sent {
            return self.abort();
        }
        let Self {
            events,
            outgoing,
            stop,
            mut task,
            runtime,
            ..
        } = self;
        // Without them the task ends after the last message, and does not wait for somebody who listens.
        drop((events, outgoing));
        runtime.spawn(async move {
            if timeout_at(deadline, &mut task).await.is_err() {
                drop(stop);
                let _ = task.await;
            }
        })
    }

    /// Closes the socket at once, whatever waits. The task that is returned ends when that has happened.
    pub fn abort(self) -> JoinHandle<()> {
        drop(self.stop);
        self.task
    }
}

/// Works until that is done or the other side of `stopped` is dropped. It always waits for `previous` first,
/// even if there is nothing to do any more: whoever waits for this one waits for that socket too.
async fn work_after(
    previous: Option<JoinHandle<()>>,
    stopped: oneshot::Receiver<()>,
    work: impl Future<Output = ()>,
) {
    if let Some(previous) = previous {
        let _ = previous.await;
    }
    tokio::select! {
        biased;
        _ = stopped => {}
        () = work => {}
    }
}

/// Wakes the network thread after each event.
struct EventSender {
    sender: mpsc::Sender<TcpEvent>,
    network: Thread,
}

impl EventSender {
    async fn send(&self, event: TcpEvent) {
        let _ = self.sender.send(event).await;
        self.network.unpark();
    }
}

/// `None` means that the server has another certificate, which was reported.
async fn connect(
    target: Target,
    events: &EventSender,
) -> Result<Option<TlsStream<TcpStream>>, ConnectionError> {
    match secure(&target).await {
        Ok(Secure {
            stream,
            certificate,
            local,
            server,
        }) => {
            let connected = TcpEvent::Connected {
                certificate,
                local,
                server,
            };
            events.send(connected).await;
            Ok(Some(stream))
        }
        Err(NotSecure::OtherCertificate(certificate)) => {
            events.send(TcpEvent::OtherCertificate(certificate)).await;
            Ok(None)
        }
        Err(NotSecure::Failed(error)) => Err(error),
    }
}

/// TLS is up, and nothing was sent after the handshake.
pub(crate) struct Secure {
    pub stream: TlsStream<TcpStream>,
    pub certificate: Fingerprint,
    pub local: IpAddr,
    pub server: SocketAddr,
}

pub(crate) enum NotSecure {
    /// Not the certificate that we expect. The handshake was broken off before our own certificate was sent.
    OtherCertificate(Fingerprint),
    Failed(ConnectionError),
}

impl From<ConnectionError> for NotSecure {
    fn from(error: ConnectionError) -> Self {
        Self::Failed(error)
    }
}

/// Name lookup, TCP and TLS.
pub(crate) async fn secure(target: &Target) -> Result<Secure, NotSecure> {
    let ServerAddress { host, port } = &target.server;
    let addresses: Vec<_> = tokio::net::lookup_host((host.as_str(), *port))
        .await
        .map_err(|error| ConnectionError::NameLookup(error.to_string()))?
        .take(MAX_ADDRESSES)
        .collect();
    let broken = |error: io::Error| ConnectionError::Unreachable(error.kind());
    let stream = connect_tcp(addresses, target.window)
        .await
        .map_err(broken)?;
    // Voice in the tunnel must not wait for more data.
    stream.set_nodelay(true).map_err(broken)?;
    let local = stream.local_addr().map_err(broken)?.ip();
    let server = stream.peer_addr().map_err(broken)?;

    let tls = |error: rustls::Error| ConnectionError::Tls(error.to_string());
    let verifier = Arc::new(Pinned::new(target.certificate));
    let mut config = ClientConfig::builder_with_provider(Arc::new(crypto_provider()))
        .with_safe_default_protocol_versions()
        .map_err(tls)?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone())
        .with_client_auth_cert(
            vec![target.identity.certificate()],
            target.identity.private_key(),
        )
        .map_err(tls)?;
    // A resumed session would not show the certificate again.
    config.resumption = Resumption::disabled();
    let name =
        ServerName::try_from(host.clone()).unwrap_or(ServerName::IpAddress(server.ip().into()));

    let handshake = TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await;
    match (handshake, verifier.presented.get()) {
        (Ok(stream), Some(certificate)) => Ok(Secure {
            stream,
            certificate: *certificate,
            local,
            server,
        }),
        (Err(_), Some(certificate)) if target.certificate.is_some_and(|c| c != *certificate) => {
            Err(NotSecure::OtherCertificate(*certificate))
        }
        (Err(error), _) => Err(ConnectionError::Tls(error.to_string()).into()),
        (Ok(_), None) => Err(ConnectionError::Tls("server has no certificate".into()).into()),
    }
}

/// Tries the addresses in the order of the system, each a little after the one before, and takes the
/// first that answers. A broken IPv6 network then costs 250 ms instead of the whole attempt.
async fn connect_tcp(addresses: Vec<SocketAddr>, window: Option<u32>) -> io::Result<TcpStream> {
    let mut attempts = JoinSet::new();
    for (index, address) in addresses.into_iter().enumerate() {
        attempts.spawn(async move {
            tokio::time::sleep(NEXT_ADDRESS * index as u32).await;
            let socket = if address.is_ipv4() {
                TcpSocket::new_v4()
            } else {
                TcpSocket::new_v6()
            }?;
            // The other end hears it with the first packet, so before that.
            if let Some(window) = window {
                socket.set_recv_buffer_size(window)?;
            }
            socket.connect(address).await
        });
    }
    let mut result = Err(ErrorKind::AddrNotAvailable.into());
    while let Some(attempt) = attempts.join_next().await {
        result = attempt.map_err(io::Error::other).flatten();
        if result.is_ok() {
            break;
        }
    }
    result
}

/// Moves data in both directions until nothing more can arrive.
async fn transfer(
    stream: TlsStream<TcpStream>,
    events: &EventSender,
    write: Write<'_>,
    clock: Clock,
) -> ConnectionError {
    let (reader, writer) = tokio::io::split(stream);
    read_first(read(reader, events, clock), write.run(writer)).await
}

/// Reads before it writes when both can go on, and ends with `read`. A server that never stops sending does
/// not hold up `write`: tokio makes `read` pause after a while, and `write` does not count for that.
///
/// `write` also goes on while `read` waits for room in the queue to the network thread. So a kick can still
/// get lost behind a full queue. The other way round would be worse: that thread takes nothing out while the
/// application is far behind with its events, and then our voice in the tunnel would stop.
async fn read_first<T>(
    read: impl Future<Output = T>,
    write: impl Future<Output = std::convert::Infallible>,
) -> T {
    tokio::select! {
        biased;
        end = read => end,
        never = unconstrained(write) => match never {},
    }
}

async fn read(
    mut reader: ReadHalf<TlsStream<TcpStream>>,
    events: &EventSender,
    clock: Clock,
) -> ConnectionError {
    let mut buffer = vec![0; CHUNK];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) => return ConnectionError::Closed,
            Ok(length) => {
                let arrival = clock.now();
                let bytes = buffer[..length].to_vec();
                events.send(TcpEvent::Data { arrival, bytes }).await;
            }
            // The server closed TCP without ending TLS first. Mumble's server does that.
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => {
                return ConnectionError::Closed;
            }
            Err(error) => return ConnectionError::Broken(error.kind()),
        }
    }
}

struct Write<'a> {
    queue: mpsc::UnboundedReceiver<Message>,
    /// The backlog of [`TcpLink`].
    written: &'a AtomicUsize,
    gate: &'a Gate,
}

impl Write<'_> {
    /// Writes until that fails or the queue ends, and then waits for `read` to end.
    ///
    /// If it fails, what the server said last, such as the reason of a kick, may still be on its way. If the
    /// queue ends, the server has to close first: when we close and it goes on sending, the system answers
    /// with a reset, and the server may lose what it did not read yet. That happened on Windows.
    async fn run(mut self, mut writer: impl AsyncWrite + Unpin) -> std::convert::Infallible {
        while let Some(Message { bytes, ticket }) = self.queue.recv().await {
            // One look at what came in, which is read first. If the server has closed and we write, its
            // system answers with a reset, and Windows throws away what we did not read yet. The reason of
            // a kick was lost that way.
            yield_now().await;
            let mut pass = ticket.map(|ticket| self.gate.pass(ticket));
            if !matches!(pass, Some(None)) {
                let mut writing = pin!(async {
                    writer.write_all(&bytes).await?;
                    writer.flush().await
                });
                let result = poll_fn(|context| {
                    let result = writing.as_mut().poll(context);
                    // TLS had nothing left to send, so it took the message at the first call. Who
                    // mutes must not wait for the network.
                    drop(pass.take());
                    result
                });
                if result.await.is_err() {
                    break;
                }
                if let Some(ticket) = ticket {
                    self.gate.has_left(ticket);
                }
            }
            self.written.fetch_sub(bytes.len(), Ordering::Relaxed);
        }
        let _ = writer.shutdown().await;
        std::future::pending().await
    }
}

/// Trusts one certificate instead of certificate authorities, because Mumble servers mostly sign
/// their own. The signature of the handshake is still checked: the certificate is public, and only
/// its owner can sign with it.
#[derive(Debug)]
struct Pinned {
    expected: Option<Fingerprint>,
    presented: OnceLock<Fingerprint>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl Pinned {
    fn new(expected: Option<Fingerprint>) -> Self {
        Self {
            expected,
            presented: OnceLock::new(),
            algorithms: crypto_provider().signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let presented = fingerprint(certificate);
        let _ = self.presented.set(presented);
        if self.expected.is_some_and(|expected| expected != presented) {
            return Err(CertificateError::ApplicationVerificationFailure.into());
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, certificate, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, certificate, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// The cryptography under TLS.
///
/// rustls 0.23.48 marked `ring` as deprecated because it has no key exchange that withstands a quantum
/// computer. Everything else in it is maintained. Moving to `aws-lc-rs` is a change of this function
/// and of the features in `Cargo.toml`.
#[allow(deprecated)]
pub(crate) fn crypto_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// How a server certificate is remembered.
pub(crate) fn fingerprint(certificate: &CertificateDer<'_>) -> Fingerprint {
    let hash = digest::digest(&digest::SHA256, certificate);
    Fingerprint(hash.as_ref().try_into().expect("SHA-256 has 32 bytes"))
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::task::Poll;

    use super::*;

    /// Also if there was another one in between, which was closed before it could begin.
    #[test]
    fn connects_only_after_the_previous_connection_has_closed() {
        for others in 0..3 {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let open = |previous| {
                let target = Target {
                    server: ServerAddress {
                        host: "127.0.0.1".into(),
                        port,
                    },
                    identity: Identity::create().unwrap(),
                    certificate: None,
                    window: None,
                };
                let (clock, network) = (Clock::start(), std::thread::current());
                let gate = Arc::default();
                TcpLink::open(runtime.handle(), target, clock, gate, network, previous)
            };
            let (close, closed) = oneshot::channel::<()>();
            let mut previous = runtime.spawn(async { closed.await.unwrap() });
            for _ in 0..others {
                previous = open(Some(previous)).close();
            }
            let _link = open(Some(previous));

            listener.set_nonblocking(true).unwrap();
            let somebody_came = || match listener.accept() {
                Ok(_) => true,
                Err(error) => {
                    assert_eq!(error.kind(), ErrorKind::WouldBlock);
                    false
                }
            };
            std::thread::sleep(Duration::from_millis(300));
            assert!(!somebody_came());
            close.send(()).unwrap();
            let start = Instant::now();
            while !somebody_came() {
                assert!(start.elapsed() < Duration::from_secs(20), "it never came");
                std::thread::sleep(Duration::from_millis(1));
            }
            // The others never came.
            assert!(!somebody_came());
        }
    }

    /// What is written after a user mutes, of `messages` that waited then. The server does not read, so
    /// the first is stuck halfway. The function makes them and tells how to mute.
    fn written(
        messages: impl Fn(&Gate) -> Vec<(&'static str, Option<Ticket>)>,
        mute: fn(&Gate),
    ) -> String {
        let gate = Gate::default();
        let messages = messages(&gate);
        let (sender, queue) = mpsc::unbounded_channel();
        for (text, ticket) in &messages {
            let message = Message {
                bytes: text.as_bytes().to_vec(),
                ticket: *ticket,
            };
            assert!(sender.send(message).is_ok());
        }
        let length = messages.iter().map(|(text, _)| text.len()).sum();
        let written = AtomicUsize::new(length);
        let write = Write {
            queue,
            written: &written,
            gate: &gate,
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let text = runtime.block_on(async {
            let (ours, mut theirs) = tokio::io::duplex(2);
            let mut writing = pin!(write.run(ours));
            // The first time it only looks at what came in.
            for _ in 0..2 {
                let turn = poll_fn(|context| Poll::Ready(writing.as_mut().poll(context)));
                assert!(turn.await.is_pending());
            }
            // Returns although the network is stuck.
            mute(&gate);

            let mut text = Vec::new();
            let mut byte = [0];
            loop {
                let next =
                    tokio::time::timeout(Duration::from_millis(200), theirs.read_exact(&mut byte));
                tokio::select! {
                    result = next => match result {
                        Ok(result) => drop(result.unwrap()),
                        Err(_) => break,
                    },
                    never = &mut writing => match never {},
                }
                text.push(byte[0]);
            }
            String::from_utf8(text).unwrap()
        });
        assert_eq!(written.into_inner(), 0, "nothing counts as waiting");
        drop(sender);
        text
    }

    /// The server has said its last words and closed, and we have something to say. Like the real network,
    /// this one shows what came in only after the runtime has looked.
    #[test]
    fn nothing_is_written_when_the_last_words_have_come_in() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        // More than once, because without an order between the two it goes well now and then.
        for _ in 0..20 {
            let (ours, mut theirs) = tokio::io::duplex(64);
            let (mut reader, writer) = tokio::io::split(ours);
            let (sender, queue) = mpsc::unbounded_channel();
            let message = Message {
                bytes: b"voice".into(),
                ticket: None,
            };
            assert!(sender.send(message).is_ok());
            let (gate, written) = (Gate::default(), AtomicUsize::new(5));
            let write = Write {
                queue,
                written: &written,
                gate: &gate,
            };
            let (read, heard) = runtime.block_on(async {
                theirs.write_all(b"kick").await.unwrap();
                theirs.shutdown().await.unwrap();
                let read = async {
                    yield_now().await;
                    let mut text = String::new();
                    reader.read_to_string(&mut text).await.unwrap();
                    text
                };
                let read = read_first(read, write.run(writer)).await;
                drop(reader);
                let mut heard = String::new();
                theirs.read_to_string(&mut heard).await.unwrap();
                (read, heard)
            });
            assert_eq!((read.as_str(), heard.as_str()), ("kick", ""));
        }
    }

    #[test]
    fn a_server_that_never_stops_sending_does_not_hold_up_what_we_write() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (ours, mut theirs) = tokio::io::duplex(64);
        let (sender, queue) = mpsc::unbounded_channel();
        for word in ["one", "two", "three"] {
            let bytes = word.into();
            let message = Message {
                bytes,
                ticket: None,
            };
            assert!(sender.send(message).is_ok());
        }
        runtime.spawn(async move {
            let (gate, written) = (Gate::default(), AtomicUsize::new(11));
            let write = Write {
                queue,
                written: &written,
                gate: &gate,
            };
            let never_pauses = async {
                loop {
                    tokio::task::coop::consume_budget().await;
                }
            };
            read_first::<()>(never_pauses, write.run(ours)).await;
        });
        let mut text = [0; 11];
        let read = runtime.block_on(async {
            time::timeout(Duration::from_secs(20), theirs.read_exact(&mut text)).await
        });
        assert!(read.is_ok(), "nothing is written");
        assert_eq!(&text, b"onetwothree");
        runtime.shutdown_background();
    }

    /// Closes a connection right after three words. The network is as wide as `room`. If they fit in there
    /// they are all written before the closing, and otherwise some of them wait. Returns how long it took,
    /// and what got through before the end. A server that `reads` also closes. When the closing begins the
    /// computer is busy for `late` with something else.
    fn close(room: usize, reads: bool, late: Duration) -> (Duration, String) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (ours, mut theirs) = tokio::io::duplex(room);
        let (mut reader, writer) = tokio::io::split(ours);
        let (outgoing, queue) = mpsc::unbounded_channel();
        let (_sender, events) = mpsc::channel(1);
        let backlog = Arc::new(AtomicUsize::new(0));
        let written = backlog.clone();
        let (stop, stopped) = oneshot::channel();
        let work = async move {
            let gate = Gate::default();
            let write = Write {
                queue,
                written: &written,
                gate: &gate,
            };
            tokio::select! {
                end = reader.read_u8() => assert!(end.is_err()),
                never = write.run(writer) => match never {},
            }
        };
        let task = runtime.spawn(work_after(None, stopped, work));
        let mut link = TcpLink {
            events,
            outgoing,
            backlog,
            sent: None,
            task,
            runtime: runtime.handle().clone(),
            stop,
        };
        let words = ["one", "two", "three"];
        for word in words {
            link.send(word.into());
        }
        let fits = words.concat().len() <= room;
        while fits && link.backlog() > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        // They stay the last words, however slow this computer is.
        link.sent = link.sent.map(|at| at + Duration::from_secs(60));
        let (stands, still) = std::sync::mpsc::channel();
        runtime.spawn(async move {
            stands.send(()).unwrap();
            std::thread::sleep(late);
        });
        still.recv().unwrap();
        let text = async move {
            let mut text = String::new();
            theirs.read_to_string(&mut text).await.unwrap();
            text
        };
        let start = Instant::now();
        let closing = link.close();
        if reads {
            let text = runtime.block_on(text);
            runtime.block_on(closing).unwrap();
            return (start.elapsed(), text);
        }
        runtime.block_on(closing).unwrap();
        (start.elapsed(), runtime.block_on(text))
    }

    #[test]
    fn closing_writes_what_waits_but_not_without_end() {
        // A server that reads and closes does not cost all of the time. If it did, this computer can have
        // been late, and then the last words may be missing, but nothing else.
        let quick = (0..20).any(|_| {
            let (took, text) = close(4, true, Duration::ZERO);
            println!("closed after {took:?}: {text}");
            assert!("onetwothree".starts_with(&text), "{text}");
            took < LAST_WORDS && {
                assert_eq!(text, "onetwothree");
                true
            }
        });
        assert!(quick, "it always waits until the limit");
        // The time begins with the closing, also if the computer is late.
        let late = LAST_WORDS * 2;
        let in_time = (0..20).any(|_| close(4, false, late).0 < late + LAST_WORDS / 2);
        assert!(in_time, "it begins to count too late");
        // It reads nothing, or it does not close.
        for (room, words) in [(4, "onet"), (64, "onetwothree")] {
            let (took, text) = close(room, false, Duration::ZERO);
            assert_eq!(text, words);
            assert!(took >= LAST_WORDS, "{took:?}");
            assert!(took < LAST_WORDS * 10, "{took:?}");
        }
    }

    #[test]
    fn voice_that_waits_when_the_user_mutes_is_not_written() {
        let messages = |gate: &Gate| {
            let voice = [(); 3].map(|()| Some(gate.ticket()));
            gate.start_period();
            let next = Some(gate.ticket());
            let [stuck, waits, too] = voice;
            // As if the period had not started yet when these came.
            vec![
                ("stuck", stuck),
                ("waits", waits),
                ("mute", None),
                ("waits", too),
                ("next", next),
            ]
        };
        // The first of them is over already here, so it is not even begun.
        assert_eq!(written(messages, |_| {}), "mutenext");
        let messages = |gate: &Gate| {
            let voice = || Some(gate.ticket());
            vec![("stuck", voice()), ("waits", voice()), ("mute", None)]
        };
        assert_eq!(written(messages, Gate::start_period), "stuckmute");
    }

    #[test]
    fn only_the_end_of_an_utterance_is_written_after_a_clean_end() {
        let messages = |gate: &Gate| {
            let voice = || Some(gate.ticket());
            vec![
                ("stuck", voice()),
                ("waits", voice()),
                ("waits", voice()),
                ("ping", None),
                ("last", voice()),
            ]
        };
        assert_eq!(written(messages, Gate::keep_last), "stuckpinglast");
    }
}
