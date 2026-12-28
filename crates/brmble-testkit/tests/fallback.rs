//! How soon a call leaves a dead UDP, and whether it stays on one that only loses packets.
//!
//! A real [`Session`] talks to a model of the Mumble server through the networks of `traces/`, on a
//! virtual clock. TCP crosses the same networks: what gets lost there is sent again, after a time that
//! doubles, and holds back what comes after it.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::path::Path;
use std::time::Duration;

use brmble_proto::control::messages::{self, CryptSetup};
use brmble_proto::control::{ControlMessage, tunnel_frame};
use brmble_proto::crypt::CryptState;
use brmble_proto::packet::{Packet, PacketFormat, Protobuf, Voice};
use brmble_proto::*;
use brmble_testkit::network::Network;
use brmble_testkit::profiles::{self, NAMES};
use brmble_testkit::trace::{Period, Trace};

const US: u32 = 5;
const BOB: u32 = 9;
const PACKET: Duration = Duration::from_millis(20);
const HOUR: Duration = Duration::from_secs(3600);
const OPUS: &[u8] = &[7; 60];
/// The trace starts at this time. Not a whole microsecond, like every real clock: our timestamps are
/// rounded to that.
const START: Time = Duration::from_nanos(100_000_000_700);

fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    UdpToServer(Vec<u8>),
    /// With the time of our ping in microseconds, if it is the answer to one.
    UdpToUs(Vec<u8>, Option<u128>),
    TcpToServer(Vec<u8>),
    TcpToUs(Vec<u8>),
    WeSpeak,
    BobSpeaks,
}

/// UDP stops working in one or both directions.
#[derive(Clone, Copy)]
struct Failure {
    at: Time,
    up: bool,
    down: bool,
}

struct Call {
    now: Time,
    session: Session,
    /// The items at the same time in the order in which they came.
    queue: BinaryHeap<Reverse<(Time, u64, Item)>>,
    count: u64,
    up: Network,
    down: Network,
    failure: Option<Failure>,
    /// TCP keeps the order: nothing arrives before these.
    last_tcp: [Time; 2],

    // The server.
    crypt: CryptState,
    use_udp: bool,
    last_good: Time,
    last_request: Time,

    // What happened. Voice is known by its number, which says when it was sent. With the time of
    // arrival.
    ours: BTreeMap<u64, Time>,
    bobs: BTreeMap<u64, Time>,
    twice: usize,
    routes: Vec<(Time, Route)>,
    /// Reads our pings, also those that get lost.
    wiretap: CryptState,
    pings: u64,
    unanswered: VecDeque<Time>,
    /// Longest time that UDP seemed dead and then was not, as `UdpLink` counts it.
    longest: Duration,
}

/// When packet `number` is said.
fn said(number: u64) -> Time {
    START + PACKET * number as u32
}

impl Call {
    fn new(up: Network, down: Network, failure: Option<Failure>) -> Call {
        let config = Config {
            credentials: Credentials {
                username: "us".into(),
                password: None,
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
        };
        let mut call = Call {
            now: START - Duration::from_secs(5),
            session: Session::new(config),
            queue: BinaryHeap::new(),
            count: 0,
            up,
            down,
            failure,
            last_tcp: [Time::ZERO; 2],
            crypt: CryptState::new(&[1; 16], [3; 16], [2; 16]),
            use_udp: true,
            last_good: Time::ZERO,
            last_request: Time::ZERO,
            ours: BTreeMap::new(),
            bobs: BTreeMap::new(),
            twice: 0,
            routes: vec![],
            wiretap: CryptState::new(&[1; 16], [3; 16], [2; 16]),
            pings: 0,
            unanswered: VecDeque::new(),
            longest: Duration::ZERO,
        };
        call.session.connect(call.now);
        call.settle();
        for message in login() {
            call.tcp_to_us(message.to_frame());
        }
        call
    }

    fn push(&mut self, at: Time, item: Item) {
        self.count += 1;
        self.queue.push(Reverse((at, self.count, item)));
    }

    /// Sends a datagram, which may get lost or arrive twice.
    fn send_datagram(&mut self, upward: bool, datagram: &dyn Fn() -> Item) {
        let dead = |f: Failure| self.now >= f.at && if upward { f.up } else { f.down };
        let network = if upward { &self.up } else { &self.down };
        let decision = network.decide(self.now.as_micros() as i64 - START.as_micros() as i64);
        if decision.lost || self.failure.is_some_and(dead) {
            return;
        }
        let at = self.now + Duration::from_micros(decision.delay_us as u64);
        for _ in 0..1 + usize::from(decision.duplicated) {
            self.push(at, datagram());
        }
    }

    /// When something arrives over TCP that leaves now. Linux sends a lost packet again after 0.2 s
    /// and a round trip, and then twice as late every time.
    fn tcp_arrival(&mut self, upward: bool) -> Time {
        let network = if upward { &self.up } else { &self.down };
        let mut leaves = self.now;
        let mut again = ms(240);
        let decision = loop {
            let decision = network.decide(leaves.as_micros() as i64 - START.as_micros() as i64);
            if !decision.lost {
                break decision;
            }
            leaves += again;
            again *= 2;
        };
        let last = &mut self.last_tcp[usize::from(upward)];
        *last = (*last).max(leaves + Duration::from_micros(decision.delay_us as u64));
        *last
    }

    fn tcp_to_us(&mut self, frame: Vec<u8>) {
        let at = self.tcp_arrival(false);
        self.push(at, Item::TcpToUs(frame));
    }

    fn udp_to_us(&mut self, packet: &[u8], ping: Option<u128>) {
        let datagram = self.crypt.encrypt(packet);
        self.send_datagram(false, &|| Item::UdpToUs(datagram.clone(), ping));
    }

    /// A datagram of ours leaves. Only the short ones can be pings.
    fn watch(&mut self, datagram: &[u8]) {
        if datagram.len() > OPUS.len() {
            return;
        }
        let packet = self.wiretap.decrypt(datagram).unwrap();
        let Ok(Packet::Ping { timestamp }) = Protobuf::Server.decode(&packet) else {
            return;
        };
        self.pings += 1;
        let statistics = self.session.statistics();
        if statistics.route == Route::Tunnel || timestamp != self.now.as_micros() as u64 {
            return;
        }
        if let Some(first) = self.unanswered.front() {
            let round_trip = statistics.udp_round_trip.unwrap_or_default();
            let age = self.now.saturating_sub(*first + round_trip);
            self.longest = self.longest.max(age);
        }
        self.unanswered.push_back(self.now);
    }

    fn run(&mut self, until: Time, we: bool, bob: bool) {
        for (talks, item) in [(we, Item::WeSpeak), (bob, Item::BobSpeaks)] {
            if talks {
                self.push(START, item);
            }
        }
        loop {
            let next = self.queue.peek().map_or(Time::MAX, |Reverse((at, ..))| *at);
            let timeout = self.session.next_timeout().unwrap_or(Time::MAX);
            if next.min(timeout) >= until {
                return;
            }
            self.now = next.min(timeout).max(self.now);
            if timeout <= next {
                self.session.on_timeout(self.now);
            } else {
                let Reverse((_, _, item)) = self.queue.pop().unwrap();
                self.happens(item);
            }
            self.settle();
        }
    }

    fn happens(&mut self, item: Item) {
        let number =
            (self.now.saturating_sub(START)).as_millis() as u64 / PACKET.as_millis() as u64;
        match item {
            Item::UdpToUs(datagram, ping) => {
                while ping.is_some()
                    && self
                        .unanswered
                        .front()
                        .is_some_and(|sent| Some(sent.as_micros()) <= ping)
                {
                    self.unanswered.pop_front();
                }
                self.session.on_udp(self.now, &datagram);
            }
            Item::TcpToUs(bytes) => self.session.on_tcp(self.now, &bytes),
            Item::UdpToServer(datagram) => self.server_gets_datagram(&datagram),
            Item::TcpToServer(frame) => self.server_gets_frame(&frame),
            Item::WeSpeak => {
                self.session
                    .send_voice(self.now, number * 2, OPUS, false)
                    .unwrap();
                self.push(said(number + 1), Item::WeSpeak);
            }
            Item::BobSpeaks => {
                let voice = Packet::Voice(Voice {
                    speaker: Some(BOB),
                    target: 0,
                    sequence: number * 2,
                    last: false,
                    opus: OPUS,
                });
                let packet = Protobuf::Server.encode(&voice).unwrap();
                if self.use_udp {
                    self.udp_to_us(&packet, None);
                } else {
                    self.tcp_to_us(tunnel_frame(&packet));
                }
                self.push(said(number + 1), Item::BobSpeaks);
            }
        }
    }

    fn settle(&mut self) {
        while let Some(output) = self.session.poll_output() {
            match output {
                Output::Connect => self.session.on_connected(self.now, Fingerprint([1; 32])),
                Output::Close => panic!("the connection stays"),
                Output::Event(Event::Voice(voice)) => {
                    let before = self.bobs.insert(voice.sequence / 2, self.now);
                    self.twice += usize::from(before.is_some());
                }
                Output::Event(Event::Route(route)) => {
                    self.routes.push((self.now, route));
                    self.unanswered.clear();
                }
                Output::Event(_) => {}
                Output::Udp(datagram) => {
                    self.watch(&datagram);
                    self.send_datagram(true, &|| Item::UdpToServer(datagram.clone()));
                }
                Output::Tcp(frame) | Output::TunnelVoice(frame) => {
                    let at = self.tcp_arrival(true);
                    self.push(at, Item::TcpToServer(frame));
                }
            }
        }
    }

    fn server_gets_voice(&mut self, voice: &Voice<'_>) {
        // What tells the server to use UDP is for nobody.
        if voice.target == 0 {
            let before = self.ours.insert(voice.sequence / 2, self.now);
            self.twice += usize::from(before.is_some());
        }
    }

    fn server_gets_datagram(&mut self, datagram: &[u8]) {
        let Ok(packet) = self.crypt.decrypt(datagram) else {
            let recent = self.last_good.max(self.last_request);
            if self.now > recent + Duration::from_secs(5) {
                self.last_request = self.now;
                self.tcp_to_us(ControlMessage::from(CryptSetup::default()).to_frame());
            }
            return;
        };
        self.last_good = self.now;
        match Protobuf::Server.decode(&packet).unwrap() {
            Packet::Ping { timestamp } => {
                self.udp_to_us(&packet, Some(timestamp.into()));
            }
            Packet::Voice(voice) => {
                self.use_udp = true;
                self.server_gets_voice(&voice);
            }
        }
    }

    fn server_gets_frame(&mut self, frame: &[u8]) {
        let (kind, content) = (u16::from_be_bytes([frame[0], frame[1]]), &frame[6..]);
        if kind == 1 {
            self.use_udp = false;
            if let Packet::Voice(voice) = Protobuf::Server.decode(content).unwrap() {
                self.server_gets_voice(&voice);
            }
            return;
        }
        if kind == 0 || kind == 2 {
            return; // The login, which was answered already.
        }
        let answer: ControlMessage = match ControlMessage::decode(kind, content).unwrap().unwrap() {
            ControlMessage::Ping(ping) => messages::Ping {
                timestamp: ping.timestamp,
                good: Some(self.crypt.stats().good),
                ..Default::default()
            }
            .into(),
            ControlMessage::CryptSetup(setup) => match setup.client_nonce {
                Some(nonce) => return self.crypt.resync(nonce.try_into().unwrap()),
                None => CryptSetup {
                    server_nonce: Some(self.crypt.encrypt_nonce().to_vec()),
                    ..Default::default()
                }
                .into(),
            },
            _ => return,
        };
        self.tcp_to_us(answer.to_frame());
    }
}

fn login() -> Vec<ControlMessage> {
    let user = |session, name: &str| messages::UserState {
        session: Some(session),
        name: Some(name.into()),
        channel_id: Some(0),
        ..Default::default()
    };
    vec![
        messages::Version {
            version_v2: Some(1 << 48 | 5 << 32),
            ..Default::default()
        }
        .into(),
        CryptSetup {
            key: Some(vec![1; 16]),
            client_nonce: Some(vec![2; 16]),
            server_nonce: Some(vec![3; 16]),
        }
        .into(),
        messages::CodecVersion {
            opus: Some(true),
            ..Default::default()
        }
        .into(),
        messages::ChannelState {
            channel_id: Some(0),
            name: Some("Root".into()),
            ..Default::default()
        }
        .into(),
        user(US, "us").into(),
        user(BOB, "bob").into(),
        messages::ServerSync {
            session: Some(US),
            max_bandwidth: Some(558_000),
            ..Default::default()
        }
        .into(),
    ]
}

fn committed(name: &str) -> Trace {
    let file = format!("../../traces/{name}.json");
    Trace::read(&Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap()
}

/// The networks to the server and back. They lose different packets.
fn networks(name: &str) -> (Network, Network) {
    let there = committed(name);
    let back = profiles::generate(name, there.seed + 1, there.duration_ms).unwrap();
    let network = |trace| Network::new(trace, 0).unwrap();
    (network(&there), network(&back))
}

/// The gate: packets that get lost are no reason to leave UDP, however long the call.
#[test]
fn no_network_that_only_loses_packets_makes_voice_leave_udp() {
    std::thread::scope(|scope| {
        for names in NAMES.chunks(2) {
            scope.spawn(move || {
                for name in names {
                    let (up, down) = networks(name);
                    let mut call = Call::new(up, down, None);
                    call.run(START + HOUR, true, true);
                    println!(
                        "{name}: seemed dead for at most {:?}, {:.2} pings per second",
                        call.longest,
                        call.pings as f64 / HOUR.as_secs_f64()
                    );
                    let [(_, Route::Udp)] = call.routes[..] else {
                        panic!("{name}: {:?}", call.routes);
                    };
                    assert_eq!(call.twice, 0, "{name}");
                }
            });
        }
    });
}

/// The whole network is gone for a while, again and again. TCP is gone with it, so voice stays where
/// it is, and that costs the outage and nothing more.
///
/// After 128 datagrams that got lost neither side can read UDP, until it hears the nonce of the other
/// over TCP. So after a long outage nothing works before TCP tries again, and then the tunnel is the
/// first. TCP waits twice as long every time, so that takes at most as long as the outage did.
#[test]
fn an_outage_of_the_whole_network_leaves_voice_on_the_first_way_that_works() {
    let outages = [(900, true), (1500, true), (2500, false), (4000, false)];
    for (outage, stays, delay) in [0, 75]
        .into_iter()
        .flat_map(|delay| outages.map(|(outage, stays)| (outage, stays, delay)))
    {
        let network = || {
            // The delay of the network, except during an outage.
            let outages = (0..=30).flat_map(|n| {
                let calm = Period {
                    start_ms: n * 10_000 + outage,
                    duration_ms: 10_000 - outage,
                    delay_ms: delay as f64,
                    ..Period::default()
                };
                let outage = Period {
                    start_ms: n * 10_000,
                    duration_ms: outage,
                    loss: f64::from(u8::from(n > 0)),
                    delay_ms: delay as f64,
                    ..Period::default()
                };
                [outage, calm]
            });
            let trace = Trace {
                name: "outages".into(),
                periods: outages.collect(),
                ..committed("N0")
            };
            Network::new(&trace, 0).unwrap()
        };
        let mut call = Call::new(network(), network(), None);
        let end = START + Duration::from_secs(310);
        call.run(end, true, true);
        let changes = call.routes.len() - 1;
        // Our receiver waits 0.2 s at most.
        let gone = [&call.ours, &call.bobs]
            .map(|there| lost(there, START, end - ms(1000), ms(200)).as_millis() as u64 / 30);
        println!(
            "outages of {outage} ms, {delay} ms each way: {changes} changes, {gone:?} ms lost or late in each"
        );
        assert_eq!(changes == 0, stays, "{outage} ms: {:?}", call.routes);
        let most = outage * if stays { 1 } else { 2 } + 40 + 2 * delay;
        assert!(
            gone.iter().all(|gone| *gone <= most),
            "{outage} ms: {gone:?}"
        );
    }
}

/// A way that is slow and loses nothing. Voice may take either route, but it has to stay there.
#[test]
fn a_steady_slow_network_does_not_make_voice_swing() {
    for (round_trip, on_udp) in [
        (800, true),
        (1900, true),
        (2500, true),
        (2900, true),
        (3100, false),
    ] {
        let slow = || {
            let trace = Trace {
                name: "slow".into(),
                periods: vec![Period {
                    duration_ms: 900_000,
                    delay_ms: f64::from(round_trip) / 2.0,
                    ..Period::default()
                }],
                ..committed("N0")
            };
            Network::new(&trace, 0).unwrap()
        };
        let mut call = Call::new(slow(), slow(), None);
        call.run(START + Duration::from_secs(600), true, true);
        println!("round trip {round_trip} ms: {} changes", call.routes.len());
        // Voice starts in the tunnel. One change at most, and none back.
        let routes: Vec<Route> = call.routes.iter().map(|(_, route)| *route).collect();
        let expected: &[Route] = if on_udp { &[Route::Udp] } else { &[] };
        assert_eq!(routes, expected, "{round_trip} ms");
    }
}

/// How much of the speech after a failure never arrived, or took longer than `late`.
fn lost(there: &BTreeMap<u64, Time>, failure: Time, until: Time, late: Duration) -> Duration {
    let numbers = (0..).take_while(|number| said(*number) < until);
    let in_time = |number: &u64| {
        let arrival = there.get(number);
        arrival.is_some_and(|arrival| *arrival - said(*number) <= late)
    };
    let lost = numbers.filter(|number| said(*number) + PACKET > failure && !in_time(number));
    PACKET * lost.count() as u32
}

/// UDP fails at any moment between two pings.
#[test]
fn a_dead_udp_costs_a_second_of_speech() {
    for (failure, up, down) in [
        ("both ways", true, true),
        ("up", true, false),
        ("down", false, true),
    ] {
        for (who, we, bob) in [
            ("both talk", true, true),
            ("we talk", true, false),
            ("bob talks", false, true),
        ] {
            let mut ours = vec![];
            let mut bobs = vec![];
            for i in 0..100 {
                let at = START + Duration::from_secs(15) + Duration::from_micros(12_345) * i;
                let (up_network, down_network) = networks("N1");
                let mut call = Call::new(up_network, down_network, Some(Failure { at, up, down }));
                let until = at + Duration::from_secs(8);
                call.run(until, we, bob);
                // What is under way at the end does not count.
                let end = until - ms(100);
                ours.push(if we {
                    lost(&call.ours, at, end, Duration::MAX)
                } else {
                    Duration::ZERO
                });
                bobs.push(if bob {
                    lost(&call.bobs, at, end, Duration::MAX)
                } else {
                    Duration::ZERO
                });
                assert_eq!(call.twice, 0);
                assert_eq!(call.routes.last().unwrap().1, Route::Tunnel);
            }
            for (way, talks, mut times) in [("ours", we, ours), ("bob's", bob, bobs)] {
                times.sort();
                if talks {
                    println!(
                        "{failure}, {who}: {way} {:?}, median {:?}, {:?}",
                        times[0], times[50], times[99]
                    );
                    assert!(
                        times[99] <= ms(1120),
                        "{failure}, {who}: {way} {:?}",
                        times[99]
                    );
                }
            }
        }
    }
}
