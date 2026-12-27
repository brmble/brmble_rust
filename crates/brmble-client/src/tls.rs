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
use std::time::Duration;

use brmble_proto::{Fingerprint, Time};
use ring::digest;
use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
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
    task: JoinHandle<()>,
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
        let task = runtime.spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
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
        });
        Self {
            events,
            outgoing,
            backlog,
            task,
        }
    }

    pub fn try_recv(&mut self) -> Option<TcpEvent> {
        self.events.try_recv().ok()
    }

    pub fn send(&self, bytes: Vec<u8>) {
        self.enqueue(bytes, None);
    }

    /// Drops it if it still waits when it may not leave any more.
    pub fn send_voice(&self, bytes: Vec<u8>, ticket: Ticket) {
        self.enqueue(bytes, Some(ticket));
    }

    fn enqueue(&self, bytes: Vec<u8>, ticket: Option<Ticket>) {
        self.backlog.fetch_add(bytes.len(), Ordering::Relaxed);
        // Fails only if the connection is gone, which `Lost` reports.
        let _ = self.outgoing.send(Message { bytes, ticket });
    }

    pub fn backlog(&self) -> usize {
        self.backlog.load(Ordering::Relaxed)
    }

    /// Closes the socket. The task that is returned ends when that has happened.
    pub fn close(self) -> JoinHandle<()> {
        self.task.abort();
        self.task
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
    let ServerAddress { host, port } = &target.server;
    let addresses: Vec<_> = tokio::net::lookup_host((host.as_str(), *port))
        .await
        .map_err(|error| ConnectionError::NameLookup(error.to_string()))?
        .take(MAX_ADDRESSES)
        .collect();
    let broken = |error: io::Error| ConnectionError::Unreachable(error.kind());
    let stream = connect_tcp(addresses).await.map_err(broken)?;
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
        (Ok(stream), Some(certificate)) => {
            let connected = TcpEvent::Connected {
                certificate: *certificate,
                local,
                server,
            };
            events.send(connected).await;
            Ok(Some(stream))
        }
        (Err(_), Some(certificate)) if target.certificate.is_some_and(|c| c != *certificate) => {
            events.send(TcpEvent::OtherCertificate(*certificate)).await;
            Ok(None)
        }
        (Err(error), _) => Err(ConnectionError::Tls(error.to_string())),
        (Ok(_), None) => Err(ConnectionError::Tls("server has no certificate".into())),
    }
}

/// Tries the addresses in the order of the system, each a little after the one before, and takes the
/// first that answers. A broken IPv6 network then costs 250 ms instead of the whole attempt.
async fn connect_tcp(addresses: Vec<SocketAddr>) -> io::Result<TcpStream> {
    let mut attempts = JoinSet::new();
    for (index, address) in addresses.into_iter().enumerate() {
        attempts.spawn(async move {
            tokio::time::sleep(NEXT_ADDRESS * index as u32).await;
            TcpStream::connect(address).await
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
    tokio::select! {
        end = read(reader, events, clock) => end,
        never = write.run(writer) => match never {},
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
    /// Writes until that fails, and then waits for `read` to end. What the server said last, such as
    /// the reason of a kick, may still be on its way when writing already fails.
    async fn run(mut self, mut writer: impl AsyncWrite + Unpin) -> std::convert::Infallible {
        while let Some(Message { bytes, ticket }) = self.queue.recv().await {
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
            }
            self.written.fetch_sub(bytes.len(), Ordering::Relaxed);
        }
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

    use tokio::sync::oneshot;

    use super::*;

    #[test]
    fn connects_only_after_the_previous_connection_has_closed() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = Target {
            server: ServerAddress {
                host: "127.0.0.1".into(),
                port: listener.local_addr().unwrap().port(),
            },
            identity: Identity::create().unwrap(),
            certificate: None,
        };
        let (close, closed) = oneshot::channel::<()>();
        let previous = runtime.spawn(async { closed.await.unwrap() });
        let network = std::thread::current();
        let clock = Clock::start();
        let gate = Arc::default();
        let _link = TcpLink::open(
            runtime.handle(),
            target,
            clock,
            gate,
            network,
            Some(previous),
        );

        listener.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
        close.send(()).unwrap();
        listener.set_nonblocking(false).unwrap();
        listener.accept().unwrap();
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
        drop(sender);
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
            let first = poll_fn(|context| Poll::Ready(writing.as_mut().poll(context)));
            assert!(first.await.is_pending());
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
        text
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
