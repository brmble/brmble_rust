//! Talkers who send copies while the server says that packets get lost. The client does not do this, see [`guard`].
//!
//! ```text
//! speech ─► encoder, copies ─► line ─► network ─► server ─► line ─► listener
//!              ▲                                    │
//!              └── how many packets arrived ◄───────┘   every 5 s, so late
//! ```
//!
//! The packets are the real ones here, with the copies inside them. Pings go the same way as the voice, so they wait
//! for it. The way back has the delay and the loss that the trace has at that moment. The ping over TCP never gets
//! lost. TCP would send it again, so in reality some reports come later still. In two things the client does more: it
//! pings at once when somebody speaks after a silence, and it asks over TCP earlier when pings get no answer.
//!
//! [`Live::talk`] lets all talkers send at the same moments, and always in the same order. So when they share a line
//! that is full, the last one loses nearly everything. Real people are not that much in step: with
//! [`Scene::own_clocks`] everybody has a begin and a clock of their own. Then they change places, but only over minutes.
//!
//! [`guard`]: super::guard

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::ops::Range;
use std::time::Duration;

use brmble_engine::capture::Format;
use brmble_engine::codec::copies::Copier;
use brmble_engine::codec::{Encoder, EncoderConfig, Error, FRAME_SAMPLES, MAX_PACKET_BYTES};
use brmble_proto::copies::{CopySwitch, Reported};
use brmble_proto::crypt::CryptStats;

use super::guard::Copies;
use super::{Call, Clock, Delivery, Line, Packet, Queue, Speech, Talker, bits};
use crate::network::Network;

/// The bitrate of a packet and of its copy while copies are on, if [`When`] does not say another.
const COPIES_BITRATE: u32 = 43_000;
/// How the client pings: over UDP while it talks and while it is silent, and over TCP.
const TALK_PING: Duration = Duration::from_millis(250);
const QUIET_PING: Duration = Duration::from_secs(1);
const TCP_PING: Duration = Duration::from_secs(5);
/// Instead of the number of a packet: it is time for a ping over UDP or over TCP.
const UDP_IS_DUE: usize = usize::MAX;
const TCP_IS_DUE: usize = usize::MAX - 1;
/// Bits of a ping over UDP: the headers, its type and the time.
const PING_BITS: f64 = 8.0 * 42.0;
/// Between two people who all begin to ping at another moment.
const APART: Duration = Duration::from_millis(1250);

/// When the talkers send copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Never,
    Always,
    /// While the server says that much gets lost, unless the guard finds that they do harm.
    News,
    /// The same without the guard, to see what that is for.
    NewsWithoutGuard,
    /// As the client does it: with [`CopySwitch`] and [`Format::WITH_COPIES`]. This passed the second exam of
    /// `compare/README.md`.
    Switch,
}

/// Where the packets of all talkers share a narrow line.
#[derive(Debug, Clone, Copy)]
pub enum Narrow {
    /// The talkers are in one house, and the server hears what gets lost.
    ToServer(Line),
    /// The listener has it. No talker can know.
    ToListener(Line),
}

/// Who talks, and over what.
pub struct Scene<'a> {
    /// For each talker their own.
    pub networks: Vec<&'a Network>,
    pub narrow: Option<Narrow>,
    pub when: When,
    /// Everybody began at another moment, and has a clock that runs a bit faster or slower.
    pub own_clocks: bool,
    /// A large file goes over the narrow line as well.
    pub upload: bool,
}

/// What a talker heard from the server once.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct News {
    pub at: Duration,
    /// Share of the packets that the server missed.
    pub lost: f64,
    /// Packets that it got and missed.
    pub counted: (u32, u32),
    /// Median and shortest round trip since the last time.
    pub trips: Option<(Duration, Duration)>,
    pub on: bool,
}

/// A call that was talked.
pub struct Live {
    pub talkers: Vec<Talker>,
    deliveries: Vec<Delivery>,
    length: Duration,
    /// For each talker when copies were on.
    pub copies: Vec<Vec<Range<Duration>>>,
    /// What the server told each talker.
    pub reports: Vec<Vec<News>>,
    /// How many packets of each talker the server got and missed in the whole call, pings too.
    pub counted: Vec<(u32, u32)>,
    /// How many packets with speech each talker made while copies were on.
    pub made_while_on: Vec<usize>,
}

impl Live {
    /// `count` people say `speech`. Packets have to be 10 ms long.
    pub fn talk(
        speech: &Speech,
        count: usize,
        network: &Network,
        narrow: Option<Narrow>,
        when: When,
    ) -> Result<Live, Error> {
        Self::play_scene(
            speech,
            &Scene {
                networks: vec![network; count],
                narrow,
                when,
                own_clocks: false,
                upload: false,
            },
        )
    }

    pub fn play_scene(speech: &Speech, scene: &Scene) -> Result<Live, Error> {
        assert_eq!(speech.units, 1, "only packets of 10 ms can carry a copy");
        let count = scene.networks.len();
        let people: Result<Vec<Person>, Error> = (0..count)
            .map(|number| {
                let mut person = Person::new(speech, number, scene.when)?;
                if scene.own_clocks {
                    person.clock = Clock::of_somebody(number);
                }
                Ok(person)
            })
            .collect();
        let mut people = people?;
        let mut line = match scene.narrow {
            Some(Narrow::ToServer(line)) => Some(Queue::new(line)),
            _ => None,
        };
        let mut upload = scene.upload.then(Upload::new);
        let units = speech.length.as_millis() as usize / 10;
        let mut deliveries = Vec::new();
        // A packet leaves when its last sample was recorded.
        let mut next: BinaryHeap<_> = people
            .iter()
            .enumerate()
            .map(|(talker, person)| Reverse((person.clock.moment(1), talker, 0)))
            .collect();
        if scene.own_clocks {
            // The timers of the pings have nothing to do with the sound card, nor with each other, as in the client:
            // `Session::next_timeout` is the first of the two.
            for (talker, person) in people.iter_mut().enumerate() {
                let begin = Clock::of_somebody(talker + 5).begin;
                person.next_ping += begin;
                person.next_tcp_ping += begin;
                for (first, kind) in [
                    (person.next_ping, UDP_IS_DUE),
                    (person.next_tcp_ping, TCP_IS_DUE),
                ] {
                    if first < speech.length {
                        next.push(Reverse((first, talker, kind)));
                    }
                }
            }
        }
        let mut length = Duration::ZERO;
        while let Some(Reverse((now, talker, unit))) = next.pop() {
            let person = &mut people[talker];
            if unit == UDP_IS_DUE || unit == TCP_IS_DUE {
                if let (Some(upload), Some(line)) = (&mut upload, &mut line) {
                    upload.go_on(line, now);
                }
                let mut way = Way {
                    line: line.as_mut(),
                    network: scene.networks[talker],
                };
                let again = if unit == UDP_IS_DUE {
                    person.ping_over_udp(now, &mut way);
                    person.next_ping
                } else {
                    person.ping_over_tcp(now, &way);
                    person.next_tcp_ping
                };
                if again < speech.length {
                    next.push(Reverse((again, talker, unit)));
                }
                continue;
            }
            length = now;
            if unit + 1 < units {
                next.push(Reverse((person.clock.moment(unit + 2), talker, unit + 1)));
            }
            if let (Some(upload), Some(line)) = (&mut upload, &mut line) {
                upload.go_on(line, now);
            }
            let mut way = Way {
                line: line.as_mut(),
                network: scene.networks[talker],
            };
            person.hear_from_server(now, way.network);
            if let Some(packet) = person.speak(unit, now)? {
                let sent = &person.packets[packet];
                let bits = bits(sent.sequence, sent.opus.len(), false);
                let arrivals = way.send(now, bits);
                person.server.expect(arrivals);
                deliveries.extend(arrivals.into_iter().flatten().map(|arrival| Delivery {
                    arrival,
                    talker,
                    packet,
                    copy: false,
                }));
            }
            if !scene.own_clocks {
                if person.next_ping <= now {
                    person.ping_over_udp(now, &mut way);
                }
                if person.next_tcp_ping <= now {
                    person.ping_over_tcp(now, &way);
                }
            }
        }
        if let Some(Narrow::ToListener(line)) = scene.narrow {
            deliveries.sort_by_key(|delivery| delivery.arrival);
            let mut queue = Queue::new(line);
            deliveries.retain_mut(|delivery| {
                if let Some(upload) = &mut upload {
                    upload.go_on(&mut queue, delivery.arrival);
                }
                let packet = &people[delivery.talker].packets[delivery.packet];
                let bits = bits(packet.sequence, packet.opus.len(), true);
                let waited = queue.pass(delivery.arrival, bits);
                delivery.arrival += waited.unwrap_or_default();
                waited.is_some()
            });
        }
        deliveries.sort_by_key(|delivery| delivery.arrival);
        let mut live = Live {
            talkers: Vec::new(),
            deliveries,
            length,
            copies: Vec::new(),
            reports: Vec::new(),
            counted: Vec::new(),
            made_while_on: Vec::new(),
        };
        for mut person in people {
            person.note(length, false);
            let came = person.server.count(Duration::MAX).good;
            live.counted.push((came, person.server.sent - came));
            live.made_while_on.push(person.made_while_on);
            live.copies.push(person.on);
            live.reports.push(person.reports);
            live.talkers.push(Talker {
                clock: person.clock,
                packets: person.packets,
                speech: person.audio,
                codec_delay: Talker::codec_delay(&person.encoder),
            });
        }
        Ok(live)
    }

    /// What reaches the listener.
    pub fn call(&self) -> Call<'_> {
        Call {
            talkers: &self.talkers,
            deliveries: self.deliveries.clone(),
            length: self.length,
        }
    }
}

/// One connection of TCP that always has more to send, by the rules of Reno. It fills the queue until something is
/// lost, then halves its window.
struct Upload {
    window: f64,
    threshold: f64,
    /// When the sender hears of a packet, and whether it was lost.
    flying: BinaryHeap<Reverse<(Duration, bool)>>,
    started: bool,
    /// Losses until then belong to one event.
    forgiven: Duration,
}

impl Upload {
    const PACKET: f64 = 8.0 * 1500.0;
    /// To a server further away and back, without the queue.
    const WAY: Duration = Duration::from_millis(30);

    fn new() -> Upload {
        Upload {
            window: 10.0,
            threshold: f64::MAX,
            flying: BinaryHeap::new(),
            started: false,
            forgiven: Duration::ZERO,
        }
    }

    fn fill(&mut self, line: &mut Queue, now: Duration) {
        while (self.flying.len() as f64) < self.window.floor().max(1.0) {
            let waits = line.wait(now);
            let sent = line.pass(now, Self::PACKET);
            let heard = now + sent.unwrap_or(waits) + Self::WAY;
            self.flying.push(Reverse((heard, sent.is_none())));
        }
    }

    fn go_on(&mut self, line: &mut Queue, until: Duration) {
        if !self.started {
            self.started = true;
            self.fill(line, Duration::ZERO);
        }
        while let Some(Reverse((at, lost))) = self.flying.peek().copied().filter(|n| n.0.0 <= until)
        {
            self.flying.pop();
            if !lost {
                self.window += if self.window < self.threshold {
                    1.0
                } else {
                    1.0 / self.window
                };
            } else if at > self.forgiven {
                self.window = (self.window / 2.0).max(1.0);
                self.threshold = self.window;
                self.forgiven = at + line.wait(at) + Self::WAY;
            }
            self.fill(line, at);
        }
    }
}

/// From a talker to the server.
struct Way<'a> {
    line: Option<&'a mut Queue>,
    network: &'a Network,
}

impl Way<'_> {
    /// When a packet arrives, or never, or twice.
    fn send(&mut self, now: Duration, bits: f64) -> [Option<Duration>; 2] {
        let waited = match &mut self.line {
            Some(line) => line.pass(now, bits),
            None => Some(Duration::ZERO),
        };
        let decision = self.network.decide(now.as_micros() as i64);
        let arrival = waited.filter(|_| !decision.lost);
        let arrival = arrival.map(|waited| now + waited + delay(self.network, now));
        [arrival, arrival.filter(|_| decision.duplicated)]
    }
}

fn delay(network: &Network, now: Duration) -> Duration {
    let decision = network.decide(now.as_micros() as i64);
    Duration::from_micros(decision.delay_us.max(0) as u64)
}

/// The server counts packets by their number, as `CryptState` does.
#[derive(Default)]
struct Server {
    /// Every packet has a number, pings as well.
    sent: u32,
    coming: BinaryHeap<Reverse<(Duration, u32)>>,
    newest: u32,
    counted: CryptStats,
}

impl Server {
    /// The next packet left, and arrives then. A second time does not count.
    fn expect(&mut self, arrivals: [Option<Duration>; 2]) {
        self.sent += 1;
        if let Some(arrival) = arrivals[0] {
            self.coming.push(Reverse((arrival, self.sent)));
        }
    }

    fn count(&mut self, until: Duration) -> CryptStats {
        while let Some(Reverse((arrival, number))) = self.coming.peek().copied() {
            if arrival > until {
                break;
            }
            self.coming.pop();
            self.counted.good += 1;
            if number > self.newest {
                self.counted.lost += number - self.newest - 1;
                self.newest = number;
            } else {
                self.counted.late += 1;
                self.counted.lost = self.counted.lost.saturating_sub(1);
            }
        }
        self.counted
    }
}

struct Person {
    clock: Clock,
    /// Round trips since the last report.
    fresh_trips: Vec<Duration>,
    audio: Vec<f32>,
    spurts: Vec<Range<usize>>,
    /// The first piece of speech that is not over.
    spurt: usize,
    encoder: Encoder,
    copier: Copier,
    config: EncoderConfig,
    packets: Vec<Packet>,
    when: When,
    copies: Copies,
    switch: CopySwitch,
    server: Server,
    next_ping: Duration,
    next_tcp_ping: Duration,
    /// The pings over TCP that are not at the server yet: when each left, and when it is there.
    asks: VecDeque<(Duration, Duration)>,
    /// What is on its way back: when it comes, and how long the ping took.
    trips: Vec<(Duration, Duration)>,
    /// The answers over TCP on their way back: when each is here, when we asked for it, and what it says.
    answers: VecDeque<(Duration, Duration, CryptStats)>,
    last_report: CryptStats,
    on: Vec<Range<Duration>>,
    on_since: Option<Duration>,
    made_while_on: usize,
    reports: Vec<News>,
}

/// A talker who says nothing and gets the answers of a real server.
pub(super) struct Listener(Person);

impl Listener {
    pub fn new() -> Result<Self, Error> {
        let nothing = Speech::new(vec![0.0; FRAME_SAMPLES], Duration::from_millis(10));
        Person::new(&nothing, 0, When::Switch).map(Self)
    }

    /// The answer is here at the first look after it came, as in every call.
    pub fn hear(&mut self, now: Duration, reported: &Reported) {
        let answer = (reported.answered, reported.asked, reported.counted);
        self.0.answers.push_back(answer);
        self.0.hear(now);
    }

    /// No call of the simulator has this: no TCP, no new keys and no new connection.
    pub fn begin_again(&mut self) {
        self.0.switch = CopySwitch::default();
    }

    pub fn sends_copies(&self, now: Duration) -> bool {
        self.0.sends_copies(now)
    }
}

impl Person {
    fn new(speech: &Speech, number: usize, when: When) -> Result<Person, Error> {
        let (audio, spurts) = speech.said_by(number);
        let start = APART * number as u32;
        Ok(Person {
            clock: Clock::default(),
            fresh_trips: Vec::new(),
            audio,
            spurts,
            spurt: 0,
            encoder: Encoder::new(speech.config)?,
            copier: Copier::default(),
            config: speech.config,
            packets: Vec::new(),
            when,
            copies: match when {
                When::NewsWithoutGuard => Copies::without_guard(),
                _ => Copies::default(),
            },
            switch: CopySwitch::default(),
            server: Server::default(),
            next_ping: start,
            next_tcp_ping: start,
            asks: VecDeque::new(),
            trips: Vec::new(),
            answers: VecDeque::new(),
            last_report: CryptStats::default(),
            on: Vec::new(),
            on_since: None,
            made_while_on: 0,
            reports: Vec::new(),
        })
    }

    fn hear_from_server(&mut self, now: Duration, network: &Network) {
        while let Some((asked, at)) = self.asks.front().copied().filter(|(_, at)| *at <= now) {
            self.asks.pop_front();
            let counted = self.server.count(at);
            // TCP keeps the order.
            let before = self.answers.back().map_or(Duration::ZERO, |(at, ..)| *at);
            let here = before.max(at + delay(network, at));
            self.answers.push_back((here, asked, counted));
        }
        self.hear(now);
    }

    /// Takes what is back by now.
    fn hear(&mut self, now: Duration) {
        self.trips.retain(|(arrival, trip)| {
            if *arrival <= now {
                self.copies.round_trip(*trip);
                self.fresh_trips.push(*trip);
            }
            *arrival > now
        });
        while let Some((_, asked, counted)) =
            self.answers.front().copied().filter(|(at, ..)| *at <= now)
        {
            self.answers.pop_front();
            self.copies.reported(now, counted);
            self.switch.reported(Reported {
                asked,
                answered: now,
                counted,
            });
            let last = std::mem::replace(&mut self.last_report, counted);
            // A real server can begin to count again.
            let good = f64::from(counted.good.saturating_sub(last.good));
            let lost = f64::from(counted.lost.saturating_sub(last.lost));
            let mut trips = std::mem::take(&mut self.fresh_trips);
            trips.sort_unstable();
            let middle = trips.get(trips.len() / 2);
            self.reports.push(News {
                at: now,
                lost: lost / (good + lost).max(1.0),
                counted: (good as u32, lost as u32),
                trips: middle.map(|middle| (*middle, trips[0])),
                on: self.sends_copies(now),
            });
        }
        let on = self.sends_copies(now);
        self.note(now, on);
    }

    fn sends_copies(&self, now: Duration) -> bool {
        match self.when {
            When::Never => false,
            When::Always => true,
            When::News | When::NewsWithoutGuard => self.copies.are_on(),
            When::Switch => self.switch.is_on(now),
        }
    }

    /// Keeps when copies were on.
    fn note(&mut self, now: Duration, on: bool) {
        match (self.on_since, on) {
            (None, true) => self.on_since = Some(now),
            (Some(since), false) => {
                self.on.push(since..now);
                self.on_since = None;
            }
            _ => {}
        }
    }

    /// Makes the packet of this unit of 10 ms and returns its number, if this one is speaking.
    fn speak(&mut self, unit: usize, now: Duration) -> Result<Option<usize>, Error> {
        while self.spurts.get(self.spurt).is_some_and(|s| s.end <= unit) {
            self.spurt += 1;
        }
        let Some(spurt) = self.spurts.get(self.spurt).filter(|s| s.contains(&unit)) else {
            return Ok(None);
        };
        let with_copies = self.sends_copies(now);
        self.made_while_on += usize::from(with_copies);
        let bitrate = self.config.bitrate;
        let config = EncoderConfig {
            bitrate: match self.when {
                _ if !with_copies => bitrate,
                When::Switch => bitrate.min(Format::WITH_COPIES.bitrate),
                _ => bitrate.min(COPIES_BITRATE),
            },
            ..self.config
        };
        if config != *self.encoder.config() {
            self.encoder.configure(config)?;
            if self.when == When::Switch {
                // The packets of before are twice as large, so their copies would make these too large.
                self.copier.forget();
            }
        }
        if unit == spurt.start {
            self.encoder.reset()?;
            self.copier.forget();
        }
        let sequence = unit as u64;
        let (mut buffer, mut room) = ([0; MAX_PACKET_BYTES], [0; MAX_PACKET_BYTES]);
        let audio = &self.audio[unit * FRAME_SAMPLES..(unit + 1) * FRAME_SAMPLES];
        let opus = self.encoder.encode(audio, &mut buffer)?;
        let with_copy = with_copies.then(|| self.copier.attach(sequence, opus, &mut room));
        self.packets.push(Packet {
            number: self.packets.len() as u64,
            sequence,
            units: 1,
            last: unit + 1 == spurt.end,
            opus: with_copy.flatten().unwrap_or(opus).to_vec(),
            sent: now,
        });
        self.copier.keep(sequence, opus);
        Ok(Some(self.packets.len() - 1))
    }

    fn ping_over_udp(&mut self, now: Duration, way: &mut Way<'_>) {
        let lately = Duration::from_millis(10);
        let speaks = self
            .packets
            .last()
            .is_some_and(|last| last.sent + lately > now);
        self.next_ping = now + if speaks { TALK_PING } else { QUIET_PING };
        let arrivals = way.send(now, PING_BITS);
        self.server.expect(arrivals);
        if let Some(arrival) = arrivals[0]
            && !way.network.decide(arrival.as_micros() as i64).lost
        {
            let back = arrival + delay(way.network, arrival);
            self.trips.push((back, back - now));
        }
    }

    /// The server answers it with how many packets it got.
    fn ping_over_tcp(&mut self, now: Duration, way: &Way<'_>) {
        self.next_tcp_ping = now + TCP_PING;
        let waits = way
            .line
            .as_ref()
            .map_or(Duration::ZERO, |line| line.wait(now));
        let before = self.asks.back().map_or(Duration::ZERO, |(_, at)| *at);
        let there = before.max(now + waits + delay(way.network, now));
        self.asks.push_back((now, there));
    }
}
