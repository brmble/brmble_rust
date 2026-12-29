//! A call on a virtual clock: an hour in seconds, and every time the same.
//!
//! ```text
//! speech ─► talkers ─► network ─► receiver ─► device ─► sound, log, report
//!           encoder    trace      engine      callbacks
//! ```
//!
//! The talkers can be perfect, for tests of the receiving side ([`Speech`]), or speak into a virtual
//! microphone with our own sending side behind it ([`record`]).
//!
//! [`Call`] holds the packets with their times of arrival. Any [`Receiver`] can play it, so
//! different jitter buffers meet exactly the same packets at exactly the same moments.
//!
//! The clock of the talkers is the true time. The device of the listener can run faster or slower,
//! call back in blocks of any size, and be late.

mod brmble;
pub(crate) mod device;
mod guard;
mod live;
mod log;
mod microphone;
mod mumble;
mod neteq;
mod replay;
mod sound;
mod speex;
mod talk;

use std::time::Duration;

use brmble_engine::codec::SAMPLE_RATE;

use crate::network::Network;

pub use brmble::{Brmble, CopyWait};
pub use device::{Blocks, Device};
pub use live::{Live, Narrow, News, Scene, When};
pub use log::{Kind, Log, Percentiles, Report};
pub use microphone::{Act, Microphone, Recording, Sent, record};
pub use mumble::Mumble;
pub use neteq::NetEq;
pub use replay::{Replay, Switched};
pub use sound::{read_wav, write_wav};
pub use talk::{Clock, Packet, Speech, Talker, spurts};

/// Something that turns packets into sound: a jitter buffer with a decoder, for any number of
/// talkers.
pub trait Receiver {
    /// How long before the device takes them the samples are made.
    fn lead(&self) -> Duration {
        Duration::ZERO
    }

    /// A packet comes in.
    fn insert(&mut self, talker: usize, packet: &Packet, arrival: Duration);

    /// A lost packet comes in after all, as a copy inside another packet. Whoever does not know about copies
    /// does not notice it.
    fn insert_copy(&mut self, _talker: usize, _packet: &Packet) {}

    /// Makes the next `out.len()` samples at `now`, and tells the log what they are.
    fn render(&mut self, out: &mut [f32], now: Duration, log: &mut Log);
}

/// A packet that got through, with its time.
#[derive(Debug, Clone, Copy)]
struct Delivery {
    arrival: Duration,
    talker: usize,
    packet: usize,
    /// It is a copy in a later packet.
    copy: bool,
}

/// What the sender adds to its packets, and the line that they all share. Several talkers share the line to a
/// listener, and one has the line to the server.
#[derive(Debug, Clone, Default)]
pub struct Sending {
    /// Every packet also carries the packets that are so many before it. There is no such format yet: a lost
    /// packet just comes in together with the first packet that carries it.
    pub copies: Vec<usize>,
    pub line: Option<Line>,
}

/// A narrow part of the way, where packets wait for each other. The loss of a trace does not depend on what is
/// sent. This does.
#[derive(Debug, Clone, Copy)]
pub struct Line {
    /// Bits per second.
    pub rate: f64,
    /// A packet that would have to wait longer than this is lost.
    pub queue: Duration,
}

/// The line with the packets that wait for it.
#[derive(Debug, Clone, Copy)]
struct Queue {
    line: Line,
    /// When it is free again, in seconds.
    free: f64,
}

impl Queue {
    fn new(line: Line) -> Queue {
        Queue { line, free: 0.0 }
    }

    /// How long a packet waits before its first bit leaves.
    fn wait(&self, now: Duration) -> Duration {
        Duration::from_secs_f64(self.seconds(now))
    }

    fn seconds(&self, now: Duration) -> f64 {
        f64::max(self.free - now.as_secs_f64(), 0.0)
    }

    /// How long a packet of so many `bits` takes. `None` if there is no room for it.
    fn pass(&mut self, now: Duration, bits: f64) -> Option<Duration> {
        let mut waited = self.seconds(now);
        if waited > self.line.queue.as_secs_f64() {
            return None;
        }
        waited += bits / self.line.rate;
        self.free = now.as_secs_f64() + waited;
        Some(Duration::from_secs_f64(waited))
    }
}

/// Bytes around what Mumble sends: IP, UDP and the encryption.
const HEADERS: usize = 32;
/// Bytes around a copy inside an Opus packet: how many frames and padding there are, what kind of padding it is,
/// its length, whose it is and its version.
const COPY_HEADERS: usize = 6;

/// Bytes of a number in the packets of Mumble.
fn varint(number: u64) -> usize {
    match number {
        0..0x80 => 1,
        0x80..0x4000 => 2,
        0x4000..0x20_0000 => 3,
        0x20_0000..0x1000_0000 => 4,
        0x1000_0000..=0xffff_ffff => 5,
        _ => 9,
    }
}

/// Bits on the line for a packet: the headers, its type, its number, the length of the Opus data and that data.
/// `to_listener` says that it also names its talker, as a server does.
fn bits(sequence: u64, opus: usize, to_listener: bool) -> f64 {
    let framing = 1 + usize::from(to_listener) + varint(sequence) + varint(opus as u64);
    (8 * (HEADERS + framing + opus)) as f64
}

impl Sending {
    fn bits(&self, sender: &Talker, packet: usize, to_listener: bool) -> f64 {
        let copies = self.copied(sender, packet);
        let copies: usize = copies
            .map(|n| COPY_HEADERS + sender.packets[n].opus.len())
            .sum();
        let packet = &sender.packets[packet];
        bits(packet.sequence, packet.opus.len() + copies, to_listener)
    }

    /// The packets that are in this one too. Not those of an earlier piece of speech.
    fn copied(&self, sender: &Talker, packet: usize) -> impl Iterator<Item = usize> {
        let packets = &sender.packets;
        self.copies.iter().filter_map(move |back| {
            let n = packet.checked_sub(*back)?;
            let units = packets[packet].sequence - packets[n].sequence;
            (units == (back * packets[n].units) as u64).then_some(n)
        })
    }
}

/// Everything that reaches the listener.
pub struct Call<'a> {
    pub talkers: &'a [Talker],
    deliveries: Vec<Delivery>,
    length: Duration,
}

impl<'a> Call<'a> {
    /// Sends everything the talkers say through the network.
    pub fn new(talkers: &'a [Talker], network: &Network) -> Call<'a> {
        Self::sent_as(talkers, network, &Sending::default())
    }

    pub fn sent_as(talkers: &'a [Talker], network: &Network, sending: &Sending) -> Call<'a> {
        let mut all: Vec<(Duration, usize, usize)> = Vec::new();
        for (talker, sender) in talkers.iter().enumerate() {
            let packets = sender.packets.iter().enumerate();
            all.extend(packets.map(|(packet, sent)| (sent.sent, talker, packet)));
        }
        all.sort();
        let length = all.last().map_or(Duration::ZERO, |(at, ..)| *at);
        // When each packet came, by itself or as a copy.
        let mut came: Vec<Vec<Option<Duration>>> = talkers
            .iter()
            .map(|sender| vec![None; sender.packets.len()])
            .collect();
        // One talker has the line to the server. Several are what a listener gets.
        let to_listener = talkers.len() > 1;
        let mut deliveries = Vec::new();
        let mut line = sending.line.map(Queue::new);
        for (at, talker, packet) in all {
            let decision = network.decide(at.as_micros() as i64);
            let mut waited = Duration::ZERO;
            if let Some(line) = &mut line {
                let bits = sending.bits(&talkers[talker], packet, to_listener);
                match line.pass(at, bits) {
                    Some(time) => waited = time,
                    None => continue,
                }
            }
            if decision.lost {
                continue;
            }
            let delay = Duration::from_micros(decision.delay_us.max(0) as u64);
            let arrival = at + waited + delay;
            let delivery = Delivery {
                arrival,
                talker,
                packet,
                copy: false,
            };
            came[talker][packet] = Some(arrival);
            deliveries.push(delivery);
            if decision.duplicated {
                deliveries.push(delivery);
            }
            for copied in sending.copied(&talkers[talker], packet) {
                // The packet itself can still be on its way.
                let before = came[talker][copied].is_some_and(|came| came <= arrival);
                if !before {
                    came[talker][copied] = Some(arrival);
                    deliveries.push(Delivery {
                        packet: copied,
                        copy: true,
                        ..delivery
                    });
                }
            }
        }
        // Stable, so packets that arrive together keep the order in which they were sent.
        deliveries.sort_by_key(|delivery| delivery.arrival);
        Call {
            talkers,
            deliveries,
            length,
        }
    }

    /// How many packets did not come by themselves, in % of all.
    pub fn lost(&self) -> f64 {
        let all: usize = self.talkers.iter().map(|sender| sender.packets.len()).sum();
        let mut came: Vec<_> = self.deliveries.iter().filter(|d| !d.copy).collect();
        came.sort_by_key(|d| (d.talker, d.packet));
        came.dedup_by_key(|d| (d.talker, d.packet));
        100.0 * (all - came.len()) as f64 / all.max(1) as f64
    }

    /// Plays the whole call and returns the sound as one channel, with the log.
    pub fn play(&self, receiver: &mut dyn Receiver, device: &Device) -> (Vec<f32>, Log) {
        let mut log = Log::new(self.talkers);
        let end = self.length + Duration::from_millis(500);
        let samples = end.as_micros() as usize * SAMPLE_RATE as usize / 1_000_000;
        let mut sound = Vec::with_capacity(samples + 8192);
        let mut waiting = self.deliveries.iter().peekable();
        for (now, count) in device.callbacks() {
            if now > end {
                break;
            }
            log.at(now, count);
            let now = now.saturating_sub(receiver.lead());
            while let Some(delivery) = waiting.next_if(|delivery| delivery.arrival <= now) {
                let packet = &self.talkers[delivery.talker].packets[delivery.packet];
                if delivery.copy {
                    receiver.insert_copy(delivery.talker, packet);
                } else {
                    receiver.insert(delivery.talker, packet, delivery.arrival);
                }
            }
            let start = sound.len();
            sound.resize(start + count, 0.0);
            receiver.render(&mut sound[start..], now, &mut log);
        }
        (sound, log)
    }

    /// Packets that the network lost, as a share of what was sent.
    pub fn loss(&self) -> f64 {
        let sent: usize = self.talkers.iter().map(|t| t.packets.len()).sum();
        let own = self.deliveries.iter().filter(|d| !d.copy);
        let mut came: Vec<_> = own.map(|d| (d.talker, d.packet)).collect();
        came.sort_unstable();
        came.dedup();
        1.0 - came.len() as f64 / sent.max(1) as f64
    }
}
