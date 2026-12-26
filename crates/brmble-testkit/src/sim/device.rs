//! When the loudspeaker asks for samples, and for how many.

use std::time::Duration;

/// Sizes of the blocks that a device asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocks {
    Fixed(usize),
    /// Any size between these two, as on Android and iPhone.
    Random(usize, usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub blocks: Blocks,
    /// How much faster its clock runs than that of the talkers, in parts per million.
    pub drift_ppm: f64,
    /// Each callback comes up to this much later than it should. The next one is not later for it,
    /// but never comes before this one.
    pub late: Duration,
    /// When the first callback comes. Moves all callbacks against the packets.
    pub phase: Duration,
    pub seed: u64,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            blocks: Blocks::Fixed(480),
            drift_ppm: 0.0,
            late: Duration::ZERO,
            phase: Duration::from_millis(5),
            seed: 1,
        }
    }
}

impl Device {
    /// The time and size of every callback, without end.
    pub fn callbacks(&self) -> impl Iterator<Item = (Duration, usize)> {
        let rate = 48_000.0 * (1.0 + self.drift_ppm * 1e-6);
        let mut random = Random(self.seed);
        let mut played = 0u64;
        let mut before = Duration::ZERO;
        std::iter::repeat_with(move || {
            let count = match self.blocks {
                Blocks::Fixed(count) => count,
                Blocks::Random(from, to) => from + random.below((to - from + 1) as u64) as usize,
            };
            let late = random.below(self.late.as_nanos() as u64 + 1);
            let due = self.phase + Duration::from_secs_f64(played as f64 / rate);
            let now = (due + Duration::from_nanos(late)).max(before);
            played += count as u64;
            before = now;
            (now, count)
        })
    }
}

/// SplitMix64, so that a seed gives the same numbers on every machine.
pub(crate) struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// From 0 to `limit`, without `limit` itself.
    pub fn below(&mut self, limit: u64) -> u64 {
        ((u128::from(self.next()) * u128::from(limit)) >> 64) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fast_device_plays_an_hour_in_less_time() {
        let device = Device {
            drift_ppm: 200.0,
            phase: Duration::ZERO,
            ..Device::default()
        };
        let (last, _) = device.callbacks().nth(360_000).unwrap();
        let early = Duration::from_secs(3600) - last;
        assert!((719..=721).contains(&early.as_millis()), "{early:?}");
    }

    #[test]
    fn irregular_callbacks_never_go_back_in_time_and_do_not_drift() {
        let device = Device {
            blocks: Blocks::Random(1, 4096),
            late: Duration::from_millis(30),
            ..Device::default()
        };
        let mut played = 0;
        let mut before = Duration::ZERO;
        for (now, count) in device.callbacks().take(10_000) {
            let due = device.phase + Duration::from_secs_f64(played as f64 / 48_000.0);
            assert!(now >= before && now >= due);
            assert!(now - due <= device.late + Duration::from_nanos(1));
            assert!((1..=4096).contains(&count));
            played += count;
            before = now;
        }
    }
}
