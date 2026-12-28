//! Whether it is worth it to wait for the copies of lost packets, see [`codec::copies`](crate::codec::copies).

use crate::codec::FRAME_SAMPLES;
use crate::codec::copies::DISTANCE;

const FRAME: i64 = FRAME_SAMPLES as i64;
/// While more than this share of the last seconds got lost, playback waits for copies, until less than the other
/// is.
const MUCH_LOSS: f32 = 0.03;
const LITTLE_LOSS: f32 = 0.01;
/// Units of 10 ms over which the loss is a mean: 2 s.
const LOSS_UNITS: f32 = 200.0;
/// More missing units than this are a pause whose last packet got lost, and not half a second of lost speech.
const PAUSE: u64 = 50;
/// After so many units without a copy this talker does not send them any more: 1 s.
const NO_COPIES: u64 = 100;
/// Samples of silence after which nobody knows how the network is now: 10 s.
const FORGET: i64 = 1000 * FRAME;

/// What one talker lost of late, and whether copies come that can make up for it. What somebody else loses has no
/// say in it.
///
/// It counts what the numbers and the ends of speech tell. Nobody can know what got lost at the start of speech. A
/// copy does not make up for a loss here, or the wait would end because it works.
#[derive(Debug, Clone, Copy)]
pub(super) struct Losses {
    /// The number that comes next, while somebody speaks.
    next: Option<u64>,
    share: f32,
    without_copy: u64,
    waits: bool,
}

impl Losses {
    pub fn new() -> Self {
        Self {
            next: None,
            share: 0.0,
            without_copy: NO_COPIES,
            waits: false,
        }
    }

    /// The numbers go on somewhere else.
    pub fn jump(&mut self) {
        self.next = None;
    }

    /// A packet of `units` came for the first time, `silence` samples after the one before.
    pub fn came(&mut self, sequence: u64, units: u64, last: bool, has_copy: bool, silence: i64) {
        if silence > FORGET {
            *self = Self::new();
        }
        self.without_copy = if has_copy {
            0
        } else {
            self.without_copy.saturating_add(units).min(NO_COPIES)
        };
        let units = units.max(1);
        let missing = self.next.map(|next| sequence.wrapping_sub(next) as i64);
        // It was counted as lost when the one after it came.
        if missing.is_some_and(|missing| missing < 0) {
            return;
        }
        let share = (units as f32 / LOSS_UNITS).min(1.0);
        let missing = missing.map_or(0, i64::unsigned_abs);
        if missing <= PAUSE {
            for _ in 0..missing / units {
                self.share += (1.0 - self.share) * share;
            }
        }
        self.share -= self.share * share;
        self.next = (!last).then(|| sequence.wrapping_add(units));
        let enough = if self.waits { LITTLE_LOSS } else { MUCH_LOSS };
        self.waits = self.share > enough && self.without_copy < NO_COPIES;
    }

    /// How much longer to wait, in samples: until the packet with the copy is there.
    pub fn wait(&self) -> i64 {
        if self.waits {
            DISTANCE as i64 * FRAME
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: i64 = 960;

    /// Feeds packets of 10 ms: the number, whether it is the last, whether it has a copy.
    fn feed(losses: &mut Losses, packets: impl IntoIterator<Item = (u64, bool, bool)>) {
        for (sequence, last, has_copy) in packets {
            losses.came(sequence, 1, last, has_copy, FRAME);
        }
    }

    fn speech(numbers: std::ops::Range<u64>) -> impl Iterator<Item = (u64, bool, bool)> {
        numbers.map(|sequence| (sequence, false, true))
    }

    fn every_tenth_lost(numbers: std::ops::Range<u64>) -> impl Iterator<Item = (u64, bool, bool)> {
        speech(numbers).filter(|(sequence, ..)| sequence % 10 != 9)
    }

    #[test]
    fn waits_while_packets_get_lost_and_copies_come() {
        let mut losses = Losses::new();
        feed(&mut losses, speech(0..500));
        assert_eq!(losses.wait(), 0);
        feed(&mut losses, every_tenth_lost(500..700));
        assert_eq!(losses.wait(), WAIT);
        // From some 6% to 1% takes 1.8 times the 2 s.
        feed(&mut losses, speech(700..900));
        assert_eq!(losses.wait(), WAIT);
        feed(&mut losses, speech(900..1200));
        assert_eq!(losses.wait(), 0);
        // One lost packet is no reason.
        feed(&mut losses, speech(1201..1300));
        assert_eq!(losses.wait(), 0);
    }

    #[test]
    fn without_copies_there_is_nothing_to_wait_for() {
        let mut losses = Losses::new();
        let without = |(sequence, last, _)| (sequence, last, false);
        feed(&mut losses, every_tenth_lost(0..500).map(without));
        assert_eq!(losses.wait(), 0);
        feed(&mut losses, every_tenth_lost(500..510));
        assert_eq!(losses.wait(), WAIT);
        feed(&mut losses, every_tenth_lost(510..600).map(without));
        assert_eq!(losses.wait(), WAIT);
        feed(&mut losses, every_tenth_lost(600..625).map(without));
        assert_eq!(losses.wait(), 0);
    }

    #[test]
    fn a_pause_is_no_loss() {
        let mut losses = Losses::new();
        // Each word ends properly, or its last packets got lost and the pause was long.
        for word in 0..20 {
            let start = word * 200;
            feed(&mut losses, speech(start..start + 100));
            if word % 2 == 0 {
                feed(&mut losses, [(start + 100, true, false)]);
            }
        }
        assert_eq!(losses.wait(), 0);
        assert!(losses.share < 1e-6);
    }

    #[test]
    fn a_short_pause_changes_nothing_and_a_long_one_everything() {
        for (silence, wait) in [(300 * FRAME, WAIT), (FORGET + 1, 0)] {
            let mut losses = Losses::new();
            feed(&mut losses, every_tenth_lost(0..500));
            feed(&mut losses, [(500, true, true)]);
            losses.came(5000, 1, false, false, silence);
            assert_eq!(losses.wait(), wait, "{silence}");
        }
    }

    #[test]
    fn late_packets_and_other_numbers_do_not_confuse_it() {
        let mut losses = Losses::new();
        feed(&mut losses, every_tenth_lost(0..200));
        let share = losses.share;
        // They come after all.
        feed(
            &mut losses,
            (150..199).map(|sequence| (sequence, false, true)),
        );
        assert_eq!(losses.share, share);
        // The talker counts from somewhere else, and much further back.
        losses.jump();
        feed(&mut losses, speech(0..600));
        assert_eq!(losses.wait(), 0);
        // Numbers of 64 bits run over.
        losses.jump();
        losses.came(u64::MAX, 1, false, true, FRAME);
        losses.came(0, 12, false, true, FRAME);
        assert_eq!(losses.next, Some(12));
    }
}
