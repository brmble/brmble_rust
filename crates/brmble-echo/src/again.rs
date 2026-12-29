//! Finds the echo again after it jumped, with what the filter already knows of the room.
//!
//! The [`search`](crate::search) knows nothing of the room and has to learn it anew at every delay. But when only the
//! delay changed, the echo still looks as the filter says, and it is enough to look where that fits. If the room
//! changed too, nothing fits, and it is up to the search.

use crate::fft::dot;
use crate::search::{DOWN, LONGEST, SLOW_FRAME, Slow, band};
use crate::{FRAME, Frame};

/// The sound that has to fit, 100 ms at 4 kHz, and the room to look for it.
const HEARD: usize = 10 * SLOW_FRAME;
const PLACES: usize = LONGEST / DOWN;
/// How much of the microphone it has to explain, and for how many frames at the same place.
const FITS: f32 = 0.5;
const TIMES: usize = 3;
/// Everywhere else, further away than 1.5 ms, it has to leave at least twice as much. In a steady vowel it nearly fits
/// a pitch further on too, and then it waits for other sound.
const NEAR: usize = 6;
const WORSE: f32 = 2.0;
/// The exact place is looked for so far around that, and in 50 ms of sound.
const AROUND: usize = NEAR * DOWN;
const EXACT: usize = 5 * FRAME;
const PAST: usize = LONGEST + AROUND + EXACT;

/// All places are in samples of 48 kHz: by how much the echo comes later than what was imagined.
#[derive(Debug)]
pub struct Again {
    band: Vec<f32>,
    slow: [Slow; 2],
    /// The microphone and the echo as the filter imagines it, both with emphasis, oldest first.
    heard: Vec<f32>,
    imagined: Vec<f32>,
    slow_heard: Vec<f32>,
    slow_imagined: Vec<f32>,
    /// How well each place fits.
    fits: Vec<f32>,
    /// The last sample of the microphone, without emphasis.
    last: f32,
    place: usize,
    times: usize,
}

/// How much of a sound with power `own` something with power `other` explains, if they have `both` in common.
fn fits(both: f32, own: f32, other: f32) -> f32 {
    let both = both.max(0.0);
    both * both / (own * other).max(1.0)
}

fn push<const N: usize>(all: &mut [f32], new: [f32; N]) {
    all.copy_within(N.., 0);
    let from = all.len() - N;
    all[from..].copy_from_slice(&new);
}

impl Again {
    pub fn new() -> Self {
        Self {
            band: band(),
            slow: [Slow::new(), Slow::new()],
            heard: vec![0.0; EXACT],
            imagined: vec![0.0; PAST],
            slow_heard: vec![0.0; HEARD],
            slow_imagined: vec![0.0; PLACES + HEARD],
            fits: vec![0.0; PLACES],
            last: 0.0,
            place: 0,
            times: 0,
        }
    }

    /// Takes in 10 ms of both. `imagined` has the emphasis already.
    pub fn hear(&mut self, imagined: &Frame, microphone: &Frame, emphasis: f32) {
        let heard = microphone.map(|now| {
            let x = now - emphasis * self.last;
            self.last = now;
            x
        });
        push(&mut self.slow_heard, self.slow[0].run(&self.band, &heard));
        push(
            &mut self.slow_imagined,
            self.slow[1].run(&self.band, imagined),
        );
        push(&mut self.heard, heard);
        push(&mut self.imagined, *imagined);
    }

    /// Where the echo is, if it fits well there and did so in the last frames too.
    pub fn look(&mut self) -> Option<usize> {
        let own = dot(&self.slow_heard, &self.slow_heard);
        let mut other = dot(&self.slow_imagined[PLACES..], &self.slow_imagined[PLACES..]);
        let (mut best, mut place) = (0.0, 0);
        for (later, all) in self.fits.iter_mut().enumerate() {
            let from = PLACES - later;
            let stretch = &self.slow_imagined[from..from + HEARD];
            let fit = fits(dot(stretch, &self.slow_heard), own, other);
            *all = fit;
            if fit > best {
                (best, place) = (fit, later);
            }
            let (new, old) = (self.slow_imagined[from - 1], stretch[HEARD - 1]);
            other = (other + new * new - old * old).max(0.0);
        }
        let before = &self.fits[..place.saturating_sub(NEAR)];
        let after = &self.fits[(place + NEAR + 1).min(PLACES)..];
        let other = before.iter().chain(after).copied().fold(0.0, f32::max);
        if best < FITS || 1.0 - other < WORSE * (1.0 - best) {
            self.times = 0;
            return None;
        }
        self.times = if place.abs_diff(self.place) <= 1 {
            self.times + 1
        } else {
            1
        };
        self.place = place;
        if self.times < TIMES {
            return None;
        }
        self.times = 0;
        Some(self.exactly(place * DOWN))
    }

    /// The place near this one that fits best, to the sample.
    fn exactly(&self, near: usize) -> usize {
        let own = dot(&self.heard, &self.heard);
        let (mut best, mut place) = (0.0, near);
        for later in near.saturating_sub(AROUND)..=(near + AROUND).min(PAST - EXACT) {
            let from = PAST - EXACT - later;
            let echo = &self.imagined[from..from + EXACT];
            let fit = fits(dot(echo, &self.heard), own, dot(echo, echo));
            if fit > best {
                (best, place) = (fit, later);
            }
        }
        place
    }
}
