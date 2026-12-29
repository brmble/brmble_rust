//! The state machine of a client: connecting, voice transport, mute state and reconnecting.
//!
//! The rules come from the connection checklist in `docs/research/01-existing-brmble.md`, section
//! 3.4. Comments name its items.

mod limiter;
mod roster;
mod texts;
mod udp;

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::time::Duration;

use crate::control::messages::{
    Authenticate, CryptSetup, PermissionDenied, Ping, Reject, ServerSync, UserRemove, UserState,
    Version, permission_denied::DenyType, reject::RejectType,
};
use crate::control::{ControlMessage, Frame, FrameDecoder, FrameError, tunnel_frame};
use crate::copies::{CopyNews, CopySwitch, Reported};
use crate::crypt::{CRYPT_OVERHEAD, CryptState, CryptStats};
use crate::packet::{Legacy, Packet, PacketError, PacketFormat, Protobuf, TARGET_NORMAL, Voice};
use crate::{MAX_UDP_PACKET, Time};

use limiter::RateLimiter;
pub use roster::{Channel, NoUserHash, ROOT_CHANNEL, User, UserHash};
use roster::{Roster, text};
use texts::Texts;
pub use texts::{
    Author, MAX_SENT_TEXT, MAX_WAITING_TEXTS, ReceivedText, TEXT_PATIENCE, TextError, TextFrom,
    TextId, TextPlace, TextTarget,
};
pub use udp::Route;
use udp::{Fallback, PING_INTERVAL, UdpLink};

/// Version 1.5.0, which we announce. From here on Mumble has the protobuf format for voice. It is used if both sides are
/// at least this new.
const VERSION_1_5: u64 = 1 << 48 | 5 << 32;
/// The same as servers before 1.5 read it.
const VERSION_1_5_OLD_STYLE: u32 = 1 << 16 | 5 << 8;

/// Time for TCP and TLS, and again for the login. Mumble uses the same for connecting.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// TCP counts as dead when a ping is due and one from this long ago has no answer. That is four of
/// them, as in Mumble (`iMaxInFlightTCPPings`), unless some left early.
const TCP_DEAD_AFTER: Duration = Duration::from_secs(4 * PING_INTERVAL.as_secs());
/// Time for the server to confirm a mute or a change of channel.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// Pauses before reconnecting. The last one repeats.
const RETRY_PAUSES: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
    Duration::from_secs(30),
];
/// A connection that lasted this long makes the pauses start from 2 s again.
const STABLE_CONNECTION: Duration = Duration::from_secs(30);
/// Attempts in any [`ATTEMPT_WINDOW`] before automatic ones have to wait. The server bans an address
/// for 5 minutes after more than 10 connections in 2 minutes, good ones included
/// (`Meta::banCheck`). Other people behind the same router count as well, so we stay far below.
const MAX_ATTEMPTS: usize = 6;
const ATTEMPT_WINDOW: Duration = Duration::from_secs(120);
/// Attempts that end in "server full" or "authenticator unavailable" before we give up.
const MAX_REFUSALS: u32 = 5;
/// A whisper target that we never register, so what we send to it reaches nobody.
const TARGET_NOBODY: u8 = 30;
/// What the server says when the same user logs in again (`murmur/Messages.cpp`, "Kick ghost").
const LOGGED_IN_ELSEWHERE: &[u8] = b"You connected to the server from another device";

/// Longest welcome text that is passed on, in bytes.
const MAX_WELCOME: usize = 64 * 1024;

/// SHA-256 of the server certificate in DER form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint(pub [u8; 32]);

#[derive(Clone, Default)]
pub struct Credentials {
    pub username: String,
    pub password: Option<String>,
    /// Access tokens for channels with a password.
    pub tokens: Vec<String>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransmitMode {
    VoiceActivity,
    Continuous,
    /// Voice leaves only while [`Session::set_push_to_talk`] says that the key is down.
    PushToTalk,
}

/// What the user chose. It belongs to the client and survives every reconnect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceSettings {
    pub self_mute: bool,
    /// Also mutes, as on the server.
    pub self_deaf: bool,
    pub transmit_mode: TransmitMode,
    /// Channel to be in. `None` stays where the server puts us, and from then on follows us.
    pub channel: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub credentials: Credentials,
    /// Certificate that the server must have. `None` accepts and reports the first one.
    pub certificate: Option<Fingerprint>,
    /// Name and version of the client, shown to administrators.
    pub release: String,
    pub voice: VoiceSettings,
}

/// What the caller has to do, in this order.
#[derive(Clone, PartialEq)]
pub enum Output {
    /// Open TCP with TLS to the server, and a new UDP socket to the same address and port. Then
    /// call [`Session::on_connected`] or [`Session::on_connection_lost`].
    Connect,
    /// Close both sockets, if they are still open. Nothing from them may reach the session any
    /// more.
    Close,
    /// Write to the TLS connection.
    Tcp(Vec<u8>),
    /// The same, in one order with `Tcp`. This is our voice: if the user mutes while it still waits,
    /// it must not leave any more.
    TunnelVoice(Vec<u8>),
    /// Send as one datagram.
    Udp(Vec<u8>),
    Event(Event),
}

/// Shows only the length of data, which can contain the password.
impl fmt::Debug for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect => f.write_str("Connect"),
            Self::Close => f.write_str("Close"),
            Self::Tcp(bytes) => write!(f, "Tcp({} bytes)", bytes.len()),
            Self::TunnelVoice(bytes) => write!(f, "TunnelVoice({} bytes)", bytes.len()),
            Self::Udp(bytes) => write!(f, "Udp({} bytes)", bytes.len()),
            Self::Event(event) => f.debug_tuple("Event").field(event).finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// First connection to this server: store the certificate for [`Config::certificate`].
    CertificatePinned(Fingerprint),
    /// Logged in. Users and channels are complete.
    Online {
        session: u32,
    },
    /// The connection is gone, with all users and channels. `retry_at` is when the session
    /// reconnects by itself. Without it, only [`Session::connect`] does.
    Offline {
        reason: OfflineReason,
        retry_at: Option<Time>,
    },
    Voice(ReceivedVoice),
    Route(Route),
    /// The server allows this many bits per second, see [`crate::bandwidth`].
    BandwidthLimit(u32),
    /// A user is new or changed.
    User(u32),
    UserLeft(u32),
    /// A channel is new or changed.
    Channel(u32),
    ChannelRemoved(u32),
    /// The user is not in the wanted channel. If this was the return after a reconnect, voice stays
    /// blocked until [`Session::join_channel`] succeeds, so nobody hears what was meant for others.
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
    /// The welcome text of the server, right after [`Event::Online`]. Untrusted HTML, which
    /// [`from_html`](crate::text::from_html) makes readable.
    Welcome(String),
    Text(ReceivedText),
    /// Somebody sent a text above [`MAX_TEXT_FRAME`](crate::control::MAX_TEXT_FRAME). Nobody knows who.
    TextMissed,
    /// The text is on its way to the server, which does not confirm it. A refusal comes as
    /// [`Event::PermissionDenied`].
    TextSent(TextId),
    TextNotSent {
        id: TextId,
        error: TextError,
    },
    /// What the server tells about our packets, about every five seconds, and whether copies help.
    Copies(CopyNews),
}

/// A voice packet from another user. An empty `opus` carries no sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedVoice {
    pub speaker: u32,
    pub target: u8,
    pub sequence: u64,
    pub last: bool,
    pub opus: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfflineReason {
    /// [`Session::disconnect`] was called.
    Requested,
    /// The server has another certificate than before. Nothing was sent to it. Only
    /// [`Session::trust_certificate`] changes that.
    CertificateChanged {
        expected: Fingerprint,
        presented: Fingerprint,
    },
    /// The server refused the login. `reason` is untrusted text.
    Rejected {
        kind: RejectType,
        reason: String,
    },
    /// `reason` is untrusted text. `by` is unknown if an administrator tool did it.
    Kicked {
        by: Option<String>,
        reason: String,
        banned: bool,
    },
    LoggedInElsewhere,
    /// The caller reported it, or an attempt to connect failed.
    ConnectionLost,
    TimedOut,
    /// The server broke the protocol.
    Protocol(FrameError),
    /// The server confirmed a login of a user it never announced.
    UnknownOwnSession,
    /// The server wants a codec from before Opus. Mumble disconnects here as well.
    OpusUnsupported,
    /// Reconnecting on purpose, because only a new session can use UDP again.
    RestoringUdp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinError {
    UnknownChannel,
    Denied,
    NoAnswer,
}

/// Why [`Session::send_voice`] did not send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceBlocked {
    Offline,
    /// Still on the way back to the channel after connecting.
    Rejoining,
    /// The way back to the channel failed, see [`Event::JoinFailed`].
    NotInChannel,
    /// Muted or deafened by the user.
    SelfMuted,
    /// Muted or deafened by an administrator.
    ServerMuted,
    /// Not allowed to speak in this channel.
    Suppressed,
    /// Push-to-talk, and the key is up.
    KeyUp,
    /// The packet itself is not valid.
    Invalid(PacketError),
}

impl fmt::Display for VoiceBlocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Offline => f.write_str("not connected"),
            Self::Rejoining => f.write_str("still returning to the channel"),
            Self::NotInChannel => f.write_str("could not return to the channel"),
            Self::SelfMuted => f.write_str("muted"),
            Self::ServerMuted => f.write_str("muted by an administrator"),
            Self::Suppressed => f.write_str("not allowed to speak in this channel"),
            Self::KeyUp => f.write_str("push-to-talk key is up"),
            Self::Invalid(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for VoiceBlocked {}

/// Packets that were dropped since the session was created.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Dropped {
    /// Truncated, inconsistent or of an unknown type.
    pub malformed: u64,
    /// Above [`MAX_UDP_PACKET`].
    pub oversized: u64,
    /// Forged, repeated, too old, or encrypted with a nonce we do not expect.
    pub undecryptable: u64,
    /// Voice of somebody the server did not announce.
    pub unknown_speaker: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Statistics {
    pub route: Route,
    /// UDP packets from the server in this connection.
    pub received: CryptStats,
    /// Our UDP packets as the server counts them.
    pub received_by_server: CryptStats,
    pub udp_round_trip: Option<Duration>,
    pub tcp_round_trip: Option<Duration>,
    pub dropped: Dropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Offline,
    /// Until the next attempt.
    Waiting(Time),
    /// TCP and TLS, with the time to give up.
    Connecting(Time),
    /// Login, with the time to give up.
    LoggingIn(Time),
    /// Since when.
    Online(Time),
}

/// The way back to the wanted channel after connecting (item 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rejoin {
    Busy,
    Failed,
    Done,
}

/// Mute and deafen as the server knows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Silence {
    mute: bool,
    deaf: bool,
}

/// Everything that ends with the connection.
struct Connection {
    decoder: FrameDecoder,
    limiter: RateLimiter,
    texts: Texts,
    roster: Roster,
    own_session: u32,
    udp: Option<UdpLink>,
    /// How voice and pings over UDP look. The server says its version before anything else.
    format: &'static dyn PacketFormat,
    format_is_known: bool,
    bandwidth_limit: Option<u32>,

    next_ping: Time,
    /// When the first ping over TCP left that has no answer.
    unanswered_since: Option<Time>,
    round_trip: Option<Duration>,
    received_by_server: CryptStats,
    copies: CopySwitch,

    /// Sent and not yet confirmed, with the time to send it again.
    silence_sent: Option<(Silence, Time)>,
    /// Channel to join as soon as the rate limit and an earlier join allow it.
    join_queued: Option<u32>,
    /// Join on its way, with the time to give up.
    join_sent: Option<(u32, Time)>,
    rejoin: Rejoin,

    /// An utterance is under way, so its last packet may follow after the key went up.
    talking: bool,
}

impl Connection {
    fn new(now: Time) -> Self {
        Self {
            decoder: FrameDecoder::default(),
            limiter: RateLimiter::new(now),
            texts: Texts::default(),
            roster: Roster::default(),
            own_session: 0,
            udp: None,
            format: &Legacy::Client,
            format_is_known: false,
            bandwidth_limit: None,
            next_ping: now,
            unanswered_since: None,
            round_trip: None,
            received_by_server: CryptStats::default(),
            copies: CopySwitch::default(),
            silence_sent: None,
            join_queued: None,
            join_sent: None,
            rejoin: Rejoin::Busy,
            talking: false,
        }
    }

    fn own_user(&self) -> Option<&User> {
        self.roster.users.get(&self.own_session)
    }

    fn own_channel(&self) -> Option<u32> {
        self.own_user().map(|user| user.channel)
    }

    fn route(&self) -> Route {
        self.udp.as_ref().map_or(Route::Tunnel, |udp| udp.route)
    }
}

/// A client of one server, across all its connections.
///
/// Call a method for everything that happens. After each call, handle all of
/// [`poll_output`](Self::poll_output) and call [`on_timeout`](Self::on_timeout) at
/// [`next_timeout`](Self::next_timeout).
pub struct Session {
    credentials: Credentials,
    release: String,
    certificate: Option<Fingerprint>,
    voice: VoiceSettings,
    key_down: bool,

    phase: Phase,
    connection: Connection,
    outputs: VecDeque<Output>,
    dropped: Dropped,

    /// When the last [`MAX_ATTEMPTS`] attempts started, also those of the user.
    attempts: VecDeque<Time>,
    /// This attempt or connection started without the user asking for it.
    automatic: bool,
    /// Automatic attempts since the last stable connection.
    retries: u32,
    /// Those that ended in a temporary `Reject`.
    refusals: u32,
    /// The one reconnect to get UDP back was used (item 7).
    udp_restore_used: bool,

    changes: Changes,
    /// Whether voice was possible at the last count, and in which channel.
    counted: (bool, Option<u32>),
    /// What the last [`Event::Copies`] about it said.
    told_copies: bool,
}

/// How often something changed so far. The server can mute a user and take that back in one breath. Who
/// only looks at the end of that sees nothing, but these numbers went up. They wrap around.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Changes {
    /// Voice became possible or impossible, see [`Session::voice_blocked`].
    pub voice: u32,
    /// The user got into another channel, or has none any more.
    pub channel: u32,
}

/// Calls of the user.
impl Session {
    pub fn new(config: Config) -> Self {
        Self {
            credentials: config.credentials,
            release: config.release,
            certificate: config.certificate,
            voice: config.voice,
            key_down: false,
            phase: Phase::Offline,
            connection: Connection::new(Time::ZERO),
            outputs: VecDeque::new(),
            dropped: Dropped::default(),
            attempts: VecDeque::new(),
            automatic: false,
            retries: 0,
            refusals: 0,
            udp_restore_used: false,
            changes: Changes::default(),
            counted: (false, None),
            told_copies: false,
        }
    }

    /// Connects now. While waiting to reconnect this skips the wait; with a connection it does
    /// nothing.
    pub fn connect(&mut self, now: Time) {
        if matches!(self.phase, Phase::Offline | Phase::Waiting(_)) {
            self.automatic = false;
            self.retries = 0;
            self.refusals = 0;
            self.udp_restore_used = false;
            self.start_attempt(now);
        }
    }

    /// Ends the connection and any plan to reconnect.
    pub fn disconnect(&mut self, now: Time) {
        if self.phase != Phase::Offline {
            self.close(now, OfflineReason::Requested);
        }
    }

    /// For the next connection.
    pub fn set_credentials(&mut self, credentials: Credentials) {
        self.credentials = credentials;
    }

    /// Accepts another server certificate from now on. Only call this when the user chose to.
    pub fn trust_certificate(&mut self, certificate: Fingerprint) {
        self.certificate = Some(certificate);
    }

    /// Stops our voice at once. To end an utterance cleanly, send its last packet first.
    pub fn set_self_mute(&mut self, now: Time, mute: bool) {
        self.voice.self_mute = mute;
        self.on_timeout(now);
    }

    /// Stops voice in both directions at once.
    pub fn set_self_deaf(&mut self, now: Time, deaf: bool) {
        self.voice.self_deaf = deaf;
        self.on_timeout(now);
    }

    pub fn set_transmit_mode(&mut self, mode: TransmitMode) {
        self.voice.transmit_mode = mode;
    }

    /// Follows the push-to-talk key. Call it in every state, also while offline.
    pub fn set_push_to_talk(&mut self, down: bool) {
        self.key_down = down;
    }

    /// Goes to a channel, now or after the next connection.
    pub fn join_channel(&mut self, now: Time, channel: u32) {
        self.voice.channel = Some(channel);
        if matches!(self.phase, Phase::Online(_)) {
            self.connection.join_queued = Some(channel);
            self.on_timeout(now);
        }
    }

    /// Sends one Opus packet to the channel. `sequence` counts units of 10 ms and runs on through
    /// silence; `last` marks the end of an utterance.
    pub fn send_voice(
        &mut self,
        now: Time,
        sequence: u64,
        opus: &[u8],
        last: bool,
    ) -> Result<(), VoiceBlocked> {
        let result = self.try_send_voice(now, sequence, opus, last);
        match result {
            Ok(()) => self.connection.talking = !last,
            // The last packet may still follow.
            Err(VoiceBlocked::KeyUp) => {}
            Err(_) => self.connection.talking = false,
        }
        // The first voice after a silence makes a ping due.
        self.on_timeout(now);
        result
    }

    fn try_send_voice(
        &mut self,
        now: Time,
        sequence: u64,
        opus: &[u8],
        last: bool,
    ) -> Result<(), VoiceBlocked> {
        match self.voice_blocked() {
            None => {}
            Some(VoiceBlocked::KeyUp) if last && self.connection.talking => {}
            Some(blocked) => return Err(blocked),
        }
        if opus.is_empty() {
            return Err(VoiceBlocked::Invalid(PacketError::Truncated));
        }
        let packet = self
            .connection
            .format
            .encode(&Packet::Voice(Voice {
                speaker: None,
                target: TARGET_NORMAL,
                sequence,
                last,
                opus,
            }))
            .map_err(VoiceBlocked::Invalid)?;
        if packet.len() > MAX_UDP_PACKET - CRYPT_OVERHEAD {
            return Err(VoiceBlocked::Invalid(PacketError::TooLong));
        }
        if let Some(udp) = &mut self.connection.udp {
            udp.spoken(now);
        }
        match self.connection.route() {
            Route::Udp => self.send_packet(&packet, Route::Udp),
            Route::Tunnel => {
                let frame = tunnel_frame(&packet);
                self.outputs.push_back(Output::TunnelVoice(frame));
            }
        }
        Ok(())
    }

    /// Why voice cannot be sent at this moment, if so.
    pub fn voice_blocked(&self) -> Option<VoiceBlocked> {
        let (Phase::Online(_), Some(user)) = (self.phase, self.connection.own_user()) else {
            return Some(VoiceBlocked::Offline);
        };
        match self.connection.rejoin {
            Rejoin::Busy => return Some(VoiceBlocked::Rejoining),
            Rejoin::Failed => return Some(VoiceBlocked::NotInChannel),
            Rejoin::Done => {}
        }
        if self.voice.self_mute || self.voice.self_deaf {
            Some(VoiceBlocked::SelfMuted)
        } else if user.mute || user.deaf {
            Some(VoiceBlocked::ServerMuted)
        } else if user.suppress {
            Some(VoiceBlocked::Suppressed)
        } else if self.voice.transmit_mode == TransmitMode::PushToTalk && !self.key_down {
            Some(VoiceBlocked::KeyUp)
        } else {
            None
        }
    }

    /// Everything until now is counted, and after each message of the server too.
    pub fn changes(&mut self) -> Changes {
        self.count_changes();
        self.changes
    }

    fn count_changes(&mut self) {
        let voice = self.voice_blocked().is_none();
        let channel = self.own_session().and(self.connection.own_channel());
        let (before, place) = std::mem::replace(&mut self.counted, (voice, channel));
        let changes = &mut self.changes;
        changes.voice = changes.voice.wrapping_add(u32::from(voice != before));
        changes.channel = changes.channel.wrapping_add(u32::from(channel != place));
    }

    pub fn voice_settings(&self) -> VoiceSettings {
        self.voice
    }

    pub fn certificate(&self) -> Option<Fingerprint> {
        self.certificate
    }

    /// Our own session id while online.
    pub fn own_session(&self) -> Option<u32> {
        matches!(self.phase, Phase::Online(_)).then_some(self.connection.own_session)
    }

    /// Users by session id.
    pub fn users(&self) -> &BTreeMap<u32, User> {
        &self.connection.roster.users
    }

    /// Channels by id.
    pub fn channels(&self) -> &BTreeMap<u32, Channel> {
        &self.connection.roster.channels
    }

    /// Whether so much of what we send gets lost on the way to the server that [`copies`](crate::copies) help.
    /// Never while voice goes over TCP.
    pub fn needs_copies(&self, now: Time) -> bool {
        self.connection.copies.is_on(now)
    }

    pub fn statistics(&self) -> Statistics {
        let udp = self.connection.udp.as_ref();
        Statistics {
            route: self.connection.route(),
            received: udp.map(|udp| udp.crypt.stats()).unwrap_or_default(),
            received_by_server: self.connection.received_by_server,
            udp_round_trip: udp.and_then(|udp| udp.round_trip),
            tcp_round_trip: self.connection.round_trip,
            dropped: self.dropped,
        }
    }
}

/// Calls of the socket loop or simulator.
impl Session {
    /// The next thing to do. Call until it returns `None`.
    pub fn poll_output(&mut self) -> Option<Output> {
        self.outputs.pop_front()
    }

    /// When to call [`on_timeout`](Self::on_timeout), if nothing else happens before.
    pub fn next_timeout(&self) -> Option<Time> {
        let connection = &self.connection;
        match self.phase {
            Phase::Offline => None,
            Phase::Waiting(time) | Phase::Connecting(time) | Phase::LoggingIn(time) => Some(time),
            Phase::Online(_) => {
                let waits_for_limiter = self.unsent_silence().is_some()
                    || (connection.join_queued.is_some() && connection.join_sent.is_none());
                [
                    Some(connection.next_ping),
                    connection.udp.as_ref().map(UdpLink::next_ping),
                    self.udp_restore_at(),
                    connection.silence_sent.map(|(_, time)| time),
                    connection.join_sent.map(|(_, time)| time),
                    waits_for_limiter.then(|| connection.limiter.free_at()),
                    connection.texts.give_up_at(),
                    self.text_at(),
                ]
                .into_iter()
                .flatten()
                .min()
            }
        }
    }

    /// TLS is up, and this is the certificate of the server. Also call this if the certificate was
    /// already refused during the handshake.
    pub fn on_connected(&mut self, now: Time, presented: Fingerprint) {
        if !matches!(self.phase, Phase::Connecting(_)) {
            return;
        }
        match self.certificate {
            None => {
                self.certificate = Some(presented);
                self.event(Event::CertificatePinned(presented));
            }
            Some(expected) if expected != presented => {
                let reason = OfflineReason::CertificateChanged {
                    expected,
                    presented,
                };
                return self.close(now, reason);
            }
            Some(_) => {}
        }

        self.phase = Phase::LoggingIn(now + CONNECT_TIMEOUT);
        self.connection = Connection::new(now);
        // The server counts this message for its rate limit.
        self.connection.limiter.take(now);
        let version = Version {
            version_v1: Some(VERSION_1_5_OLD_STYLE),
            version_v2: Some(VERSION_1_5),
            release: Some(self.release.clone().into_bytes()),
            ..Default::default()
        };
        let Credentials {
            username,
            password,
            tokens,
        } = &self.credentials;
        let authenticate = Authenticate {
            username: Some(username.clone().into_bytes()),
            password: password.clone().map(String::into_bytes),
            tokens: tokens.iter().map(|t| t.clone().into_bytes()).collect(),
            opus: Some(true),
            ..Default::default()
        };
        self.send(version);
        self.send(authenticate);
        // The server shows us to the others when it has the login. The next message is the first that
        // can say we are muted, and it does not have to wait for an answer.
        let silence = self.wanted_silence();
        if silence.mute && self.connection.limiter.take(now) {
            self.connection.silence_sent = Some((silence, now + ANSWER_TIMEOUT));
            self.send(UserState {
                self_mute: Some(silence.mute),
                self_deaf: Some(silence.deaf),
                ..Default::default()
            });
        }
    }

    /// Connecting failed, or the connection broke. First pass on everything that was received: the
    /// last message may say that we were kicked.
    pub fn on_connection_lost(&mut self, now: Time) {
        if matches!(self.phase, Phase::Connecting(_)) || self.is_connected() {
            self.close(now, OfflineReason::ConnectionLost);
        }
    }

    /// Bytes from the TLS connection, split anywhere.
    pub fn on_tcp(&mut self, now: Time, bytes: &[u8]) {
        let mut input = bytes;
        while self.is_connected() {
            match self.connection.decoder.next(&mut input) {
                Ok(Some(Frame::Tunnel(packet))) => self.on_packet(now, &packet, Route::Tunnel),
                Ok(Some(Frame::OversizedTunnel)) => self.dropped.oversized += 1,
                Ok(Some(Frame::OversizedText)) => self.event(Event::TextMissed),
                Ok(Some(Frame::Control(message))) => {
                    self.on_message(now, message);
                    self.count_changes();
                }
                Ok(None) => break,
                Err(error) => self.close(now, OfflineReason::Protocol(error)),
            }
        }
        self.on_timeout(now);
    }

    /// A datagram from the address and port of the server. Others must not get here.
    pub fn on_udp(&mut self, now: Time, datagram: &[u8]) {
        if !matches!(self.phase, Phase::Online(_)) {
            return;
        }
        let Some(udp) = &mut self.connection.udp else {
            return;
        };
        if datagram.len() > MAX_UDP_PACKET {
            self.dropped.oversized += 1;
            return;
        }
        match udp.crypt.decrypt(datagram) {
            Ok(packet) => {
                udp.decrypted(now);
                self.on_packet(now, &packet, Route::Udp);
            }
            Err(_) => {
                self.dropped.undecryptable += 1;
                if udp.should_resync(now) {
                    self.send(CryptSetup::default());
                }
            }
        }
        self.on_timeout(now);
    }

    /// Does everything that is due at `now`. Calling it too early does no harm.
    pub fn on_timeout(&mut self, now: Time) {
        match self.phase {
            Phase::Waiting(time) if time <= now => self.start_attempt(now),
            Phase::Connecting(time) | Phase::LoggingIn(time) if time <= now => {
                self.close(now, OfflineReason::TimedOut);
            }
            Phase::Online(_) => self.on_timeout_online(now),
            _ => {}
        }
        self.tell_copies(now);
    }
}

impl Session {
    fn is_connected(&self) -> bool {
        matches!(self.phase, Phase::LoggingIn(_) | Phase::Online(_))
    }

    fn event(&mut self, event: Event) {
        self.outputs.push_back(Output::Event(event));
    }

    /// Whether copies help is not only up to an answer of the server, but also to how long ago that was.
    fn tell_copies(&mut self, now: Time) {
        let on = self.needs_copies(now);
        if std::mem::replace(&mut self.told_copies, on) != on {
            self.event(Event::Copies(CopyNews::Switched { at: now, on }));
        }
    }

    /// What the server counted until now says nothing about the network any more.
    fn count_copies_anew(&mut self, now: Time) {
        if !self.connection.copies.is_new() {
            self.connection.copies = CopySwitch::default();
            self.event(Event::Copies(CopyNews::Anew { at: now }));
            self.tell_copies(now);
        }
    }

    fn send(&mut self, message: impl Into<ControlMessage>) {
        let frame = message.into().to_frame();
        self.outputs.push_back(Output::Tcp(frame));
    }

    fn send_packet(&mut self, packet: &[u8], route: Route) {
        let (Some(udp), Route::Udp) = (&mut self.connection.udp, route) else {
            self.outputs.push_back(Output::Tcp(tunnel_frame(packet)));
            return;
        };
        // A 1.5 server looks for public pings before it decrypts, and those start with 1
        // (`UDPDecoder::decode`). The first byte of ours is the nonce, so that is one of 256 packets.
        // If the rest happens to be a valid ping as well, which is 1 of 13, the server stops there
        // and the packet is lost. A ping without meaning takes that place, one that is not valid from
        // outside.
        if udp.crypt.encrypt_nonce()[0] == 0 {
            let format = self.connection.format;
            let pings = (0..16).map(|n| ping_packet(format, u64::MAX - n));
            let is_noise =
                |datagram: &[u8]| <() as prost::Message>::decode(&datagram[1..]).is_err();
            let filler = udp.crypt.encrypt_one_of(pings, is_noise);
            self.outputs.push_back(Output::Udp(filler));
        }
        let datagram = udp.crypt.encrypt(packet);
        self.outputs.push_back(Output::Udp(datagram));
    }

    fn send_packet_ping(&mut self, now: Time, route: Route) {
        let ping = ping_packet(self.connection.format, timestamp(now));
        self.send_packet(&ping, route);
    }

    fn start_attempt(&mut self, now: Time) {
        if self.attempts.len() == MAX_ATTEMPTS {
            self.attempts.pop_front();
        }
        self.attempts.push_back(now);
        self.phase = Phase::Connecting(now + CONNECT_TIMEOUT);
        self.outputs.push_back(Output::Connect);
    }

    /// The earliest time for an attempt that the user did not ask for.
    fn next_automatic_attempt(&self) -> Time {
        match self.attempts.front() {
            Some(first) if self.attempts.len() == MAX_ATTEMPTS => *first + ATTEMPT_WINDOW,
            _ => Time::ZERO,
        }
    }

    /// Ends the connection and decides about the next one.
    fn close(&mut self, now: Time, reason: OfflineReason) {
        let online_since = match self.phase {
            Phase::Online(since) => Some(since),
            _ => None,
        };
        if online_since.is_some_and(|since| now >= since + STABLE_CONNECTION) {
            self.retries = 0;
            self.refusals = 0;
        }
        let retry_at = self
            .retry_pause(&reason, online_since.is_some())
            .map(|pause| (now + pause).max(self.next_automatic_attempt()));

        self.automatic = retry_at.is_some();
        self.phase = retry_at.map_or(Phase::Offline, Phase::Waiting);
        self.count_copies_anew(now);
        self.drop_texts();
        // Forgets the keys and everybody on the server.
        self.connection = Connection::new(now);
        self.outputs.push_back(Output::Close);
        self.event(Event::Offline { reason, retry_at });
    }

    /// The pause before the next automatic attempt, or `None` if there must not be one.
    fn retry_pause(&mut self, reason: &OfflineReason, was_online: bool) -> Option<Duration> {
        let retry = match reason {
            OfflineReason::RestoringUdp => return Some(Duration::ZERO),
            // Item 16. An attempt the user just made fails visibly instead.
            OfflineReason::ConnectionLost
            | OfflineReason::TimedOut
            | OfflineReason::Protocol(_)
            | OfflineReason::UnknownOwnSession => self.automatic || was_online,
            // Item 4: only these two pass by themselves.
            OfflineReason::Rejected {
                kind: RejectType::ServerFull | RejectType::AuthenticatorFail,
                ..
            } => {
                self.refusals += 1;
                self.automatic && self.refusals < MAX_REFUSALS
            }
            OfflineReason::Requested
            | OfflineReason::CertificateChanged { .. }
            | OfflineReason::Rejected { .. }
            | OfflineReason::Kicked { .. }
            | OfflineReason::LoggedInElsewhere
            | OfflineReason::OpusUnsupported => false,
        };
        if !retry {
            return None;
        }
        let index = (self.retries as usize).min(RETRY_PAUSES.len() - 1);
        self.retries = self.retries.saturating_add(1);
        Some(RETRY_PAUSES[index])
    }

    fn on_timeout_online(&mut self, now: Time) {
        if self.connection.next_ping <= now {
            let since = self.connection.unanswered_since;
            if since.is_some_and(|since| now >= since + TCP_DEAD_AFTER) {
                return self.close(now, OfflineReason::TimedOut);
            }
            self.send_ping(now);
        }
        if let Some(udp) = &mut self.connection.udp
            && udp.next_ping() <= now
        {
            let fallback = udp.ping_sent(now);
            self.send_packet_ping(now, Route::Udp);
            match fallback {
                Fallback::None => {}
                // Takes the place of the next one. TCP sends a lost packet again after a time that
                // doubles, so every ping more in a network that loses packets is one more chance
                // that it stands still for so long that the connection counts as dead.
                Fallback::AskTunnel => self.send_ping(now),
                Fallback::ToTunnel { was_stable } => {
                    self.udp_restore_used &= !was_stable;
                    self.send_packet_ping(now, Route::Tunnel);
                    self.event(Event::Route(Route::Tunnel));
                    // TCP loses nothing. What the server counts from now on are only pings.
                    self.count_copies_anew(now);
                }
            }
        }
        if self.udp_restore_at().is_some_and(|time| time <= now) {
            self.udp_restore_used = true;
            self.close(now, OfflineReason::RestoringUdp);
            return self.start_attempt(now);
        }
        if let Some((_, time)) = self.connection.silence_sent
            && time <= now
        {
            self.connection.silence_sent = None;
        }
        if let Some((channel, time)) = self.connection.join_sent
            && time <= now
        {
            self.connection.join_sent = None;
            self.join_failed(channel, JoinError::NoAnswer);
        }
        self.send_silence(now);
        self.send_join(now);
        self.send_waiting_text(now);
    }

    /// The ping over TCP keeps the session alive: the server closes it after 30 s without a control
    /// message, whatever arrives over UDP.
    fn send_ping(&mut self, now: Time) {
        let connection = &mut self.connection;
        connection.next_ping = now + PING_INTERVAL;
        connection.unanswered_since.get_or_insert(now);
        let mut received = CryptStats::default();
        if let Some(udp) = &mut connection.udp {
            udp.tunnel_asked(now);
            received = udp.crypt.stats();
        }
        self.send(Ping {
            timestamp: Some(timestamp(now)),
            good: Some(received.good),
            late: Some(received.late),
            lost: Some(received.lost),
            resync: Some(received.resync),
            ..Default::default()
        });
        // Item 6: the server sends our side of the conversation where our last voice came from, UDP
        // or tunnel. Any packet through the tunnel counts, so a ping does it for somebody silent.
        // It goes along every time, because a late datagram could have undone the last one.
        if self.connection.udp.is_some() && self.connection.route() == Route::Tunnel {
            self.send_packet_ping(now, Route::Tunnel);
        }
    }

    /// Makes the server send voice over UDP again. Only voice does that, not a ping, so this is a
    /// voice packet without sound for a target that does not exist.
    fn claim_udp(&mut self, now: Time) {
        let claims = |udp: &mut UdpLink| udp.should_claim(now);
        if !self.connection.udp.as_mut().is_some_and(claims) {
            return;
        }
        let silent = self.connection.format.encode(&Packet::Voice(Voice {
            speaker: None,
            target: TARGET_NOBODY,
            sequence: 0,
            last: true,
            // The protobuf format has no voice without data. This is an Opus packet with nothing in it.
            opus: &[0],
        }));
        if let Ok(packet) = silent {
            self.send_packet(&packet, Route::Udp);
        }
    }

    /// When to reconnect to get UDP back, if we still may.
    fn udp_restore_at(&self) -> Option<Time> {
        if self.udp_restore_used {
            return None;
        }
        let connection = &self.connection;
        let udp = connection.udp.as_ref()?;
        udp.restore_at(self.next_automatic_attempt())
    }

    fn on_packet(&mut self, now: Time, packet: &[u8], route: Route) {
        if !matches!(self.phase, Phase::Online(_)) {
            return;
        }
        let voice = match self.connection.format.decode(packet) {
            Ok(Packet::Voice(voice)) => voice,
            Ok(Packet::Ping { timestamp }) => {
                let udp = self.connection.udp.as_mut();
                if route == Route::Udp && udp.is_some_and(|udp| udp.answered(now, timestamp)) {
                    self.event(Event::Route(Route::Udp));
                    self.claim_udp(now);
                }
                return;
            }
            Err(_) => {
                self.dropped.malformed += 1;
                return;
            }
        };

        if let Some(udp) = &mut self.connection.udp {
            udp.heard(now, route, voice.last);
        }
        match route {
            // The server does not know yet that UDP works, or a late tunnel packet confused it.
            Route::Tunnel => self.claim_udp(now),
            Route::Udp => {
                let udp = self.connection.udp.as_mut();
                if udp.is_some_and(|udp| udp.voice_received(now)) {
                    self.event(Event::Route(Route::Udp));
                }
            }
        }
        let speaker = voice
            .speaker
            .filter(|speaker| self.connection.roster.users.contains_key(speaker));
        let Some(speaker) = speaker else {
            self.dropped.unknown_speaker += 1;
            return;
        };
        if self.voice.self_deaf {
            return;
        }
        self.event(Event::Voice(ReceivedVoice {
            speaker,
            target: voice.target,
            sequence: voice.sequence,
            last: voice.last,
            opus: voice.opus.to_vec(),
        }));
    }

    fn on_message(&mut self, now: Time, message: ControlMessage) {
        match message {
            ControlMessage::Version(version) => self.on_version(&version),
            ControlMessage::Reject(reject) => self.on_reject(now, &reject),
            ControlMessage::CryptSetup(setup) => self.on_crypt_setup(now, &setup),
            ControlMessage::CodecVersion(codec) if codec.opus != Some(true) => {
                self.close(now, OfflineReason::OpusUnsupported);
            }
            ControlMessage::ServerSync(sync) => self.on_server_sync(now, &sync),
            ControlMessage::ServerConfig(config) => {
                self.connection.texts.rules.update(&config);
                self.on_bandwidth_limit(config.max_bandwidth);
            }
            ControlMessage::TextMessage(message) => self.on_text(&message),
            ControlMessage::Ping(ping) => self.on_pong(now, &ping),
            ControlMessage::UserState(state) => self.on_user_state(&state),
            ControlMessage::UserRemove(remove) => self.on_user_remove(now, &remove),
            ControlMessage::ChannelState(state) => {
                if let Some(channel) = self.connection.roster.update_channel(&state) {
                    self.event(Event::Channel(channel));
                }
            }
            ControlMessage::ChannelRemove(remove) => {
                if self.connection.roster.remove_channel(remove.channel_id) {
                    self.drop_texts_for_channel(remove.channel_id);
                    self.event(Event::ChannelRemoved(remove.channel_id));
                }
            }
            ControlMessage::PermissionDenied(denied) => self.on_permission_denied(&denied),
            // Not needed for voice.
            _ => {}
        }
    }

    /// `MumbleProto::getVersion`: servers before 1.5 only have the old number, with a byte for each part.
    ///
    /// Only the first one of a connection counts. A server sends no other, and a change in the middle of a call would
    /// stop all voice.
    fn on_version(&mut self, version: &Version) {
        if std::mem::replace(&mut self.connection.format_is_known, true) {
            return;
        }
        let version = version.version_v2.unwrap_or_else(|| {
            let [_, major, minor, patch] = version.version_v1().to_be_bytes().map(u64::from);
            major << 48 | minor << 32 | patch << 16
        });
        self.connection.format = if version >= VERSION_1_5 {
            &Protobuf::Client
        } else {
            &Legacy::Client
        };
    }

    fn on_reject(&mut self, now: Time, reject: &Reject) {
        let reason = OfflineReason::Rejected {
            kind: reject.r#type(),
            reason: text(reject.reason()),
        };
        self.close(now, reason);
    }

    fn on_crypt_setup(&mut self, now: Time, setup: &CryptSetup) {
        fn block(bytes: &[u8]) -> Option<[u8; 16]> {
            bytes.try_into().ok()
        }
        // One of both sides did not understand the other, so the numbers say nothing about the network.
        self.count_copies_anew(now);
        let connection = &mut self.connection;
        match setup {
            CryptSetup {
                key: Some(key),
                client_nonce: Some(ours),
                server_nonce: Some(theirs),
            } => {
                if let (Some(key), Some(ours), Some(theirs)) =
                    (block(key), block(ours), block(theirs))
                {
                    let crypt = CryptState::new(&key, ours, theirs);
                    match &mut connection.udp {
                        Some(udp) => udp.crypt = crypt,
                        None => connection.udp = Some(UdpLink::new(crypt, now)),
                    }
                }
            }
            CryptSetup {
                server_nonce: Some(theirs),
                ..
            } => {
                if let (Some(udp), Some(theirs)) = (&mut connection.udp, block(theirs)) {
                    udp.crypt.resync(theirs);
                }
            }
            _ => {
                if let Some(udp) = &connection.udp {
                    let nonce = udp.crypt.encrypt_nonce().to_vec();
                    self.send(CryptSetup {
                        client_nonce: Some(nonce),
                        ..Default::default()
                    });
                }
            }
        }
    }

    fn on_server_sync(&mut self, now: Time, sync: &ServerSync) {
        if matches!(self.phase, Phase::Online(_)) {
            return;
        }
        self.connection.own_session = sync.session();
        let Some(channel) = self.connection.own_channel() else {
            return self.close(now, OfflineReason::UnknownOwnSession);
        };
        self.phase = Phase::Online(now);
        self.event(Event::Online {
            session: sync.session(),
        });
        if let Some(welcome) = &sync.welcome_text
            && !welcome.is_empty()
        {
            let welcome = &welcome[..welcome.len().min(MAX_WELCOME)];
            self.event(Event::Welcome(
                String::from_utf8_lossy(welcome).into_owned(),
            ));
        }
        self.on_bandwidth_limit(sync.max_bandwidth);
        // Pings start now, and voice waits until we are back in our channel. `on_tcp` ends by doing
        // what is due.
        self.connection.next_ping = now;
        if let Some((_, time)) = &mut self.connection.silence_sent {
            *time = now + ANSWER_TIMEOUT;
        }
        self.connection.join_queued = Some(*self.voice.channel.get_or_insert(channel));
    }

    fn on_bandwidth_limit(&mut self, limit: Option<u32>) {
        if let Some(limit) = limit
            && self.connection.bandwidth_limit != Some(limit)
        {
            self.connection.bandwidth_limit = Some(limit);
            self.event(Event::BandwidthLimit(limit));
        }
    }

    fn on_pong(&mut self, now: Time, ping: &Ping) {
        let connection = &mut self.connection;
        connection.unanswered_since = None;
        let sent = Duration::from_micros(ping.timestamp());
        connection.round_trip = now.checked_sub(sent);
        let counted = CryptStats {
            good: ping.good(),
            late: ping.late(),
            lost: ping.lost(),
            resync: ping.resync(),
        };
        connection.received_by_server = counted;
        // A number that is left out would count as 0, and the next one as a jump.
        let numbers = [ping.good, ping.late, ping.lost, ping.resync];
        let is_whole = ping.timestamp.is_some() && numbers.iter().all(Option::is_some);
        let counts = is_whole && connection.route() == Route::Udp;
        let reported = counts.then_some(Reported {
            asked: sent,
            answered: now,
            counted,
        });
        if let Some(reported) = reported {
            connection.copies.reported(reported);
        }
        if let Some(udp) = &mut connection.udp {
            udp.tunnel_answered(now, ping.timestamp());
        }
        if let Some(reported) = reported {
            self.event(Event::Copies(CopyNews::Reported(reported)));
            self.tell_copies(now);
        }
    }

    fn on_user_state(&mut self, state: &UserState) {
        let Some(session) = self.connection.roster.update_user(state) else {
            return;
        };
        if self.own_session() == Some(session) {
            if let Some((sent, _)) = self.connection.silence_sent
                && self.announced_silence() == Some(sent)
            {
                self.connection.silence_sent = None;
            }
            if state.channel_id.is_some() {
                self.on_own_channel();
            }
        }
        self.event(Event::User(session));
    }

    fn on_user_remove(&mut self, now: Time, remove: &UserRemove) {
        if self.own_session() != Some(remove.session) {
            if self
                .connection
                .roster
                .users
                .remove(&remove.session)
                .is_some()
            {
                self.drop_texts_for_user(remove.session);
                self.event(Event::UserLeft(remove.session));
            }
            return;
        }
        // Items 14 and 15.
        let reason = if remove.reason() == LOGGED_IN_ELSEWHERE {
            OfflineReason::LoggedInElsewhere
        } else {
            let by = remove
                .actor
                .and_then(|actor| self.connection.roster.users.get(&actor));
            OfflineReason::Kicked {
                by: by.map(|user| user.name.clone()),
                reason: text(remove.reason()),
                banned: remove.ban(),
            }
        };
        self.close(now, reason);
    }

    fn on_permission_denied(&mut self, denied: &PermissionDenied) {
        self.event(Event::PermissionDenied {
            kind: denied.r#type(),
            permission: denied.permission,
            channel: denied.channel_id,
            reason: denied.reason.as_deref().map(text),
        });
        // "Channel is full" does not say which channel.
        if let Some((channel, _)) = self.connection.join_sent
            && denied.channel_id.is_none_or(|denied| denied == channel)
        {
            self.connection.join_sent = None;
            self.join_failed(channel, JoinError::Denied);
        }
    }

    /// The server put us in a channel: because we asked, or because somebody moved us.
    fn on_own_channel(&mut self) {
        let connection = &mut self.connection;
        let Some(channel) = connection.own_channel() else {
            return;
        };
        connection
            .join_sent
            .take_if(|(wanted, _)| *wanted == channel);
        if connection.join_sent.is_some() || connection.join_queued.is_some() {
            return;
        }
        if self.voice.channel == Some(channel) {
            connection.rejoin = Rejoin::Done;
        } else if connection.rejoin == Rejoin::Done {
            self.voice.channel = Some(channel);
        }
    }

    fn join_failed(&mut self, channel: u32, error: JoinError) {
        self.event(Event::JoinFailed { channel, error });
        if self.connection.join_queued.is_some() {
            return; // The user already chose another one.
        }
        match self.connection.rejoin {
            Rejoin::Done => self.voice.channel = self.connection.own_channel(),
            Rejoin::Busy | Rejoin::Failed => self.connection.rejoin = Rejoin::Failed,
        }
    }

    /// Mute state that the user wants.
    fn wanted_silence(&self) -> Silence {
        Silence {
            mute: self.voice.self_mute || self.voice.self_deaf,
            deaf: self.voice.self_deaf,
        }
    }

    /// Mute state that the server confirmed.
    fn announced_silence(&self) -> Option<Silence> {
        self.connection.own_user().map(|user| Silence {
            mute: user.self_mute,
            deaf: user.self_deaf,
        })
    }

    /// Mute state that the server still has to hear about. Changes that cancel out need no message.
    fn unsent_silence(&self) -> Option<Silence> {
        let wanted = self.wanted_silence();
        let told = match self.connection.silence_sent {
            Some((sent, _)) => sent,
            None => self.announced_silence()?,
        };
        (wanted != told).then_some(wanted)
    }

    fn send_silence(&mut self, now: Time) {
        let Some(silence) = self.unsent_silence() else {
            return;
        };
        if self.connection.limiter.take(now) {
            self.connection.silence_sent = Some((silence, now + ANSWER_TIMEOUT));
            self.send(UserState {
                session: Some(self.connection.own_session),
                self_mute: Some(silence.mute),
                self_deaf: Some(silence.deaf),
                ..Default::default()
            });
        }
    }

    /// Joins the queued channel, one at a time. This is never combined with the mute state: the
    /// server drops the whole message if we are in the channel already or may not enter it.
    fn send_join(&mut self, now: Time) {
        let connection = &mut self.connection;
        let Some(channel) = connection.join_queued else {
            return;
        };
        if connection.join_sent.is_some() {
            return;
        }
        if connection.own_channel() == Some(channel) {
            connection.join_queued = None;
            connection.rejoin = Rejoin::Done;
        } else if !connection.roster.channels.contains_key(&channel) {
            connection.join_queued = None;
            self.join_failed(channel, JoinError::UnknownChannel);
        } else if connection.limiter.take(now) {
            connection.join_queued = None;
            connection.join_sent = Some((channel, now + ANSWER_TIMEOUT));
            self.send(UserState {
                session: Some(self.connection.own_session),
                channel_id: Some(channel),
                ..Default::default()
            });
        }
    }
}

/// Our timestamps are microseconds, like Mumble's. The server returns them unread.
fn timestamp(now: Time) -> u64 {
    now.as_micros() as u64
}

fn ping_packet(format: &dyn PacketFormat, timestamp: u64) -> Vec<u8> {
    format
        .encode(&Packet::Ping { timestamp })
        .expect("a ping always fits")
}
