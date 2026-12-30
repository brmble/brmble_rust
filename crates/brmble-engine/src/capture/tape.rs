//! Sound that may leave and has not left yet.
//!
//! The start of a word is only recognised after it. When sending starts there, everything runs that
//! much behind, and [`Tape::cut`] takes the delay out again: pitch periods in a voice, any length
//! where there is only noise.

use crate::dsp::{FADE, MAX_PERIOD, best_period, quiet_start, rise};

pub(super) struct Tape {
    samples: Box<[f32]>,
    start: usize,
    end: usize,
}

impl Tape {
    /// Room for `capacity` samples.
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            // Twice as much, so that the sound rarely has to move to the front.
            samples: vec![0.0; 2 * capacity].into(),
            start: 0,
            end: 0,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.end - self.start
    }

    pub(super) fn clear(&mut self) {
        self.start = 0;
        self.end = 0;
    }

    pub(super) fn push(&mut self, sound: &[f32]) {
        if self.end + sound.len() > self.samples.len() {
            self.samples.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        // The caller keeps to the capacity. Better old sound lost than a panic.
        if self.end + sound.len() > self.samples.len() {
            self.clear();
        }
        self.samples[self.end..self.end + sound.len()].copy_from_slice(sound);
        self.end += sound.len();
    }

    /// Forgets the newest `count` samples.
    pub(super) fn drop_last(&mut self, count: usize) {
        self.end -= count.min(self.len());
    }

    /// The newest samples, for a deliberate fault.
    #[cfg(feature = "faults")]
    pub(super) fn last(&self, count: usize) -> &[f32] {
        &self.samples[self.end - count.min(self.len())..self.end]
    }

    /// Moves the oldest samples to `out` and returns how many there were.
    pub(super) fn take(&mut self, out: &mut [f32]) -> usize {
        let count = out.len().min(self.len());
        out[..count].copy_from_slice(&self.samples[self.start..self.start + count]);
        self.start += count;
        count
    }

    /// Takes out up to `most` samples at the front and joins what is left without a click. Returns
    /// how many went: all of them from sound with a power below `noise` per sample, or what comes before
    /// a sound in it. Otherwise a whole number of pitch periods. With `force` also one that does not fit well.
    pub(super) fn cut(&mut self, most: usize, noise: f32, force: bool) -> usize {
        let most = most.min(MAX_PERIOD).min(self.len().saturating_sub(FADE));
        if most == 0 {
            return 0;
        }
        let quiet = quiet_start(&self.samples[self.start..self.start + most + FADE], noise);
        let period = if quiet >= FADE {
            Some((quiet - FADE).min(most))
        } else {
            let after = |from: usize, period: usize| from + period;
            best_period(&self.samples, self.start, most, force, after)
        };
        self.leave_out(period.unwrap_or(0))
    }

    /// Takes out as much as another run did.
    #[cfg(feature = "faults")]
    pub(super) fn cut_exactly(&mut self, count: usize) -> usize {
        self.leave_out(count.min(self.len().saturating_sub(FADE)))
    }

    fn leave_out(&mut self, count: usize) -> usize {
        let start = self.start;
        let fade = FADE.min(count);
        for n in 0..fade {
            let (old, new) = (self.samples[start + n], self.samples[start + count + n]);
            self.samples[start + count + n] = old + (new - old) * rise(n, fade);
        }
        self.start += count;
        count
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    /// A voice of 125 Hz: a period of 384 samples.
    fn voice(n: usize) -> f32 {
        let turn = TAU * n as f32 / 384.0;
        0.2 * (turn.sin() + 0.5 * (2.0 * turn).sin() + 0.3 * (5.0 * turn).cos())
    }

    fn corner(signal: &[f32]) -> f32 {
        let corners = signal.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs());
        corners.fold(0.0, f32::max)
    }

    #[test]
    fn sound_comes_out_as_it_went_in() {
        let mut tape = Tape::new(1000);
        let mut out = [0.0; 480];
        let mut next = 0;
        for n in 0..500 {
            let count = 1 + n * 37 % 480;
            let sound: Vec<f32> = (next..next + count).map(|n| n as f32).collect();
            next += count;
            tape.push(&sound);
            assert_eq!(tape.len(), count);
            assert_eq!(tape.take(&mut out), count);
            assert_eq!(out[..count], sound);
        }
        tape.push(&[1.0, 2.0, 3.0]);
        tape.drop_last(1);
        assert_eq!((tape.take(&mut out), out[1]), (2, 2.0));
        tape.push(&[1.0, 2.0, 3.0]);
        tape.drop_last(4);
        assert_eq!(tape.take(&mut out), 0);
        tape.push(&[1.0, 2.0, 3.0]);
        tape.clear();
        assert_eq!(tape.take(&mut out), 0);
    }

    #[test]
    fn a_cut_in_a_voice_is_a_whole_period_and_makes_no_corner() {
        let whole: Vec<f32> = (0..2000).map(voice).collect();
        let mut tape = Tape::new(2000);
        tape.push(&whole);
        let mut out = [0.0; 2000];
        assert_eq!(tape.take(&mut out[..480]), 480);
        let gone = tape.cut(MAX_PERIOD, 1e-6, false);
        assert!(gone.abs_diff(384) <= 1, "{gone}");
        let left = tape.take(&mut out[480..]);
        assert_eq!(left, 2000 - 480 - gone);
        assert!(corner(&out[..480 + left]) < 1.2 * corner(&whole));
    }

    /// A "t" or a click of the tongue does not go with the silence around it.
    #[test]
    fn a_short_sound_in_a_silence_is_sent() {
        let mut seed = 1_u32;
        let mut noise = |level: f32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            level * ((seed >> 8) as f32 / 8_388_608.0 - 1.0)
        };
        // Without the noise of the room.
        let loud = |sound: &[f32]| -> f32 {
            let loud = sound.iter().filter(|s| s.abs() > 0.004);
            loud.map(|s| s * s).sum()
        };
        for length in [96, 192, 384] {
            for room in [0.0, 0.002] {
                let mut gone = 0;
                for place in (0..MAX_PERIOD + FADE + 50).step_by(12) {
                    let sound: Vec<f32> = (0..2000)
                        .map(|n| {
                            noise(if (place..place + length).contains(&n) {
                                0.05
                            } else {
                                room
                            })
                        })
                        .collect();
                    let mut tape = Tape::new(2000);
                    tape.push(&sound);
                    let count = tape.cut(MAX_PERIOD, 1e-5, false);
                    let mut out = [0.0; 2000];
                    tape.take(&mut out);
                    let sent = loud(&out) / loud(&sound);
                    assert!(
                        (0.98..1.02).contains(&sent),
                        "{length} at {place}, room {room}: {count}, {sent}"
                    );
                    gone += count;
                }
                // What is quiet before it can still go.
                assert!(gone > 10 * MAX_PERIOD, "{length}, {room}: {gone}");
            }
        }
    }

    #[test]
    fn less_than_a_period_only_goes_in_noise() {
        let mut tape = Tape::new(2000);
        tape.push(&[0.01; 1000]);
        assert_eq!(tape.cut(50, 1e-6, false), 0);
        assert_eq!(tape.cut(50, 1e-3, false), 50);
        assert_eq!(tape.len(), 950);
        // It never looks beyond the end.
        let mut out = [0.0; 2000];
        tape.take(&mut out[..950 - FADE - 10]);
        assert_eq!(tape.cut(500, 1e-3, false), 10);
        assert_eq!(tape.cut(500, 1e-3, false), 0);
    }
}
