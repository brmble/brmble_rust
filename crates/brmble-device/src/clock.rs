//! How fast the clock of a device really runs.
//!
//! Each device has a crystal of its own. The system reports how many frames a device has played or
//! recorded at a certain time. The slope of that over time, compared with the rate that the device
//! claims, is how far its clock is off. Both devices are measured against the clock of the
//! computer, so the difference between two results is the drift between those devices.

use crate::Time;

/// Seconds that become one point. Within it, the errors of single time stamps average out.
const SPACING: f64 = 0.5;
/// The last minute counts.
const POINTS: usize = 120;
/// Points before there is a result: 5 s.
const ENOUGH: usize = 10;
/// A jump by this many seconds between two points is no drift. Something stopped.
const JUMP: f64 = 0.005;

/// How far a clock is off.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockRate {
    /// Parts per million. Above 0 the device is faster than the clock of the computer.
    pub ppm: f64,
    /// Standard error of that number.
    pub error: f64,
}

impl ClockRate {
    /// How much faster this device is than `other`. The engine needs it for echo cancellation,
    /// with `self` the microphone and `other` the loudspeaker.
    pub fn relative_to(self, other: ClockRate) -> ClockRate {
        ClockRate {
            ppm: self.ppm - other.ppm,
            error: self.error.hypot(other.error),
        }
    }
}

/// Fits a line through the time stamps of a device. Fixed memory, no allocation.
pub(crate) struct ClockMeter {
    rate: f64,
    origin: Option<(u64, Time)>,
    /// The point that is being filled: sums of time and deviation, and how many.
    sum: (f64, f64),
    count: u32,
    slot: u64,
    points: [(f64, f64); POINTS],
    total: usize,
}

impl ClockMeter {
    pub(crate) fn new(rate: u32) -> Self {
        Self {
            rate: f64::from(rate),
            origin: None,
            sum: (0.0, 0.0),
            count: 0,
            slot: 0,
            points: [(0.0, 0.0); POINTS],
            total: 0,
        }
    }

    fn restart(&mut self, position: u64, time: Time) {
        self.origin = Some((position, time));
        self.sum = (0.0, 0.0);
        self.count = 0;
        self.slot = 0;
        self.total = 0;
    }

    /// The device was at frame `position` at `time`.
    pub(crate) fn add(&mut self, position: u64, time: Time) {
        let Some((first, start)) = self.origin else {
            return self.restart(position, time);
        };
        let (Some(frames), Some(seconds)) = (position.checked_sub(first), time.checked_sub(start))
        else {
            return self.restart(position, time);
        };
        let x = seconds.as_secs_f64();
        let y = frames as f64 / self.rate - x;
        let slot = (x / SPACING) as u64;
        if slot != self.slot && self.count > 0 {
            let point = (
                self.sum.0 / f64::from(self.count),
                self.sum.1 / f64::from(self.count),
            );
            let last = self.total.checked_sub(1).map(|n| self.points[n % POINTS]);
            if last.is_some_and(|last| (point.1 - last.1).abs() > JUMP) {
                return self.restart(position, time);
            }
            self.points[self.total % POINTS] = point;
            self.total += 1;
            self.sum = (0.0, 0.0);
            self.count = 0;
        }
        self.slot = slot;
        self.sum.0 += x;
        self.sum.1 += y;
        self.count += 1;
    }

    pub(crate) fn rate(&self) -> Option<ClockRate> {
        let points = &self.points[..self.total.min(POINTS)];
        if points.len() < ENOUGH {
            return None;
        }
        let n = points.len() as f64;
        let mean_x = points.iter().map(|p| p.0).sum::<f64>() / n;
        let mean_y = points.iter().map(|p| p.1).sum::<f64>() / n;
        let (mut xx, mut xy) = (0.0, 0.0);
        for (x, y) in points {
            xx += (x - mean_x).powi(2);
            xy += (x - mean_x) * (y - mean_y);
        }
        let slope = xy / xx;
        let rest: f64 = points
            .iter()
            .map(|(x, y)| (y - mean_y - slope * (x - mean_x)).powi(2))
            .sum();
        Some(ClockRate {
            ppm: slope * 1e6,
            error: (rest / (n - 2.0) / xx).sqrt() * 1e6,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// A device that is `ppm` too fast, with time stamps that are up to `jitter` seconds late.
    fn run(ppm: f64, jitter: f64, seconds: u64) -> ClockMeter {
        let mut meter = ClockMeter::new(48_000);
        let mut random = 1u64;
        for block in 0..seconds * 100 {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let late = (random >> 40) as f64 / (1u64 << 24) as f64 * jitter;
            let time = 1000.0 + block as f64 * 0.01 / (1.0 + ppm * 1e-6) + late;
            meter.add(block * 480, Duration::from_secs_f64(time));
        }
        meter
    }

    #[test]
    fn a_drift_is_found_in_a_minute_although_the_time_stamps_are_rough() {
        for ppm in [-200.0, -20.0, 0.0, 50.0, 200.0] {
            let found = run(ppm, 0.001, 61).rate().unwrap();
            println!("{ppm}: {found:?}");
            assert!((found.ppm - ppm).abs() < 2.0, "{ppm}: {found:?}");
            assert!((found.ppm - ppm).abs() < 5.0 * found.error + 0.1);
        }
        assert_eq!(run(50.0, 0.001, 4).rate(), None);
    }

    #[test]
    fn a_pause_starts_the_measurement_again() {
        let mut meter = run(100.0, 0.0, 30);
        assert!(meter.rate().is_some());
        // The computer slept for an hour. The device did not go on in the meantime.
        for block in 3000..3700 {
            let time = Duration::from_secs(5000) + Duration::from_millis(block * 10);
            meter.add(block * 480, time);
        }
        let found = meter.rate();
        assert!(found.is_none_or(|found| found.ppm.abs() < 1.0), "{found:?}");
        // A position that jumps back, as after a restart of the device.
        meter.add(0, Duration::from_secs(9000));
        assert_eq!(meter.rate(), None);
    }

    #[test]
    fn the_difference_of_two_devices() {
        let microphone = ClockRate {
            ppm: 30.0,
            error: 3.0,
        };
        let speaker = ClockRate {
            ppm: -10.0,
            error: 4.0,
        };
        let drift = microphone.relative_to(speaker);
        assert_eq!((drift.ppm, drift.error), (40.0, 5.0));
    }
}
