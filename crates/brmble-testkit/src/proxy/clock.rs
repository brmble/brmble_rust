//! The time scale of the proxy, the start signal on it, and how it relates to the wall clock.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Shortest time between the start signal and trace time 0.
pub(super) const MIN_LEAD_MS: u64 = 20;

const NOT_STARTED: i64 = i64::MAX;
/// Reading two clocks this close together is good enough.
const GOOD_GAP_NS: i64 = 20_000;
const MAX_READINGS: usize = 20;

/// Microseconds since the proxy began, and when the start signal falls on that scale.
pub(super) struct Clock {
    began: Instant,
    start_us: AtomicI64,
    start_missed: AtomicBool,
}

#[derive(Debug, PartialEq)]
pub(super) enum StartError {
    AlreadyStarted,
    /// The machine was so busy that trace time 0 passed before the other threads could know it.
    Missed,
}

/// The wall clock at the moment the proxy began, and how far off that can be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct WallClock {
    pub(super) began_unix_ns: i64,
    pub(super) uncertainty_ns: i64,
}

impl Clock {
    pub(super) fn new() -> Clock {
        Clock {
            began: Instant::now(),
            start_us: AtomicI64::new(NOT_STARTED),
            start_missed: AtomicBool::new(false),
        }
    }

    pub(super) fn now_us(&self) -> i64 {
        self.now_ns() / 1000
    }

    fn now_ns(&self) -> i64 {
        self.began.elapsed().as_nanos() as i64
    }

    /// The moment that is this long after the proxy began.
    pub(super) fn instant(&self, at_us: i64) -> Instant {
        self.began + Duration::from_micros(at_us.max(0) as u64)
    }

    pub(super) fn start_us(&self) -> Option<i64> {
        let start = self.start_us.load(Ordering::SeqCst);
        (start != NOT_STARTED).then_some(start)
    }

    /// Trace time for a moment. Far below zero as long as there is no start signal.
    pub(super) fn trace_time_us(&self, at_us: i64) -> i64 {
        self.start_us().map_or(i64::MIN / 4, |start| at_us - start)
    }

    /// Puts trace time 0 `lead_us` from now and returns it.
    ///
    /// Time 0 must still be ahead when the other threads can see it. A packet that is judged
    /// without knowing the start then always arrived before it, where nothing is impaired.
    pub(super) fn start_in(&self, lead_us: i64) -> Result<i64, StartError> {
        let start_us = self.now_us() + lead_us;
        self.start_us
            .compare_exchange(NOT_STARTED, start_us, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| StartError::AlreadyStarted)?;
        if self.now_us() >= start_us {
            self.start_missed.store(true, Ordering::SeqCst);
            return Err(StartError::Missed);
        }
        Ok(start_us)
    }

    pub(super) fn start_missed(&self) -> bool {
        self.start_missed.load(Ordering::SeqCst)
    }

    pub(super) fn wall_clock(&self) -> WallClock {
        compare_clocks(
            || self.now_ns(),
            || {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| since.as_nanos() as i64)
            },
        )
    }
}

/// Reads the wall clock between two readings of the steady clock. If the thread was interrupted in
/// between, the gap is large and it tries again. Returns the best try.
fn compare_clocks(
    mut steady_ns: impl FnMut() -> i64,
    mut wall_ns: impl FnMut() -> i64,
) -> WallClock {
    let mut best: Option<WallClock> = None;
    for _ in 0..MAX_READINGS {
        let before = steady_ns();
        let wall = wall_ns();
        let after = steady_ns();
        let reading = WallClock {
            began_unix_ns: wall - before.midpoint(after),
            uncertainty_ns: (after - before + 1) / 2,
        };
        if best.is_none_or(|best| reading.uncertainty_ns < best.uncertainty_ns) {
            best = Some(reading);
        }
        if after - before <= GOOD_GAP_NS {
            break;
        }
    }
    best.expect("MAX_READINGS is not zero")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_that_is_known_too_late_is_an_error() {
        let clock = Clock::new();
        assert_eq!(clock.start_in(0), Err(StartError::Missed));
        assert!(clock.start_missed());

        let clock = Clock::new();
        let before = clock.now_us();
        assert!(clock.start_in(1_000_000).unwrap() >= before + 1_000_000);
        assert_eq!(clock.start_in(1_000_000), Err(StartError::AlreadyStarted));
        assert!(!clock.start_missed());
    }

    #[test]
    fn an_interrupted_reading_of_the_clocks_is_repeated() {
        // The first two readings are interrupted for 5 and 3 ms, the third is not.
        let mut steady = [0, 5_000_000, 6_000_000, 9_000_000, 10_000_000, 10_000_100].into_iter();
        let mut wall = [1_000_000_000, 1_006_100_000, 1_010_000_050].into_iter();
        let seen = compare_clocks(|| steady.next().unwrap(), || wall.next().unwrap());
        assert_eq!(
            (seen.began_unix_ns, seen.uncertainty_ns),
            (1_000_000_000, 50)
        );
    }

    #[test]
    fn a_machine_that_is_always_busy_gives_the_best_reading_and_says_how_good_it_is() {
        let mut steady = 0;
        let mut gap = 100_000 * (MAX_READINGS as i64 + 1);
        let mut later = || {
            gap -= 50_000;
            steady += gap;
            steady
        };
        let seen = compare_clocks(&mut later, || 0);
        assert!(
            (50_000..=100_000).contains(&seen.uncertainty_ns),
            "{seen:?}"
        );
    }
}
