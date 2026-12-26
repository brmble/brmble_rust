//! What the network does to a packet, as a pure function of the packet's time.
//!
//! No sockets, clock or state: [`Network::decide`] gives the same answer for the same time,
//! whatever was asked before. A ping or a second client therefore cannot change what happens to
//! a voice packet. The live proxy and the offline simulator use this same code.
//!
//! # How a decision follows from time and seed
//!
//! Time is cut into slots of `slot_ms`, counted from the start of the trace. Everything random is
//! drawn once per slot and per question, never per packet:
//!
//! ```text
//! G                      = 0x9E3779B97F4A7C15
//! draw(seed, kind, slot) = mix(mix(seed + kind * G) + slot * G)      (wrapping, 64 bits)
//! mix(z)                 = the finaliser of SplitMix64
//! ```
//!
//! | kind | question | answer |
//! |---|---|---|
//! | 1 | lost? | `(draw >> 11) / 2^53 < loss` |
//! | 2 | jitter | `draw * (2 * jitter_us + 1) >> 64`, minus `jitter_us` |
//! | 3 | held back? | `(draw >> 11) / 2^53 < reorder` |
//! | 4 | held back how long | `reorder_min_us + (draw * (max_us - min_us + 1) >> 64)` |
//! | 5 | sent twice? | `(draw >> 11) / 2^53 < duplicate` |
//!
//! With slots of 20 ms, a lost slot takes one packet from a client that sends every 20 ms and two
//! from one that sends every 10 ms: the same 20 ms of speech.
//!
//! With `keep_order`, the path is a queue: a packet leaves no earlier than anything sent before it
//! could have. The queue depends only on the trace, as if every slot also carried a packet at its
//! very end, so real packets do not influence each other here either.

use crate::trace::{NewSource, Trace, TraceError};

const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

#[derive(Clone, Copy)]
pub(crate) enum Draw {
    Loss = 1,
    Jitter = 2,
    Reorder = 3,
    ReorderHold = 4,
    Duplicate = 5,
    /// Only used to generate Gilbert-Elliott traces.
    Burst = 6,
}

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn draw(seed: u64, kind: Draw, slot: i64) -> u64 {
    let stream = mix(seed.wrapping_add((kind as u64).wrapping_mul(GOLDEN)));
    mix(stream.wrapping_add((slot as u64).wrapping_mul(GOLDEN)))
}

pub(crate) fn chance(seed: u64, kind: Draw, slot: i64, probability: f64) -> bool {
    let unit = (draw(seed, kind, slot) >> 11) as f64 / (1u64 << 53) as f64;
    unit < probability
}

/// An evenly spread whole number from `low` to `high`, both included.
fn between(seed: u64, kind: Draw, slot: i64, low: i64, high: i64) -> i64 {
    let span = (high - low + 1) as u128;
    low + ((u128::from(draw(seed, kind, slot)) * span) >> 64) as i64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Before the start signal: only the fixed delay of the first moment of the trace.
    Before,
    Running,
    /// After the end of the trace: only the fixed delay of its last moment.
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub phase: Phase,
    /// The packet disappears. The other fields then say what would have happened to it.
    pub lost: bool,
    pub delay_us: i64,
    /// Part of `delay_us` is there to let later packets overtake this one.
    pub reordered: bool,
    /// Send the packet twice, at the same moment.
    pub duplicated: bool,
}

/// Where the server sees the clients, as the number of times that this changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Source {
    /// Changes of the UDP port, those that came with another address included.
    pub ports: u32,
    pub addresses: u32,
}

/// What happens to the connection and when, in us after the start signal. Empty for a trace that only
/// does something to packets.
#[derive(Debug, PartialEq, Default)]
pub(crate) struct ConnectionChanges {
    sources: Vec<(i64, Source)>,
    /// From when until when TCP stands still.
    stalled: Vec<(i64, i64)>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Conditions {
    first_slot: i64,
    end_slot: i64,
    loss: f64,
    delay_us: i64,
    jitter_us: i64,
    reorder: f64,
    hold_min_us: i64,
    hold_max_us: i64,
    duplicate: f64,
    before_start: bool,
    tcp_stalled: bool,
}

/// A checked trace, ready to answer questions.
#[derive(Debug, Clone)]
pub struct Network {
    name: String,
    seed: u64,
    slot_us: i64,
    /// First slot of the trace that is used, see [`Network::new`].
    first_slot: i64,
    end_slot: i64,
    keep_order: bool,
    periods: Vec<Conditions>,
    /// From which slot on the server sees which source, without the one at the start.
    sources: Vec<(i64, Source)>,
    /// How many slots back a delay can still hold up a packet.
    lookback: i64,
}

fn micros(ms: f64) -> i64 {
    (ms * 1000.0).round() as i64
}

impl Network {
    /// Skips the first `offset_ms` of the trace, so one long file serves many different runs.
    pub fn new(trace: &Trace, offset_ms: u64) -> Result<Network, TraceError> {
        trace.check()?;
        let slot_ms = u64::from(trace.slot_ms);
        if !offset_ms.is_multiple_of(slot_ms) || offset_ms >= trace.duration_ms {
            return Err(TraceError::new(format!(
                "offset {offset_ms} ms is not a multiple of slot_ms, or past the end of the trace"
            )));
        }
        // The check above keeps every number far below the limits of i64.
        let slots = |ms: u64| (ms / slot_ms) as i64;
        let slot_us = i64::from(trace.slot_ms) * 1000;
        let periods: Vec<Conditions> = trace
            .periods
            .iter()
            .map(|p| Conditions {
                first_slot: slots(p.start_ms),
                end_slot: slots(p.start_ms + p.duration_ms),
                loss: p.loss,
                delay_us: micros(p.delay_ms),
                jitter_us: micros(p.jitter_ms),
                reorder: p.reorder,
                hold_min_us: micros(p.reorder_min_ms),
                hold_max_us: micros(p.reorder_max_ms),
                duplicate: p.duplicate,
                before_start: p.before_start,
                tcp_stalled: p.tcp_stalled,
            })
            .collect();
        let mut source = Source::default();
        let changes = trace.periods.iter().filter(|p| p.start_ms >= offset_ms);
        let sources = changes
            .filter_map(|p| {
                let new = p.new_source?;
                source.ports += 1;
                source.addresses += u32::from(new == NewSource::Address);
                Some((slots(p.start_ms), source))
            })
            .collect();
        let longest = periods.iter().map(|p| p.delay_us + p.jitter_us).max();
        Ok(Network {
            name: trace.name.clone(),
            seed: trace.seed,
            slot_us,
            first_slot: slots(offset_ms),
            end_slot: slots(trace.duration_ms),
            keep_order: trace.keep_order,
            periods,
            sources,
            lookback: (longest.unwrap_or(0) + slot_us - 1) / slot_us,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn offset_ms(&self) -> i64 {
        self.first_slot * self.slot_us / 1000
    }

    /// How long the network runs after the start signal.
    pub fn duration_ms(&self) -> i64 {
        (self.end_slot - self.first_slot) * self.slot_us / 1000
    }

    pub fn keeps_order(&self) -> bool {
        self.keep_order
    }

    /// What happens to a packet that enters the network `time_us` after the start signal.
    /// Negative means before it.
    pub fn decide(&self, time_us: i64) -> Decision {
        let slot = self.first_slot + time_us.div_euclid(self.slot_us);
        let phase = if slot < self.first_slot {
            Phase::Before
        } else if slot < self.end_slot {
            Phase::Running
        } else {
            Phase::Ended
        };
        let path_us = self.path_delay_us(slot, time_us.rem_euclid(self.slot_us));
        if phase != Phase::Running {
            return Decision {
                phase,
                lost: phase == Phase::Before && self.conditions(self.first_slot).before_start,
                delay_us: path_us,
                reordered: false,
                duplicated: false,
            };
        }
        let now = self.conditions(slot);
        let reordered = chance(self.seed, Draw::Reorder, slot, now.reorder);
        let hold_us = if reordered {
            let (low, high) = (now.hold_min_us, now.hold_max_us);
            between(self.seed, Draw::ReorderHold, slot, low, high)
        } else {
            0
        };
        Decision {
            phase,
            lost: chance(self.seed, Draw::Loss, slot, now.loss),
            delay_us: path_us + hold_us,
            reordered,
            duplicated: chance(self.seed, Draw::Duplicate, slot, now.duplicate),
        }
    }

    /// Where the server sees the clients at this time. After the end nothing changes any more.
    pub fn source(&self, time_us: i64) -> Source {
        let slot = self.first_slot + time_us.div_euclid(self.slot_us);
        let changes = self.sources.partition_point(|(first, _)| *first <= slot);
        changes
            .checked_sub(1)
            .map_or(Source::default(), |last| self.sources[last].1)
    }

    pub(crate) fn connection_changes(&self) -> ConnectionChanges {
        let time = |slot: i64| (slot - self.first_slot) * self.slot_us;
        let sources = self.sources.iter().map(|(slot, new)| (time(*slot), *new));
        let stalled = self.periods.iter().filter(|p| p.tcp_stalled);
        let stalled = stalled.map(|p| (time(p.first_slot), time(p.end_slot)));
        ConnectionChanges {
            sources: sources.collect(),
            stalled: stalled.filter(|(_, end)| *end > 0).collect(),
        }
    }

    /// How often the source address changes in all.
    pub fn new_addresses(&self) -> u32 {
        self.sources
            .last()
            .map_or(0, |(_, source)| source.addresses)
    }

    pub fn tcp_stalled(&self, time_us: i64) -> bool {
        let slot = self.first_slot + time_us.div_euclid(self.slot_us);
        slot >= self.first_slot && self.conditions(slot).tcp_stalled
    }

    fn conditions(&self, slot: i64) -> Conditions {
        let next = self.periods.partition_point(|p| p.end_slot <= slot);
        match self.periods.get(next) {
            Some(period) if period.first_slot <= slot => *period,
            _ => Conditions::default(),
        }
    }

    fn slot_delay_us(&self, slot: i64) -> i64 {
        if slot < self.first_slot {
            return self.conditions(self.first_slot).delay_us;
        }
        if slot >= self.end_slot {
            return self.conditions(self.end_slot - 1).delay_us;
        }
        let now = self.conditions(slot);
        now.delay_us + between(self.seed, Draw::Jitter, slot, -now.jitter_us, now.jitter_us)
    }

    fn path_delay_us(&self, slot: i64, into_slot_us: i64) -> i64 {
        let own = self.slot_delay_us(slot);
        if !self.keep_order {
            return own;
        }
        (1..=self.lookback)
            .map(|back| {
                let since_that_slot_us = (back - 1) * self.slot_us + into_slot_us;
                self.slot_delay_us(slot - back) - since_that_slot_us
            })
            .fold(own, i64::max)
    }
}

/// What a trace does to a client that sends one packet per slot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    pub loss: f64,
    pub mean_burst_ms: f64,
    pub longest_burst_ms: f64,
    pub mean_delay_ms: f64,
    pub max_delay_ms: f64,
    pub reordered: f64,
    pub duplicated: f64,
}

impl Summary {
    pub fn of(network: &Network) -> Summary {
        let slot_ms = network.slot_us as f64 / 1000.0;
        let slots = network.end_slot - network.first_slot;
        let (mut lost, mut bursts, mut burst, mut longest) = (0i64, 0i64, 0i64, 0i64);
        let (mut reordered, mut duplicated) = (0i64, 0i64);
        let (mut delay_sum, mut delay_max) = (0i64, 0i64);
        for slot in 0..slots {
            let decision = network.decide(slot * network.slot_us + network.slot_us / 2);
            burst = if decision.lost { burst + 1 } else { 0 };
            lost += i64::from(decision.lost);
            bursts += i64::from(burst == 1);
            longest = longest.max(burst);
            reordered += i64::from(decision.reordered);
            duplicated += i64::from(decision.duplicated);
            delay_sum += decision.delay_us;
            delay_max = delay_max.max(decision.delay_us);
        }
        let share = |count: i64| count as f64 / slots as f64;
        Summary {
            loss: share(lost),
            mean_burst_ms: lost as f64 / bursts.max(1) as f64 * slot_ms,
            longest_burst_ms: longest as f64 * slot_ms,
            mean_delay_ms: share(delay_sum) / 1000.0,
            max_delay_ms: delay_max as f64 / 1000.0,
            reordered: share(reordered),
            duplicated: share(duplicated),
        }
    }
}
