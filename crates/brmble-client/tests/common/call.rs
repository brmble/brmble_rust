//! A call of three people while the way of two of them to the server changes: N10 and N12 in
//! `docs/research/03-automated-audio-testing.md`, for the rules in document 01, section 3.4, items 6,
//! 7, 9 and 16.
//!
//! Anna talks and Carl is muted with an open microphone, each behind a network proxy with the same
//! trace. Ben talks and has a good network. So there are three ways for voice to get lost: from Anna
//! to Ben, from Ben to Anna, and from Ben to Carl, who sends nothing that could wake up the server.

use std::collections::{BTreeMap, BTreeSet};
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

/// Longest time until the client uses the tunnel after UDP died during a conversation: 1.1 s by the
/// rule, and a busy machine gets some more.
const UNTIL_TUNNEL: Duration = Duration::from_millis(1500);
/// Longest gap when TCP is gone as well for 2 s: the voice that then goes there shows that it broke,
/// and after that come a pause of 2 s and the login.
const UNTIL_RECONNECT: Duration = Duration::from_secs(5);
/// Longest gap when only the client reconnects, with a network that works. On this machine it can be
/// so quick that nothing is lost.
const FOR_RECONNECT: Duration = Duration::from_secs(1);
/// Longest time until voice takes UDP again once that can work: the two sides may first have to agree
/// about the nonce, and then answers have to come for 1.5 s.
const UNTIL_UDP: Duration = Duration::from_secs(5);
/// How late a packet may be when nothing holds it. A busy machine needs some of this.
const LATE: Duration = Duration::from_millis(300);
/// How long others may see somebody without a mute after a login. The server announces a user before
/// it can say that they are muted.
const NOT_MUTED: Duration = Duration::from_millis(100);

/// What happens to the network, and what must become of the call. Times count from the start of the
/// trace.
pub struct Case {
    pub name: &'static str,
    periods: Vec<Period>,
    /// When the network changes, in ms.
    change: u64,
    /// When UDP can work again in the same connection, in ms.
    restored: Option<u64>,
    /// Nobody talks in this time, in ms. That is when a client reconnects to get UDP back.
    pause: Range<u64>,
    length: u64,
    reconnect: Reconnect,
    /// How voice travels at the start and at the end.
    routes: [Route; 2],
    /// Gaps in each way of the voice, and how long the first may be.
    gaps: RangeInclusive<usize>,
    longest: Duration,
}

/// Whether Anna and Carl connect again, and when.
#[derive(Clone, Copy, PartialEq)]
enum Reconnect {
    Never,
    /// This long after UDP died, to get it back.
    ForUdp(Duration),
    /// Because TCP broke, this long after the change of the network at the earliest.
    TcpBroke(Duration),
}

/// With a pause in the call, and without one.
const FOR_UDP: Reconnect = Reconnect::ForUdp(Duration::from_secs(30));
const FOR_UDP_WITHOUT_PAUSE: Reconnect = Reconnect::ForUdp(Duration::from_secs(90));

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
            restored: None,
            pause: 0..0,
            // Past the moment for a reconnect, which would not help: UDP never worked here.
            length: 36_000,
            reconnect: Reconnect::Never,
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
            restored: Some(13_000),
            pause: 0..0,
            length: 20_000,
            reconnect: Reconnect::Never,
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
            restored: Some(45_000),
            pause: 12_000..40_000,
            length: 56_000,
            reconnect: FOR_UDP,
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
            restored: None,
            pause: 12_000..42_000,
            length: 46_000,
            reconnect: FOR_UDP,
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
            reconnect: FOR_UDP_WITHOUT_PAUSE,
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
            restored: None,
            pause: 0..0,
            length: 20_000,
            reconnect: Reconnect::TcpBroke(Duration::from_secs(2)),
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
    thread: JoinHandle<Spoken>,
}

/// What a speaker did, and whether this computer let him.
#[derive(Default)]
struct Spoken {
    sent: Vec<Sent>,
    /// The longest that his thread was behind.
    behind: Duration,
    /// He said nothing more after this. A full queue means that the network thread of the client was over
    /// 300 ms behind.
    refused: Option<(Instant, SendError)>,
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
            let (mut spoken, mut next, mut speaks) = (Spoken::default(), Instant::now(), false);
            for packet in 0.. {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                spoken.behind = spoken.behind.max(next.elapsed());
                let spoke = speaks;
                speaks = on.load(Ordering::Relaxed);
                if speaks || spoke {
                    let (at, sequence) = (Instant::now(), 2 * packet);
                    let opus = speech(&name, sequence);
                    if let Err(error) = sender.send(sequence, &opus, !speaks) {
                        // Or the test failed and took the client with it.
                        spoken.refused = Some((at, error));
                        break;
                    }
                    spoken.sent.push(Sent { at, sequence });
                }
                next += PACKET;
                thread::sleep(next.saturating_duration_since(Instant::now()));
            }
            spoken
        });
        Self {
            talking,
            stopped,
            thread,
        }
    }

    fn stop(self) -> Spoken {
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
    /// Everything that the program was told. What came before the call has the time of the first look.
    told: Vec<(Instant, Event)>,
    /// When a datagram came that did not decrypt.
    damaged: Vec<Instant>,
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
            damaged: vec![],
        }
    }

    fn look(&mut self) {
        self.user.catch_up();
        let new = self.user.seen[self.told.len()..].iter().cloned();
        let now = Instant::now();
        self.told.extend(new.map(|event| (now, event)));
        let damaged = self.user.client.snapshot().statistics.dropped.undecryptable;
        self.damaged.resize(damaged as usize, now);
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

/// Speech that never arrived: the packets in a row, and when the first and the last were sent.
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

    /// For every packet of the gap the listener got a datagram that did not decrypt.
    fn is_damage(&self, undecryptable: &[Instant]) -> bool {
        let time = self.first..self.last + Duration::from_millis(100);
        let came = undecryptable.iter().filter(|at| time.contains(*at));
        came.count() >= self.packets as usize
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

/// What the listener notices, also of speech that was not lost but came late.
#[derive(Debug, Default, PartialEq)]
struct Waits {
    /// Longest time without new speech while the other was talking.
    silence: Duration,
    /// The packet that took longest.
    latest: Duration,
}

fn waits(sent: &[Sent], heard: &[&Heard]) -> Waits {
    let sent_at: BTreeMap<u64, Instant> = sent.iter().map(|s| (s.sequence, s.at)).collect();
    let mut arrivals: Vec<(Instant, u64)> = heard
        .iter()
        .filter(|h| sent_at.contains_key(&h.sequence))
        .map(|h| (h.at, h.sequence))
        .collect();
    arrivals.sort_unstable();
    let late = arrivals.iter().map(|(at, sequence)| {
        // The clocks of two clients are read at slightly different moments.
        at.saturating_duration_since(sent_at[sequence])
    });
    let latest = late.max().unwrap_or_default();

    // Every packet that says something newer than all before it ends a silence.
    let mut newest = None;
    arrivals.retain(|(_, sequence)| newest.replace(*sequence).is_none_or(|n| n < *sequence));
    // From one packet to the next is talking, unless there is a pause between them.
    let talking = sent.windows(2).map(|pair| (pair[0].at, pair[1].at));
    let talking: Vec<_> = talking.filter(|(a, b)| *b - *a < PACKET * 10).collect();
    let (Some(first), Some(last)) = (sent.first(), sent.last()) else {
        return Waits::default();
    };
    let times = arrivals.iter().map(|(at, _)| *at);
    let times: Vec<_> = [first.at]
        .into_iter()
        .chain(times)
        .chain([last.at])
        .collect();
    let silences = times.windows(2).map(|pair| {
        let spoken = talking.iter().map(|(from, to)| {
            let (from, to) = (*from.max(&pair[0]), *to.min(&pair[1]));
            to.saturating_duration_since(from)
        });
        spoken.sum()
    });
    Waits {
        silence: silences.max().unwrap_or_default(),
        latest,
    }
}

/// Holds the call and checks it. Prints what was lost and how long it took, for `--nocapture`.
///
/// Returns how many packets the server damaged. Mumble 1.5.939 sends UDP from two threads that share
/// one buffer (`ebuffer` in `Server::sendMessage`): voice from the tunnel on one, and the answers to
/// pings on the other. Sometimes that ruins a packet. The listener gets it and cannot decrypt it, so
/// it is not a gap that our client made.
pub fn hold(server: &Server, case: &Case) -> usize {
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
    check_mute(case, [anna, ben], carl);
    let always = start..start + Duration::from_secs(3600);
    let from_carl = speech_over_udp(&proxies[1], start, &always);
    assert_eq!(from_carl, 0, "{}: speech of carl", case.name);
    let tunnels = [anna, carl].map(|person| check_connection(case, person, start, end));
    let [anna, ben, carl] = people;
    let (from_anna, from_ben) = (anna.speaker.stop(), ben.speaker.stop());
    carl.speaker.stop();

    // Only Ben has a good network, so only for him this is the work of the server.
    let ways = [
        (
            "anna",
            &from_anna,
            &ben.heard,
            &anna.told,
            &tunnels[0],
            &ben.damaged[..],
        ),
        ("ben", &from_ben, &anna.heard, &anna.told, &tunnels[0], &[]),
        ("ben", &from_ben, &carl.heard, &carl.told, &tunnels[1], &[]),
    ];
    let mut damaged = 0;
    let names = ["talker to others", "others to talker", "others to listener"];
    for ((speaker, spoken, heard, told, tunnel, undecryptable), name) in ways.into_iter().zip(names)
    {
        let mut sent = during(&spoken.sent, &(start..end));
        let mut busy = format!("the speaker was {:.0?} behind", spoken.behind);
        if let Some((at, error)) = spoken.refused {
            let before = end.saturating_duration_since(at);
            busy += &format!(" and stopped {before:.1?} before the end, because {error}");
        }
        let heard: Vec<&Heard> = heard.iter().filter(|h| h.speaker == speaker).collect();
        let waits = waits(&sent, &heard);
        let (ruined, gaps): (Vec<Gap>, Vec<Gap>) = gaps(&sent, &heard)
            .into_iter()
            .partition(|gap| gap.is_damage(undecryptable));
        sent.retain(|packet| {
            let mut ruined = ruined.iter();
            !ruined.any(|gap| (gap.first..=gap.last).contains(&packet.at))
        });
        let ruined: u32 = ruined.iter().map(|gap| gap.packets).sum();
        damaged += ruined as usize;
        let lengths: Vec<_> = gaps.iter().map(|gap| gap.length().as_secs_f64()).collect();
        println!(
            "{} | {name} | lost {lengths:?} s, silence {:.2?}, latest {:.2?}, {ruined} damaged, {busy}",
            case.name, waits.silence, waits.latest
        );
        let what = format!(
            "{}, {name}: {busy}: {gaps:?} {waits:?}, told {told:?}",
            case.name
        );
        assert!(case.gaps.contains(&gaps.len()), "{what}");
        let limits = std::iter::once(case.longest).chain(std::iter::repeat(FOR_RECONNECT));
        for (gap, limit) in gaps.iter().zip(limits) {
            assert!(gap.length() <= limit, "{what}");
        }
        assert!(waits.silence <= case.longest + LATE, "{what}");
        assert!(waits.latest <= LATE, "{what}");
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

        // Nothing comes twice, and speech really goes through TCP while UDP is dead.
        let mut sequences: Vec<u64> = heard.iter().map(|h| h.sequence).collect();
        sequences.sort_unstable();
        assert!(sequences.is_sorted_by(|a, b| a < b), "{name}: twice");
        let routes = |time: &Range<Instant>| {
            let sent = during(&sent, time);
            let wanted: BTreeSet<u64> = sent.iter().map(|s| s.sequence).collect();
            let heard = heard.iter().filter(|h| wanted.contains(&h.sequence));
            let routes: Vec<Route> = if speaker == "anna" {
                // Ben is not behind a proxy. How Anna sent it is in the log of hers.
                // The times of the two can differ by a packet at either end.
                let udp = match speech_over_udp(&proxies[0], start, time) {
                    0 => 0,
                    some => some + 2,
                };
                let over_udp = |i| if i < udp { Route::Udp } else { Route::Tunnel };
                (0..heard.count()).map(over_udp).collect()
            } else {
                heard.map(|h| h.route).collect()
            };
            (sent.len(), routes)
        };
        if let Some(tunnel) = tunnel {
            let (sent, routes) = routes(tunnel);
            assert!(sent >= 100, "only {sent} packets in the tunnel: {what}");
            assert_eq!(routes, vec![Route::Tunnel; sent], "{what}");
        }
        let (sent, routes) = routes(&(end - Duration::from_secs(1)..end));
        assert!(sent >= 45, "{sent} packets at the end: {what}");
        assert_eq!(routes, vec![at_last; sent], "{what}");
    }
    damaged
}

fn during(sent: &[Sent], time: &Range<Instant>) -> Vec<Sent> {
    let sent = sent.iter().filter(|packet| time.contains(&packet.at));
    sent.copied().collect()
}

/// Packets of speech that somebody sent over UDP, whether they arrived or not.
fn speech_over_udp(proxy: &Proxy, start: Instant, time: &Range<Instant>) -> usize {
    let log = proxy.packets();
    let sent = log.lines().skip(1).filter(|line| {
        let fields: Vec<&str> = line.split(',').collect();
        let ms: f64 = fields[0].parse().unwrap();
        let bytes: usize = fields[3].parse().unwrap();
        let at = start + Duration::from_secs_f64(ms.max(0.0) / 1000.0);
        fields[1] == "up" && bytes > LONGEST_PING && time.contains(&at)
    });
    sent.count()
}

/// Item 9: nobody hears Carl, no speech of his leaves, and all see the mute, also after a reconnect.
fn check_mute(case: &Case, others: [&Person; 2], carl: &Person) {
    let now = carl.user.client.snapshot();
    assert_eq!(now.voice_blocked, Some(VoiceBlocked::SelfMuted));
    for person in others {
        assert_eq!(person.hears_over("carl"), None, "{}", case.name);
        let sessions = mutes(&person.told, "carl");
        let what = format!("{}, {} sees {sessions:?}", case.name, person.user.name);
        // Once muted, always muted.
        let on = |states: &Vec<(Instant, bool)>| states.is_sorted_by_key(|(_, mute)| *mute);
        assert!(sessions.iter().all(on), "{what}");
        assert!(sessions.last().expect(&what).last().unwrap().1, "{what}");
        if person.user.name != "ben" {
            continue; // Anna can go offline herself while Carl comes back.
        }
        let logins = 1 + usize::from(case.reconnect != Reconnect::Never);
        assert_eq!(sessions.len(), logins, "{what}");
        for states in &sessions {
            let muted = states.iter().find(|(_, mute)| *mute).expect(&what);
            let without = muted.0 - states[0].0;
            println!(
                "{} | {} sees carl without a mute for {without:.2?}",
                case.name, person.user.name
            );
            assert!(without <= NOT_MUTED, "{what}");
        }
    }
}

/// What somebody was told about the mute of this user, for each session of theirs.
fn mutes(told: &[(Instant, Event)], name: &str) -> Vec<Vec<(Instant, bool)>> {
    let mut sessions: Vec<Vec<(Instant, bool)>> = vec![];
    let mut open: BTreeMap<u32, usize> = BTreeMap::new();
    for (at, event) in told {
        match event {
            Event::User { session, user } if user.name == name => {
                let index = *open.entry(*session).or_insert_with(|| {
                    sessions.push(vec![]);
                    sessions.len() - 1
                });
                sessions[index].push((*at, user.self_mute));
            }
            // The server can use the number again for somebody else.
            Event::UserLeft(session) => {
                open.remove(session);
            }
            Event::Offline { .. } => open.clear(),
            _ => {}
        }
    }
    sessions
}

/// Whether the client does what the rules say, and when. Returns the time in which all voice has to
/// go through the tunnel, if there is one.
fn check_connection(
    case: &Case,
    person: &Person,
    start: Instant,
    end: Instant,
) -> Option<Range<Instant>> {
    let name = &person.user.name;
    let change = start + Duration::from_millis(case.change);
    let what = format!("{}, {name}: {:?}", case.name, person.told);
    let reconnects = person.count(start, |event| *event == Event::Connecting);
    let expected = usize::from(case.reconnect != Reconnect::Never);
    assert_eq!(reconnects, expected, "{what}");
    let now = person.user.client.snapshot();
    assert_eq!(now.statistics.route, case.routes[1], "{what}");
    assert_eq!((now.voice_overflow, now.voice_late), (0, 0), "{what}");

    let tunnel = person.first(change, |e| *e == Event::Route(Route::Tunnel));
    let offline = person.first(change, |e| matches!(e, Event::Offline { .. }));
    let online = person.first(change, |e| matches!(e, Event::Online { .. }));
    let udp = person.first(change, |e| *e == Event::Route(Route::Udp));
    let after = |time: Option<Instant>| time.map(|time| (time - change).as_secs_f64());
    println!(
        "{} | {name} | tunnel {:.2?}, offline {:.2?}, online {:.2?}, UDP {:.2?} s after the change",
        case.name,
        after(tunnel),
        after(offline),
        after(online),
        after(udp),
    );

    // Leaves UDP when it is dead.
    let dead = match (case.routes[0], case.reconnect) {
        (Route::Tunnel, _) => {
            assert_eq!((tunnel, udp), (None, None), "{what}");
            return Some(start..end);
        }
        (Route::Udp, Reconnect::TcpBroke(earliest)) => {
            // There is no tunnel either, so the client only has to notice that.
            let time = offline.expect(&what) - change;
            assert!(time >= earliest, "{what}");
            assert!(time <= earliest + UNTIL_TUNNEL, "{what}");
            None
        }
        (Route::Udp, _) => {
            let time = tunnel.expect(&what);
            assert!(time - change <= UNTIL_TUNNEL, "{what}");
            Some(time)
        }
    };
    // Reconnects at the time of the rule and for the reason of the rule.
    let reasons = person.told.iter().filter_map(|(at, event)| match event {
        Event::Offline { reason, .. } if *at >= change => Some(reason),
        _ => None,
    });
    let reasons: Vec<_> = reasons.collect();
    match case.reconnect {
        Reconnect::Never => assert_eq!(reasons, [] as [&OfflineReason; 0], "{what}"),
        Reconnect::TcpBroke(_) => assert_eq!(reasons, [&OfflineReason::ConnectionLost], "{what}"),
        Reconnect::ForUdp(wait) => {
            assert_eq!(reasons, [&OfflineReason::RestoringUdp], "{what}");
            let waited = offline.unwrap() - dead.unwrap();
            let rule = wait - Duration::from_millis(100)..wait + Duration::from_secs(1);
            assert!(rule.contains(&waited), "after {waited:?}: {what}");
        }
    }
    // Back to UDP as soon as that can work, and not before.
    let restored = case.restored.map(|ms| start + Duration::from_millis(ms));
    let possible = restored.max(online).unwrap();
    let back = udp.expect(&what);
    assert!(back >= possible && back <= possible + UNTIL_UDP, "{what}");
    // What was already on its way at a change may take either route.
    let settle = Duration::from_millis(200);
    let until = offline.unwrap_or(restored.unwrap_or(end));
    dead.map(|time| time + settle..until - settle)
}

/// Only a packet that came and did not decrypt is excused, and only one for each.
#[test]
fn damage_needs_a_datagram_of_its_own() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let gap = |packets: u32| Gap {
        packets,
        first: at(1000),
        last: at(1000) + PACKET * (packets - 1),
    };
    assert!(!gap(1).is_damage(&[]));
    assert!(!gap(1).is_damage(&[at(900), at(1200)]));
    assert!(gap(1).is_damage(&[at(1005)]));
    assert!(!gap(2).is_damage(&[at(1005)]));
    assert!(gap(2).is_damage(&[at(1005), at(1025)]));
}

/// Speech that comes in one burst is not lost, but the listener has to wait for it.
#[test]
fn waits_count_silence_and_lateness() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    // A second of speech, a pause of a second, and another second.
    let times = (0..50).chain(100..150);
    let sent: Vec<Sent> = times
        .map(|n| Sent {
            at: at(20 * n),
            sequence: n,
        })
        .collect();
    let arrive = |when: &dyn Fn(u64) -> Option<u64>| {
        let heard: Vec<Heard> = sent
            .iter()
            .filter_map(|packet| {
                Some(Heard {
                    at: at(when(packet.sequence)?),
                    speaker: "anna".into(),
                    sequence: packet.sequence,
                    route: Route::Udp,
                })
            })
            .collect();
        let heard: Vec<&Heard> = heard.iter().collect();
        let waits = waits(&sent, &heard);
        let ms = |time: Duration| time.as_millis() as u64;
        (
            gaps(&sent, &heard).len(),
            ms(waits.silence),
            ms(waits.latest),
        )
    };
    assert_eq!(arrive(&|n| Some(20 * n + 5)), (0, 20, 5));
    // Held from 200 to 700 ms, and then all at once.
    let held = |n: u64| if (10..35).contains(&n) { 700 } else { 20 * n };
    assert_eq!(arrive(&|n| Some(held(n))), (0, 520, 500));
    // The same packets lost.
    let lost = |n: u64| (!(10..35).contains(&n)).then_some(20 * n);
    assert_eq!(arrive(&lost), (1, 520, 0));
    // The pause does not count, also not when the speech before it is lost.
    let lost = |n: u64| (!(40..50).contains(&n)).then_some(20 * n);
    assert_eq!(arrive(&lost), (1, 200, 0));
}
