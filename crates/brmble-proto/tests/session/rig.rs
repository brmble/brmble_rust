//! A session, a virtual clock and a model of the Mumble server.
//!
//! The model does what matters here in the way of the server's source (v1.5.939, `src/murmur`): how
//! it links UDP addresses, when it uses the tunnel, which changes it drops and how it limits rates.

use std::time::Duration;

use brmble_proto::control::messages::{self, reject::RejectType};
use brmble_proto::control::{ControlMessage, tunnel_frame};
use brmble_proto::copies::CopyNews;
use brmble_proto::crypt::CryptState;
use brmble_proto::packet::{Legacy, Packet, PacketFormat, Protobuf, Voice};
use brmble_proto::*;
use prost::Message;

pub const US: u32 = 5;
pub const BOB: u32 = 9;
pub const ROOT: u32 = 0;
pub const LOBBY: u32 = 1;
pub const TEAM: u32 = 2;
pub const CERTIFICATE: Fingerprint = Fingerprint([1; 32]);

pub fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

pub fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

/// What left the client, as the network and the server see it.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // only a few exist, in tests
pub enum Sent {
    Connect,
    Close,
    Message(ControlMessage),
    Voice {
        route: Route,
        sequence: u64,
        last: bool,
    },
    Ping(Route),
    /// A voice packet without sound for nobody, which makes the server use UDP.
    Claim,
}

pub struct Server {
    // The network.
    pub reachable: bool,
    pub answers_tcp: bool,
    pub uplink: bool,
    pub downlink: bool,
    pub drops_ping_echoes: bool,
    /// Our address as the server sees it. A router may change it.
    pub client_port: u32,

    // Configuration.
    pub certificate: Fingerprint,
    /// Version, in the notation of before 1.5: a byte for each part.
    pub version: u32,
    pub reject: Option<RejectType>,
    /// Never answers `Authenticate`.
    pub ignores_login: bool,
    pub max_bandwidth: u32,
    pub channels: Vec<u32>,
    pub forbidden: Vec<u32>,
    /// Loses every `UserState` without an answer, like a server that limits our rate.
    pub ignores_changes: bool,
    /// HTML for everybody who logs in.
    pub welcome: String,
    /// Channel for somebody who logs in.
    pub entrance: u32,

    // The connection.
    pub crypt: CryptState,
    /// Sees all datagrams that we send, also those that never arrive.
    wiretap: CryptState,
    last_good: Time,
    last_resync: Time,
    /// How often it asked for our nonce.
    resyncs: u32,
    /// `qhHostUsers` still holds us, so an unknown address may be linked to us.
    linkable: bool,
    linked_port: Option<u32>,
    /// `aiUdpFlag`
    pub use_udp: bool,
    pub channel: u32,
    pub self_mute: bool,
    pub self_deaf: bool,
    tokens: u128,
    bucket_since: Time,

    // Observations.
    pub logins: u32,
    pub rate_limited: u32,
    /// Texts of ours that it did not drop.
    pub texts: Vec<(Time, messages::TextMessage)>,
    /// Voice of ours that the server understood over UDP.
    pub understood: usize,
    /// Datagrams of ours that it decrypted, but not in the format that it expected.
    pub not_understood: usize,
}

impl Server {
    fn new() -> Self {
        Self {
            reachable: true,
            answers_tcp: true,
            uplink: true,
            downlink: true,
            drops_ping_echoes: false,
            client_port: 0,
            certificate: CERTIFICATE,
            version: 0x01_05_ff,
            reject: None,
            ignores_login: false,
            max_bandwidth: 558_000,
            channels: vec![ROOT, LOBBY, TEAM],
            forbidden: vec![],
            ignores_changes: false,
            welcome: String::new(),
            entrance: ROOT,
            crypt: CryptState::new(&[0; 16], [0; 16], [0; 16]),
            wiretap: CryptState::new(&[0; 16], [0; 16], [0; 16]),
            last_good: Time::ZERO,
            last_resync: Time::ZERO,
            resyncs: 0,
            linkable: false,
            linked_port: None,
            use_udp: true,
            channel: ROOT,
            self_mute: false,
            self_deaf: false,
            tokens: 0,
            bucket_since: Time::ZERO,
            logins: 0,
            rate_limited: 0,
            texts: vec![],
            understood: 0,
            not_understood: 0,
        }
    }

    fn accept(&mut self, now: Time) {
        self.client_port += 1;
        self.linkable = false;
        self.linked_port = None;
        self.use_udp = true;
        self.channel = self.entrance;
        self.self_mute = false;
        self.self_deaf = false;
        self.tokens = 0;
        self.bucket_since = now;
        self.last_good = now;
        self.last_resync = now;
    }

    /// `LeakyBucket::ratelimit`
    fn rate_limit(&mut self, now: Time) -> bool {
        let drained = (now - self.bucket_since).as_millis() / 1000;
        if drained > 0 {
            self.bucket_since = now;
        }
        self.tokens = self.tokens.saturating_sub(drained);
        if self.tokens > 4 {
            self.rate_limited += 1;
            return true;
        }
        self.tokens += 1;
        false
    }

    /// The messages of a login, in the order of the server.
    /// `MumbleProto::setVersion`
    fn announced_version(&self) -> messages::Version {
        let [_, major, minor, patch] = self.version.to_be_bytes().map(u64::from);
        messages::Version {
            version_v1: Some(self.version),
            version_v2: (self.version >= 0x01_05_00)
                .then_some(major << 48 | minor << 32 | patch << 16),
            ..Default::default()
        }
    }

    /// We announce 1.5, so this depends on the server only.
    pub fn format(&self) -> &'static dyn PacketFormat {
        if self.version >= 0x01_05_00 {
            &Protobuf::Server
        } else {
            &Legacy::Server
        }
    }

    /// A voice packet from Bob, as the server sends it to us.
    pub fn bob_voice(&self, sequence: u64) -> Vec<u8> {
        let voice = Voice {
            speaker: Some(BOB),
            target: 0,
            sequence,
            last: false,
            opus: b"opus",
        };
        self.format().encode(&Packet::Voice(voice)).unwrap()
    }

    pub fn login_messages(&mut self) -> Vec<ControlMessage> {
        self.logins += 1;
        self.linkable = true;
        let [key, theirs, ours] = [1u8, 2, 3].map(|n| [n.wrapping_add(self.logins as u8); 16]);
        self.crypt = CryptState::new(&key, ours, theirs);
        self.wiretap = CryptState::new(&key, ours, theirs);

        let mut messages: Vec<ControlMessage> = vec![
            self.announced_version().into(),
            messages::CryptSetup {
                key: Some(key.into()),
                client_nonce: Some(theirs.into()),
                server_nonce: Some(ours.into()),
            }
            .into(),
            messages::CodecVersion {
                opus: Some(true),
                ..Default::default()
            }
            .into(),
        ];
        messages.extend(self.channels.iter().map(|id| channel(*id)));
        messages.push(user(US, "us", self.channel));
        messages.push(user(BOB, "bob", ROOT));
        messages.push(
            messages::ServerSync {
                session: Some(US),
                max_bandwidth: Some(self.max_bandwidth),
                welcome_text: Some(self.welcome.clone().into()),
                ..Default::default()
            }
            .into(),
        );
        messages.push(messages::ServerConfig::default().into());
        messages
    }

    /// `msgUserState`, for a change to ourselves.
    fn change_state(
        &mut self,
        now: Time,
        mut state: messages::UserState,
    ) -> Option<ControlMessage> {
        if self.ignores_changes || self.rate_limit(now) {
            return None;
        }
        if let Some(id) = state.channel_id {
            if !self.channels.contains(&id) || id == self.channel {
                return None;
            }
            if self.forbidden.contains(&id) {
                return Some(
                    messages::PermissionDenied {
                        permission: Some(4),
                        channel_id: Some(id),
                        session: Some(US),
                        r#type: Some(messages::permission_denied::DenyType::Permission as i32),
                        ..Default::default()
                    }
                    .into(),
                );
            }
            self.channel = id;
        }
        if let Some(deaf) = state.self_deaf {
            self.self_deaf = deaf;
            if deaf {
                state.self_mute = Some(true);
            }
        }
        if let Some(mute) = state.self_mute {
            self.self_mute = mute;
            if !mute {
                state.self_deaf = Some(false);
                self.self_deaf = false;
            }
        }
        state.actor = Some(US);
        Some(state.into())
    }
}

pub fn channel(id: u32) -> ControlMessage {
    messages::ChannelState {
        channel_id: Some(id),
        parent: (id != ROOT).then_some(ROOT),
        name: Some(format!("channel {id}").into()),
        ..Default::default()
    }
    .into()
}

pub fn user(session: u32, name: &str, channel: u32) -> ControlMessage {
    messages::UserState {
        session: Some(session),
        name: Some(name.into()),
        channel_id: Some(channel),
        ..Default::default()
    }
    .into()
}

pub struct Rig {
    pub now: Time,
    pub session: Session,
    pub server: Server,
    pub sent: Vec<(Time, Sent)>,
    pub events: Vec<Event>,
    /// Those events are here and not with the others, because they come with every answer to a ping.
    pub copies: Vec<CopyNews>,
    sequence: u64,
    bob_sequence: u64,
}

pub fn config() -> Config {
    Config {
        credentials: Credentials {
            username: "us".into(),
            password: Some("hunter2".into()),
            tokens: vec!["token".into()],
        },
        certificate: Some(CERTIFICATE),
        release: "Brmble test".into(),
        voice: VoiceSettings {
            self_mute: false,
            self_deaf: false,
            transmit_mode: TransmitMode::Continuous,
            channel: None,
        },
    }
}

impl Rig {
    pub fn new(config: Config) -> Self {
        Self {
            // Not a whole microsecond, like every real clock. Our timestamps are rounded to that.
            now: secs(100) + Duration::from_nanos(700),
            session: Session::new(config),
            server: Server::new(),
            sent: vec![],
            events: vec![],
            copies: vec![],
            sequence: 0,
            bob_sequence: 0,
        }
    }

    /// Connected, with UDP working and nothing left to do.
    pub fn online() -> Self {
        let mut rig = Self::new(config());
        rig.connect();
        assert_eq!(rig.session.voice_blocked(), None);
        assert_eq!(rig.route(), Route::Udp);
        rig.forget();
        rig
    }

    pub fn connect(&mut self) {
        self.session.connect(self.now);
        self.settle();
    }

    /// Clears what was recorded.
    pub fn forget(&mut self) {
        self.sent.clear();
        self.events.clear();
    }

    pub fn route(&self) -> Route {
        self.session.statistics().route
    }

    /// Lets time pass, with everything that happens in between.
    pub fn run(&mut self, duration: Duration) {
        let end = self.now + duration;
        self.settle();
        while let Some(time) = self.session.next_timeout().filter(|time| *time <= end) {
            assert!(time > self.now, "the session asks to be called in a loop");
            self.now = time;
            self.session.on_timeout(self.now);
            self.settle();
        }
        self.now = end;
        self.session.on_timeout(self.now);
        self.settle();
    }

    /// Delivers a message from the server.
    pub fn receive(&mut self, message: impl Into<ControlMessage>) {
        self.session.on_tcp(self.now, &message.into().to_frame());
        self.settle();
    }

    /// One packet of 20 ms from our microphone.
    pub fn speak(&mut self) -> Result<(), VoiceBlocked> {
        self.speak_packet(false)
    }

    pub fn speak_packet(&mut self, last: bool) -> Result<(), VoiceBlocked> {
        self.sequence += 2;
        let result = self
            .session
            .send_voice(self.now, self.sequence, b"opus", last);
        self.settle();
        result
    }

    /// Bob says something. The server picks the way, and the network may lose it. Returns whether
    /// we heard it.
    pub fn bob_speaks(&mut self) -> bool {
        self.bob_sequence += 2;
        let packet = self.server.bob_voice(self.bob_sequence);
        let heard = self.voice_events();
        if self.server.self_deaf {
            return false;
        }
        if self.server.use_udp && self.server.linked_port.is_some() {
            self.server_datagram(&packet);
        } else {
            self.session.on_tcp(self.now, &tunnel_frame(&packet));
        }
        self.settle();
        self.voice_events() > heard
    }

    /// Encrypts and sends a datagram to the address the server knows, if it still leads to us.
    pub fn server_datagram(&mut self, packet: &[u8]) {
        let datagram = self.server.crypt.encrypt(packet);
        if self.server.downlink && self.server.linked_port == Some(self.server.client_port) {
            self.session.on_udp(self.now, &datagram);
        }
    }

    pub fn voice_events(&self) -> usize {
        let voice = |event: &&Event| matches!(event, Event::Voice(_));
        self.events.iter().filter(voice).count()
    }

    pub fn voice_sent(&self) -> usize {
        let voice = |sent: &&(Time, Sent)| matches!(sent.1, Sent::Voice { .. });
        self.sent.iter().filter(voice).count()
    }

    pub fn times(&self, wanted: &Sent) -> Vec<Time> {
        let matching = self.sent.iter().filter(|(_, sent)| sent == wanted);
        matching.map(|(time, _)| *time).collect()
    }

    pub fn offline_reason(&self) -> Option<(&OfflineReason, Option<Time>)> {
        self.events.iter().rev().find_map(|event| match event {
            Event::Offline { reason, retry_at } => Some((reason, *retry_at)),
            _ => None,
        })
    }

    /// Plays network and server until nobody has anything to say.
    pub fn settle(&mut self) {
        while let Some(output) = self.session.poll_output() {
            match output {
                Output::Event(Event::Copies(news)) => self.copies.push(news),
                Output::Event(event) => self.events.push(event),
                Output::Connect => {
                    self.record(Sent::Connect);
                    if self.server.reachable {
                        self.server.accept(self.now);
                        let certificate = self.server.certificate;
                        self.session.on_connected(self.now, certificate);
                    } else {
                        self.session.on_connection_lost(self.now);
                    }
                }
                Output::Close => {
                    self.record(Sent::Close);
                    self.server.linkable = false;
                    self.server.linked_port = None;
                }
                Output::Udp(datagram) => self.server_receives_datagram(&datagram),
                Output::TunnelVoice(frame) => {
                    assert_eq!(frame[..2], [0, 1], "the type of the tunnel");
                    self.server.use_udp = false;
                    self.record_packet(&frame[6..], Route::Tunnel);
                    let last = &self.sent.last().unwrap().1;
                    assert!(matches!(last, Sent::Voice { .. }), "{last:?}");
                }
                Output::Tcp(bytes) => {
                    let ([0, kind, length @ ..], content) = bytes.split_first_chunk::<6>().unwrap()
                    else {
                        panic!("unknown type");
                    };
                    let length = u32::from_be_bytes(*length) as usize;
                    assert_eq!(length, content.len(), "one frame at a time");
                    if *kind == 1 {
                        assert!((2..=MAX_UDP_PACKET).contains(&length));
                        self.server.use_udp = false;
                        self.record_packet(content, Route::Tunnel);
                        let last = &self.sent.last().unwrap().1;
                        assert_eq!(*last, Sent::Ping(Route::Tunnel), "voice is marked");
                        continue;
                    }
                    let message = match kind {
                        0 => messages::Version::decode(content).unwrap().into(),
                        2 => messages::Authenticate::decode(content).unwrap().into(),
                        _ => ControlMessage::decode((*kind).into(), content)
                            .unwrap()
                            .unwrap(),
                    };
                    self.record(Sent::Message(message.clone()));
                    self.server_receives(message);
                }
            }
        }
    }

    fn record(&mut self, sent: Sent) {
        self.sent.push((self.now, sent));
    }

    fn record_packet(&mut self, packet: &[u8], route: Route) {
        let sent = match self.server.format().decode(packet).unwrap() {
            Packet::Ping { .. } => Sent::Ping(route),
            Packet::Voice(voice) if voice.target == 30 => {
                assert_eq!((voice.opus, route), (&[0][..], Route::Udp));
                Sent::Claim
            }
            Packet::Voice(voice) => {
                assert_eq!(voice.target, 0);
                Sent::Voice {
                    route,
                    sequence: voice.sequence,
                    last: voice.last,
                }
            }
        };
        self.record(sent);
    }

    /// `Server::run`
    fn server_receives_datagram(&mut self, datagram: &[u8]) {
        let packet = self.server.wiretap.decrypt(datagram).unwrap();
        self.record_packet(&packet, Route::Udp);
        let server = &mut self.server;
        let known = server.linked_port == Some(server.client_port);
        if !server.uplink || !(known || server.linkable) {
            return;
        }
        // `Server::run` looks for public pings before it decrypts, and `UDPDecoder::decode` takes a
        // first byte of 1 for a ping in the format of 1.5. If the rest happens to be valid protobuf,
        // the datagram ends here.
        let new = server.version >= 0x01_05_00;
        let misread = new && datagram[0] == 1;
        if misread && <()>::decode(&datagram[1..]).is_ok() {
            return;
        }
        let Ok(packet) = server.crypt.decrypt(datagram) else {
            // `Server::checkDecrypt`, only for an address it knows
            if known && self.now > server.last_good.max(server.last_resync) + secs(5) {
                server.last_resync = self.now;
                server.resyncs += 1;
                let request = ControlMessage::from(messages::CryptSetup::default());
                self.session.on_tcp(self.now, &request.to_frame());
            }
            return;
        };
        server.last_good = self.now;
        if !known {
            server.linkable = false;
            server.linked_port = Some(server.client_port);
        }
        // `Server::run` sets the format for an address it knows. For another one it starts with the old format, and a
        // first byte of 1 changes that: outside, as above, or of a ping inside.
        let format = if new && (known || misread || packet[0] == 1) {
            &Protobuf::Server as &dyn PacketFormat
        } else {
            &Legacy::Server
        };
        match format.decode(&packet) {
            Ok(Packet::Voice(_)) => {
                server.use_udp = true;
                server.understood += 1;
            }
            Ok(Packet::Ping { .. }) if server.drops_ping_echoes => {}
            Ok(Packet::Ping { .. }) => self.server_datagram(&packet),
            Err(_) => server.not_understood += 1,
        }
    }

    fn server_receives(&mut self, message: ControlMessage) {
        let now = self.now;
        let answers: Vec<ControlMessage> = match message {
            ControlMessage::Version(_) => {
                self.server.rate_limit(now);
                vec![]
            }
            ControlMessage::Authenticate(_) if self.server.ignores_login => vec![],
            ControlMessage::Authenticate(_) => match self.server.reject {
                Some(kind) => {
                    let reject = messages::Reject {
                        r#type: Some(kind as i32),
                        reason: Some("no".into()),
                    };
                    vec![reject.into()]
                }
                None => self.server.login_messages(),
            },
            ControlMessage::Ping(ping) if self.server.answers_tcp => {
                let stats = self.server.crypt.stats();
                let pong = messages::Ping {
                    timestamp: ping.timestamp,
                    good: Some(stats.good),
                    late: Some(stats.late),
                    lost: Some(stats.lost),
                    resync: Some(self.server.resyncs),
                    ..Default::default()
                };
                vec![pong.into()]
            }
            ControlMessage::UserState(mut state) => {
                // Without a session it is about the sender.
                assert_eq!(*state.session.get_or_insert(US), US);
                self.server.change_state(now, state).into_iter().collect()
            }
            ControlMessage::TextMessage(text) => {
                if !self.server.rate_limit(now) {
                    self.server.texts.push((now, text));
                }
                vec![]
            }
            ControlMessage::CryptSetup(setup) => match setup.client_nonce {
                Some(nonce) => {
                    self.server.crypt.resync(nonce.try_into().unwrap());
                    vec![]
                }
                None => {
                    let nonce = self.server.crypt.encrypt_nonce().to_vec();
                    let answer = messages::CryptSetup {
                        server_nonce: Some(nonce),
                        ..Default::default()
                    };
                    vec![answer.into()]
                }
            },
            _ => vec![],
        };
        for answer in answers {
            self.session.on_tcp(now, &answer.to_frame());
        }
    }
}
