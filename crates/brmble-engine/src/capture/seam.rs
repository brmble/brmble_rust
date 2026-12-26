//! Joins pieces of sound that do not belong together, without a click.
//!
//! It makes the end of a piece from what it gave before and from nothing else. So a fade never
//! holds sound that was not allowed, and it does not matter why a piece is missing: the microphone
//! lost it, it may not leave, or it was left out.

use crate::dsp::rise;

/// Length of a fade: 2.5 ms.
pub(super) const SEAM: usize = 120;

pub(super) struct Seam {
    /// The last samples that were given, as a ring, and where the oldest is.
    given: [f32; SEAM],
    oldest: usize,
    /// End of the piece before, newest first, and how much of its fade is done.
    old: [f32; SEAM],
    gone: usize,
    /// How much of the fade of the new piece is done.
    come: usize,
    sounding: bool,
}

impl Seam {
    pub(super) fn new() -> Self {
        Self {
            given: [0.0; SEAM],
            oldest: 0,
            old: [0.0; SEAM],
            gone: SEAM,
            come: 0,
            sounding: false,
        }
    }

    /// The next sample. Nothing if it is missing. `follows` says that it belongs to the one before.
    pub(super) fn next(&mut self, sample: Option<f32>, follows: bool) -> f32 {
        let breaks = self.sounding && !(sample.is_some() && follows);
        if breaks {
            for (n, old) in self.old.iter_mut().enumerate() {
                *old = self.given[(self.oldest + SEAM - 1 - n) % SEAM];
            }
            self.gone = 0;
        }
        if breaks || !self.sounding {
            self.come = 0;
        }
        self.sounding = sample.is_some();

        let mut out = 0.0;
        if self.gone < SEAM {
            // The old sound goes on backwards while it fades out. That has no jump.
            out += self.old[self.gone] * (1.0 - rise(self.gone, SEAM));
            self.gone += 1;
        }
        if let Some(sample) = sample {
            if self.come < SEAM {
                out += sample * rise(self.come, SEAM);
                self.come += 1;
            } else {
                out += sample;
            }
        }
        self.given[self.oldest] = out;
        self.oldest = (self.oldest + 1) % SEAM;
        out
    }
}

/// Ends a sound: after the first `filled` samples it fades out, and the rest is silence. `before`
/// came before it, for when little or nothing is filled. Without room for that, the end of the sound
/// itself fades out.
pub(super) fn fade_out(sound: &mut [f32], filled: usize, before: &[f32; SEAM]) {
    if sound.len() - filled < SEAM {
        for (n, sample) in sound.iter_mut().rev().take(SEAM).enumerate() {
            *sample *= rise(n, SEAM);
        }
        return;
    }
    let mut ending = [0.0; SEAM];
    let old = before.iter().chain(&sound[..filled]).rev();
    for (ending, old) in ending.iter_mut().zip(old) {
        *ending = *old;
    }
    let ending = ending.iter().enumerate();
    let fade = ending.map(|(n, old)| old * (1.0 - rise(n, SEAM)));
    for (sample, fade) in sound[filled..]
        .iter_mut()
        .zip(fade.chain(std::iter::repeat(0.0)))
    {
        *sample = fade;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn largest(sound: &[f32]) -> f32 {
        let steps = sound.windows(2).map(|w| (w[1] - w[0]).abs());
        steps.fold(0.0, f32::max)
    }

    #[test]
    fn sound_without_breaks_stays_as_it_is_after_the_first_fade() {
        let mut seam = Seam::new();
        let out: Vec<f32> = (0..1000).map(|_| seam.next(Some(0.5), true)).collect();
        assert!(out[0] < 0.01 && largest(&out) < 0.01);
        assert!(out[SEAM..].iter().all(|sample| *sample == 0.5));
    }

    #[test]
    fn no_gap_and_no_seam_makes_a_jump() {
        for gap in [0, 1, 48, 119, 120, 121, 500] {
            let mut seam = Seam::new();
            let mut out: Vec<f32> = (0..500).map(|_| seam.next(Some(0.5), true)).collect();
            out.extend((0..gap).map(|_| seam.next(None, false)));
            out.extend((0..500).map(|n| seam.next(Some(-0.5), n > 0)));
            assert!(largest(&out) < 0.03, "{gap}: {}", largest(&out));
            if gap > SEAM {
                assert_eq!(out[500 + SEAM], 0.0);
            }
            assert_eq!(out[out.len() - 1], -0.5);
        }
        // A steady sound stays steady across a seam.
        let mut seam = Seam::new();
        let out: Vec<f32> = (0..999).map(|n| seam.next(Some(0.25), n != 500)).collect();
        assert!(
            out[SEAM..]
                .iter()
                .all(|sample| (sample - 0.25).abs() < 1e-6)
        );
    }

    #[test]
    fn an_end_fades_out() {
        let mut sound = [0.5; 480];
        fade_out(&mut sound, 200, &[0.0; SEAM]);
        assert!(largest(&sound) < 0.03);
        assert_eq!(sound[479], 0.0);
        fade_out(&mut sound, 0, &[0.5; SEAM]);
        assert!((sound[0] - 0.5).abs() < 0.01 && largest(&sound) < 0.03);
        sound.fill(0.5);
        fade_out(&mut sound, 480, &[0.5; SEAM]);
        assert!(sound[479] < 0.01 && sound[300] == 0.5 && largest(&sound) < 0.03);
    }
}
