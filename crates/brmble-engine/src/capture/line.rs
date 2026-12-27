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
//! about each sample there. What comes in while muted is not even kept: only the detector hears it,
//! and the line has silence there.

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
    /// The microphone lost it, or it came in while muted.
    Lost,
}

/// When something was recorded: at the latest, and as the device has it. See [`Recorded`].
///
/// It counts samples from the start of a block, and is rounded only at the end. So a sample has the same
/// time however its block is cut into frames, and what closes and what opens agree to the nanosecond.
#[derive(Debug, Clone, Copy)]
pub(super) struct Moment {
    at: Nanos,
    place: Nanos,
    later: usize,
}

impl Moment {
    pub(super) fn new(at: Nanos, place: Nanos) -> Self {
        Self {
            at,
            place,
            later: 0,
        }
    }

    /// So many samples later.
    pub(super) fn after(self, count: usize) -> Self {
        Self {
            later: self.later.saturating_add(count),
            ..self
        }
    }

    /// So many samples earlier.
    pub(super) fn before(self, count: usize) -> Self {
        let less = |time: Nanos| time.saturating_sub(nanos(count));
        Self::new(less(self.at()), less(self.place()))
    }

    fn at(self) -> Nanos {
        self.at.saturating_add(nanos(self.later))
    }

    fn place(self) -> Nanos {
        self.place.saturating_add(nanos(self.later))
    }
}

/// One sample.
#[derive(Debug, Clone, Copy)]
pub(super) struct Recorded {
    pub sample: f32,
    pub kind: Kind,
    /// It was recorded then or before that. This is certain, whatever the device says.
    pub at: Nanos,
    /// When the device says that it was, but later than everything that came in before it. Never
    /// before `at`.
    pub place: Nanos,
}

pub(super) struct Line {
    samples: Box<[Recorded]>,
    /// Samples that are kept, also after they were passed on.
    history: usize,
    /// The frame that is being filled, or the last one, as the microphone gave it.
    heard: [f32; FRAME_SAMPLES],
    /// First sample that was not passed on, end of the last frame, and end of everything.
    next: usize,
    framed: usize,
    end: usize,
    /// No sample from now on has a place before this. So everything stays in the order in which it
    /// came, whatever the clock does.
    ends: Nanos,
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
            place: 0,
        };
        Self {
            // Twice as much, so that the sound rarely has to move to the front.
            samples: vec![empty; 2 * (history + 2 * FRAME_SAMPLES)].into(),
            history,
            heard: [0.0; FRAME_SAMPLES],
            next: 0,
            framed: 0,
            end: 0,
            ends: 0,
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

    /// Everything here has its place before this moment, and what comes in later has not.
    pub(super) fn ends(&self) -> Nanos {
        self.ends
    }

    /// Samples that wait for the rest of their frame.
    pub(super) fn waiting(&self) -> usize {
        self.end - self.framed
    }

    /// Takes the start of `block`, up to the end of a frame. The first sample was recorded at `start`.
    /// Returns how many that were, and whether a frame is complete now. Call it until nothing is
    /// left, and then [`Line::block_ends`]. If `muted`, only [`Line::frame`] has the sound.
    pub(super) fn take(&mut self, block: &[f32], start: Moment, muted: bool) -> (usize, bool) {
        let waiting = self.waiting();
        for (heard, sample) in self.heard[waiting..].iter_mut().zip(block) {
            *heard = checked(*sample);
        }
        if muted {
            return self.leave_open(block.len(), start);
        }
        let broken = std::mem::take(&mut self.broken);
        self.add(block.len(), start, |n| Recorded {
            sample: checked(block[n]),
            kind: if n == 0 && broken {
                Kind::Break
            } else {
                Kind::Sound
            },
            at: 0,
            place: 0,
        })
    }

    /// Notes at most `count` samples that were lost, up to the end of the frame. What comes after
    /// them starts anew. Returns the same as [`Line::take`].
    pub(super) fn lose(&mut self, count: usize, start: Moment) -> (usize, bool) {
        let waiting = self.waiting();
        for heard in self.heard[waiting..].iter_mut().take(count) {
            *heard = 0.0;
        }
        self.leave_open(count, start)
    }

    fn leave_open(&mut self, count: usize, start: Moment) -> (usize, bool) {
        self.broken = true;
        self.add(count, start, |_| Recorded {
            sample: 0.0,
            kind: Kind::Lost,
            at: 0,
            place: 0,
        })
    }

    /// What comes now does not follow on what is here.
    pub(super) fn break_off(&mut self) {
        self.broken = true;
    }

    fn add(
        &mut self,
        count: usize,
        start: Moment,
        new: impl Fn(usize) -> Recorded,
    ) -> (usize, bool) {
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
            let when = start.after(n);
            sample.place = when.place().max(self.ends);
            sample.at = when.at().min(sample.place);
            self.ends = sample.place.saturating_add(1);
        }
        self.end += count;
        let whole = self.waiting() == FRAME_SAMPLES;
        if whole {
            self.framed = self.end;
            self.frames += 1;
        }
        (count, whole)
    }

    /// All sound of the last frame, also what came in while muted.
    pub(super) fn frame(&self) -> [f32; FRAME_SAMPLES] {
        self.heard
    }

    /// Puts other sound in the place of the last frame, except where there is none.
    pub(super) fn change_frame(&mut self, sound: &[f32; FRAME_SAMPLES]) {
        let from = self.framed.saturating_sub(FRAME_SAMPLES);
        let frame = &mut self.samples[from..self.framed];
        for (recorded, sound) in frame.iter_mut().zip(sound) {
            if recorded.kind != Kind::Lost {
                recorded.sample = *sound;
            }
        }
    }

    fn last_frame(&self) -> &[Recorded] {
        &self.samples[self.framed.saturating_sub(FRAME_SAMPLES)..self.framed]
    }

    /// The place of the last sample of the last frame.
    pub(super) fn newest(&self) -> Nanos {
        self.last_frame()
            .last()
            .map_or(0, |recorded| recorded.place)
    }

    /// What was not passed on, up to the end of the last frame.
    pub(super) fn passing(&self) -> &[Recorded] {
        &self.samples[self.next..self.framed]
    }

    /// What was passed on and is still here.
    pub(super) fn passed(&self) -> &[Recorded] {
        &self.samples[..self.next]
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
        self.heard.copy_within(count.., 0);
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

    /// A clock that is right.
    fn right(at: Nanos) -> Moment {
        Moment::new(at, at)
    }

    /// Puts blocks through and returns everything, with the number of samples that waited after
    /// each block.
    fn feed(line: &mut Line, blocks: &[&[f32]]) -> (Vec<Recorded>, Vec<usize>) {
        let (mut out, mut waited) = (Vec::new(), Vec::new());
        for block in blocks {
            let mut rest = *block;
            while !rest.is_empty() {
                let (count, whole) = line.take(rest, right(0), false);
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
        assert_eq!(
            line.take(&[0.1; 300], right(5_000_000), false),
            (300, false)
        );
        assert_eq!(line.lose(100, right(20_000_000)), (100, false));
        assert_eq!(line.take(&[0.2; 300], right(30_000_000), false), (80, true));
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
        // A clock that goes back does not change the order.
        line.take(&[0.2; 2], right(1_000_000), false);
        line.take(&[0.2; 478], right(40_000_000), false);
        let passing = line.passing();
        let before = 30_000_000 + nanos(79);
        assert_eq!(
            [480, 481, 482].map(|n| passing[n].place),
            [before + 1, before + 2, 40_000_000]
        );
        // But it still says when that was.
        assert_eq!(
            [480, 481, 482].map(|n| passing[n].at),
            [1_000_000, 1_000_000 + nanos(1), 40_000_000]
        );
        assert_eq!(line.ends(), 40_000_000 + nanos(477) + 1);
        line.restart();
        assert_eq!(line.ends(), 40_000_000 + nanos(477) + 1);
        // The end of time is no reason to panic.
        line.take(&[0.2; 300], right(u64::MAX - 5), false);
    }

    #[test]
    fn what_was_passed_on_can_come_back() {
        let mut line = Line::new(960);
        for n in 0..100 {
            line.take(&[n as f32 / 100.0; 480], right(0), false);
            line.keep(960);
            assert_eq!(line.passing().len(), 480 * (n + 1).min(2));
        }
        line.all_passed();
        assert!(line.passing().is_empty());
        assert_eq!(line.passed().last().unwrap().sample, 0.99);
        line.give_back(480);
        assert_eq!(line.passing().len(), 480);
        assert_eq!(line.passing()[0].sample, 0.99);
        assert_eq!(line.frame(), [0.99; 480]);
        line.change_frame(&[0.5; 480]);
        assert_eq!(line.passing()[479].sample, 0.5);
    }

    #[test]
    fn what_comes_in_while_muted_is_only_heard() {
        let mut line = Line::new(960);
        line.take(&[0.1; 100], right(0), false);
        assert_eq!(line.take(&[0.2; 200], right(0), true), (200, false));
        line.lose(50, right(0));
        line.take(&[0.3; 200], right(0), false);
        let heard = line.frame();
        assert_eq!(
            [99, 100, 299, 300, 349, 350].map(|n| heard[n]),
            [0.1, 0.2, 0.2, 0.0, 0.0, 0.3]
        );
        // Not even what the processing makes of it gets there.
        line.change_frame(&[0.5; 480]);
        for (n, recorded) in line.passing().iter().enumerate() {
            let there = !(100..350).contains(&n);
            assert_eq!(recorded.sample, if there { 0.5 } else { 0.0 });
            assert_eq!(recorded.kind == Kind::Lost, !there);
        }
        assert_eq!(line.passing()[350].kind, Kind::Break);
    }

    #[test]
    fn what_is_left_out_is_not_heard_either() {
        let mut line = Line::new(1000);
        feed(&mut line, &[&[0.25; 144]]);
        feed(&mut line, &[&[0.25; 480][..]; 40]);
        line.take(&[0.5; 100], right(0), false);
        assert_eq!((line.align(), line.waiting()), (144, 100));
        line.take(&[0.75; 380], right(0), false);
        assert_eq!(
            [0, 99, 100, 479].map(|n| line.frame()[n]),
            [0.5, 0.5, 0.75, 0.75]
        );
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

    /// A block has any length, and is cut at the end of each frame.
    #[test]
    fn the_time_of_a_sample_does_not_depend_on_the_frames() {
        for waiting in 0..FRAME_SAMPLES {
            let mut line = Line::new(0);
            line.take(&vec![0.1; waiting], right(0), false);
            let (block, start) = ([0.2; 1000], right(1_000_000_007));
            let mut done = 0;
            while done < block.len() {
                let (count, _) = line.take(&block[done..], start.after(done), false);
                let there = &line.samples[line.end - count..line.end];
                for (n, recorded) in there.iter().enumerate() {
                    let time = 1_000_000_007 + nanos(done + n);
                    assert_eq!((recorded.at, recorded.place), (time, time));
                }
                done += count;
            }
        }
    }

    #[test]
    fn samples_that_are_no_numbers_become_silence() {
        let mut line = Line::new(1000);
        line.take(&[f32::NAN, f32::INFINITY, f32::MIN, 0.5], right(0), false);
        line.take(&[0.0; 476], right(0), false);
        assert_eq!(line.frame()[..4], [0.0, 0.0, -2.0, 0.5]);
    }
}
