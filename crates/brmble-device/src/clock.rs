//! How fast the clock of a device really runs.
//!
//! Each device has a crystal of its own. The system reports how many frames a device has played or
//! recorded at a certain time. The slope of that over time, compared with the rate that the device
//! claims, is how far its clock is off. Both devices are measured against the clock of the
//! computer, so the difference between two results is the drift between those devices.
//!
//! The position is less exact than it looks. The USB driver of Windows counts what it sends in units
//! of 1 ms, on the clock of the computer. Between two steps the position says nothing about the
//! crystal of the device, however straight the line is, and that shows only in a step of 1 ms now
//! and then (measured, see the README). So a result is never better than [`STEP`] over the time that
//! was measured, and only time helps.

use crate::Time;

/// Seconds that become one mean. Within it, the errors of single time stamps average out.
const SPACING: f64 = 0.5;
/// Seconds after the start that do not count, because a device may still change its position then.
const SETTLE: f64 = 3.0;
/// When there are this many points, each two become one. So all of the time counts and the memory is
/// fixed.
const POINTS: usize = 120;
/// Means in one point, at most. From then on the oldest point goes: after 16 minutes, because the
/// temperature changes a crystal.
const MOST_MEANS: u32 = 16;
/// Seconds of measuring before there is a result.
const ENOUGH: f64 = 5.0;
/// The position can be this many seconds off, for as long as it likes.
const STEP: f64 = 0.001;
/// A jump by this many seconds within two or three means is no drift. Something stopped.
const JUMP: f64 = 0.002;

/// How far a clock is off.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockRate {
    /// Parts per million. Above 0 the device is faster than the clock of the computer.
    pub ppm: f64,
    /// Standard error of that number: large in the first minutes, and about 1 after 15 minutes.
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
    /// The mean that is being made, of time and deviation, and the last two deviations before it.
    mean: Mean,
    slot: u64,
    before: [Option<f64>; 2],
    /// The point that is being made of means, and how many it takes.
    point: Mean,
    means: u32,
    points: [(f64, f64); POINTS],
    total: usize,
}

#[derive(Clone, Copy, Default)]
struct Mean {
    x: f64,
    y: f64,
    count: u32,
}

impl Mean {
    fn add(&mut self, (x, y): (f64, f64)) {
        self.x += x;
        self.y += y;
        self.count += 1;
    }

    /// The mean, if there is any, and begins a new one.
    fn take(&mut self) -> Option<(f64, f64)> {
        let Self { x, y, count } = std::mem::take(self);
        (count > 0).then(|| (x / f64::from(count), y / f64::from(count)))
    }
}

impl ClockMeter {
    pub(crate) fn new(rate: u32) -> Self {
        Self {
            rate: f64::from(rate),
            origin: None,
            mean: Mean::default(),
            slot: 0,
            before: [None; 2],
            point: Mean::default(),
            means: 1,
            points: [(0.0, 0.0); POINTS],
            total: 0,
        }
    }

    fn restart(&mut self, position: u64, time: Time) {
        self.origin = Some((position, time));
        self.mean = Mean::default();
        self.slot = 0;
        self.before = [None; 2];
        self.point = Mean::default();
        self.means = 1;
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
        if slot != self.slot
            && let Some(mean) = self.mean.take()
        {
            // A jump within a mean shows for a part in that one and for a part in the next.
            let jumped = |y: &f64| (mean.1 - y).abs() > JUMP;
            if self.before.iter().flatten().any(jumped) {
                return self.restart(position, time);
            }
            self.before = [Some(mean.1), self.before[0]];
            if mean.0 >= SETTLE {
                self.keep(mean);
            }
        }
        self.slot = slot;
        self.mean.add((x, y));
    }

    fn keep(&mut self, mean: (f64, f64)) {
        self.point.add(mean);
        if self.point.count < self.means {
            return;
        }
        if self.total == POINTS && self.means < MOST_MEANS {
            for n in 0..POINTS / 2 {
                let (a, b) = (self.points[2 * n], self.points[2 * n + 1]);
                self.points[n] = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            }
            self.total = POINTS / 2;
            // The present one is only half of a point now.
            self.means *= 2;
            return;
        }
        if let Some(point) = self.point.take() {
            self.points[self.total % POINTS] = point;
            self.total += 1;
        }
    }

    pub(crate) fn rate(&self) -> Option<ClockRate> {
        let points = &self.points[..self.total.min(POINTS)];
        let first = points.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
        let last = points.iter().map(|p| p.0).fold(0.0, f64::max);
        let span = last - first + SPACING * f64::from(self.means);
        // The comparison also fails without any points.
        if points.len() < 3 || span < ENOUGH {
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
            error: (rest / (n - 2.0) / xx).sqrt().hypot(STEP / span) * 1e6,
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

    /// A USB device. Its driver counts rounds of 7 ms on the clock of the computer, which is 16.6
    /// ppm slow here. The device itself is `ppm` fast, and that only shows in a step of 1 ms each
    /// time that the difference is that large. `phase`, from 0 to 1, is when the first one comes.
    fn usb(ppm: f64, phase: f64, seconds: u64) -> ClockMeter {
        const HOST: f64 = -16.6;
        let mut meter = ClockMeter::new(48_000);
        for round in 0..seconds * 1000 / 7 {
            let time = round as f64 * 0.007;
            let steps = (time * (ppm - HOST) * 1e-3 + phase).floor();
            let frames = 48_000.0 * (time * (1.0 + HOST * 1e-6) + (steps + 1.0) * 1e-3);
            meter.add(frames as u64, Duration::from_secs_f64(1000.0 + time));
        }
        meter
    }

    #[test]
    fn the_error_covers_the_steps_of_a_usb_device() {
        assert_eq!(usb(0.0, 0.0, 8).rate(), None);
        for seconds in [9, 10, 20, 30, 60, 120, 600, 1500] {
            let mut errors = Vec::new();
            for ppm in [-100.0, -40.0, -16.6, 0.0, 8.0, 30.0, 90.0] {
                for phase in 0..20 {
                    let found = usb(ppm, f64::from(phase) / 20.0, seconds).rate().unwrap();
                    let off = (found.ppm - ppm).abs();
                    assert!(
                        off < 2.0 * found.error,
                        "{ppm} {phase} {seconds}: {found:?}"
                    );
                    errors.push(found.error);
                }
            }
            let most = errors.iter().copied().fold(0.0, f64::max);
            println!("{seconds} s: +/- {most:.1} ppm");
            // It gets better with time, and the error does not hide how good it is.
            let time = seconds.min(900) as f64;
            assert!(most < 1.5 * 1e3 / (time - 4.0), "{seconds}: {most}");
        }
    }

    #[test]
    fn a_step_right_after_the_start_does_no_harm() {
        let mut meter = ClockMeter::new(48_000);
        for round in 0..1700u64 {
            // Measured: 1.79 s after a start that made the period of the device shorter.
            let step = if round > 255 { 48 } else { 0 };
            meter.add(round * 336 + step, Duration::from_millis(1000 + round * 7));
        }
        let found = meter.rate().unwrap();
        assert!(found.ppm.abs() < 0.1, "{found:?}");
    }

    #[test]
    fn a_short_silence_starts_the_measurement_again() {
        // One round of 2.7 ms was missing, at any moment within a mean.
        for block in 2940..3060 {
            let mut meter = run(0.0, 0.0, 29);
            assert!(meter.rate().is_some());
            for n in 2900..3300 {
                let late = if n < block { 0.0 } else { 0.00267 };
                let time = 1000.0 + n as f64 * 0.01 + late;
                meter.add(n * 480, Duration::from_secs_f64(time));
            }
            assert_eq!(meter.rate(), None, "{block}");
        }
    }

    #[test]
    fn a_pause_starts_the_measurement_again() {
        let mut meter = run(100.0, 0.0, 30);
        assert!(meter.rate().is_some());
        // The computer slept for an hour. The device did not go on in the meantime.
        for block in 3000..4200 {
            let time = Duration::from_secs(5000) + Duration::from_millis(block * 10);
            meter.add(block * 480, time);
        }
        let found = meter.rate();
        assert!(
            found.is_some_and(|found| found.ppm.abs() < 1.0),
            "{found:?}"
        );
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
