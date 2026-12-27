//! When a block was really recorded.
//!
//! A device can say that a block is younger than it is: that its first sample was recorded when the
//! block was handed over, for example. Then sound of up to one block from before the user unmuted
//! would count as sound from after it. One thing is certain whatever the device says: the last
//! sample was recorded before the block arrived. So a time that is later than that is wrong, and by
//! at least that much.
//!
//! A device that does this once does it always, and how much of it shows depends on how fast the
//! block came. So the largest error of the last blocks counts for the next ones too. What is left
//! is at most the time that the fastest of them took to get here, and that cannot be known.
//!
//! A time that is too early costs a bit of the start of a word at most. It never lets anything
//! leave, see [`Permission`](super::permission::Permission).

use super::permission::Nanos;

/// The largest error is forgotten after as many blocks as this, or twice as many.
const BLOCKS: u32 = 100;
/// A larger error is no habit of a device. It says nothing about the blocks after it.
const MOST: Nanos = 50_000_000;

#[derive(Debug, Default)]
pub(super) struct Stamps {
    /// Largest error of the blocks before, and of those that are counted now.
    late: [Nanos; 2],
    blocks: u32,
}

impl Stamps {
    /// When the first sample of a block was recorded that is so long and `arrived` then. The device
    /// says that it was at `time`.
    pub(super) fn correct(&mut self, time: Nanos, length: Nanos, arrived: Nanos) -> Nanos {
        let latest = arrived.saturating_sub(length);
        let late = time.saturating_sub(latest);
        if late <= MOST {
            self.late[1] = self.late[1].max(late);
        }
        let usual = self.late[0].max(self.late[1]);
        self.blocks += 1;
        if self.blocks == BLOCKS {
            self.late = [self.late[1], 0];
            self.blocks = 0;
        }
        time.saturating_sub(usual).min(latest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Nanos = 1_000_000;

    #[test]
    fn a_time_that_can_be_true_stays() {
        let mut stamps = Stamps::default();
        for n in 1..500 {
            let start = 10 * MS * n;
            let arrived = start + 10 * MS + n % 7 * MS;
            assert_eq!(stamps.correct(start, 10 * MS, arrived), start);
        }
    }

    #[test]
    fn a_device_that_is_always_late_is_corrected_by_what_it_showed() {
        let mut stamps = Stamps::default();
        for n in 1..500 {
            let start = 10 * MS * n;
            // Every eighth block comes at once.
            let took = n % 8 * MS;
            let time = stamps.correct(start + 9 * MS, 10 * MS, start + 10 * MS + took);
            assert!(time >= start && time <= start + took, "{n}");
            assert!(n < 8 || time == start, "{n}");
        }
    }

    #[test]
    fn one_wrong_time_is_forgotten() {
        let mut stamps = Stamps::default();
        let mut correct = |n: Nanos, late: Nanos| {
            let start = 10 * MS * n;
            let time = stamps.correct(start + late, 10 * MS, start + 11 * MS);
            time.abs_diff(start)
        };
        assert_eq!(correct(10, 8 * MS), MS);
        assert_eq!(correct(11, 0), 7 * MS);
        assert_eq!(correct(12 + 2 * u64::from(BLOCKS), 0), 7 * MS);
        for n in 0..2 * u64::from(BLOCKS) {
            correct(300 + n, 0);
        }
        assert_eq!(correct(600, 0), 0);
        // This one is so wrong that only it is corrected.
        assert_eq!(correct(601, 1000 * MS), MS);
        assert_eq!(correct(602, 0), 0);
    }

    #[test]
    fn absurd_times_stay_in_range() {
        let mut stamps = Stamps::default();
        for time in [0, 1, Nanos::MAX] {
            for length in [0, Nanos::MAX] {
                for arrived in [0, Nanos::MAX] {
                    assert!(stamps.correct(time, length, arrived) <= time);
                }
            }
        }
    }
}
