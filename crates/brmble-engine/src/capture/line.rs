//! The time line of the recording: every sample with the moment it was recorded.
//!
//! Blocks of any size come in, and frames of 10 ms are made of them for the detector. A frame is
//! ready with the block that has its last sample. What is left of the block waits for the next one,
//! and that is delay: with blocks of 10 ms it should be nothing, but after a first block of 3 ms it
//! would be 3 ms for as long as the microphone is open. [`Line::align`] takes that part out, when
//! nobody speaks.
//!
//! **This also holds sound that may not leave.** It never does by itself: [`Line::passing`] is the
//! only way out, and [`Capture`](super::Capture) asks [`Permission`](super::permission::Permission)
//! about each sample there.

use super::permission::Nanos;
use crate::codec::{FRAME_SAMPLES, SAMPLE_RATE};

/// Blocks and frames to watch before it is clear what always stays behind. Enough for every period
/// that a device may have: blocks of 7 ms repeat after 10, which are 7 frames.
const BLOCKS: usize = 32;
const FRAMES: usize = 10;
/// Less than 1 ms may wait. Blocks whose length has no common measure with a frame always leave
/// something, and that takes turns: leaving it out would gain nothing.
const FEW: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Sound,
    /// It does not follow on the sample before it.
    Break,
    /// The microphone lost it.
    Lost,
}

/// One sample.
#[derive(Debug, Clone, Copy)]
pub(super) struct Recorded {
    pub sample: f32,
    pub kind: Kind,
    pub at: Nanos,
}

pub(super) struct Line {
    samples: Box<[Recorded]>,
    /// Samples that are kept, also after they were passed on.
    history: usize,
    /// First sample that was not passed on, end of the last frame, and end of everything.
    next: usize,
    framed: usize,
    end: usize,
    /// The next sample does not follow on the last one.
    broken: bool,
    /// Fewest samples left over in the last blocks, and how many blocks and frames that were.
    least: usize,
    blocks: usize,
    frames: usize,
    /// Samples that always stay behind.
    waiting: usize,
}

impl Line {
    /// Keeps the last `history` samples.
    pub(super) fn new(history: usize) -> Self {
        let empty = Recorded {
            sample: 0.0,
            kind: Kind::Lost,
            at: 0,
        };
        Self {
            // Twice as much, so that the sound rarely has to move to the front.
            samples: vec![empty; 2 * (history + 2 * FRAME_SAMPLES)].into(),
            history,
            next: 0,
            framed: 0,
            end: 0,
            broken: true,
            least: usize::MAX,
            blocks: 0,
            frames: 0,
            waiting: 0,
        }
    }

    /// Forgets all sound.
    pub(super) fn restart(&mut self) {
        (self.next, self.framed, self.end) = (0, 0, 0);
        self.broken = true;
        self.waiting = 0;
        self.watch();
    }

    /// Samples that wait for the rest of their frame.
    pub(super) fn waiting(&self) -> usize {
        self.end - self.framed
    }

    /// Takes the start of `block`, up to the end of a frame. The first sample was recorded at `at`.
    /// Returns how many that were, and whether a frame is complete now. Call it until nothing is
    /// left, and then [`Line::block_ends`].
    pub(super) fn take(&mut self, block: &[f32], at: Nanos) -> (usize, bool) {
        let broken = std::mem::take(&mut self.broken);
        self.add(block.len(), |n| Recorded {
            sample: checked(block[n]),
            kind: if n == 0 && broken {
                Kind::Break
            } else {
                Kind::Sound
            },
            at: at.saturating_add(nanos(n)),
        })
    }

    /// Notes at most `count` samples that were lost, up to the end of the frame. What comes after
    /// them starts anew. Returns the same as [`Line::take`].
    pub(super) fn lose(&mut self, count: usize, at: Nanos) -> (usize, bool) {
        self.broken = true;
        self.add(count, |n| Recorded {
            sample: 0.0,
            kind: Kind::Lost,
            at: at.saturating_add(nanos(n)),
        })
    }

    /// What comes now does not follow on what is here.
    pub(super) fn break_off(&mut self) {
        self.broken = true;
    }

    fn add(&mut self, count: usize, new: impl Fn(usize) -> Recorded) -> (usize, bool) {
        let count = count.min(FRAME_SAMPLES - self.waiting());
        if self.end + count > self.samples.len() {
            let gone = self.framed.saturating_sub(self.history);
            self.samples.copy_within(gone..self.end, 0);
            self.next = self.next.saturating_sub(gone);
            self.framed -= gone;
            self.end -= gone;
        }
        let free = &mut self.samples[self.end..self.end + count];
        for (n, sample) in free.iter_mut().enumerate() {
            *sample = new(n);
        }
        self.end += count;
        let whole = self.waiting() == FRAME_SAMPLES;
        if whole {
            self.framed = self.end;
            self.frames += 1;
        }
        (count, whole)
    }

    /// The sound of the last frame, to look at or to change.
    pub(super) fn frame(&self) -> [f32; FRAME_SAMPLES] {
        let mut sound = [0.0; FRAME_SAMPLES];
        for (sound, recorded) in sound.iter_mut().zip(self.last_frame()) {
            *sound = recorded.sample;
        }
        sound
    }

    pub(super) fn change_frame(&mut self, sound: &[f32; FRAME_SAMPLES]) {
        let from = self.framed.saturating_sub(FRAME_SAMPLES);
        let frame = &mut self.samples[from..self.framed];
        for (recorded, sound) in frame.iter_mut().zip(sound) {
            recorded.sample = *sound;
        }
    }

    fn last_frame(&self) -> &[Recorded] {
        &self.samples[self.framed.saturating_sub(FRAME_SAMPLES)..self.framed]
    }

    /// When the last sample of the last frame was recorded.
    pub(super) fn newest(&self) -> Nanos {
        self.last_frame().last().map_or(0, |recorded| recorded.at)
    }

    /// What was not passed on, up to the end of the last frame.
    pub(super) fn passing(&self) -> &[Recorded] {
        &self.samples[self.next..self.framed]
    }

    pub(super) fn all_passed(&mut self) {
        self.next = self.framed;
    }

    /// Passes over everything but the last `count` samples.
    pub(super) fn keep(&mut self, count: usize) {
        self.next = self.next.max(self.framed.saturating_sub(count));
    }

    /// The last `count` samples were not used after all.
    pub(super) fn give_back(&mut self, count: usize) {
        self.next = self.framed.saturating_sub(count);
    }

    pub(super) fn block_ends(&mut self) {
        self.least = self.least.min(self.waiting());
        self.blocks += 1;
        if self.blocks >= BLOCKS && self.frames >= FRAMES {
            self.waiting = self.least;
            self.watch();
        }
    }

    /// Leaves out samples that only wait, so that later frames are ready that much sooner. Returns
    /// how many.
    pub(super) fn align(&mut self) -> usize {
        let count = std::mem::take(&mut self.waiting).min(self.waiting());
        if count < FEW {
            return 0;
        }
        let rest = self.framed + count..self.end;
        self.samples.copy_within(rest, self.framed);
        self.end -= count;
        match self.samples[self.framed..self.end].first_mut() {
            Some(first) if first.kind == Kind::Sound => first.kind = Kind::Break,
            Some(_) => {}
            None => self.broken = true,
        }
        self.watch();
        count
    }

    fn watch(&mut self) {
        self.least = usize::MAX;
        self.blocks = 0;
        self.frames = 0;
    }
}

/// Length of `count` samples, to the nearest nanosecond.
pub(super) fn nanos(count: usize) -> Nanos {
    let rate = u64::from(SAMPLE_RATE);
    (count as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(rate / 2)
        / rate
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

    /// Puts blocks through and returns everything, with the number of samples that waited after
    /// each block.
    fn feed(line: &mut Line, blocks: &[&[f32]]) -> (Vec<Recorded>, Vec<usize>) {
        let (mut out, mut waited) = (Vec::new(), Vec::new());
        for block in blocks {
            let mut rest = *block;
            while !rest.is_empty() {
                let (count, whole) = line.take(rest, 0);
                if whole {
                    out.extend_from_slice(line.passing());
                    line.all_passed();
                }
                rest = &rest[count..];
            }
            line.block_ends();
            waited.push(line.waiting());
        }
        (out, waited)
    }

    #[test]
    fn any_blocks_give_the_same_samples() {
        let sound: Vec<f32> = (0..48_000).map(|n| n as f32 / 48_000.0).collect();
        let mut line = Line::new(5000);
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
        let (out, _) = feed(&mut line, &blocks);
        assert_eq!(out.iter().map(|r| r.sample).collect::<Vec<_>>(), sound);
        assert_eq!(out[0].kind, Kind::Break);
        assert!(out[1..].iter().all(|r| r.kind == Kind::Sound));
    }

    #[test]
    fn every_sample_keeps_its_time() {
        let mut line = Line::new(1000);
        assert_eq!(line.take(&[0.1; 300], 5_000_000), (300, false));
        assert_eq!(line.lose(100, 20_000_000), (100, false));
        assert_eq!(line.take(&[0.2; 300], 30_000_000), (80, true));
        let passing = line.passing();
        assert_eq!(passing[48].at, 6_000_000);
        assert_eq!(
            (passing[300].kind, passing[300].at),
            (Kind::Lost, 20_000_000)
        );
        assert_eq!(
            (passing[400].kind, passing[400].at),
            (Kind::Break, 30_000_000)
        );
        assert_eq!(line.newest(), 30_000_000 + nanos(79));
        // The end of time is no reason to panic.
        line.take(&[0.2; 300], u64::MAX - 5);
    }

    #[test]
    fn what_was_passed_on_can_come_back() {
        let mut line = Line::new(960);
        for n in 0..100 {
            line.take(&[n as f32 / 100.0; 480], 0);
            line.keep(960);
            assert_eq!(line.passing().len(), 480 * (n + 1).min(2));
        }
        line.all_passed();
        assert!(line.passing().is_empty());
        line.give_back(480);
        assert_eq!(line.passing().len(), 480);
        assert_eq!(line.passing()[0].sample, 0.99);
        assert_eq!(line.frame(), [0.99; 480]);
        line.change_frame(&[0.5; 480]);
        assert_eq!(line.passing()[479].sample, 0.5);
    }

    #[test]
    fn what_always_waits_is_left_out_once() {
        // A first block of 3 ms, and then blocks of 10 ms.
        let sound = [0.25; 480];
        let mut line = Line::new(1000);
        feed(&mut line, &[&sound[..144]]);
        let (_, waited) = feed(&mut line, &[&sound[..]; 40]);
        assert!(waited.iter().all(|waited| *waited == 144));
        assert_eq!(line.align(), 144);
        let (out, waited) = feed(&mut line, &[&sound[..]; 40]);
        assert!(waited.iter().all(|waited| *waited == 0));
        assert_eq!(out[0].kind, Kind::Break);
        assert_eq!(line.align(), 0);
    }

    #[test]
    fn leaving_out_a_part_of_what_waits_is_a_break() {
        // Blocks of 15 and 5 ms in turns: 100 samples always wait, and half of the time 240 more.
        let sound = [0.25; 720];
        let mut line = Line::new(1000);
        feed(&mut line, &[&sound[..100]]);
        for _ in 0..BLOCKS / 2 {
            feed(&mut line, &[&sound[..], &sound[..240]]);
        }
        feed(&mut line, &[&sound[..]]);
        assert_eq!(
            (line.waiting(), line.align(), line.waiting()),
            (340, 100, 240)
        );
        let (out, _) = feed(&mut line, &[&sound[..240]]);
        assert_eq!(out[0].kind, Kind::Break);
        assert!(out[1..].iter().all(|r| r.kind == Kind::Sound));
    }

    #[test]
    fn blocks_that_do_not_fit_a_frame_wait_no_longer_than_they_must() {
        // 7 ms: what waits after a block takes turns between 0 and 9 ms.
        let sound = [0.25; 336];
        let mut line = Line::new(1000);
        feed(&mut line, &[&sound[..100]]);
        feed(&mut line, &[&sound[..]; 70]);
        assert_eq!(line.align(), 0);
        let (_, waited) = feed(&mut line, &[&sound[..]; 70]);
        assert_eq!(waited.iter().min(), Some(&4));
        assert_eq!(waited.iter().max(), Some(&436));
    }

    #[test]
    fn samples_that_are_no_numbers_become_silence() {
        let mut line = Line::new(1000);
        line.take(&[f32::NAN, f32::INFINITY, f32::MIN, 0.5], 0);
        line.take(&[0.0; 476], 0);
        assert_eq!(line.frame()[..4], [0.0, 0.0, -2.0, 0.5]);
    }
}
