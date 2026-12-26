//! A call of three people while the way of two of them to the server changes: N10 and N12 in
//! `docs/research/03-automated-audio-testing.md`, for the rules in document 01, section 3.4, items 6,
//! 7 and 9.
//!
//! Anna talks and Carl is muted with an open microphone, each behind a network proxy with the same
//! trace. Ben talks and has a good network. So there are three ways for voice to get lost: from Anna
//! to Ben, from Ben to Anna, and from Ben to Carl, who sends nothing that could wake up the server.

use std::collections::BTreeSet;
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use brmble_client::*;
use brmble_testkit::network::Network;
use brmble_testkit::proxy::{Config, Proxy};
use brmble_testkit::trace::{FORMAT, NewSource, Period, Trace, VERSION};

use super::{LONGEST_PING, PACKET, SOON, Server, TestUser, config, speech};

/// Longest gap when UDP dies during a conversation: three missed pings and the way through the
/// tunnel take 4 s, and a busy machine gets one more.
const UNTIL_TUNNEL: Duration = Duration::from_secs(5);
/// Longest gap when TCP is gone as well: the same, the pause before a reconnect, and the login.
const UNTIL_RECONNECT: Duration = Duration::from_secs(8);

/// Longest gap when only the client reconnects, with a network that works. On this machine it can be
/// so quick that nothing is lost.
const FOR_RECONNECT: Duration = Duration::from_secs(1);

/// What happens to the network, and what must become of the call. Times count from the start of the
/// trace.
pub struct Case {
    name: &'static str,
    periods: Vec<Period>,
    /// When the network changes, in ms.
    change: u64,
    /// Nobody talks in this time, in ms. That is when a client reconnects to get UDP back.
    pause: Range<u64>,
    length: u64,
    /// How often Anna and Carl connect again.
    reconnects: usize,
    /// How voice travels at the start and at the end.
    routes: [Route; 2],
    /// Gaps in each way of the voice, and how long the first may be.
    gaps: RangeInclusive<usize>,
    longest: Duration,
}

fn blocked(from: u64, until: u64) -> Period {
    Period {
        start_ms: from,
        duration_ms: until - from,
        loss: 1.0,
        ..Period::default()
    }
}

fn new_source(at: u64, new: NewSource) -> Period {
    Period {
        start_ms: at,
        duration_ms: 20,
        new_source: Some(new),
        ..Period::default()
    }
}

impl Case {
    /// N10: nothing ever gets through over UDP.
    pub fn blocked_from_the_first_packet() -> Self {
        Self {
            name: "UDP blocked from the first packet",
            periods: vec![Period {
                before_start: true,
                ..blocked(0, 40_000)
            }],
            change: 0,
            pause: 0..0,
            // Past the moment for a reconnect, which would not help: UDP never worked here.
            length: 36_000,
            reconnects: 0,
            routes: [Route::Tunnel, Route::Tunnel],
            gaps: 0..=0,
            longest: Duration::ZERO,
        }
    }

    /// N10: UDP works again before a reconnect is due.
    pub fn blocked_for_ten_seconds() -> Self {
        Self {
            name: "UDP blocked for 10 s, same port",
            periods: vec![blocked(3000, 13_000)],
            change: 3000,
            pause: 0..0,
            length: 20_000,
            reconnects: 0,
            routes: [Route::Udp, Route::Udp],
            gaps: 1..=1,
            longest: UNTIL_TUNNEL,
        }
    }

    /// N10: the reconnect comes too early to help. There is no second one, and none is needed.
    pub fn blocked_past_the_reconnect() -> Self {
        Self {
            name: "UDP blocked for 42 s, same port",
            periods: vec![blocked(3000, 45_000)],
            change: 3000,
            pause: 12_000..52_000,
            length: 56_000,
            reconnects: 1,
            routes: [Route::Udp, Route::Udp],
            gaps: 1..=1,
            longest: UNTIL_TUNNEL,
        }
    }

    /// N12: the server never accepts the new port for this session.
    pub fn new_port() -> Self {
        Self {
            name: "new UDP port, pause in the call",
            periods: vec![new_source(3000, NewSource::Port)],
            change: 3000,
            pause: 12_000..42_000,
            length: 46_000,
            reconnects: 1,
            routes: [Route::Udp, Route::Udp],
            gaps: 1..=1,
            longest: UNTIL_TUNNEL,
        }
    }

    /// N12: nobody ever pauses, so the reconnect interrupts them after a minute and a half.
    pub fn new_port_without_a_pause() -> Self {
        Self {
            name: "new UDP port, no pause in the call",
            pause: 0..0,
            length: 105_000,
            gaps: 1..=2,
            ..Self::new_port()
        }
    }

    /// N12: an outage of 2 s, and then another network. TCP does not survive that.
    pub fn new_address_after_an_outage() -> Self {
        Self {
            name: "outage of 2 s, then a new address",
            periods: vec![
                Period {
                    tcp_stalled: true,
                    ..blocked(3000, 5000)
                },
                new_source(5000, NewSource::Address),
            ],
            change: 3000,
            pause: 0..0,
            length: 20_000,
            reconnects: 1,
            routes: [Route::Udp, Route::Udp],
            gaps: 1..=1,
            longest: UNTIL_RECONNECT,
        }
    }

    fn network(&self) -> Network {
        let trace = Trace {
            format: FORMAT.into(),
            version: VERSION,
            name: self.name.into(),
            description: String::new(),
            seed: 1,
            slot_ms: 20,
            duration_ms: 200_000,
            keep_order: true,
            periods: self.periods.clone(),
        };
        Network::new(&trace, 0).unwrap()
    }
}

/// Sends a packet every 20 ms while `talking`. The sequence runs on through silence.
struct Speaker {
    talking: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    thread: JoinHandle<Vec<Sent>>,
}

#[derive(Clone, Copy)]
struct Sent {
    at: Instant,
    sequence: u64,
}

impl Speaker {
    fn start(user: &mut TestUser) -> Self {
        let talking = Arc::new(AtomicBool::new(true));
        let stopped = Arc::new(AtomicBool::new(false));
        let (name, mut sender) = (user.name.clone(), user.take_sender());
        let (on, stop) = (talking.clone(), stopped.clone());
        let thread = thread::spawn(move || {
            let (mut sent, mut next, mut speaks) = (vec![], Instant::now(), false);
            for packet in 0.. {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let spoke = speaks;
                speaks = on.load(Ordering::Relaxed);
                if speaks || spoke {
                    let (at, sequence) = (Instant::now(), 2 * packet);
                    let opus = speech(&name, sequence);
                    if sender.send(sequence, &opus, !speaks).is_err() {
                        break; // The test failed and took the client with it.
                    }
                    sent.push(Sent { at, sequence });
                }
                next += PACKET;
                thread::sleep(next.saturating_duration_since(Instant::now()));
            }
            sent
        });
        Self {
            talking,
            stopped,
            thread,
        }
    }

    fn stop(self) -> Vec<Sent> {
        self.stopped.store(true, Ordering::Relaxed);
        self.thread.join().unwrap()
    }
}

struct Heard {
    at: Instant,
    speaker: String,
    sequence: u64,
    route: Route,
}

/// Somebody in the call, with all that happened to them.
struct Person {
    user: TestUser,
    speaker: Speaker,
    heard: Vec<Heard>,
    told: Vec<(Instant, Event)>,
    /// Zero on the clock of the client.
    clock_zero: Instant,
}

impl Person {
    fn new(server: &Server, name: &str, muted: bool, route: Route) -> Self {
        let mut config = config(server, name);
        config.voice.self_mute = muted;
        let mut user = TestUser::start(config);
        if muted {
            user.wait("login", SOON, |e| matches!(e, Event::Online { .. }));
            let deadline = Instant::now() + SOON;
            while user.client.snapshot().statistics.route != route {
                assert!(Instant::now() < deadline, "{name} does not get {route:?}");
                thread::sleep(Duration::from_millis(5));
            }
        } else {
            user.wait_for_voice(route);
        }
        Self {
            clock_zero: Instant::now() - user.client.clock().now(),
            speaker: Speaker::start(&mut user),
            user,
            heard: vec![],
            told: vec![],
        }
    }

    fn look(&mut self) {
        let before = self.user.seen.len();
        self.user.catch_up();
        let new = self.user.seen[before..].iter().cloned();
        let now = Instant::now();
        self.told.extend(new.map(|event| (now, event)));
        while let Some(packet) = self.user.receiver.recv() {
            let who = ["anna", "ben", "carl"];
            let says = |name: &&str| packet.opus() == speech(name, packet.sequence);
            let speaker = who.into_iter().find(says).expect("intact speech");
            self.heard.push(Heard {
                at: self.clock_zero + packet.arrival,
                speaker: speaker.into(),
                sequence: packet.sequence,
                route: packet.route,
            });
        }
    }

    /// The route of the newest packet from this speaker.
    fn hears_over(&self, speaker: &str) -> Option<Route> {
        let mut heard = self.heard.iter().rev();
        heard.find(|h| h.speaker == speaker).map(|h| h.route)
    }

    /// When something happened after `from`, for the first time.
    fn first(&self, from: Instant, wanted: impl Fn(&Event) -> bool) -> Option<Instant> {
        let mut told = self.told.iter();
        told.find(|(at, event)| *at >= from && wanted(event))
            .map(|(at, _)| *at)
    }

    fn count(&self, from: Instant, wanted: impl Fn(&Event) -> bool) -> usize {
        let told = self.told.iter();
        told.filter(|(at, event)| *at >= from && wanted(event))
            .count()
    }
}

/// Speech that did not arrive: the packets in a row, and when the first and the last were sent.
#[derive(Debug, Clone, Copy)]
struct Gap {
    packets: u32,
    first: Instant,
    last: Instant,
}

impl Gap {
    fn length(self) -> Duration {
        PACKET * self.packets
    }
}

fn gaps(sent: &[Sent], heard: &[&Heard]) -> Vec<Gap> {
    let arrived: BTreeSet<u64> = heard.iter().map(|h| h.sequence).collect();
    let mut gaps: Vec<Gap> = vec![];
    let mut open = false;
    for packet in sent {
        let missing = !arrived.contains(&packet.sequence);
        match gaps.last_mut() {
            Some(gap) if missing && open => {
                gap.packets += 1;
                gap.last = packet.at;
            }
            _ if missing => gaps.push(Gap {
                packets: 1,
                first: packet.at,
                last: packet.at,
            }),
            _ => {}
        }
        open = missing;
    }
    gaps
}

/// Holds the call and checks it. Prints the gaps, for `--nocapture`.
pub fn hold(server: &Server, case: &Case) {
    let [at_first, at_last] = case.routes;
    // Each a proxy of their own, so that its log is about one person.
    let proxies = ["anna", "carl"].map(|_| {
        Proxy::start(Config {
            up: Some(case.network()),
            down: Some(case.network()),
            ..Config::local(server.address)
        })
        .unwrap()
    });
    let behind = |proxy: &Proxy| Server {
        address: proxy.listen,
        password: server.password.clone(),
    };
    let mut people = [
        Person::new(&behind(&proxies[0]), "anna", false, at_first),
        Person::new(server, "ben", false, Route::Udp),
        Person::new(&behind(&proxies[1]), "carl", true, at_first),
    ];
    // Before the change everybody hears everybody.
    let deadline = Instant::now() + SOON;
    loop {
        people.iter_mut().for_each(Person::look);
        let [anna, ben, carl] = &people;
        let ways = [anna.hears_over("ben"), carl.hears_over("ben")];
        if ways == [Some(at_first); 2] && ben.hears_over("anna").is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "{}: {ways:?}", case.name);
        thread::sleep(Duration::from_millis(1));
    }
    // The server can still go back to the tunnel once, right after the login.
    let settled = Instant::now() + Duration::from_secs(1);
    while Instant::now() < settled {
        people.iter_mut().for_each(Person::look);
        thread::sleep(Duration::from_millis(1));
    }

    let lead = Duration::from_millis(100);
    let start = proxies.each_ref().map(|proxy| proxy.begin(lead).unwrap())[0];
    let at = |ms| start + Duration::from_millis(ms);
    while Instant::now() < at(case.length) {
        let pause = at(case.pause.start)..at(case.pause.end);
        let talking = !pause.contains(&Instant::now());
        for person in &mut people[..2] {
            person.speaker.talking.store(talking, Ordering::Relaxed);
        }
        people.iter_mut().for_each(Person::look);
        thread::sleep(Duration::from_millis(1));
    }

    // Everything that was sent up to now had time to arrive.
    let end = Instant::now() - Duration::from_millis(500);
    let [anna, ben, carl] = &people;
    check_mute(case, &proxies[1], [anna, ben], carl);
    for person in [anna, carl] {
        check_connection(case, person, start, at(case.change));
    }
    let [anna, ben, carl] = people;
    let (from_anna, from_ben) = (anna.speaker.stop(), ben.speaker.stop());
    carl.speaker.stop();
    let ways = [
        ("anna", &from_anna, &ben.heard, &anna.told),
        ("ben", &from_ben, &anna.heard, &anna.told),
        ("ben", &from_ben, &carl.heard, &carl.told),
    ];
    let names = ["talker to others", "others to talker", "others to listener"];
    for ((speaker, sent, heard, told), name) in ways.into_iter().zip(names) {
        let sent: Vec<Sent> = sent
            .iter()
            .filter(|packet| (start..end).contains(&packet.at))
            .copied()
            .collect();
        let heard: Vec<&Heard> = heard.iter().filter(|h| h.speaker == speaker).collect();
        let gaps = gaps(&sent, &heard);
        let lengths: Vec<_> = gaps.iter().map(|gap| gap.length().as_secs_f64()).collect();
        println!("{} | {name} | gaps in s: {lengths:?}", case.name);
        let what = format!("{}, {name}: {gaps:?}, told {told:?}", case.name);
        assert!(case.gaps.contains(&gaps.len()), "{what}");
        let limits = std::iter::once(case.longest).chain(std::iter::repeat(FOR_RECONNECT));
        for (gap, limit) in gaps.iter().zip(limits) {
            assert!(gap.length() <= limit, "{what}");
        }
        // Nothing is lost silently: the program knows that it is offline, or hears during the gap that
        // UDP is dead.
        for gap in &gaps {
            let mut before = told.iter().rev().filter(|(at, _)| *at <= gap.first);
            let last = before
                .find(|(_, event)| matches!(event, Event::Offline { .. } | Event::Online { .. }));
            let offline = matches!(last, Some((_, Event::Offline { .. })));
            let during = gap.first..gap.last + Duration::from_secs(1);
            let heard = told.iter().any(|(at, event)| {
                let dead = matches!(event, Event::Route(Route::Tunnel) | Event::Offline { .. });
                dead && during.contains(at)
            });
            assert!(offline || heard, "nobody was told: {what}");
        }
        // Nothing comes twice, and the end of the call is as good as it was.
        let mut sequences: Vec<u64> = heard.iter().map(|h| h.sequence).collect();
        sequences.sort_unstable();
        assert!(sequences.is_sorted_by(|a, b| a < b), "{name}: twice");
        let last = end - Duration::from_secs(1)..end;
        let late: Vec<_> = heard.iter().filter(|h| last.contains(&h.at)).collect();
        assert!(late.len() >= 45, "{name}: {} packets", late.len());
        if speaker == "ben" {
            assert!(late.iter().all(|h| h.route == at_last), "{what}");
        }
    }
}

/// Item 9: nobody hears Carl, no speech of his leaves, and all see the mute, also after a reconnect.
fn check_mute(case: &Case, proxy: &Proxy, others: [&Person; 2], carl: &Person) {
    let now = carl.user.client.snapshot();
    assert_eq!(now.voice_blocked, Some(VoiceBlocked::SelfMuted));
    for person in others {
        assert_eq!(person.hears_over("carl"), None, "{}", case.name);
        // The server can still know his old connection, so look at the newest.
        let mut users = person.user.users.values().rev();
        let seen = users.find(|user| user.name == "carl").unwrap();
        assert!(seen.self_mute, "{}: {seen:?}", case.name);
    }
    for line in proxy.packets().lines().skip(1) {
        let fields: Vec<&str> = line.split(',').collect();
        let long = fields[3].parse::<usize>().unwrap() > LONGEST_PING;
        assert!(fields[1] == "down" || !long, "{}: {line}", case.name);
    }
}

fn check_connection(case: &Case, person: &Person, start: Instant, change: Instant) {
    let name = &person.user.name;
    let what = format!("{}, {name}: {:?}", case.name, person.told);
    let reconnects = person.count(start, |event| *event == Event::Connecting);
    assert_eq!(reconnects, case.reconnects, "{what}");
    let now = person.user.client.snapshot();
    assert_eq!(now.statistics.route, case.routes[1], "{what}");
    assert_eq!((now.voice_overflow, now.voice_late), (0, 0), "{what}");

    let after = |time: Option<Instant>| time.map(|time| (time - change).as_secs_f64());
    let tunnel = person.first(change, |e| *e == Event::Route(Route::Tunnel));
    let offline = person.first(change, |e| matches!(e, Event::Offline { .. }));
    let online = person.first(change, |e| matches!(e, Event::Online { .. }));
    let udp = person.first(change, |e| *e == Event::Route(Route::Udp));
    println!(
        "{} | {name} | tunnel {:.2?}, offline {:.2?}, online {:.2?}, UDP {:.2?} s after the change",
        case.name,
        after(tunnel),
        after(offline),
        after(online),
        after(udp),
    );
}
