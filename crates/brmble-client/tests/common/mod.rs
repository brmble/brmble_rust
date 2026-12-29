//! Users for tests, and what must work with the fake server and the real one alike.

// Every test file uses another part of this.
#![allow(dead_code)]

pub mod call;
#[path = "../../../brmble-engine/tests/common/mod.rs"]
pub mod sound;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use brmble_client::call::{CallConfig, Format, SendCopies, Transmit};
use brmble_client::storage::{Protector, Zeroizing};
use brmble_client::*;
use brmble_device::fake::Spec;
use brmble_testkit::network::Network;
use brmble_testkit::path::{Person, Stage, compare, line_up};
use brmble_testkit::proxy::{Config as ProxyConfig, Proxy};
use brmble_testkit::relay::{Passed, Relay};
use brmble_testkit::sim::Replay;
use brmble_testkit::trace::{FORMAT, Period, Trace, VERSION};
use ring::digest;

/// Time between two packets of our speakers.
pub const PACKET: Duration = Duration::from_millis(20);
/// Our speech is this long, so that a datagram with speech differs in size from a ping.
const SPEECH: usize = 80;
const LONGEST_PING: usize = 20;
/// Enough for everything that happens at once, also on a busy machine.
pub const SOON: Duration = Duration::from_secs(20);

pub fn secs(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

#[derive(Clone)]
pub struct Server {
    pub address: SocketAddr,
    pub password: String,
}

impl Server {
    /// The same server behind a relay.
    fn behind(&self, relay: &Relay) -> Self {
        Self {
            address: relay.address(),
            password: self.password.clone(),
        }
    }
}

pub fn config(server: &Server, name: &str) -> ClientConfig {
    ClientConfig {
        server: ServerAddress {
            host: server.address.ip().to_string(),
            port: server.address.port(),
        },
        identity: Identity::create().unwrap(),
        credentials: Credentials {
            username: name.into(),
            password: Some(server.password.clone()),
            tokens: vec![],
        },
        certificate: None,
        release: "Brmble test".into(),
        voice: VoiceSettings {
            self_mute: false,
            self_deaf: false,
            transmit_mode: TransmitMode::Continuous,
            channel: None,
        },
    }
}

/// A client with everything it reported.
pub struct TestUser {
    pub name: String,
    pub hash: UserHash,
    pub client: Client,
    pub events: Events,
    pub texts: Texts,
    pub receiver: VoiceReceiver,
    /// `None` while a [`Talker`] has it.
    sender: Option<VoiceSender>,
    pub seen: Vec<Event>,
    /// Users by session, from the events.
    pub users: BTreeMap<u32, User>,
}

impl TestUser {
    pub fn start(config: ClientConfig) -> Self {
        let name = config.credentials.username.clone();
        let hash = UserHash(config.identity.hash());
        let started = Client::start(config).unwrap();
        started.client.connect();
        Self {
            name,
            hash,
            client: started.client,
            events: started.events,
            texts: started.texts,
            receiver: started.voice_receiver,
            sender: Some(started.voice_sender),
            seen: vec![],
            users: BTreeMap::new(),
        }
    }

    /// Logged in, with UDP working and voice possible.
    pub fn online(server: &Server, name: &str) -> Self {
        let mut user = Self::start(config(server, name));
        user.wait_for_voice(Route::Udp);
        user
    }

    /// Waits for an event, counting from the last one that was waited for.
    pub fn wait(&mut self, what: &str, time: Duration, wanted: impl Fn(&Event) -> bool) -> Event {
        let deadline = Instant::now() + time;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Some(event) = self.events.recv_timeout(left) else {
                panic!("{}: no {what}. Before: {:?}", self.name, self.seen);
            };
            self.remember(&event);
            if wanted(&event) {
                return event;
            }
        }
    }

    fn remember(&mut self, event: &Event) {
        match event {
            Event::User { session, user } => {
                self.users.insert(*session, user.clone());
            }
            Event::UserLeft(session) => {
                self.users.remove(session);
            }
            Event::Offline { .. } => self.users.clear(),
            _ => {}
        }
        self.seen.push(event.clone());
    }

    /// Reads what is there, without waiting.
    pub fn catch_up(&mut self) {
        while let Some(event) = self.events.try_recv() {
            self.remember(&event);
        }
    }

    /// Waits until our own voice takes this route. The other direction can take longer, see
    /// [`warm_up`].
    pub fn wait_for_voice(&mut self, route: Route) {
        let deadline = Instant::now() + SOON;
        loop {
            self.catch_up();
            let now = self.client.snapshot();
            if now.voice_blocked.is_none() && now.statistics.route == route {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{}: {:?} {:?}, events {:?}",
                self.name,
                now.voice_blocked,
                now.statistics,
                self.seen
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn offline(&mut self, time: Duration) -> (OfflineReason, Option<ConnectionError>, bool) {
        let event = self.wait("end of the connection", time, |event| {
            matches!(event, Event::Offline { .. })
        });
        let Event::Offline {
            reason,
            error,
            retry_at,
        } = event
        else {
            unreachable!()
        };
        (reason, error, retry_at.is_some())
    }

    /// Waits until this user knows somebody of that name for whom `wanted` is true.
    pub fn sees(&mut self, name: &str, wanted: impl Fn(&User) -> bool) -> u32 {
        let deadline = Instant::now() + SOON;
        loop {
            self.catch_up();
            let mut users = self.users.iter();
            if let Some((id, _)) = users.find(|(_, user)| user.name == name && wanted(user)) {
                return *id;
            }
            assert!(
                Instant::now() < deadline,
                "{} sees {:?}",
                self.name,
                self.users
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Sends one packet of speech.
    pub fn say(&mut self, sequence: u64, last: bool) {
        let sender = self.sender.as_mut().expect("nobody else is talking");
        sender
            .send(sequence, &speech(&self.name, sequence), last)
            .unwrap();
    }

    pub fn take_sender(&mut self) -> VoiceSender {
        self.sender.take().expect("nobody else is talking")
    }

    pub fn talk(&mut self) -> Talker {
        let sender = self.take_sender();
        Talker::start(self.name.clone(), sender)
    }

    pub fn stop(&mut self, talker: Talker) {
        self.sender = Some(talker.stop());
    }

    pub fn forget_voice(&mut self) {
        while self.receiver.recv().is_some() {}
    }

    /// Waits until speech of `name` comes over UDP. The first packets can still take the tunnel.
    pub fn hears_over_udp(&mut self, name: &str) {
        let deadline = Instant::now() + SOON;
        while self.hears(name).route != Route::Udp {
            assert!(Instant::now() < deadline, "{name} stays in the tunnel");
        }
    }

    /// Writes to the channel with this number.
    pub fn write(&self, channel: u32, text: &str) -> TextId {
        self.client
            .send_text(TextTarget::Channel(channel), text.into())
    }

    /// Waits for the next text of somebody else.
    pub fn reads(&mut self) -> ReceivedText {
        let deadline = Instant::now() + SOON;
        loop {
            if let Some(text) = self.texts.try_recv() {
                return text;
            }
            assert!(Instant::now() < deadline, "{} reads nothing", self.name);
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Waits for speech of `name`, and checks that it is intact.
    pub fn hears(&mut self, name: &str) -> VoicePacket {
        let deadline = Instant::now() + SOON;
        loop {
            if let Some(packet) = self.receiver.recv()
                && packet.opus() == speech(name, packet.sequence)
            {
                return packet;
            }
            assert!(
                Instant::now() < deadline,
                "{} does not hear {name}",
                self.name
            );
            thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Both talk until each hears the other over `route`. After that no packet may be lost or go astray.
///
/// Right after a login two things in the server can prevent that:
/// - It divides what it got by the age of the connection (`BandwidthRecord::addFrame`), so it refuses
///   a packet in the first milliseconds.
/// - It handles TCP and UDP apart from each other. When a ping of ours through the tunnel comes after
///   our first datagram, it uses the tunnel until the client corrects it.
pub fn warm_up(users: &mut [TestUser; 2], route: Route) {
    let [a, b] = &mut *users;
    a.sees(&b.name, |_| true);
    b.sees(&a.name, |_| true);

    let deadline = Instant::now() + SOON;
    let mut heard = [None; 2];
    for round in 0.. {
        for (user, heard) in users.iter_mut().zip(&mut heard) {
            user.say(2 * round, false);
            while let Some(packet) = user.receiver.recv() {
                *heard = Some(packet.route);
            }
        }
        if round >= 10 && heard == [Some(route); 2] {
            break;
        }
        assert!(Instant::now() < deadline, "{heard:?} instead of {route:?}");
        thread::sleep(PACKET);
    }
    thread::sleep(Duration::from_millis(300));
    users.iter_mut().for_each(TestUser::forget_voice);
}

/// Two people write to each other, and one of them mutes in the middle of a lot of text. The server drops
/// what is too much without a word, so a mute that others see is one that it did not drop.
pub fn text_goes_both_ways(server: &Server) {
    let mut anna = TestUser::online(server, "anna");
    let mut ben = TestUser::online(server, "ben");
    let id = anna.sees("ben", |_| true);
    ben.sees("anna", |_| true);

    anna.write(ROOT_CHANNEL, "1 < 2 & \"é\"\nhttps://a.example/?b=1&c=2");
    let text = ben.reads();
    assert_eq!(text.text, "1 < 2 & \"é\"\nhttps://a.example/?b=1&c=2");
    assert_eq!(text.place, TextPlace::Channel(ROOT_CHANNEL));
    let TextFrom::User(author) = text.from else {
        panic!("{text:?}");
    };
    assert_eq!(
        (author.name.as_str(), author.hash),
        ("anna", Some(anna.hash))
    );

    let hash = Some(ben.hash);
    let to_ben = TextTarget::User { session: id, hash };
    anna.client.send_text(to_ben, "psst".into());
    let text = ben.reads();
    assert_eq!(
        (text.text.as_str(), text.place),
        ("psst", TextPlace::Private)
    );

    for round in 0..3 {
        for n in 0..4 {
            anna.write(ROOT_CHANNEL, &format!("{round} {n}"));
        }
        for muted in [true, false, true] {
            anna.client.set_self_mute(muted);
            ben.sees("anna", |anna| anna.self_mute == muted);
        }
        for n in 0..4 {
            assert_eq!(ben.reads().text, format!("{round} {n}"));
        }
        anna.client.set_self_mute(false);
        ben.sees("anna", |anna| !anna.self_mute);
    }
    assert_eq!((anna.texts.missed(), ben.texts.missed()), (0, 0));
}

/// Bytes that tell who said it and when. The first one makes it 20 ms of Opus.
fn speech(name: &str, sequence: u64) -> Vec<u8> {
    let mut opus = vec![0x78];
    opus.extend(sequence.to_be_bytes());
    opus.extend(name.bytes());
    opus.resize(SPEECH, 0x55);
    opus
}

/// Speaks in the background until it is stopped, whatever happens to the connection.
pub struct Talker {
    stopped: Arc<AtomicBool>,
    thread: JoinHandle<VoiceSender>,
}

impl Talker {
    fn start(name: String, mut sender: VoiceSender) -> Self {
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let thread = thread::spawn(move || {
            let mut sequence = 0;
            let mut next = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                let _ = sender.send(sequence, &speech(&name, sequence), false);
                sequence += 2;
                next += PACKET;
                thread::sleep(next.saturating_duration_since(Instant::now()));
            }
            sender
        });
        Self { stopped, thread }
    }

    fn stop(self) -> VoiceSender {
        self.stopped.store(true, Ordering::Relaxed);
        self.thread.join().unwrap()
    }
}

/// Two users talk at the same time for two seconds. Everything arrives, intact and in order.
pub fn voice_both_ways(server: &Server, route: Route, names: [&str; 2]) {
    const PACKETS: u64 = 100;
    let mut users = names.map(|name| {
        let mut user = TestUser::start(config(server, name));
        user.wait_for_voice(route);
        user
    });
    warm_up(&mut users, route);

    // What somebody remembers about another person belongs to the certificate and not to the name.
    for user in &mut users {
        user.catch_up();
    }
    for (listener, other) in [(0, 1), (1, 0)] {
        let mut known = users[listener].users.values();
        let known = known.find(|user| user.name == users[other].name).unwrap();
        assert_eq!(known.hash, Some(users[other].hash));
    }

    let start = Instant::now();
    let mut sent = [vec![], vec![]];
    for index in 0..PACKETS {
        thread::sleep((start + PACKET * index as u32).saturating_duration_since(Instant::now()));
        for (user, sent) in users.iter_mut().zip(&mut sent) {
            sent.push(user.client.clock().now());
            user.say(2 * index, index + 1 == PACKETS);
        }
    }
    thread::sleep(Duration::from_millis(500));

    // The clocks of two clients differ by the time between their starts.
    let offset =
        users[0].client.clock().now().as_secs_f64() - users[1].client.clock().now().as_secs_f64();
    for (listener, speaker) in [(0, 1), (1, 0)] {
        let name = users[speaker].name.clone();
        let sign = if speaker == 0 { 1.0 } else { -1.0 };
        let mut previous = Time::ZERO;
        for index in 0..PACKETS {
            let packet = users[listener].receiver.recv();
            let packet = packet.unwrap_or_else(|| panic!("{name}: packet {index} is missing"));
            assert_eq!(packet.sequence, 2 * index, "{name}");
            assert_eq!(packet.last, index + 1 == PACKETS);
            assert_eq!(packet.opus(), speech(&name, packet.sequence));
            assert_eq!(packet.route, route);
            assert!(packet.arrival >= previous);
            previous = packet.arrival;
            let sent = sent[speaker][index as usize].as_secs_f64() - sign * offset;
            let travelled = packet.arrival.as_secs_f64() - sent;
            assert!((-0.005..1.0).contains(&travelled), "took {travelled} s");
        }
        assert!(users[listener].receiver.recv().is_none());
    }
}

/// The connection breaks during a conversation. It comes back by itself, and so does voice.
pub fn reconnects(server: &Server) {
    let relay = Relay::start(server.address).unwrap();
    let mut anna = TestUser::online(&server.behind(&relay), "anna");
    let mut ben = TestUser::online(server, "ben");
    let talkers = (anna.talk(), ben.talk());
    ben.hears("anna");
    let before = anna.hears("ben").connection;

    relay.cut();
    let (reason, error, retries) = anna.offline(secs(5));
    assert_eq!(reason, OfflineReason::ConnectionLost);
    assert!(error.is_some() && retries);
    ben.wait("goodbye of anna", SOON, |e| matches!(e, Event::UserLeft(_)));
    anna.forget_voice();
    ben.forget_voice();

    anna.wait("return", SOON, |event| {
        matches!(event, Event::Online { .. })
    });
    anna.wait_for_voice(Route::Udp);
    ben.hears("anna");
    assert_eq!(anna.hears("ben").connection, before + 1);
    anna.stop(talkers.0);
    ben.stop(talkers.1);
}

/// Items 5 to 7: the router gives us another UDP port. The server never accepts a second address for
/// a session, so voice takes the tunnel until one reconnect.
pub fn survives_a_new_udp_port(server: &Server) {
    let relay = Relay::start(server.address).unwrap();
    let mut anna = TestUser::online(&server.behind(&relay), "anna");
    let mut ben = TestUser::online(server, "ben");
    let talkers = (anna.talk(), ben.talk());
    ben.hears("anna");
    anna.hears_over_udp("ben");

    let changed = Instant::now();
    relay.change_udp_ports();
    anna.wait("tunnel", secs(8), |e| *e == Event::Route(Route::Tunnel));
    anna.forget_voice();
    ben.forget_voice();
    ben.hears("anna");
    assert_eq!(anna.hears("ben").route, Route::Tunnel);
    anna.stop(talkers.0);
    ben.stop(talkers.1);

    // In the silence that follows.
    let (reason, _, retries) = anna.offline(secs(45));
    assert_eq!((reason, retries), (OfflineReason::RestoringUdp, true));
    assert!(changed.elapsed() >= secs(30));
    anna.wait_for_voice(Route::Udp);
    let talkers = (anna.talk(), ben.talk());
    ben.forget_voice();
    ben.hears("anna");
    let heard = Instant::now() + secs(1);
    while Instant::now() < heard {
        anna.hears("ben");
    }
    anna.hears_over_udp("ben");
    anna.stop(talkers.0);
    ben.stop(talkers.1);

    let connections: Vec<_> = relay
        .passed()
        .into_iter()
        .map(|(_, passed)| passed)
        .filter(|passed| !matches!(passed, Passed::Datagram(_)))
        .collect();
    assert_eq!(
        connections,
        [
            Passed::TcpOpened(1),
            Passed::TcpClosed(1),
            Passed::TcpOpened(2)
        ],
        "the old connection closes before the new one opens"
    );
}

/// Item 9: a muted or deafened user with an open microphone loses the network. No speech leaves
/// after that either, and others keep seeing the mute.
pub fn stays_silent_after_a_reconnect(server: &Server, deaf: bool) {
    let [talker, listener] = if deaf {
        ["dora", "emil"]
    } else {
        ["anna", "ben"]
    };
    let relay = Relay::start(server.address).unwrap();
    let mut anna = TestUser::online(&server.behind(&relay), talker);
    let mut ben = TestUser::online(server, listener);
    let microphone = anna.talk();
    ben.hears(talker);

    if deaf {
        anna.client.set_self_deaf(true);
    } else {
        anna.client.set_self_mute(true);
    }
    let first = ben.sees(talker, |user| user.self_mute && user.self_deaf == deaf);
    thread::sleep(Duration::from_millis(200)); // for what was on its way
    ben.forget_voice();
    let muted = Instant::now();

    relay.cut();
    anna.offline(secs(5));
    anna.wait("return", SOON, |event| {
        matches!(event, Event::Online { .. })
    });
    let second = ben.sees(talker, |user| user.self_mute && user.self_deaf == deaf);
    assert_ne!(first, second);
    thread::sleep(secs(2));

    assert_eq!(
        anna.client.snapshot().voice_blocked,
        Some(VoiceBlocked::SelfMuted)
    );
    anna.stop(microphone);
    assert!(ben.receiver.recv().is_none(), "speech of a muted user");
    let speech = relay.passed().into_iter().find(|(time, passed)| {
        *time > muted && matches!(passed, Passed::Datagram(n) if *n > LONGEST_PING)
    });
    assert_eq!(speech, None, "the relay saw something longer than a ping");
}

/// Item 4: one attempt, whatever the user does not do.
pub fn wrong_password_is_final(server: &Server) {
    let wrong = Server {
        password: "not the password".into(),
        ..server.clone()
    };
    let mut anna = TestUser::start(config(&wrong, "anna"));
    let (reason, _, retries) = anna.offline(SOON);
    let OfflineReason::Rejected { kind, .. } = reason else {
        panic!("{reason:?}");
    };
    assert_eq!((kind, retries), (RejectType::WrongServerPw, false));
    thread::sleep(secs(3));
    anna.catch_up();
    let attempts = anna.seen.iter().filter(|e| **e == Event::Connecting);
    assert_eq!(attempts.count(), 1);

    // It is about the password: with the right one the same user gets in.
    anna.client.set_credentials(Credentials {
        username: "anna".into(),
        password: Some(server.password.clone()),
        tokens: vec![],
    });
    anna.client.connect();
    anna.wait("login", SOON, |event| matches!(event, Event::Online { .. }));
}

/// An empty folder that disappears again.
pub struct TemporaryFolder(PathBuf);

/// Stands in for the encryption of the system: no secret key, but it hides the content and notices
/// changes and another purpose.
#[derive(Clone, Copy)]
pub struct TestProtector;

impl TestProtector {
    fn check(plain: &[u8], purpose: &[u8]) -> [u8; 32] {
        let mut context = digest::Context::new(&digest::SHA256);
        context.update(&(purpose.len() as u64).to_be_bytes());
        context.update(purpose);
        context.update(plain);
        context.finish().as_ref().try_into().unwrap()
    }
}

impl Protector for TestProtector {
    fn protect(&self, plain: &[u8], purpose: &[u8]) -> Result<Vec<u8>, String> {
        let mut encrypted = Self::check(plain, purpose).to_vec();
        encrypted.extend(plain.iter().map(|byte| byte ^ 0x5a));
        Ok(encrypted)
    }

    fn unprotect(&self, encrypted: &[u8], purpose: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        let (check, hidden) = encrypted.split_first_chunk::<32>().ok_or("too short")?;
        let plain: Vec<u8> = hidden.iter().map(|byte| byte ^ 0x5a).collect();
        if Self::check(&plain, purpose) != *check {
            return Err("changed".into());
        }
        Ok(plain.into())
    }
}

impl TemporaryFolder {
    /// A test program that was stopped leaves its folders behind, and the system gives its id to another
    /// program later. So a name can be taken already.
    pub fn new(name: &str) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        loop {
            let number = COUNT.fetch_add(1, Ordering::Relaxed);
            let name = format!("brmble-test-{name}-{}-{number}", std::process::id());
            let path = std::env::temp_dir().join(name);
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(problem) if problem.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(problem) => panic!("{}: {problem}", path.display()),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TemporaryFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

pub fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + SOON;
    while !ready() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(ms(2));
    }
}

pub fn call_config(transmit: Transmit) -> CallConfig {
    let mut config = CallConfig::default();
    config.capture.transmit = transmit;
    config.playout.talkers = 8;
    config
}

pub fn enter(stage: &Stage, server: &Server, name: &str, transmit: Transmit) -> Person {
    enter_as(stage, server, name, call_config(transmit))
}

fn enter_as(stage: &Stage, server: &Server, name: &str, call: CallConfig) -> Person {
    let (microphone, speaker) = (Spec::default(), Spec::default());
    let person = stage.enter(config(server, name), call, microphone, speaker);
    let person = person.unwrap();
    wait_until("voice over UDP", || {
        let now = person.call.snapshot();
        now.voice_blocked.is_none() && now.statistics.route == Route::Udp
    });
    person
}

/// Both speak. The first packets after a login can get lost in the server.
pub fn until_both_are_heard(a: &Person, b: &Person) {
    for person in [a, b] {
        person.say(sound::speech(5.0), true);
    }
    wait_until("both are heard", || {
        !a.call.talking().is_empty() && !b.call.talking().is_empty()
    });
}

/// Two people talk at the same time, and all of it arrives. Returns the bit rate that they used.
pub fn hear_each_other(server: &Server) -> u32 {
    let stage = Stage::new().unwrap();
    let anna = enter(&stage, server, "anna", Transmit::Continuous);
    let ben = enter(&stage, server, "ben", Transmit::Continuous);
    until_both_are_heard(&anna, &ben);
    assert!(!anna.call.is_muted() && anna.call.meter().sending);
    say_and_compare(&anna, &ben);

    let report = anna.call.report();
    assert!(report.sending.counters.packets > 400, "{report:?}");
    assert!(report.receiving.buffered.count > 100, "{report:?}");
    assert!(report.sending.queued.p50 < 5.0, "{report:?}");
    report.sending.format.bitrate
}

/// Anna's client may send copies and Ben's may not. For 11 s the server misses some of what she sends, so at least one
/// of its answers is only about that time.
pub fn copies_go_along(server: &Server) {
    let trace = Trace {
        format: FORMAT.into(),
        version: VERSION,
        name: "some loss".into(),
        description: String::new(),
        seed: 1,
        slot_ms: 10,
        duration_ms: 120_000,
        keep_order: true,
        periods: vec![Period {
            duration_ms: 11_000,
            loss: 0.12,
            ..Period::default()
        }],
    };
    let proxy = Proxy::start(ProxyConfig {
        up: Some(Network::new(&trace, 0).unwrap()),
        ..ProxyConfig::local(server.address)
    });
    let proxy = proxy.unwrap();
    let behind = Server {
        address: proxy.listen,
        ..server.clone()
    };
    let stage = Stage::new().unwrap();
    let ben = enter(&stage, server, "ben", Transmit::Continuous);
    let config = CallConfig {
        copies: SendCopies::AgainstLoss,
        ..call_config(Transmit::Continuous)
    };
    let mut anna = enter_as(&stage, &behind, "anna", config);
    until_both_are_heard(&anna, &ben);
    let sending = |person: &Person| person.call.report().sending;
    assert_eq!(sending(&anna).format, Format::default());

    proxy.begin(ms(100)).unwrap();
    wait_until("copies", || sending(&anna).counters.copies > 0);
    assert_eq!(sending(&anna).format, Format::WITH_COPIES);
    let brought_back = || ben.call.report().receiving.counters.copies;
    wait_until("a lost packet comes back", || brought_back() > 0);

    // It takes three answers with little loss, and the first can still be about the time before.
    thread::sleep(Duration::from_secs(15));
    let usual = || sending(&anna).format == Format::default();
    wait_until("the usual format again", usual);
    let bens = sending(&ben);
    assert_eq!((bens.format, bens.counters.copies), (Format::default(), 0));

    // What she was told is enough to do it again, by the rule and in the simulator.
    let events = std::iter::from_fn(|| anna.events.try_recv());
    let lines = events.filter_map(|event| match event {
        Event::Copies(news) => Some(format!("{news}\n")),
        _ => None,
    });
    let replay = Replay::of_log(&lines.collect::<String>()).unwrap();
    let switched: Vec<bool> = replay.call.iter().map(|switched| switched.on).collect();
    assert_eq!(switched, [true, false], "{replay}");
    assert!(replay.agrees(), "{replay}");
}

/// Both say something else, and each hears what the other said. Any other sound, or none, is not
/// enough. If this computer was too busy to follow the clock, they say it again.
pub fn say_and_compare(anna: &Person, ben: &Person) {
    let again = || {
        // The usual delay is back about a second after a hold-up, and a bit later after many of them.
        thread::sleep(ms(1000));
        anna.heard();
        ben.heard();
    };
    let overslept = || anna.fake.take_overslept();
    unless_too_busy(|| say_once(anna, ben), overslept, again).unwrap();
}

/// The imagined sound card does its work in time, unless it wakes up this much too late.
const TOO_LATE: Duration = Duration::from_millis(10);

/// Does `test`. If it fails, and `overslept` says that the imagined sound card woke up too late during
/// that, it proves nothing. Only then there are two more tries, after `again`. `overslept` tells the
/// longest since it was asked before.
pub fn unless_too_busy(
    mut test: impl FnMut() -> Result<(), String>,
    mut overslept: impl FnMut() -> Duration,
    mut again: impl FnMut(),
) -> Result<(), String> {
    for left in (0..3).rev() {
        // What was late before this is no excuse.
        overslept();
        let result = test();
        let late = overslept();
        let Err(why) = result else {
            return Ok(());
        };
        let why = format!("the imagined sound card overslept {late:?}, {why}");
        if late < TOO_LATE || left == 0 {
            return Err(why);
        }
        println!("the computer was too busy, so once more: {why}");
        again();
    }
    unreachable!("the last try returns")
}

fn say_once(anna: &Person, ben: &Person) -> Result<(), String> {
    let said = sound::speech(4.0);
    let other: Vec<f32> = said.iter().rev().copied().collect();
    let starts = [anna.say(said.clone(), false), ben.say(other.clone(), false)];
    thread::sleep(ms(4300));
    // The counters of the devices tell what else can have happened.
    let reports = || [anna, ben].map(|person| person.call.report());
    for (sound, start, listener) in [(said, starts[0], ben), (other, starts[1], anna)] {
        let heard = line_up(&listener.heard(), start, sound.len() + 9600);
        let found = compare(&sound, &heard, 9600, 9600);
        let alike: Vec<_> = found.iter().filter(|piece| piece.likeness > 0.7).collect();
        if alike.len() * 10 < found.len() * 8 {
            return Err(format!("{found:?}, {:#?}", reports()));
        }
        let mut delays: Vec<usize> = alike.iter().map(|piece| piece.delay / 48).collect();
        delays.sort();
        if !(15..120).contains(&delays[delays.len() / 2]) {
            return Err(format!("{delays:?}, {:#?}", reports()));
        }
    }
    Ok(())
}
