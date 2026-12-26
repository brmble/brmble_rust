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
mod device;
mod log;
mod microphone;
mod mumble;
mod neteq;
mod sound;
mod speex;
mod talk;

use std::time::Duration;

use brmble_engine::codec::SAMPLE_RATE;

use crate::network::Network;

pub use brmble::Brmble;
pub use device::{Blocks, Device};
pub use log::{Kind, Log, Percentiles, Report};
pub use microphone::{Act, Microphone, Recording, Sent, record};
pub use mumble::Mumble;
pub use neteq::NetEq;
pub use sound::{read_wav, write_wav};
pub use talk::{Packet, Speech, Talker, spurts};

/// Something that turns packets into sound: a jitter buffer with a decoder, for any number of
/// talkers.
pub trait Receiver {
    /// How long before the device takes them the samples are made.
    fn lead(&self) -> Duration {
        Duration::ZERO
    }

    /// A packet comes in.
    fn insert(&mut self, talker: usize, packet: &Packet, arrival: Duration);

    /// Makes the next `out.len()` samples at `now`, and tells the log what they are.
    fn render(&mut self, out: &mut [f32], now: Duration, log: &mut Log);
}

/// A packet that got through, with its time.
#[derive(Debug, Clone, Copy)]
struct Delivery {
    arrival: Duration,
    talker: usize,
    packet: usize,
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
        let mut deliveries = Vec::new();
        let mut length = Duration::ZERO;
        for (talker, sender) in talkers.iter().enumerate() {
            for (packet, sent) in sender.packets.iter().enumerate() {
                let at = sent.sent;
                length = length.max(at);
                let decision = network.decide(at.as_micros() as i64);
                if decision.lost {
                    continue;
                }
                let delay = Duration::from_micros(decision.delay_us.max(0) as u64);
                let delivery = Delivery {
                    arrival: at + delay,
                    talker,
                    packet,
                };
                deliveries.push(delivery);
                if decision.duplicated {
                    deliveries.push(delivery);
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
                receiver.insert(delivery.talker, packet, delivery.arrival);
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
        let mut came: Vec<_> = self
            .deliveries
            .iter()
            .map(|d| (d.talker, d.packet))
            .collect();
        came.sort_unstable();
        came.dedup();
        1.0 - came.len() as f64 / sent.max(1) as f64
    }
}
