//! A client, a server and a line that loses and delays what the test says, on a virtual clock. The file of the client has
//! to have exactly that.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

use brmble_line::client::{Client, Counts, End};
use brmble_line::code::{Code, Secret};
use brmble_line::packet::{Answer, Key, Packet, Question, Trouble, open, seal};
use brmble_line::record::{Connection, Entry, LINE, Line, Mark, Record, Why, head};
use brmble_line::server::Server;

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

fn secs(count: u64) -> Duration {
    Duration::from_secs(count)
}

fn code(number: u8) -> Code {
    Code {
        number,
        secret: Secret::of([number + 1; 16]),
    }
}

fn address(port: u16) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 1), port)
}

/// How long a packet takes. `None` is lost.
type Fate = Box<dyn FnMut(Duration, u32) -> Option<Duration>>;

/// Something that goes on at a moment.
type Change = (Duration, Box<dyn FnOnce(&mut Rig)>);

struct Rig {
    now: Duration,
    server: Server,
    client: Client,
    key: Key,
    port: u16,
    there: Fate,
    back: Fate,
    /// Until then the client does nothing.
    asleep: Duration,
    /// Until then the server does nothing. What comes in should wait too.
    stands: Duration,
    /// Answers that the server cannot send.
    fails: fn(u32) -> bool,
    /// On their way: the direction, the port, the packet.
    under_way: BTreeMap<(Duration, u64), (bool, u16, Packet)>,
    count: u64,
    /// What the test did to each probe, by number.
    truth: BTreeMap<u32, (Option<Duration>, Option<Duration>)>,
    entries: Vec<Entry>,
    /// Everything that the client sent, and from where.
    sent: Vec<(Duration, u16, Packet)>,
    answers: usize,
}

fn always(delay: Duration) -> Fate {
    Box::new(move |_, _| Some(delay))
}

impl Rig {
    fn new(length: Duration) -> Self {
        let server = Server::new(&[code(2), code(5)], &[9; 32], 1_000_000, secs(6 * 3600));
        Self {
            now: secs(100),
            server,
            client: Client::new(&code(5), 77, length, secs(100)),
            key: Key::new(&code(5).secret),
            port: 1,
            there: always(ms(12)),
            back: always(ms(9)),
            asleep: Duration::ZERO,
            stands: Duration::ZERO,
            fails: |_| false,
            under_way: BTreeMap::new(),
            count: 0,
            truth: BTreeMap::new(),
            entries: Vec::new(),
            sent: Vec::new(),
            answers: 0,
        }
    }

    fn probe_of(&self, packet: &Packet) -> Option<u32> {
        match open(&self.key, packet) {
            Ok((_, Question::Probe(number))) => Some(number),
            _ => None,
        }
    }

    fn put(&mut self, delay: Option<Duration>, to_server: bool, port: u16, packet: Packet) {
        if let Some(delay) = delay {
            self.count += 1;
            let key = (self.now + delay, self.count);
            self.under_way.insert(key, (to_server, port, packet));
        }
    }

    /// Goes on in steps of 1 ms until the client is done.
    fn run(&mut self, mut changes: Vec<Change>) -> End {
        changes.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        loop {
            while changes.last().is_some_and(|(at, _)| *at <= self.now) {
                (changes.pop().unwrap().1)(self);
            }
            while let Some(entry) = self.under_way.first_entry() {
                if entry.key().0 > self.now {
                    break;
                }
                let (to_server, port, packet) = entry.remove();
                self.deliver(to_server, port, &packet);
            }
            if self.now >= self.stands {
                self.server.looks(self.now);
            }
            if self.now >= self.asleep && self.client.wakes(self.now) <= self.now {
                while let Some(packet) = self.client.send(self.now) {
                    self.sent.push((self.now, self.port, packet));
                    let number = self.probe_of(&packet).unwrap_or(u32::MAX);
                    let delay = (self.there)(self.now, number);
                    if number != u32::MAX {
                        self.truth.insert(number, (delay, None));
                    }
                    self.put(delay, true, self.port, packet);
                }
            }
            while let Some(entry) = self.client.entry() {
                self.entries.push(entry);
            }
            if let Some(end) = self.client.end() {
                return end;
            }
            self.now += ms(1);
            assert!(self.now < secs(7 * 3600), "it does not end");
        }
    }

    fn deliver(&mut self, to_server: bool, port: u16, packet: &Packet) {
        if !to_server {
            // A port that is not in use any more gets nothing, and neither does a computer that sleeps.
            if port == self.port && self.now >= self.asleep {
                self.client.receive(self.now, packet);
            }
            return;
        }
        if self.now < self.stands {
            // It waits until somebody reads it.
            let waits = self.stands - self.now;
            if let Some((Some(there), _)) = self
                .probe_of(packet)
                .and_then(|number| self.truth.get_mut(&number))
            {
                *there += waits;
            }
            self.put(Some(waits), true, port, *packet);
            return;
        }
        self.server.looks(self.now);
        let answer = self.server.receive(self.now, address(port), packet);
        if let Some(answer) = answer {
            self.answers += 1;
            let number = self.probe_of(packet).unwrap_or(u32::MAX);
            let mut delay = (self.back)(self.now, number);
            if (self.fails)(number) {
                self.server.not_sent();
                delay = None;
            }
            if let Some(truth) = self.truth.get_mut(&number) {
                truth.1 = delay;
            }
            self.put(delay, false, port, answer);
        }
    }

    fn lines(&self) -> impl Iterator<Item = &Line> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Line(line) => Some(&**line),
            Entry::Break { .. } => None,
        })
    }

    fn breaks(&self) -> Vec<(f64, f64)> {
        let breaks = self.entries.iter().filter_map(|entry| match entry {
            Entry::Break { at, length } => Some((*at, *length)),
            Entry::Line(_) => None,
        });
        breaks.collect()
    }

    /// Which line was being sent at this moment, if there was no break. It takes some seconds to begin if a hello gets
    /// lost.
    fn line_at(&self, moment: Duration) -> usize {
        let is_probe = |(.., packet): &&(Duration, u16, Packet)| self.probe_of(packet).is_some();
        let begun = self.sent.iter().find(is_probe).unwrap().0;
        (moment - begun).as_secs() as usize
    }

    /// The numbers of the lines that have this.
    fn with(&self, is: impl Fn(&Line) -> bool) -> Vec<usize> {
        let lines = self.lines().enumerate().filter(|(_, line)| is(line));
        lines.map(|(n, _)| n).collect()
    }

    /// What the lines should say by what the test did, and what the client counts of it.
    fn is_true(&self) {
        let mut seen = 0;
        let mut offsets = Vec::new();
        for (n, line) in self.lines().enumerate() {
            let of = |i: usize| self.truth.get(&((n * LINE + i) as u32));
            let both = |i: usize| of(i).and_then(|(there, back)| Some((*there)?).zip(*back));
            let least = |pick: fn((Duration, Duration)) -> Duration| {
                (0..LINE)
                    .filter_map(both)
                    .map(pick)
                    .min()
                    .unwrap_or_default()
            };
            let (there, back) = (least(|both| both.0), least(|both| both.1));
            if (0..LINE).any(|i| both(i).is_some()) {
                // The two clocks are not the same. What that adds to one way it takes from the other, always as much.
                let [up, down] = line.base;
                offsets.push(up - there.as_secs_f64() * 1e3);
                offsets.push(back.as_secs_f64() * 1e3 - down);
            }
            for i in 0..LINE {
                let after = |delay: Duration, least: Duration| {
                    Mark::After(((delay - least).as_millis() as u16).min(Mark::MOST))
                };
                let wanted = match of(i) {
                    None => (Mark::NotSent, Mark::NotSent),
                    Some((None, _)) => (Mark::Lost, Mark::NoAnswer),
                    Some((Some(_), None)) => (Mark::Came, Mark::Lost),
                    Some((Some(a), Some(b))) => (after(*a, there), after(*b, back)),
                };
                seen += usize::from(of(i).is_some());
                assert_eq!((line.there[i], line.back[i]), wanted, "line {n}, {i}");
            }
        }
        assert_eq!(seen, self.truth.len());
        let is_same = |offset: &f64| (offset - offsets[0]).abs() < 0.011;
        assert!(offsets.iter().all(is_same), "{offsets:?}");

        let mut counts = Counts {
            sent: self.truth.len() as u32,
            ..Counts::default()
        };
        for (n, line) in self.lines().enumerate() {
            if !line.why.losses_count() {
                counts.left_out += 1;
                continue;
            }
            for i in 0..LINE {
                if let Some((there, back)) = self.truth.get(&((n * LINE + i) as u32)) {
                    counts.counted += 1;
                    counts.lost_there += u32::from(there.is_none());
                    counts.lost_back += u32::from(there.is_some() && back.is_none());
                }
            }
        }
        assert_eq!(self.client.counts(), counts);
    }
}

/// The same numbers every time, from 0 to 1.
fn dice(mut state: u64) -> impl FnMut() -> f64 {
    move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Losses in pieces and delays that go up and down, with packets that overtake each other.
fn bad(seed: u64, loss: f64) -> Fate {
    let mut dice = dice(seed);
    let mut left = 0;
    Box::new(move |now, _| {
        if left == 0 && dice() < loss / 3.0 {
            left = 1 + (dice() * 5.0) as u32;
        }
        let wave = 30.0 * (1.0 + (now.as_secs_f64() / 7.0).sin());
        let delay = ms(5 + (wave + 25.0 * dice()) as u64);
        if left > 0 {
            left -= 1;
            return None;
        }
        Some(delay)
    })
}

#[test]
fn the_file_has_exactly_what_the_line_did() {
    let mut rig = Rig::new(secs(180));
    (rig.there, rig.back) = (bad(3, 0.06), bad(4, 0.02));
    assert_eq!(rig.run(vec![]), End::Whole);
    rig.is_true();
    assert_eq!((rig.truth.len(), rig.lines().count()), (18_000, 180));
    let counts = rig.client.counts();
    let lost = rig.truth.values().filter(|(there, _)| there.is_none());
    let lost_back = rig
        .truth
        .values()
        .filter(|(there, back)| there.is_some() && back.is_none());
    assert_eq!((counts.sent, counts.counted), (18_000, 18_000));
    assert_eq!(counts.lost_there as usize, lost.count());
    assert_eq!(counts.lost_back as usize, lost_back.count());
    assert!(
        counts.lost_there > 500 && counts.lost_back > 150,
        "{counts:?}"
    );
    assert!(rig.lines().all(|line| line.why == Why::default()));
    assert!(rig.answers <= rig.sent.len());

    // And so it is when the file is read again.
    let mut file = head(5, Connection::Wifi, rig.client.clock().unwrap());
    for entry in &rig.entries {
        file += &format!("{entry}\n");
    }
    let read = Record::parse(&file).unwrap();
    let marks = |entry: &Entry| match entry {
        Entry::Line(line) => Some((line.there, line.back)),
        Entry::Break { .. } => None,
    };
    let (read, had): (Vec<_>, Vec<_>) = (
        read.entries.iter().map(marks).collect(),
        rig.entries.iter().map(marks).collect(),
    );
    assert!(read == had);
}

/// Holds everything back for some time, every 20 s, and then lets it all go at once. Wi-Fi and phones do that.
fn stalls(length: Duration) -> Fate {
    Box::new(move |now, _| {
        let into = Duration::from_millis((now.as_millis() % 20_000) as u64);
        Some(
            ms(12)
                + (secs(7) + length).saturating_sub(into.max(secs(7))) * u32::from(into >= secs(7)),
        )
    })
}

/// Those are the seconds that say most about a line, so none of them may be thrown away as our own fault.
#[test]
fn what_comes_all_at_once_after_a_stall_counts() {
    for length in [ms(200), ms(600), ms(3_000), ms(9_000)] {
        for to_server in [true, false] {
            let mut rig = Rig::new(secs(100));
            match to_server {
                true => rig.there = stalls(length),
                false => rig.back = stalls(length),
            }
            assert_eq!(rig.run(vec![]), End::Whole);
            rig.is_true();
            let counts = rig.client.counts();
            assert_eq!((counts.lost_there, counts.lost_back), (0, 0), "{length:?}");
            assert!(
                rig.lines().all(|line| line.why == Why::default()),
                "{length:?}"
            );
        }
    }
}

/// Nothing gets through for so long, or only in one direction. What was lost on the way there is known afterwards,
/// also if the answers were gone for longer than one of them tells about.
#[test]
fn a_break_is_no_loss_and_nothing_is_forgotten() {
    for length in [2, 5, 60, 240] {
        for [no_there, no_back] in [[true, true], [true, false], [false, true]] {
            let mut rig = Rig::new(secs(120));
            let gap = secs(130)..secs(130 + length);
            let mut there = bad(5, 0.05);
            let gone = gap.clone();
            rig.there = Box::new(move |now, n| {
                let delay = there(now, n);
                delay.filter(|_| !(no_there && gone.contains(&now)))
            });
            let mut back = bad(6, 0.05);
            let gone = gap.clone();
            rig.back = Box::new(move |now, n| {
                let delay = back(now, n);
                delay.filter(|_| !(no_back && gone.contains(&now)))
            });
            let case = format!("{length} s, there {no_there}, back {no_back}");
            assert_eq!(rig.run(vec![]), End::Whole, "{case}");
            rig.is_true();
            let breaks = rig.breaks();
            // It takes some seconds to begin if a hello gets lost.
            let first = rig
                .sent
                .iter()
                .find(|(.., packet)| rig.probe_of(packet).is_some());
            let stops = 140.0 - first.unwrap().0.as_secs_f64();
            assert_eq!(breaks.len(), usize::from(length > 10), "{case}");
            for (at, long) in breaks {
                assert!((at - stops).abs() < 1.0, "{case}: {at}");
                // Each hello that gets lost takes a second more.
                let more = long - (length as f64 - 10.0);
                assert!((-2.0..4.0).contains(&more), "{case}: {long}");
            }
        }
    }
}

#[test]
fn it_goes_on_from_another_port() {
    let mut rig = Rig::new(secs(60));
    let other_port: Change = (secs(120), Box::new(|rig| rig.port = 2));
    assert_eq!(rig.run(vec![other_port]), End::Whole);
    // From the other port nothing is answered until the new address is proved, so those are lost there.
    let is_lost = |mark: &Mark| *mark == Mark::Lost;
    let there: Vec<bool> = rig
        .lines()
        .flat_map(|line| line.there)
        .map(|m| is_lost(&m))
        .collect();
    let count = there.iter().filter(|lost| **lost).count();
    assert!((990..=1010).contains(&count), "{count}");
    let first = there.iter().position(|lost| *lost).unwrap();
    assert!(there[first..first + count].iter().all(|lost| *lost));
    assert_eq!(rig.breaks().len(), 1);
}

#[test]
fn a_computer_that_sleeps_goes_on_afterwards() {
    for length in [3, 45, 600] {
        let mut rig = Rig::new(secs(60));
        let sleep: Change = (
            secs(120),
            Box::new(move |rig: &mut Rig| rig.asleep = rig.now + secs(length)),
        );
        assert_eq!(rig.run(vec![sleep]), End::Whole, "{length}");
        let sent: usize = rig.truth.len();
        assert!(sent > 5_900, "{sent}");
        // Everything that could still be under way.
        let stopped = rig.with(|line| line.why.client_stopped);
        assert!(stopped.is_sorted_by(|a, b| a + 1 == *b), "{stopped:?}");
        assert!(stopped.contains(&9) && stopped.contains(&19), "{stopped:?}");
        assert!(stopped.len() <= 15, "{length}: {stopped:?}");
        assert!(
            rig.lines()
                .filter(|line| line.why.losses_count())
                .all(|line| { line.there.iter().all(|mark| *mark != Mark::Lost) })
        );
        assert_eq!(rig.breaks().len(), usize::from(length > 10), "{length}");
    }
}

#[test]
fn it_says_why_it_ends() {
    // Nobody is there, or somebody without the code.
    let mut rig = Rig::new(secs(60));
    rig.there = Box::new(|_, _| None);
    assert_eq!(rig.run(vec![]), End::NoAnswer);
    assert_eq!(
        rig.sent.len(),
        10,
        "a stranger gets ten packets and no more"
    );
    let mut rig = Rig::new(secs(60));
    rig.client = Client::new(
        &Code {
            number: 5,
            secret: Secret::of([1; 16]),
        },
        1,
        secs(60),
        rig.now,
    );
    assert_eq!(rig.run(vec![]), End::NoAnswer);
    assert_eq!((rig.sent.len(), rig.answers), (10, 0));

    // The hour does not fit any more.
    let mut rig = Rig::new(secs(60));
    rig.now = secs(6 * 3600 - 3600);
    rig.client = Client::new(&code(5), 1, secs(60), rig.now);
    assert_eq!(rig.run(vec![]), End::No);

    // The connection goes away for good.
    let mut rig = Rig::new(secs(60));
    rig.there = Box::new(|now, _| (now < secs(120)).then_some(ms(5)));
    assert_eq!(rig.run(vec![]), End::Gone);
    assert_eq!(rig.lines().count(), 30);
    let sent = rig.sent.iter().filter(|(at, ..)| *at > secs(132)).count();
    assert!(sent <= 301, "{sent}");
    // What was sent in the last ten seconds is not known, and the file says so.
    let last = rig.lines().last().unwrap();
    assert!(last.there.contains(&Mark::Unknown));
    assert!(last.why.not_checked && rig.client.counts().lost_there == 0);
}

/// It is a hard end, also for somebody who measures.
#[test]
fn the_server_stops_when_it_said() {
    let mut rig = Rig::new(secs(3600));
    rig.server = Server::new(&[code(5)], &[9; 32], 0, secs(3700));
    rig.now = secs(1);
    rig.client = Client::new(&code(5), 1, secs(3600), rig.now);
    // A break that is too long to make up for.
    rig.there = Box::new(|now, _| (!(secs(60)..secs(260)).contains(&now)).then_some(ms(5)));
    assert_eq!(rig.run(vec![]), End::ServerStopped);
    assert!((3698..=3701).contains(&rig.now.as_secs()), "{:?}", rig.now);
    assert!(rig.server.is_over(secs(3700)));
    let lines = rig.lines().count();
    assert!((3480..=3520).contains(&lines), "{lines}");
}

/// The whole hour, as somebody at home would do it.
#[test]
fn an_hour_fits() {
    let mut rig = Rig::new(secs(3600));
    assert_eq!(rig.run(vec![]), End::Whole);
    assert_eq!((rig.truth.len(), rig.lines().count()), (360_000, 3_600));
    assert!(
        rig.server
            .receive(rig.now, address(1), &rig.sent[0].2)
            .is_none()
    );
    let news = rig.server.news(rig.now).join("\n") + &rig.server.news(rig.now).join("\n");
    assert!(
        news.contains("code 5: begins") && news.contains("360000 packets arrived"),
        "{news}"
    );
    assert!(!news.contains("192.0.2"), "{news}");
}

/// The answers do not know about it, because they were given before it came. And then the answer to it gets lost.
#[test]
fn what_comes_very_late_did_arrive() {
    let mut rig = Rig::new(secs(60));
    let late = [ms(400), ms(1_500), secs(4), ms(9_500)];
    rig.there = Box::new(move |_, n| {
        let is_late = n % 100 == 50;
        Some(if is_late {
            late[n as usize / 100 % 4]
        } else {
            ms(12)
        })
    });
    rig.back = Box::new(|_, n| (n % 100 != 50).then_some(ms(9)));
    assert_eq!(rig.run(vec![]), End::Whole);
    rig.is_true();
    let counts = rig.client.counts();
    assert_eq!((counts.lost_there, counts.lost_back), (0, 60));
}

/// Of these probes the server did not read ten, and it finds out a second later.
fn dropped_by_the_server(before: u64, probes: std::ops::Range<u32>, finds_out: Duration) -> Rig {
    let mut rig = Rig::new(secs(20));
    rig.server.set_dropped(Some(before));
    assert_eq!(probes.len(), 10);
    rig.there = Box::new(move |_, n| (!probes.contains(&n)).then_some(ms(12)));
    let count: Change = (
        finds_out,
        Box::new(move |rig| rig.server.set_dropped(Some(before + 10))),
    );
    assert_eq!(rig.run(vec![count]), End::Whole);
    rig.is_true();
    assert_eq!(rig.client.counts().lost_there, 0);
    rig
}

#[test]
fn what_the_server_did_not_read_is_never_the_line() {
    // In the middle, before the first answer, and so late that no probe follows.
    for (first, finds_out) in [
        (700, ms(107_900)),
        (0, ms(100_060)),
        (1_980, ms(120_900)),
        (1_990, ms(121_300)),
    ] {
        // At the start, after a long flood, and just before the count starts anew.
        for before in [0, 3_000_000_000, u64::from(u32::MAX) - 4] {
            let rig = dropped_by_the_server(before, first..first + 10, finds_out);
            let dropped = rig.with(|line| line.why.server_dropped);
            assert!(dropped.contains(&(first as usize / LINE)), "{first}");
            assert!(dropped.len() <= 15, "{first}: {dropped:?}");
        }
    }
}

#[test]
fn a_count_that_is_gone_is_no_zero() {
    for before in [None, Some(5)] {
        let mut rig = Rig::new(secs(40));
        rig.server.set_dropped(before);
        let gone: Change = (secs(120), Box::new(|rig| rig.server.set_dropped(None)));
        assert_eq!(rig.run(vec![gone]), End::Whole);
        let dropped = rig.with(|line| line.why.server_dropped);
        // A system without any count is only for tests.
        assert_eq!(dropped.contains(&19), before.is_some());
        assert!(dropped.len() <= 15, "{dropped:?}");
    }
}

/// The server answers all probes that arrive, and all questions about the others get lost.
#[test]
fn a_line_with_something_unknown_does_not_count() {
    let mut rig = Rig::new(secs(30));
    rig.there = Box::new(|_, n| (n % 200 != 50).then_some(ms(12)));
    rig.back = Box::new(|now, n| (now < secs(101) || n != u32::MAX).then_some(ms(9)));
    assert_eq!(rig.run(vec![]), End::Whole);
    let unknown = rig.with(|line| line.there.contains(&Mark::Unknown));
    assert_eq!(unknown.len(), 15);
    for (n, line) in rig.lines().enumerate() {
        assert!(!unknown.contains(&n) || line.why.not_checked, "line {n}");
    }
    // The others count, as far as there was an answer from late enough.
    let counts = rig.client.counts();
    assert!((800..=1_000).contains(&counts.counted), "{counts:?}");
}

/// It took a probe at the right moment, and stood still before the answer left. Only what it reads after that says so.
#[test]
fn an_answer_that_left_late_does_not_count_either() {
    let mut rig = Rig::new(secs(30));
    let last_of_a_line = 1_499;
    rig.back = Box::new(move |_, n| Some(ms(if n == last_of_a_line { 309 } else { 9 })));
    let stands: Change = (ms(115_045), Box::new(|rig| rig.stands = ms(115_344)));
    assert_eq!(rig.run(vec![stands]), End::Whole);
    rig.is_true();
    let slow = rig.with(|line| line.back.contains(&Mark::After(300)));
    assert_eq!(slow, [14]);
    let late = rig.with(|line| line.why.server_late);
    assert!(late.contains(&14) && late.len() <= 3, "{late:?}");
}

#[test]
fn what_the_server_could_not_send_is_never_the_line() {
    let mut rig = Rig::new(secs(30));
    rig.fails = |n| (1_500..1_505).contains(&n) || n == 2_999;
    assert_eq!(rig.run(vec![]), End::Whole);
    rig.is_true();
    let dropped = rig.with(|line| line.why.server_dropped);
    assert!(dropped.contains(&15) && dropped.contains(&29));
    assert_eq!(rig.client.counts().lost_back, 0);
    assert!(rig.client.counts().counted > 0);
}

/// All was sent, and the last answers come while the computer sleeps.
#[test]
fn sleep_at_the_end_is_no_loss() {
    let mut rig = Rig::new(secs(30));
    rig.back = always(ms(800));
    // The hellos take 0.8 s as well.
    let sleep: Change = (ms(131_700), Box::new(|rig| rig.asleep = secs(136)));
    assert_eq!(rig.run(vec![sleep]), End::Whole);
    assert_eq!(rig.line_at(ms(131_600)), 29);
    let lost = rig.with(|line| line.back.contains(&Mark::Lost));
    assert_eq!(lost, [29]);
    assert!(rig.lines().last().unwrap().why.client_stopped);
    assert_eq!(rig.client.counts().lost_back, 0);
}

/// There is an answer to everything but to what was asked after the last probes.
#[test]
fn without_the_last_word_of_the_server_the_end_does_not_count() {
    let mut rig = Rig::new(secs(30));
    rig.there = Box::new(|now, _| (now < ms(130_050)).then_some(ms(12)));
    assert_eq!(rig.run(vec![]), End::Whole);
    let not_checked = rig.with(|line| line.why.not_checked);
    assert_eq!(not_checked.last(), Some(&29));
    assert!((11..=13).contains(&not_checked.len()), "{not_checked:?}");
}

/// The time of arrival is from another thread, so it can be from before the last thing that was sent.
#[test]
fn an_answer_from_just_before_makes_no_trouble() {
    let mut client = Client::new(&code(5), 77, secs(60), secs(1));
    let answer = |answer: Answer| seal(&Key::new(&code(5).secret), 5, 77, &answer);
    let begin = answer(Answer::Begin {
        left: 4_500,
        clock: 0,
        trouble: Trouble::default(),
    });
    let mut now = secs(1);
    client.send(now).unwrap();
    client.receive(now, &begin);
    while client.is_connected() {
        now += ms(1);
        while client.send(now).is_some() {}
    }
    // Twice on the way, and the second one was held back for that long.
    client.receive(now - ms(15), &begin);
    assert!(client.is_connected());
    while client.send(now).is_some() {}
    assert!(client.entry().is_none());
}

/// What the server itself lost, or was too late for, is not the fault of the line.
/// It stands still for 6 s, and after the first 2 s there is no room for what still comes. All of that has to be ours.
#[test]
fn a_server_that_stood_still_explains_all_that_it_lost() {
    let mut rig = Rig::new(secs(40));
    rig.there = Box::new(|now, _| {
        let stands = secs(112)..secs(118);
        let gets_lost = now >= stands.start + secs(2) && now < stands.end;
        match stands.contains(&now) {
            // It answers one before it looks at the count.
            true if now < stands.start + ms(10) => Some(stands.end - now),
            true => (!gets_lost).then(|| stands.end + ms(2) - now),
            false => Some(ms(12)),
        }
    });
    let changes: Vec<Change> = vec![
        (secs(112) + ms(11), Box::new(|rig| rig.stands = secs(118))),
        (
            secs(118) + ms(1),
            Box::new(|rig| rig.server.set_dropped(Some(400))),
        ),
    ];
    assert_eq!(rig.run(changes), End::Whole);
    rig.is_true();
    assert_eq!(rig.client.counts().lost_there, 0);
    let lost = rig.lines().flat_map(|line| line.there);
    assert_eq!(lost.filter(|mark| *mark == Mark::Lost).count(), 400);
    for (n, line) in rig.lines().enumerate() {
        let has_lost = line.there.contains(&Mark::Lost);
        let is_late = line
            .there
            .iter()
            .any(|mark| matches!(mark, Mark::After(1..)));
        assert!(line.why.server_dropped || !has_lost, "line {n}");
        assert!(line.why.server_late || !is_late, "line {n}");
    }
    let good = rig.lines().filter(|line| line.why == Why::default());
    assert!(good.count() >= 20);
}

/// Only what could still be under way is in doubt, also if an answer that was overtaken comes with an older count.
#[test]
fn trouble_at_the_server_is_not_everywhere() {
    let mut rig = Rig::new(secs(60));
    (rig.there, rig.back) = (bad(7, 0.05), bad(8, 0.05));
    let changes: Vec<Change> = vec![
        (secs(130), Box::new(|rig| rig.server.set_dropped(Some(10)))),
        (secs(150), Box::new(|rig| rig.stands = ms(150_025))),
    ];
    assert_eq!(rig.run(changes), End::Whole);
    rig.is_true();
    let dropped = rig.with(|line| line.why.server_dropped);
    assert!(dropped.is_sorted_by(|a, b| a + 1 == *b), "{dropped:?}");
    let now = rig.line_at(secs(130));
    assert!(dropped.contains(&now) && dropped.contains(&(now - 11)));
    assert!(dropped.len() <= 15, "{dropped:?}");
    let late = rig.with(|line| line.why.server_late);
    let now = rig.line_at(secs(150));
    assert!(late.contains(&now) && late.len() <= 3, "{late:?}");
    assert!(
        rig.with(|line| line.why.server_limited || line.why.client_late)
            .is_empty()
    );
}
