use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel, sync_channel};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use brmble_engine::playout::Level;
use brmble_proto::control::messages::permission_denied::DenyType;
use brmble_proto::copies::CopyNews;
use brmble_proto::{
    Channel, Config, Credentials, Fingerprint, JoinError, OfflineReason, Route, Statistics,
    TextError, TextId, TextTarget, Time, TransmitMode, User, VoiceBlocked, VoiceSettings,
};
use tokio::sync::mpsc;

use crate::gate::Gate;
use crate::network::{Command, EVENTS, Network};
use crate::texts::{Texts, text_queue};
use crate::voice::{
    LevelsInForce, Standing, VoiceReceiver, VoiceSender, incoming_queue, outgoing_queue,
};
use crate::{Clock, ConnectionError, Identity};

/// Where a server is. TCP and UDP use the same port.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ServerAddress {
    /// Name or IP address.
    pub host: String,
    pub port: u16,
}

impl fmt::Display for ServerAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

/// What a [`Client`] starts with.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub server: ServerAddress,
    pub identity: Identity,
    pub credentials: Credentials,
    /// Certificate of the server, from [`Event::CertificatePinned`] at an earlier time. `None` only
    /// for a server the user never connected to: whoever answers then is trusted.
    pub certificate: Option<Fingerprint>,
    /// Name and version of the program, shown to administrators.
    pub release: String,
    pub voice: VoiceSettings,
}

/// What happened. Times are on the [`Clock`] of the client.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A connection attempt starts, by the user or by itself.
    Connecting,
    /// First connection to this server. Store the certificate for [`ClientConfig::certificate`], with
    /// [`Secrets::pin_server_certificate`](crate::storage::Secrets::pin_server_certificate).
    CertificatePinned(Fingerprint),
    /// Logged in. Every user and channel had an event before this one.
    Online {
        session: u32,
    },
    /// The connection is gone, with all users and channels.
    Offline {
        reason: OfflineReason,
        /// What went wrong, if the reason is [`OfflineReason::ConnectionLost`].
        error: Option<ConnectionError>,
        /// When the client tries again by itself. Without it, only [`Client::connect`] does.
        retry_at: Option<Time>,
    },
    /// Why our voice does not leave at this moment. `None` means that it does. Comes with every
    /// change; at the start it is [`VoiceBlocked::Offline`].
    VoiceBlocked(Option<VoiceBlocked>),
    /// How voice travels now.
    Route(Route),
    /// The server allows this many bits per second. Choose the encoder settings with
    /// [`AudioFormat::within`](crate::AudioFormat::within).
    BandwidthLimit(u32),
    /// A user is new or changed.
    User {
        session: u32,
        user: User,
    },
    UserLeft(u32),
    /// A channel is new or changed.
    Channel {
        id: u32,
        channel: Channel,
    },
    ChannelRemoved(u32),
    /// The user is not in the wanted channel. If this was the return after a reconnect, voice stays
    /// blocked until [`Client::join_channel`] succeeds, so nobody hears what was meant for others.
    JoinFailed {
        channel: u32,
        error: JoinError,
    },
    /// The server refused something. Nothing changed.
    PermissionDenied {
        kind: DenyType,
        /// Bits as in Mumble's `ChanACL::Perm`.
        permission: Option<u32>,
        channel: Option<u32>,
        /// Untrusted text.
        reason: Option<String>,
    },
    /// The welcome text of the server, after [`Event::Online`]. Untrusted HTML, which
    /// [`from_html`](brmble_proto::text::from_html) makes readable.
    Welcome(String),
    /// A text of ours is on its way to the server, which does not confirm it. If it refuses, that comes
    /// as [`Event::PermissionDenied`]. A text that leaves right before the connection breaks can be lost.
    TextSent(TextId),
    TextNotSent {
        id: TextId,
        error: TextError,
    },
    /// What the server tells about our packets, about every five seconds, and whether
    /// [copies](brmble_engine::codec::copies) help. They are only sent if
    /// [`CallConfig::copies`](crate::call::CallConfig::copies) allows it.
    Copies(CopyNews),
}

/// The state of a client at one moment.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Our own session id while online.
    pub own_session: Option<u32>,
    pub users: BTreeMap<u32, User>,
    pub channels: BTreeMap<u32, Channel>,
    pub voice: VoiceSettings,
    pub voice_blocked: Option<VoiceBlocked>,
    /// The pinned certificate of the server.
    pub certificate: Option<Fingerprint>,
    pub statistics: Statistics,
    /// Received packets that were lost because the playout thread was over half a second behind.
    pub voice_overflow: u64,
    /// Packets of ours that were dropped because the tunnel was over a second behind.
    pub voice_late: u64,
    /// Packets of ours that the session did not send, because voice was not possible at that moment.
    pub voice_rejected: u64,
}

/// A client of one server for one user.
///
/// It runs on threads of its own, and all calls return at once. Dropping it ends the connection.
pub struct Client {
    /// `None` only while dropping.
    commands: Option<Sender<Command>>,
    network: Option<JoinHandle<()>>,
    thread: Thread,
    clock: Clock,
    gate: Arc<Gate>,
    levels: Arc<LevelsInForce>,
    next_text: AtomicU64,
}

/// A started client and its queues, each for one thread.
pub struct Started {
    pub client: Client,
    pub events: Events,
    /// What others write. Who does not want it can drop this.
    pub texts: Texts,
    /// For the encoder thread.
    pub voice_sender: VoiceSender,
    /// For the playout thread.
    pub voice_receiver: VoiceReceiver,
}

impl Client {
    /// Starts the threads. Nothing is connected before [`connect`](Self::connect).
    pub fn start(config: ClientConfig) -> io::Result<Started> {
        let clock = Clock::start();
        let gate = Arc::new(Gate::default());
        let standing = Arc::new(Standing::default());
        let (commands, received_commands) = channel();
        let (outgoing, to_network) = outgoing_queue();
        let (from_network, voice_receiver) = incoming_queue();
        let levels = voice_receiver.levels().clone();
        let (event_sender, events) = mpsc::channel(EVENTS);
        let (text_sender, texts) = text_queue();
        let network = Network {
            server: config.server,
            identity: config.identity,
            clock,
            gate: gate.clone(),
            standing: standing.clone(),
            commands: received_commands,
            outgoing: to_network,
            incoming: from_network,
            events: event_sender,
            texts: text_sender,
            runtime: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("brmble-tls")
                .enable_all()
                .build()?,
        };
        let session = Config {
            credentials: config.credentials,
            certificate: config.certificate,
            release: config.release,
            voice: config.voice,
        };
        let network = thread::Builder::new()
            .name("brmble-net".into())
            .spawn(move || network.run(session))?;
        let thread = network.thread().clone();
        Ok(Started {
            client: Self {
                commands: Some(commands),
                network: Some(network),
                thread: thread.clone(),
                clock,
                gate: gate.clone(),
                levels,
                next_text: AtomicU64::new(0),
            },
            events: Events(events),
            texts,
            voice_sender: VoiceSender::new(outgoing, thread, gate, standing),
            voice_receiver,
        })
    }

    /// See [`Gate::new_permission`].
    pub(crate) fn new_permission(&self) {
        self.gate.new_permission();
    }

    /// See [`Gate::permission`].
    pub(crate) fn permission(&self) -> u64 {
        self.gate.permission()
    }

    #[cfg(test)]
    pub(crate) fn gate(&self) -> &Gate {
        &self.gate
    }

    /// Connects now. While waiting to reconnect this skips the wait; with a connection it does
    /// nothing.
    pub fn connect(&self) {
        self.command(Command::Connect);
    }

    /// Ends the connection and any plan to reconnect. Voice that the encoder sent before still goes
    /// out over UDP; in the tunnel it can get lost.
    pub fn disconnect(&self) {
        self.command(Command::Disconnect);
    }

    /// For the next connection.
    pub fn set_credentials(&self, credentials: Credentials) {
        self.command(Command::SetCredentials(credentials));
    }

    /// Accepts another certificate of the server from now on. Only call this when the user chose to,
    /// after [`OfflineReason::CertificateChanged`].
    pub fn trust_certificate(&self, certificate: Fingerprint) {
        self.command(Command::TrustCertificate(certificate));
    }

    /// Stops our voice, or lets it go on.
    ///
    /// Once this returns, no packet leaves that had not left yet. A packet that still waited is lost,
    /// also the one with `last = true`; to the others the utterance then ends as if the network lost
    /// its end. For a clean end, send the last packet a few milliseconds before this call.
    pub fn set_self_mute(&self, mute: bool) {
        self.gate.start_period();
        self.command(Command::SetSelfMute(mute));
    }

    /// Stops voice in both directions, or lets it go on. For our own voice it works like
    /// [`set_self_mute`](Self::set_self_mute). Voice of others that already waits in the
    /// [`VoiceReceiver`] still comes out.
    pub fn set_self_deaf(&self, deaf: bool) {
        self.gate.start_period();
        self.command(Command::SetSelfDeaf(deaf));
    }

    /// Mutes, deafens, both or none of them, after the end of an utterance. Once this returns, only the
    /// last packet that the encoder sent leaves, if it did not yet. For a caller that has made sure
    /// that the encoder sends nothing more.
    pub(crate) fn end_voice(&self, mute: bool, deaf: bool) {
        self.gate.keep_last();
        self.command(Command::EndVoice { mute, deaf });
    }

    pub fn set_transmit_mode(&self, mode: TransmitMode) {
        self.command(Command::SetTransmitMode(mode));
    }

    /// Follows the push-to-talk key. Call it in every state, also while offline. After the key went
    /// up, the encoder sends one more packet with `last = true`. Unlike with
    /// [`set_self_mute`](Self::set_self_mute), what the encoder sent before still leaves.
    pub fn set_push_to_talk(&self, down: bool) {
        self.command(Command::SetPushToTalk(down));
    }

    /// Goes to a channel, now or after the next connection.
    pub fn join_channel(&self, channel: u32) {
        self.command(Command::JoinChannel(channel));
    }

    /// Sends plain text, about one a second at most, and never in the way of a mute or a change of
    /// channel. [`Event::TextSent`] or [`Event::TextNotSent`] tells what came of it. The server does not
    /// send it back. This is for what a person types, and not for a program that writes without end.
    pub fn send_text(&self, target: TextTarget, text: String) -> TextId {
        let id = TextId(self.next_text.fetch_add(1, Relaxed));
        self.command(Command::SendText { id, target, text });
        id
    }

    /// How loud somebody is for us, for whoever takes [`Incoming::Level`](crate::Incoming::Level). It
    /// goes through the network thread because that knows whether this user is still there.
    pub(crate) fn set_level(&self, connection: u32, session: u32, level: Level) {
        self.command(Command::SetLevel {
            connection,
            session,
            // What is shown later is what counts.
            level: Level {
                volume: Level::limit(level.volume),
                ..level
            },
        });
    }

    /// The level that whoever takes [`Incoming::Level`](crate::Incoming::Level) has for somebody.
    pub(crate) fn level(&self, session: u32) -> Level {
        self.levels.get(session)
    }

    /// Asks the network thread for the current state. It answers in between two packets.
    pub fn snapshot(&self) -> Snapshot {
        let (sender, answer) = sync_channel(1);
        self.command(Command::Snapshot(sender));
        answer.recv().expect("the network thread runs until drop")
    }

    pub fn clock(&self) -> Clock {
        self.clock
    }

    fn command(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
            self.thread.unpark();
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.commands = None;
        self.thread.unpark();
        if let Some(network) = self.network.take() {
            let _ = network.join();
        }
    }
}

/// The events of a client, in order.
///
/// Keep reading them. After about 12,000 unread events the client stops reading from the server,
/// which ends the connection after a while.
///
/// Do not call [`Client::snapshot`] from a waker, nor the calls that mute: they wait for the thread
/// that may be running the waker.
pub struct Events(mpsc::Receiver<Event>);

impl Events {
    /// Waits for the next event. Works on any async executor. `None` means that the client was
    /// dropped.
    pub async fn recv(&mut self) -> Option<Event> {
        self.0.recv().await
    }

    /// How many can be taken now.
    pub fn waiting(&self) -> usize {
        self.0.len()
    }

    pub fn try_recv(&mut self) -> Option<Event> {
        self.0.try_recv().ok()
    }

    /// Blocks this thread until the next event. `None` if none came in time.
    pub fn recv_timeout(&mut self, timeout: Duration) -> Option<Event> {
        struct Unpark(Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }

        let deadline = Instant::now() + timeout;
        let waker = Waker::from(Arc::new(Unpark(thread::current())));
        let mut next = pin!(self.recv());
        loop {
            if let Poll::Ready(event) = next.as_mut().poll(&mut Context::from_waker(&waker)) {
                return event;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            thread::park_timeout(left);
        }
    }
}
