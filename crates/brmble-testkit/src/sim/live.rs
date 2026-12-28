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
//! lost. TCP would send it again, so in reality some reports come later still.
//!
//! All talkers send at the same moments, and always in the same order. So when they share a line that is full, the last
//! one loses nearly everything. Real people are not that much in step.
//!
//! [`guard`]: super::guard

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::ops::Range;
use std::time::Duration;

use brmble_engine::codec::copies::Copier;
use brmble_engine::codec::{Encoder, EncoderConfig, Error, FRAME_SAMPLES, MAX_PACKET_BYTES};
use brmble_proto::crypt::CryptStats;

use super::guard::Copies;
use super::{Call, Delivery, Line, Packet, Queue, Speech, Talker, bits};
use crate::network::Network;

/// The bitrate of a packet and of its copy while copies are on.
const COPIES_BITRATE: u32 = 43_000;
/// How the client pings: over UDP while it talks and while it is silent, and over TCP.
const TALK_PING: Duration = Duration::from_millis(250);
const QUIET_PING: Duration = Duration::from_secs(1);
const TCP_PING: Duration = Duration::from_secs(5);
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
}

/// Where the packets of all talkers share a narrow line.
#[derive(Debug, Clone, Copy)]
pub enum Narrow {
    /// The talkers are in one house, and the server hears what gets lost.
    ToServer(Line),
    /// The listener has it. No talker can know.
    ToListener(Line),
}

/// A call that was talked.
pub struct Live {
    pub talkers: Vec<Talker>,
    deliveries: Vec<Delivery>,
    length: Duration,
    /// For each talker when copies were on.
    pub copies: Vec<Vec<Range<Duration>>>,
    /// For each talker the share of their packets that the server missed, in the last report and before that.
    pub reports: Vec<Vec<(Duration, f64)>>,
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
        assert_eq!(speech.units, 1, "only packets of 10 ms can carry a copy");
        let people: Result<Vec<Person>, Error> = (0..count)
            .map(|number| Person::new(speech, number, when))
            .collect();
        let mut people = people?;
        let mut way = Way {
            line: match narrow {
                Some(Narrow::ToServer(line)) => Some(Queue::new(line)),
                _ => None,
            },
            network,
        };
        let units = speech.length.as_millis() as usize / 10;
        let mut deliveries = Vec::new();
        for unit in 0..units {
            // A packet leaves when its last sample was recorded.
            let now = Duration::from_millis(10 * (unit as u64 + 1));
            for (talker, person) in people.iter_mut().enumerate() {
                person.hear_from_server(now, network);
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
                person.ping(now, &mut way);
            }
        }
        let length = Duration::from_millis(10 * units as u64);
        if let Some(Narrow::ToListener(line)) = narrow {
            deliveries.sort_by_key(|delivery| delivery.arrival);
            let mut queue = Queue::new(line);
            deliveries.retain_mut(|delivery| {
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
        };
        for mut person in people {
            person.note(length, false);
            live.copies.push(person.on);
            live.reports.push(person.reports);
            live.talkers.push(Talker {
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

/// From a talker to the server.
struct Way<'a> {
    line: Option<Queue>,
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
    server: Server,
    next_ping: Duration,
    next_tcp_ping: Duration,
    /// When a ping over TCP is at the server.
    asked: Option<Duration>,
    /// What is on its way back: when it comes, and how long the ping took.
    trips: Vec<(Duration, Duration)>,
    report: Option<(Duration, CryptStats)>,
    last_report: CryptStats,
    on: Vec<Range<Duration>>,
    on_since: Option<Duration>,
    reports: Vec<(Duration, f64)>,
}

impl Person {
    fn new(speech: &Speech, number: usize, when: When) -> Result<Person, Error> {
        let (audio, spurts) = speech.said_by(number);
        let start = APART * number as u32;
        Ok(Person {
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
            server: Server::default(),
            next_ping: start,
            next_tcp_ping: start,
            asked: None,
            trips: Vec::new(),
            report: None,
            last_report: CryptStats::default(),
            on: Vec::new(),
            on_since: None,
            reports: Vec::new(),
        })
    }

    fn hear_from_server(&mut self, now: Duration, network: &Network) {
        if let Some(at) = self.asked.take_if(|at| *at <= now) {
            let counted = self.server.count(at);
            self.report = Some((at + delay(network, at), counted));
        }
        self.trips.retain(|(arrival, trip)| {
            if *arrival <= now {
                self.copies.round_trip(*trip);
            }
            *arrival > now
        });
        if let Some((_, counted)) = self.report.take_if(|(at, _)| *at <= now) {
            self.copies.reported(now, counted);
            let last = std::mem::replace(&mut self.last_report, counted);
            let good = f64::from(counted.good - last.good);
            let lost = f64::from(counted.lost.saturating_sub(last.lost));
            self.reports.push((now, lost / (good + lost).max(1.0)));
        }
        let on = self.sends_copies();
        self.note(now, on);
    }

    fn sends_copies(&self) -> bool {
        match self.when {
            When::Never => false,
            When::Always => true,
            When::News | When::NewsWithoutGuard => self.copies.are_on(),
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
        let with_copies = self.sends_copies();
        let bitrate = self.config.bitrate;
        let config = EncoderConfig {
            bitrate: if with_copies {
                bitrate.min(COPIES_BITRATE)
            } else {
                bitrate
            },
            ..self.config
        };
        if config != *self.encoder.config() {
            self.encoder.configure(config)?;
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

    fn ping(&mut self, now: Duration, way: &mut Way<'_>) {
        if self.next_ping <= now {
            let speaks = self.packets.last().is_some_and(|last| last.sent == now);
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
        if self.next_tcp_ping <= now {
            self.next_tcp_ping = now + TCP_PING;
            let waits = way
                .line
                .as_ref()
                .map_or(Duration::ZERO, |line| line.wait(now));
            self.asked = Some(now + waits + delay(way.network, now));
        }
    }
}
