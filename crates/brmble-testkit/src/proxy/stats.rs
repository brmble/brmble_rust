//! What happened to the packets: counters per client and direction, and a log with one line per
//! packet. The forwarding threads only add to atomics and offer records to a bounded channel; a
//! separate thread collects them.

use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{
    AtomicI64, AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release,
};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;

use serde::Serialize;

use super::Direction;
use crate::network::Phase;

/// Records that may wait for the log thread, which empties the channel every 20 ms.
const LOG_CHANNEL: usize = 65_536;
/// About 100 MB, or an hour of voice at 10 ms for five clients in one direction.
const LOG_LIMIT: usize = 2_000_000;

#[derive(Debug, Clone, Copy)]
pub(super) enum Fate {
    Sent {
        at_us: i64,
        copies: u8,
        /// Copies that the trace asked for but that could not be sent.
        missing: u8,
    },
    /// The trace said so.
    Lost,
    /// The proxy could not forward it: too large, the queue was full or sending failed.
    Dropped,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Record {
    pub(super) received_us: i64,
    /// The delay that the trace asked for.
    pub(super) delay_us: i64,
    pub(super) client: u32,
    pub(super) bytes: u32,
    pub(super) direction: Direction,
    pub(super) reordered: bool,
    pub(super) fate: Fate,
}

impl Record {
    /// How much later than planned the packet left.
    fn late_us(&self) -> Option<i64> {
        match self.fate {
            Fate::Sent { at_us, .. } => Some(at_us - self.received_us - self.delay_us),
            _ => None,
        }
    }
}

const LAG_STEP_US: i64 = 10;
/// Lags from 10 ms on share the last bucket; the maximum is kept apart.
const LAG_BUCKETS: usize = 1001;

/// How long packets were in the socket before the receiving thread had them.
pub(super) struct Lag {
    buckets: Box<[AtomicU64]>,
    max_us: AtomicI64,
}

impl Default for Lag {
    fn default() -> Lag {
        Lag {
            buckets: (0..LAG_BUCKETS).map(|_| AtomicU64::new(0)).collect(),
            max_us: AtomicI64::new(0),
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct LagReport {
    pub(super) samples: u64,
    /// Rounded up to 0.01 ms, as is `p99_ms`.
    median_ms: f64,
    p99_ms: f64,
    pub(super) max_ms: f64,
    over_1ms: u64,
}

impl Lag {
    pub(super) fn add(&self, lag_us: i64) {
        let bucket = (lag_us / LAG_STEP_US).clamp(0, LAG_BUCKETS as i64 - 1);
        self.buckets[bucket as usize].fetch_add(1, Relaxed);
        self.max_us.fetch_max(lag_us, Relaxed);
    }

    pub(super) fn report(&self) -> LagReport {
        let counts: Vec<u64> = self.buckets.iter().map(|b| b.load(Relaxed)).collect();
        let samples: u64 = counts.iter().sum();
        let at = |share: f64| {
            let wanted = (samples as f64 * share).ceil() as u64;
            let mut seen = 0;
            let bucket = counts.iter().position(|count| {
                seen += count;
                seen >= wanted
            });
            (bucket.unwrap_or(0) as i64 + 1) as f64 * LAG_STEP_US as f64 / 1000.0
        };
        LagReport {
            samples,
            median_ms: at(0.5),
            p99_ms: at(0.99),
            max_ms: self.max_us.load(Relaxed) as f64 / 1000.0,
            over_1ms: counts[(1000 / LAG_STEP_US) as usize..].iter().sum(),
        }
    }
}

impl LagReport {
    pub(super) fn too_much(&self) -> bool {
        too_slow(self.max_ms, self.over_1ms, self.samples)
    }
}

/// Counts over the whole proxy.
#[derive(Default)]
pub(super) struct Totals {
    /// Packets from new addresses after the client table was full.
    pub(super) refused_packets: AtomicU64,
    pub(super) receive_errors: AtomicU64,
    /// Reports that nobody listens at the other end, while the trace ran.
    pub(super) server_gone: AtomicU64,
    pub(super) client_gone: AtomicU64,
}

/// All fields except the first two cover only packets that arrived while the trace ran.
pub(super) struct Counters {
    before_start: AtomicU64,
    after_end: AtomicU64,
    received: AtomicU64,
    forwarded: AtomicU64,
    lost: AtomicU64,
    dropped: AtomicU64,
    delayed: AtomicU64,
    reordered: AtomicU64,
    duplicated: AtomicU64,
    missing_copies: AtomicU64,
    first_us: AtomicI64,
    last_us: AtomicI64,
    late_max_us: AtomicI64,
    late_over_1ms: AtomicU64,
}

impl Default for Counters {
    fn default() -> Counters {
        let zero = || AtomicU64::new(0);
        Counters {
            before_start: zero(),
            after_end: zero(),
            received: zero(),
            forwarded: zero(),
            lost: zero(),
            dropped: zero(),
            delayed: zero(),
            reordered: zero(),
            duplicated: zero(),
            missing_copies: zero(),
            first_us: AtomicI64::new(i64::MAX),
            last_us: AtomicI64::new(i64::MIN),
            late_max_us: AtomicI64::new(0),
            late_over_1ms: zero(),
        }
    }
}

#[derive(Serialize)]
pub(super) struct CounterReport {
    pub(super) received: u64,
    /// Received, but no outcome yet. Zero means that this report is complete.
    waiting: u64,
    forwarded: u64,
    lost: u64,
    dropped: u64,
    delayed: u64,
    reordered: u64,
    duplicated: u64,
    missing_copies: u64,
    before_start: u64,
    after_end: u64,
    first_ms: Option<f64>,
    last_ms: Option<f64>,
    late_max_ms: f64,
    late_over_1ms: u64,
}

/// More than this share of the packets above 1 ms makes a run invalid.
const TOO_MANY_SLOW: f64 = 0.01;
/// So does one packet that is this late: half a slot of 20 ms.
const TOO_SLOW_MS: f64 = 10.0;

fn too_slow(max_ms: f64, over_1ms: u64, of: u64) -> bool {
    max_ms > TOO_SLOW_MS || over_1ms as f64 > of as f64 * TOO_MANY_SLOW
}

impl CounterReport {
    /// Reasons not to trust these packets.
    pub(super) fn problems(&self) -> Vec<&'static str> {
        [
            (self.dropped > 0, "the proxy dropped packets itself"),
            (self.missing_copies > 0, "duplicates could not be sent"),
            (
                too_slow(self.late_max_ms, self.late_over_1ms, self.forwarded),
                "packets left too late",
            ),
        ]
        .into_iter()
        .filter_map(|(wrong, text)| wrong.then_some(text))
        .collect()
    }
}

impl Counters {
    pub(super) fn arrived(&self, phase: Phase, time_us: i64) {
        match phase {
            Phase::Before => &self.before_start,
            Phase::Ended => &self.after_end,
            Phase::Running => {
                self.first_us.fetch_min(time_us, Relaxed);
                self.last_us.fetch_max(time_us, Relaxed);
                &self.received
            }
        }
        .fetch_add(1, Relaxed);
    }

    pub(super) fn finished(&self, phase: Phase, record: &Record) {
        if phase != Phase::Running {
            return;
        }
        // `report` depends on the order: the outcome is counted after everything else.
        let count = |counter: &AtomicU64, yes: bool| counter.fetch_add(u64::from(yes), Release);
        match record.fate {
            Fate::Lost => count(&self.lost, true),
            Fate::Dropped => count(&self.dropped, true),
            Fate::Sent {
                copies, missing, ..
            } => {
                let late_us = record.late_us().unwrap_or(0);
                self.late_max_us.fetch_max(late_us, Relaxed);
                count(&self.late_over_1ms, late_us > 1000);
                count(&self.delayed, record.delay_us > 0);
                count(&self.reordered, record.reordered);
                count(&self.duplicated, copies > 1);
                count(&self.missing_copies, missing > 0);
                count(&self.forwarded, true)
            }
        };
    }

    pub(super) fn report(&self) -> CounterReport {
        let get = |counter: &AtomicU64| counter.load(Acquire);
        // Outcomes first and arrivals last. A packet that comes in between then shows up as
        // waiting, and never as missing.
        let (forwarded, lost, dropped) =
            (get(&self.forwarded), get(&self.lost), get(&self.dropped));
        let time = |value: &AtomicI64| {
            let value = value.load(Relaxed);
            (value != i64::MAX && value != i64::MIN).then_some(value as f64 / 1000.0)
        };
        let mut report = CounterReport {
            received: 0,
            waiting: 0,
            forwarded,
            lost,
            dropped,
            delayed: get(&self.delayed),
            reordered: get(&self.reordered),
            duplicated: get(&self.duplicated),
            missing_copies: get(&self.missing_copies),
            before_start: get(&self.before_start),
            after_end: get(&self.after_end),
            first_ms: time(&self.first_us),
            last_ms: time(&self.last_us),
            late_max_ms: self.late_max_us.load(Relaxed) as f64 / 1000.0,
            late_over_1ms: get(&self.late_over_1ms),
        };
        report.received = get(&self.received);
        report.waiting = report.received - forwarded - lost - dropped;
        report
    }
}

pub(super) struct Log {
    sender: SyncSender<Record>,
    collected: Mutex<Collected>,
    missed: AtomicU64,
}

struct Collected {
    incoming: Receiver<Record>,
    records: Vec<Record>,
}

impl Log {
    pub(super) fn new() -> Log {
        let (sender, incoming) = sync_channel(LOG_CHANNEL);
        Log {
            sender,
            collected: Mutex::new(Collected {
                incoming,
                records: Vec::new(),
            }),
            missed: AtomicU64::new(0),
        }
    }

    /// Never waits. A record that does not fit is counted as missed.
    pub(super) fn add(&self, record: Record) {
        if self.sender.try_send(record).is_err() {
            self.missed.fetch_add(1, Relaxed);
        }
    }

    pub(super) fn missed(&self) -> u64 {
        self.missed.load(Relaxed)
    }

    /// Looks regularly instead of waiting for a record, because waking this thread would cost the
    /// forwarding thread time for every packet.
    pub(super) fn collect_forever(&self) {
        loop {
            self.collect(|_| ());
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn collect<T>(&self, then: impl FnOnce(&Vec<Record>) -> T) -> T {
        let mut collected = self.collected.lock().unwrap();
        let Collected { incoming, records } = &mut *collected;
        for record in incoming.try_iter() {
            if records.len() < LOG_LIMIT {
                records.push(record);
            } else {
                self.missed.fetch_add(1, Relaxed);
            }
        }
        then(records)
    }

    /// One line per packet, in order of arrival, with times relative to `start_us`.
    pub(super) fn csv(&self, start_us: i64) -> String {
        let mut records = self.collect(Vec::clone);
        records.sort_by_key(|r| r.received_us);
        let mut out =
            String::from("time_ms,direction,client,bytes,fate,reordered,copies,delay_ms,late_ms\n");
        let ms = |us: i64| us as f64 / 1000.0;
        for r in &records {
            let (fate, copies) = match r.fate {
                Fate::Sent { copies, .. } => ("sent", copies),
                Fate::Lost => ("lost", 0),
                Fate::Dropped => ("dropped", 0),
            };
            let _ = write!(
                out,
                "{:.3},{},{},{},{fate},{},{copies},{:.3},",
                ms(r.received_us - start_us),
                r.direction.name(),
                r.client,
                r.bytes,
                u8::from(r.reordered),
                ms(r.delay_us),
            );
            if let Some(late_us) = r.late_us() {
                let _ = write!(out, "{:.3}", ms(late_us));
            }
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lag_is_summarised_and_judged() {
        let lag = Lag::default();
        (0..990).for_each(|_| lag.add(42));
        (0..10).for_each(|_| lag.add(1500));
        let report = lag.report();
        assert_eq!((report.samples, report.over_1ms), (1000, 10));
        assert_eq!(
            (report.median_ms, report.p99_ms, report.max_ms),
            (0.05, 0.05, 1.5)
        );
        assert!(!report.too_much());
        // One more in a hundred is too many, and so is a single one of more than half a slot.
        lag.add(1500);
        assert!(lag.report().too_much());
        let lag = Lag::default();
        (0..990).for_each(|_| lag.add(42));
        lag.add(12_000);
        assert!(lag.report().too_much());
        assert!(!Lag::default().report().too_much());
    }

    #[test]
    fn a_missing_copy_makes_the_run_invalid() {
        let duplicate = |copies| {
            let counters = Counters::default();
            counters.arrived(Phase::Running, 0);
            let record = Record {
                received_us: 0,
                delay_us: 0,
                client: 1,
                bytes: 100,
                direction: Direction::Up,
                reordered: false,
                fate: Fate::Sent {
                    at_us: 10,
                    copies,
                    missing: 2 - copies,
                },
            };
            counters.finished(Phase::Running, &record);
            counters.report()
        };
        let good = duplicate(2);
        assert_eq!((good.duplicated, good.missing_copies), (1, 0));
        assert!(good.problems().is_empty());
        let bad = duplicate(1);
        assert_eq!(
            (bad.forwarded, bad.duplicated, bad.missing_copies),
            (1, 0, 1)
        );
        assert_eq!(bad.problems(), ["duplicates could not be sent"]);
    }
}
