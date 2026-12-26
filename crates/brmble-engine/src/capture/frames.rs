//! Blocks of any size become frames of 10 ms.
//!
//! A frame is ready with the block that has its last sample. What is left of the block waits for
//! the next one, and that is delay: with blocks of 10 ms it should be nothing, but after a first
//! block of 3 ms it would be 3 ms for as long as the microphone is open. [`Frames::align`] takes
//! that part out, when nobody speaks.

use crate::codec::FRAME_SAMPLES;
use crate::dsp::rise;

/// Blocks and frames to watch before it is clear what always stays behind. Enough for every period
/// that a device may have: blocks of 7 ms repeat after 10, which are 7 frames.
const BLOCKS: usize = 32;
const FRAMES: usize = 10;
/// Less than 1 ms may wait. Blocks whose length has no common measure with a frame always leave
/// something, and that takes turns: leaving it out would gain nothing.
const FEW: usize = 48;
/// Length of the fade between two pieces of sound that do not belong together: 2.5 ms.
pub(super) const SEAM: usize = 120;

pub(super) struct Frames {
    frame: [f32; FRAME_SAMPLES],
    filled: usize,
    /// The last samples that came, newest last.
    last: [f32; SEAM],
    /// Samples of the next sound that still have to be faded in over the end of the old one.
    seam: usize,
    /// Fewest samples left over in the last blocks, and how many blocks and frames that were.
    least: usize,
    blocks: usize,
    frames: usize,
    /// Samples that always stay behind.
    waiting: usize,
}

impl Frames {
    pub(super) fn new() -> Self {
        Self {
            frame: [0.0; FRAME_SAMPLES],
            filled: 0,
            last: [0.0; SEAM],
            seam: 0,
            least: usize::MAX,
            blocks: 0,
            frames: 0,
            waiting: 0,
        }
    }

    /// Samples that wait for the rest of their frame.
    pub(super) fn filled(&self) -> usize {
        self.filled
    }

    /// Takes the start of `block`, up to the end of a frame. Returns how much that was, and the
    /// frame if it is complete. Call it until nothing is left, and then [`Frames::block_ends`].
    pub(super) fn take(&mut self, block: &[f32]) -> (usize, Option<&mut [f32; FRAME_SAMPLES]>) {
        let count = block.len().min(FRAME_SAMPLES - self.filled);
        let new = &mut self.frame[self.filled..self.filled + count];
        for (new, &sample) in new.iter_mut().zip(block) {
            *new = checked(sample);
        }
        // The old sound goes on backwards while it fades out. That has no jump.
        for sample in new.iter_mut().take(self.seam) {
            let n = SEAM - self.seam;
            *sample = self.last[SEAM - 1 - n] * (1.0 - rise(n, SEAM)) + *sample * rise(n, SEAM);
            self.seam -= 1;
        }
        self.filled += count;
        (count, self.whole())
    }

    fn whole(&mut self) -> Option<&mut [f32; FRAME_SAMPLES]> {
        if self.filled < FRAME_SAMPLES {
            return None;
        }
        self.filled = 0;
        self.frames += 1;
        if self.seam == 0 {
            self.last
                .copy_from_slice(&self.frame[FRAME_SAMPLES - SEAM..]);
        }
        Some(&mut self.frame)
    }

    pub(super) fn block_ends(&mut self) {
        self.least = self.least.min(self.filled);
        self.blocks += 1;
        if self.blocks >= BLOCKS && self.frames >= FRAMES {
            self.waiting = self.least;
            self.watch();
        }
    }

    /// Leaves out samples that only wait, so that later frames are ready that much sooner. Returns
    /// how many.
    pub(super) fn align(&mut self) -> usize {
        let count = std::mem::take(&mut self.waiting).min(self.filled);
        if count < FEW {
            return 0;
        }
        self.leave_out(count);
        self.watch();
        count
    }

    fn watch(&mut self) {
        self.least = usize::MAX;
        self.blocks = 0;
        self.frames = 0;
    }

    /// The end of the sound so far.
    pub(super) fn ending(&self) -> [f32; SEAM] {
        let part = &self.frame[..self.filled];
        let count = part.len().min(SEAM);
        let mut ending = self.last;
        ending.rotate_left(count);
        ending[SEAM - count..].copy_from_slice(&part[part.len() - count..]);
        ending
    }

    /// Puts silence in the place of sound that was lost, at most `count` samples and up to the end
    /// of the frame. `ending` is the sound before the gap, of which the first `done` samples were
    /// filled already. Returns the same as [`Frames::take`].
    pub(super) fn fill(
        &mut self,
        ending: &[f32; SEAM],
        done: usize,
        count: usize,
    ) -> (usize, Option<&mut [f32; FRAME_SAMPLES]>) {
        let count = count.min(FRAME_SAMPLES - self.filled);
        let gap = &mut self.frame[self.filled..self.filled + count];
        for (n, sample) in gap.iter_mut().enumerate() {
            *sample = fading(ending, done + n);
        }
        self.filled += count;
        self.seam = 0;
        (count, self.whole())
    }

    /// The next sound does not belong to that before it, so it fades in over the end of that.
    pub(super) fn join(&mut self) {
        self.last = self.ending();
        self.seam = SEAM;
    }

    /// Forgets all sound.
    pub(super) fn restart(&mut self) {
        *self = Self::new();
    }

    fn leave_out(&mut self, count: usize) {
        self.frame.copy_within(count..self.filled, 0);
        self.filled -= count;
        // What is left starts later than the sound before it ended.
        let mut seam = 0;
        while seam < SEAM.min(self.filled) {
            let weight = rise(seam, SEAM);
            let old = self.last[SEAM - 1 - seam];
            self.frame[seam] = old * (1.0 - weight) + self.frame[seam] * weight;
            seam += 1;
        }
        self.seam = SEAM - seam;
    }
}

/// Sample `n` after the end of a sound: it goes on backwards and fades out in 2.5 ms.
fn fading(ending: &[f32; SEAM], n: usize) -> f32 {
    let old = ending.iter().rev().nth(n);
    old.map_or(0.0, |old| old * (1.0 - rise(n, SEAM)))
}

/// Ends a sound without a click: after the first `filled` samples it fades out, and the rest is
/// silence. `before` came before it, for when little or nothing is filled.
pub(super) fn fade_out(sound: &mut [f32], filled: usize, before: &[f32; SEAM]) {
    let mut ending = [0.0; SEAM];
    let old = before.iter().chain(&sound[..filled]).rev();
    for (ending, old) in ending.iter_mut().rev().zip(old) {
        *ending = *old;
    }
    for (n, sample) in sound[filled..].iter_mut().enumerate() {
        *sample = fading(&ending, n);
    }
}

/// A driver can give anything. Twice full scale leaves room for a gain that comes later, and a
/// number that is none would stay in the encoder for ever.
fn checked(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-2.0, 2.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Puts blocks through and returns the frames, with the number of samples that waited after
    /// each block.
    fn feed(frames: &mut Frames, blocks: &[&[f32]]) -> (Vec<f32>, Vec<usize>) {
        let (mut out, mut waited) = (Vec::new(), Vec::new());
        for block in blocks {
            let mut rest = *block;
            while !rest.is_empty() {
                let (count, frame) = frames.take(rest);
                if let Some(frame) = frame {
                    out.extend_from_slice(frame);
                }
                rest = &rest[count..];
            }
            frames.block_ends();
            waited.push(frames.filled());
        }
        (out, waited)
    }

    #[test]
    fn any_blocks_give_the_same_samples() {
        let sound: Vec<f32> = (0..48_000).map(|n| n as f32 / 48_000.0).collect();
        let mut frames = Frames::new();
        let mut blocks = Vec::new();
        let mut rest = &sound[..];
        for n in 0.. {
            let count = (n * 911 % 1500).min(rest.len());
            blocks.push(&rest[..count]);
            rest = &rest[count..];
            if rest.is_empty() {
                break;
            }
        }
        let (out, _) = feed(&mut frames, &blocks);
        assert_eq!(out, sound);
    }

    #[test]
    fn what_always_waits_is_left_out_once() {
        // A first block of 3 ms, and then blocks of 10 ms.
        let sound = [0.25; 480];
        let mut frames = Frames::new();
        feed(&mut frames, &[&sound[..144]]);
        let (_, waited) = feed(&mut frames, &[&sound[..]; 40]);
        assert!(waited.iter().all(|waited| *waited == 144));
        assert_eq!(frames.align(), 144);
        let (out, waited) = feed(&mut frames, &[&sound[..]; 40]);
        assert!(waited.iter().all(|waited| *waited == 0));
        // A steady sound stays steady across the seam.
        assert!(out.iter().all(|sample| (sample - 0.25).abs() < 1e-6));
        assert_eq!(frames.align(), 0);
    }

    #[test]
    fn blocks_that_do_not_fit_a_frame_wait_no_longer_than_they_must() {
        // 7 ms: what waits after a block takes turns between 0 and 9 ms.
        let sound = [0.25; 336];
        let mut frames = Frames::new();
        feed(&mut frames, &[&sound[..100]]);
        feed(&mut frames, &[&sound[..]; 70]);
        assert_eq!(frames.align(), 0);
        let (_, waited) = feed(&mut frames, &[&sound[..]; 70]);
        assert_eq!(waited.iter().min(), Some(&4));
        assert_eq!(waited.iter().max(), Some(&436));
    }

    #[test]
    fn a_seam_has_no_jump() {
        let largest = |sound: &[f32]| {
            let steps = sound.windows(2).map(|w| (w[1] - w[0]).abs());
            steps.fold(0.0, f32::max)
        };
        let mut frames = Frames::new();
        let (mut out, _) = feed(&mut frames, &[&[0.5; 480], &[0.5; 450]]);
        frames.join();
        out.extend(feed(&mut frames, &[&[-0.5; 500]]).0);
        // A gap that begins just before the end of a frame.
        let ending = frames.ending();
        let (count, frame) = frames.fill(&ending, 0, 200);
        assert_eq!(count, 10);
        out.extend_from_slice(frame.unwrap());
        assert_eq!(frames.fill(&ending, 10, 190), (190, None));
        frames.join();
        out.extend(feed(&mut frames, &[&[0.5; 290]]).0);
        assert_eq!(out.len(), 4 * 480);
        assert!(largest(&out) < 0.03, "{}", largest(&out));
        assert_eq!(out[3 * 480 + 150], 0.0);
        assert_eq!(out[4 * 480 - 1], 0.5);

        let mut sound = [0.5; 480];
        fade_out(&mut sound, 200, &[0.0; SEAM]);
        assert!(largest(&sound) < 0.03);
        assert_eq!(sound[479], 0.0);
        fade_out(&mut sound, 0, &[0.5; SEAM]);
        assert!((sound[0] - 0.5).abs() < 0.01 && largest(&sound) < 0.03);
    }

    #[test]
    fn samples_that_are_no_numbers_become_silence() {
        let mut frames = Frames::new();
        let block = [f32::NAN, f32::INFINITY, f32::MIN, 0.5];
        let (out, _) = feed(&mut frames, &[&block, &[0.0; 476]]);
        assert_eq!(out[..4], [0.0, 0.0, -2.0, 0.5]);
    }
}
