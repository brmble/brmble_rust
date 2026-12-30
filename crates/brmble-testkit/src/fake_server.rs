//! A small Mumble server on real sockets, for tests.
//!
//! It logs clients in, relays voice between them, and does with UDP addresses what the real server
//! does (v1.5.939, `src/murmur`): it links a session to an address once, and answers over UDP or
//! the tunnel depending on where the last voice came from. It has no permissions and no channels
//! besides three fixed ones, and it does not limit rates; `brmble-proto` tests those against a model.
//! It never ends a session by itself, also not when the same user logs in again.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use brmble_client::{Fingerprint, Route, UserHash};
use brmble_proto::control::messages::{self, reject::RejectType};
use brmble_proto::control::{ControlMessage, tunnel_frame};
use brmble_proto::crypt::CryptState;
use brmble_proto::packet::{Packet, PacketFormat, Protobuf, Voice};
use prost::Message;
use rcgen::{CertificateParams, KeyPair};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::client::danger::HandshakeSignatureValid;
use tokio_rustls::rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, UnixTime};
use tokio_rustls::rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use tokio_rustls::rustls::server::{ClientHello, ResolvesServerCert};
use tokio_rustls::rustls::sign::CertifiedKey;
use tokio_rustls::rustls::{self, DigitallySignedStruct, DistinguishedName, SignatureScheme};

use crate::window::Line;

/// Longest message that a client of ours sends.
const MAX_FRAME: usize = 64 * 1024;
/// Channels besides the root, which is where everybody starts.
pub const LOBBY: u32 = 1;
pub const TEAM: u32 = 2;
/// First session of [`FakeServer::set_crowd`].
const CROWD: u32 = 1_000_000;
/// We are a server of version 1.5.0, so voice has the protobuf format.
const VERSION: u64 = 1 << 48 | 5 << 32;

/// What it says to everybody who logs in.
pub const WELCOME: &str = "<b>Welcome</b> &amp; have fun";

/// A certificate of the server with its key.
#[derive(Clone, Debug)]
pub struct ServerCertificate(Arc<CertifiedKey>);

impl ServerCertificate {
    pub fn create() -> Self {
        let key = KeyPair::generate().expect("a key");
        let certificate = CertificateParams::new(vec!["localhost".into()])
            .and_then(|params| params.self_signed(&key))
            .expect("a certificate");
        Self::with_key(certificate.der().clone(), &key)
    }

    /// The same certificate in the hands of somebody without its key.
    pub fn stolen(&self) -> Self {
        let other_key = KeyPair::generate().expect("a key");
        Self::with_key(self.0.cert[0].clone(), &other_key)
    }

    fn with_key(certificate: CertificateDer<'static>, key: &KeyPair) -> Self {
        let key = PrivatePkcs8KeyDer::from(key.serialize_der());
        let key = crypto_provider()
            .key_provider
            .load_private_key(key.into())
            .expect("a key for TLS");
        // `new` does not check that they belong together.
        Self(Arc::new(CertifiedKey::new(vec![certificate], key)))
    }

    pub fn fingerprint(&self) -> Fingerprint {
        let hash = digest::digest(&digest::SHA256, &self.0.cert[0]);
        Fingerprint(hash.as_ref().try_into().expect("32 bytes"))
    }
}

/// What the server noticed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// TCP is open.
    Connected,
    /// The client broke off the TLS handshake.
    HandshakeFailed,
    /// TLS is up, with the SHA-1 of the certificate of the client.
    Handshake { identity: Option<[u8; 20]> },
    /// A login with these credentials, refused or not.
    Login { name: String, password: String },
    /// Speech that arrived. Voice for nobody is not in here.
    Voice {
        speaker: u32,
        route: Route,
        sequence: u64,
        last: bool,
        opus: Vec<u8>,
    },
    /// The first datagram of a session that could be decrypted, and where it came from.
    Linked { name: String, address: SocketAddr },
    /// A user went to another channel.
    Moved { session: u32, channel: u32 },
    /// A text that was passed on, as HTML.
    Text { from: u32, html: String },
    /// A message that was dropped without a word, because this session sent too many.
    Dropped(u32),
    /// The client asked for our nonce because it could not decrypt.
    ResyncRequest(u32),
    /// The TCP connection of a session ended.
    Left(u32),
    /// Speech over UDP of a user who already left, so nobody hears it. Nothing keeps UDP and the end of TCP
    /// in order.
    TooLate {
        speaker: u32,
        sequence: u64,
        last: bool,
    },
}

struct Client {
    name: String,
    /// Hash of the certificate, as text.
    hash: Option<String>,
    ip: IpAddr,
    to_client: mpsc::UnboundedSender<ToClient>,
    crypt: CryptState,
    /// The last datagram that could be decrypted, and the last question for the nonce.
    last_good: Instant,
    last_request: Instant,
    /// `None` until the first datagram. Never changes after that.
    udp: Option<SocketAddr>,
    use_udp: bool,
    /// Whether a message through the tunnel undid what a datagram asked for. `None` before such a datagram.
    undone: Option<bool>,
    channel: u32,
    self_mute: bool,
    self_deaf: bool,
    bucket: Bucket,
}

/// `LeakyBucket` of the server, with its usual size.
struct Bucket {
    used: u128,
    since: Instant,
}

impl Bucket {
    /// The `Version` of the client is already in it.
    fn after_login() -> Self {
        Self {
            used: 1,
            since: Instant::now(),
        }
    }

    fn is_full(&mut self) -> bool {
        let drained = self.since.elapsed().as_millis() / 1000;
        if drained > 0 {
            self.since = Instant::now();
        }
        self.used = self.used.saturating_sub(drained);
        if self.used > 4 {
            return true;
        }
        self.used += 1;
        false
    }
}

/// A user who left. Datagrams can still be on their way.
struct Gone {
    session: u32,
    udp: SocketAddr,
    crypt: CryptState,
}

/// Who is on a connection.
#[derive(Clone, Copy)]
struct Origin {
    ip: IpAddr,
    /// SHA-1 of the certificate.
    identity: Option<[u8; 20]>,
}

enum ToClient {
    Frame(Vec<u8>),
    Close,
    Flood,
}

struct State {
    certificate: ServerCertificate,
    password: String,
    welcome: String,
    /// Ignores all datagrams.
    udp_blocked: bool,
    tcp_delay: Duration,
    /// Names of people who are only there on paper, all in the lobby.
    crowd: Vec<String>,
    clients: BTreeMap<u32, Client>,
    gone: Vec<Gone>,
    next_session: u32,
    seen: Vec<(Instant, Seen)>,
    windows: Vec<u32>,
}

struct Shared {
    state: Mutex<State>,
    udp: UdpSocket,
}

/// Runs until it is dropped.
pub struct FakeServer {
    address: SocketAddr,
    shared: Arc<Shared>,
    runtime: Option<Runtime>,
}

impl FakeServer {
    /// Starts on a free port of localhost.
    pub fn start(password: &str) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("fake-server")
            .enable_all()
            .build()?;
        let (tcp, udp) = runtime.block_on(bind_both())?;
        let address = tcp.local_addr()?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                certificate: ServerCertificate::create(),
                password: password.into(),
                welcome: WELCOME.into(),
                udp_blocked: false,
                tcp_delay: Duration::ZERO,
                crowd: Vec::new(),
                clients: BTreeMap::new(),
                gone: Vec::new(),
                next_session: 1,
                seen: Vec::new(),
                windows: Vec::new(),
            }),
            udp,
        });
        runtime.spawn(accept(tcp, shared.clone()));
        runtime.spawn(receive_datagrams(shared.clone()));
        Ok(Self {
            address,
            shared,
            runtime: Some(runtime),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn certificate(&self) -> ServerCertificate {
        self.shared.lock().certificate.clone()
    }

    /// For connections from now on.
    pub fn set_certificate(&self, certificate: ServerCertificate) {
        self.shared.lock().certificate = certificate;
    }

    /// Instead of [`WELCOME`], for logins from now on.
    pub fn set_welcome(&self, html: &str) {
        self.shared.lock().welcome = html.to_owned();
    }

    pub fn block_udp(&self, blocked: bool) {
        self.shared.lock().udp_blocked = blocked;
    }

    /// Handles what comes over TCP this much later, also the end of a connection. The real server handles UDP on another thread, so
    /// the order between the two is not certain there either.
    pub fn delay_tcp(&self, delay: Duration) {
        self.shared.lock().tcp_delay = delay;
    }

    /// People without a client, for logins from now on. They are in [`LOBBY`] and do nothing.
    pub fn set_crowd(&self, names: Vec<String>) {
        self.shared.lock().crowd = names;
    }

    /// Everything the server noticed so far.
    pub fn seen(&self) -> Vec<(Instant, Seen)> {
        self.shared.lock().seen.clone()
    }

    /// How much each client let us send at once, after its handshake.
    pub fn windows(&self) -> Vec<u32> {
        self.shared.lock().windows.clone()
    }

    pub fn count(&self, wanted: impl Fn(&Seen) -> bool) -> usize {
        let state = self.shared.lock();
        state.seen.iter().filter(|(_, seen)| wanted(seen)).count()
    }

    /// Session id of a user who is online.
    pub fn session_of(&self, name: &str) -> Option<u32> {
        let state = self.shared.lock();
        let mut clients = state.clients.iter();
        clients.find_map(|(id, client)| (client.name == name).then_some(*id))
    }

    /// The address of the client that the server linked.
    pub fn udp_address_of(&self, session: u32) -> Option<SocketAddr> {
        self.shared.lock().clients.get(&session)?.udp
    }

    /// Whether this user asked for UDP, and a message through the tunnel that was handled later undid that.
    pub fn undid_udp(&self, session: u32) -> bool {
        let state = self.shared.lock();
        let client = state.clients.get(&session);
        client.is_some_and(|client| client.undone == Some(true))
    }

    /// Kicks a user and closes the connection right after the message.
    pub fn kick(&self, session: u32, reason: &str) {
        let state = self.shared.lock();
        let kick = messages::UserRemove {
            session,
            reason: Some(reason.into()),
            ..Default::default()
        };
        state.send_to(session, kick);
        if let Some(client) = state.clients.get(&session) {
            let _ = client.to_client.send(ToClient::Close);
        }
    }

    /// Asks a user for the nonce without end, and reads none of the answers.
    pub fn flood(&self, session: u32) {
        if let Some(client) = self.shared.lock().clients.get(&session) {
            let _ = client.to_client.send(ToClient::Flood);
        }
    }

    /// Tells a user about itself this many times.
    pub fn repeat_user(&self, session: u32, times: usize) {
        let state = self.shared.lock();
        for _ in 0..times {
            let user = messages::UserState {
                session: Some(session),
                ..Default::default()
            };
            state.send_to(session, user);
        }
    }

    /// Tells a user this. Nobody else hears of it, and this server does not go by it.
    pub fn tell(&self, session: u32, messages: Vec<ControlMessage>) {
        let state = self.shared.lock();
        for message in messages {
            state.send_to(session, message);
        }
    }

    /// Takes a channel away for this user, and gives its number to another one. The real server does that with the number
    /// of the last one.
    pub fn replace_channel(&self, session: u32, channel: u32, name: &str) {
        let gone = messages::ChannelRemove {
            channel_id: channel,
        };
        let new = messages::ChannelState {
            channel_id: Some(channel),
            parent: Some(0),
            name: Some(name.into()),
            ..Default::default()
        };
        self.tell(session, vec![gone.into(), new.into()]);
    }

    /// The next user gets this id. The real server gives an id again as well, after it gave all others.
    pub fn give_next(&self, session: u32) {
        self.shared.lock().next_session = session;
    }

    /// A voice packet for `session`, encrypted as the server would do it, but not sent.
    pub fn encrypt_voice(&self, session: u32, speaker: u32, sequence: u64) -> Option<Vec<u8>> {
        let mut state = self.shared.lock();
        let client = state.clients.get_mut(&session)?;
        Some(
            client
                .crypt
                .encrypt(&voice(speaker, sequence, false, b"forged")),
        )
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// TCP and UDP on the same free port.
///
/// They take turns in choosing it. Windows gives out ports in order, so with one side choosing, a
/// program that holds hundreds of ports of the other kind would block every attempt. Windows itself also
/// keeps rows of a hundred for only one of the two, and both sides can be in such a row at once.
pub(crate) async fn bind_both() -> io::Result<(TcpListener, UdpSocket)> {
    bind_both_with(TcpListener::bind, UdpSocket::bind).await
}

/// As [`bind_both`], with these two ways to bind.
async fn bind_both_with(
    bind_tcp: impl AsyncFn(SocketAddr) -> io::Result<TcpListener>,
    bind_udp: impl AsyncFn(SocketAddr) -> io::Result<UdpSocket>,
) -> io::Result<(TcpListener, UdpSocket)> {
    let any = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let mut result = Err(io::ErrorKind::AddrInUse.into());
    for attempt in 0..1000 {
        result = if attempt % 2 == 0 {
            let tcp = bind_tcp(any).await?;
            let udp = bind_udp(tcp.local_addr()?).await;
            udp.map(|udp| (tcp, udp))
        } else {
            let udp = bind_udp(any).await?;
            let tcp = bind_tcp(udp.local_addr()?).await;
            tcp.map(|tcp| (tcp, udp))
        };
        if result.is_ok() {
            break;
        }
    }
    result
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("no test thread panicked in here")
    }

    fn note(&self, seen: Seen) {
        self.lock().note(seen);
    }
}

impl State {
    fn note(&mut self, seen: Seen) {
        self.seen.push((Instant::now(), seen));
    }

    fn send_to(&self, session: u32, message: impl Into<ControlMessage>) {
        if let Some(client) = self.clients.get(&session) {
            let frame = message.into().to_frame();
            let _ = client.to_client.send(ToClient::Frame(frame));
        }
    }

    fn send_to_all(&self, message: impl Into<ControlMessage>) {
        let frame = message.into().to_frame();
        for client in self.clients.values() {
            let _ = client.to_client.send(ToClient::Frame(frame.clone()));
        }
    }
}

async fn accept(tcp: TcpListener, shared: Arc<Shared>) {
    while let Ok((stream, address)) = tcp.accept().await {
        shared.note(Seen::Connected);
        tokio::spawn(serve(stream, address, shared.clone()));
    }
}

async fn serve(stream: TcpStream, address: SocketAddr, shared: Arc<Shared>) {
    let _ = stream.set_nodelay(true);
    let line = Line::of(&stream);
    let config = tls_config(shared.lock().certificate.clone());
    let Ok(mut stream) = TlsAcceptor::from(config).accept(stream).await else {
        return shared.note(Seen::HandshakeFailed);
    };
    let certificates = stream.get_ref().1.peer_certificates();
    let identity = certificates.map(|certificates| {
        let hash = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, &certificates[0]);
        hash.as_ref().try_into().expect("20 bytes")
    });
    shared.note(Seen::Handshake { identity });
    shared.lock().windows.extend(line.window());
    let from = Origin {
        ip: address.ip(),
        identity,
    };

    let (to_client, mut outgoing) = mpsc::unbounded_channel();
    let mut session = None;
    let mut input = Vec::new();
    let mut buffer = vec![0; 16 * 1024];
    loop {
        tokio::select! {
            received = stream.read(&mut buffer) => {
                let delay = shared.lock().tcp_delay;
                tokio::time::sleep(delay).await;
                let Ok(length @ 1..) = received else { break };
                input.extend_from_slice(&buffer[..length]);
                while let Some((kind, content)) = next_frame(&mut input) {
                    on_frame(&shared, &mut session, from, &to_client, kind, &content);
                }
            }
            Some(message) = outgoing.recv() => {
                let result = match message {
                    ToClient::Frame(frame) => send(&mut stream, &frame).await,
                    ToClient::Close => break,
                    ToClient::Flood => flood(&mut stream).await,
                };
                if result.is_err() {
                    break;
                }
            }
        }
    }
    // Like the real server: ends TLS, and then TCP at once.
    let _ = stream.shutdown().await;
    if let Some(session) = session {
        let mut state = shared.lock();
        if let Some(client) = state.clients.remove(&session)
            && let Some(udp) = client.udp
        {
            let crypt = client.crypt;
            state.gone.push(Gone {
                session,
                udp,
                crypt,
            });
        }
        state.note(Seen::Left(session));
        state.send_to_all(messages::UserRemove {
            session,
            ..Default::default()
        });
    }
}

async fn send(stream: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> io::Result<()> {
    stream.write_all(bytes).await?;
    stream.flush().await
}

async fn flood(stream: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
    let question = ControlMessage::from(messages::CryptSetup::default());
    let questions = question.to_frame().repeat(1000);
    loop {
        send(stream, &questions).await?;
    }
}

fn next_frame(input: &mut Vec<u8>) -> Option<(u16, Vec<u8>)> {
    let ([k0, k1, length @ ..], _) = input.split_first_chunk::<6>()?;
    let kind = u16::from_be_bytes([*k0, *k1]);
    let length = u32::from_be_bytes(*length) as usize;
    assert!(length <= MAX_FRAME, "a client sent {length} bytes");
    if input.len() < 6 + length {
        return None;
    }
    let content = input[6..6 + length].to_vec();
    input.drain(..6 + length);
    Some((kind, content))
}

fn on_frame(
    shared: &Shared,
    session: &mut Option<u32>,
    from: Origin,
    to_client: &mpsc::UnboundedSender<ToClient>,
    kind: u16,
    content: &[u8],
) {
    const VERSION: u16 = 0;
    const TUNNEL: u16 = 1;
    const AUTHENTICATE: u16 = 2;

    let mut state = shared.lock();
    match (kind, *session) {
        (VERSION, _) => {}
        (AUTHENTICATE, None) => {
            let login = messages::Authenticate::decode(content).expect("a valid login");
            *session = log_in(&mut state, &login, from, to_client);
        }
        (TUNNEL, Some(session)) => {
            let Some(client) = state.clients.get_mut(&session) else {
                return;
            };
            client.use_udp = false;
            client.undone = client.undone.map(|_| true);
            on_packet(shared, &mut state, session, content, Route::Tunnel);
        }
        (_, Some(session)) => {
            let message = ControlMessage::decode(kind, content);
            let message = message.expect("a type we know").expect("a valid message");
            on_message(&mut state, session, message);
        }
        _ => panic!("message {kind} before the login"),
    }
}

fn log_in(
    state: &mut State,
    login: &messages::Authenticate,
    from: Origin,
    to_client: &mpsc::UnboundedSender<ToClient>,
) -> Option<u32> {
    let name = String::from_utf8_lossy(login.username()).into_owned();
    let password = String::from_utf8_lossy(login.password()).into_owned();
    state.note(Seen::Login {
        name: name.clone(),
        password: password.clone(),
    });
    let send = |message: ControlMessage| {
        let _ = to_client.send(ToClient::Frame(message.to_frame()));
    };
    if password != state.password {
        let reject = messages::Reject {
            r#type: Some(RejectType::WrongServerPw as i32),
            reason: Some("Invalid server password".into()),
        };
        send(reject.into());
        let _ = to_client.send(ToClient::Close);
        return None;
    }

    let session = state.next_session;
    state.next_session += 1;
    let random = || {
        let mut bytes = [0; 16];
        SystemRandom::new().fill(&mut bytes).expect("random bytes");
        bytes
    };
    let (key, ours, theirs) = (random(), random(), random());
    state.clients.insert(
        session,
        Client {
            name: name.clone(),
            hash: from.identity.map(|hash| UserHash(hash).to_string()),
            ip: from.ip,
            to_client: to_client.clone(),
            crypt: CryptState::new(&key, ours, theirs),
            last_good: Instant::now(),
            last_request: Instant::now(),
            udp: None,
            use_udp: true,
            undone: None,
            channel: 0,
            self_mute: false,
            self_deaf: false,
            bucket: Bucket::after_login(),
        },
    );

    let version = messages::Version {
        version_v2: Some(VERSION),
        ..Default::default()
    };
    send(version.into());
    let crypt = messages::CryptSetup {
        key: Some(key.into()),
        client_nonce: Some(theirs.into()),
        server_nonce: Some(ours.into()),
    };
    send(crypt.into());
    let codec = messages::CodecVersion {
        opus: Some(true),
        ..Default::default()
    };
    send(codec.into());
    for (id, name) in [(0, "Root"), (LOBBY, "Lobby"), (TEAM, "Team")] {
        let channel = messages::ChannelState {
            channel_id: Some(id),
            parent: (id != 0).then_some(0),
            name: Some(name.into()),
            ..Default::default()
        };
        send(channel.into());
    }
    for (index, name) in state.crowd.iter().enumerate() {
        let user = messages::UserState {
            session: u32::try_from(index).ok().map(|index| CROWD + index),
            name: Some(name.clone().into()),
            channel_id: Some(LOBBY),
            ..Default::default()
        };
        send(user.into());
    }
    for (id, client) in &state.clients {
        let user = messages::UserState {
            session: Some(*id),
            name: Some(client.name.clone().into()),
            hash: client.hash.clone().map(Into::into),
            channel_id: Some(client.channel),
            self_mute: Some(client.self_mute),
            self_deaf: Some(client.self_deaf),
            ..Default::default()
        };
        if *id == session {
            state.send_to_all(user);
        } else {
            send(user.into());
        }
    }
    let sync = messages::ServerSync {
        session: Some(session),
        max_bandwidth: Some(558_000),
        welcome_text: Some(state.welcome.clone().into()),
        ..Default::default()
    };
    send(sync.into());
    send(messages::ServerConfig::default().into());
    Some(session)
}

fn on_message(state: &mut State, session: u32, message: ControlMessage) {
    let Some(client) = state.clients.get_mut(&session) else {
        return;
    };
    let counts = matches!(
        message,
        ControlMessage::UserState(_) | ControlMessage::TextMessage(_)
    );
    if counts && client.bucket.is_full() {
        return state.note(Seen::Dropped(session));
    }
    match message {
        ControlMessage::TextMessage(mut text) => {
            text.actor = Some(session);
            let reached: Vec<u32> = match text.channel_id {
                Some(channel) => {
                    let mut clients = state.clients.iter();
                    let there = clients
                        .by_ref()
                        .filter(|(_, client)| client.channel == channel);
                    there
                        .map(|(id, _)| *id)
                        .filter(|id| *id != session)
                        .collect()
                }
                None => text.session.into_iter().collect(),
            };
            state.note(Seen::Text {
                from: session,
                html: String::from_utf8_lossy(&text.message).into_owned(),
            });
            for id in reached {
                state.send_to(id, text.clone());
            }
        }
        ControlMessage::Ping(ping) => {
            let stats = client.crypt.stats();
            let answer = messages::Ping {
                timestamp: ping.timestamp,
                good: Some(stats.good),
                late: Some(stats.late),
                lost: Some(stats.lost),
                resync: Some(stats.resync),
                ..Default::default()
            };
            state.send_to(session, answer);
        }
        ControlMessage::UserState(mut change) => {
            // Without a session it is about the sender.
            assert_eq!(*change.session.get_or_insert(session), session);
            client.channel = change.channel_id.unwrap_or(client.channel);
            client.self_mute = change.self_mute.unwrap_or(client.self_mute);
            client.self_deaf = change.self_deaf.unwrap_or(client.self_deaf);
            if let Some(channel) = change.channel_id {
                state.note(Seen::Moved { session, channel });
            }
            state.send_to_all(change);
        }
        ControlMessage::CryptSetup(setup) => match setup.client_nonce {
            Some(nonce) => client.crypt.resync(nonce.try_into().expect("16 bytes")),
            None => {
                let nonce = client.crypt.encrypt_nonce().to_vec();
                state.note(Seen::ResyncRequest(session));
                let answer = messages::CryptSetup {
                    server_nonce: Some(nonce),
                    ..Default::default()
                };
                state.send_to(session, answer);
            }
        },
        other => panic!("unexpected {other:?}"),
    }
}

async fn receive_datagrams(shared: Arc<Shared>) {
    let mut buffer = [0; 2048];
    loop {
        // On Windows an error can be the answer to a datagram for a client that is gone.
        let Ok((length, sender)) = shared.udp.recv_from(&mut buffer).await else {
            continue;
        };
        let mut state = shared.lock();
        if !state.udp_blocked {
            on_datagram(&shared, &mut state, sender, &buffer[..length]);
        }
    }
}

/// `Server::run`: an unknown address belongs to the first user without one, from the same IP
/// address, whose key fits.
fn on_datagram(shared: &Shared, state: &mut State, sender: SocketAddr, datagram: &[u8]) {
    // `UDPDecoder::decode` takes this for a ping in the format of 1.5 and then loses the packet.
    let misread = datagram.first() == Some(&1);
    let known = state
        .clients
        .iter()
        .find_map(|(id, client)| (client.udp == Some(sender)).then_some(*id));
    let (mut found, mut linked) = (None, None);
    for (id, client) in &mut state.clients {
        let candidate = match known {
            Some(known) => known == *id,
            None => client.udp.is_none() && client.ip == sender.ip(),
        };
        if candidate && let Some(packet) = client.check_decrypt(datagram) {
            if client.udp.replace(sender).is_none() {
                let (name, address) = (client.name.clone(), sender);
                linked = Some(Seen::Linked { name, address });
            }
            found = Some((*id, packet));
            break;
        }
    }
    if let Some(linked) = linked {
        state.note(linked);
    }
    let Some((session, packet)) = found else {
        return note_too_late(state, sender, datagram);
    };
    if !misread {
        on_packet(shared, state, session, &packet, Route::Udp);
    }
}

/// The real server would not know this address any more, and do nothing.
fn note_too_late(state: &mut State, sender: SocketAddr, datagram: &[u8]) {
    let mut gone = state.gone.iter_mut().filter(|gone| gone.udp == sender);
    let found = gone.find_map(|gone| Some((gone.session, gone.crypt.decrypt(datagram).ok()?)));
    if let Some((speaker, packet)) = found
        && let Ok(Packet::Voice(voice)) = Protobuf::Server.decode(&packet)
    {
        state.note(Seen::TooLate {
            speaker,
            sequence: voice.sequence,
            last: voice.last,
        });
    }
}

fn on_packet(shared: &Shared, state: &mut State, session: u32, packet: &[u8], route: Route) {
    let voice = match Protobuf::Server.decode(packet).expect("a valid packet") {
        Packet::Voice(voice) => voice,
        Packet::Ping { .. } => {
            if route == Route::Udp
                && let Some(client) = state.clients.get_mut(&session)
            {
                client.send_datagram(shared, packet);
            }
            return;
        }
    };
    let Some(client) = state.clients.get_mut(&session) else {
        return;
    };
    client.use_udp = route == Route::Udp;
    if client.use_udp {
        client.undone = Some(false);
    }
    let channel = client.channel;
    if voice.target != 0 {
        return;
    }
    let relayed = self::voice(session, voice.sequence, voice.last, voice.opus);
    state.note(Seen::Voice {
        speaker: session,
        route,
        sequence: voice.sequence,
        last: voice.last,
        opus: voice.opus.to_vec(),
    });
    for (id, client) in &mut state.clients {
        if *id == session || client.channel != channel || client.self_deaf {
            continue;
        }
        if client.use_udp && client.udp.is_some() {
            client.send_datagram(shared, &relayed);
        } else {
            let frame = tunnel_frame(&relayed);
            let _ = client.to_client.send(ToClient::Frame(frame));
        }
    }
}

impl Client {
    /// `Server::checkDecrypt`: after 5 s without a good datagram, the first bad one makes the server
    /// ask for the nonce. It does not ask again within 5 s.
    fn check_decrypt(&mut self, datagram: &[u8]) -> Option<Vec<u8>> {
        if let Ok(packet) = self.crypt.decrypt(datagram) {
            self.last_good = Instant::now();
            return Some(packet);
        }
        if self.last_good.max(self.last_request).elapsed() > Duration::from_secs(5) {
            self.last_request = Instant::now();
            let question = ControlMessage::from(messages::CryptSetup::default());
            let _ = self.to_client.send(ToClient::Frame(question.to_frame()));
        }
        None
    }

    fn send_datagram(&mut self, shared: &Shared, packet: &[u8]) {
        if let Some(address) = self.udp {
            let datagram = self.crypt.encrypt(packet);
            let _ = shared.udp.try_send_to(&datagram, address);
        }
    }
}

fn voice(speaker: u32, sequence: u64, last: bool, opus: &[u8]) -> Vec<u8> {
    Protobuf::Server
        .encode(&Packet::Voice(Voice {
            speaker: Some(speaker),
            target: 0,
            sequence,
            last,
            opus,
        }))
        .expect("a valid packet")
}

/// The same as in `brmble-client`, see there.
#[allow(deprecated)]
fn crypto_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

pub(crate) fn tls_config(certificate: ServerCertificate) -> Arc<rustls::ServerConfig> {
    #[derive(Debug)]
    struct Always(ServerCertificate);
    impl ResolvesServerCert for Always {
        fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
            Some(self.0.0.clone())
        }
    }

    let provider = Arc::new(crypto_provider());
    let verifier = Arc::new(AnyClient(provider.signature_verification_algorithms));
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("TLS 1.2 and 1.3")
        .with_client_cert_verifier(verifier)
        .with_cert_resolver(Arc::new(Always(certificate)));
    Arc::new(config)
}

/// Asks for a certificate and accepts any, as Mumble does.
#[derive(Debug)]
struct AnyClient(WebPkiSupportedAlgorithms);

impl ClientCertVerifier for AnyClient {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn client_auth_mandatory(&self) -> bool {
        false
    }

    fn verify_client_cert(
        &self,
        _certificate: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, certificate, signature, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, certificate, signature, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// The system gives out a port for one protocol, and refuses the same one for the other, 150 times.
    #[tokio::test]
    async fn a_row_of_refused_ports_is_not_the_end() {
        let attempts = Cell::new(0);
        let check = |address: SocketAddr| {
            if address.port() == 0 {
                return Ok(());
            }
            attempts.set(attempts.get() + 1);
            if attempts.get() > 150 {
                Ok(())
            } else {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            }
        };
        let bind_tcp = async |address| {
            check(address)?;
            TcpListener::bind(address).await
        };
        let bind_udp = async |address| {
            check(address)?;
            UdpSocket::bind(address).await
        };
        let (tcp, udp) = bind_both_with(bind_tcp, bind_udp).await.unwrap();
        assert_eq!(tcp.local_addr().unwrap(), udp.local_addr().unwrap());
        assert!(attempts.get() > 150);
    }
}
