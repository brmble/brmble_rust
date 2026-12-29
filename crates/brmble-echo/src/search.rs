//! Finds how much later the echo comes than the reference, and says nothing as long as there is no echo.
//!
//! The method is that of AEC3 in WebRTC, `matched_filter.cc` and `matched_filter_lag_aggregator.cc`, Copyright (c)
//! 2017 The WebRTC project authors, BSD-3-Clause, see `LICENSE-webrtc.txt`. A row of short filters learns to make the
//! microphone out of the reference, each for another stretch of delays. A filter that succeeds has its peak at the
//! delay. The code is new, and two things are not as there:
//!
//! - The stretches overlap more: a filter of 128 ms begins every 48 ms and not every 96. So for every delay there is
//!   one with the echo in its first part, that also hears the room after it.
//! - The delay is told to half a millisecond, and not in blocks of 4 ms.

use std::f32::consts::PI;

use crate::fft::dot;
use crate::{FRAME, Frame};

/// The search works at 4 kHz.
pub const DOWN: usize = 12;
/// 10 ms and 5 ms at that rate.
pub const SLOW_FRAME: usize = FRAME / DOWN;
const STEP: usize = SLOW_FRAME / 2;
/// The low-pass and high-pass before that: 4 ms.
const BAND: usize = 193;
/// 128 ms.
const TAPS: usize = 512;
/// 48 ms.
const SHIFT: usize = 192;
const FILTERS: usize = 10;
const REACH: usize = SHIFT * (FILTERS - 1) + TAPS;
/// How fast a filter learns, and how much of the microphone it may leave to be believed. As in AEC3.
const SPEED: f32 = 0.7;
const LEFT: f32 = 0.2;
/// The reference has to be at least this loud, in samples of 16 bits. As in AEC3.
const SOFTEST: f32 = 150.0;
/// The votes of the last 0.6 s in which the reference was loud enough.
const VOTES: usize = 120;
/// More than so many for a first answer, and for one that is sure. AEC3 has 5 and 20. With 5, a loud game in a headset
/// got them in 5 of 400 pieces, and with 7 in none. It costs 20 ms.
const FIRST: u16 = 7;
/// More than so many for a guess, which the filter then has to prove.
const GUESS: u16 = 3;
const SURE: u16 = 20;
/// A step in which no filter succeeded, and one in which none could.
const NONE: u16 = u16::MAX;
const SILENCE: u16 = u16::MAX - 1;

/// How far it looks back, in samples of 48 kHz.
pub const LONGEST: usize = REACH * DOWN;
/// A filter with its peak in the last places of its stretch is not believed.
const EDGE: usize = 10;
/// The longest delay that it can say, in samples of 48 kHz.
pub const FARTHEST: usize = (REACH - EDGE - 1) * DOWN;

/// Sound at 4 kHz, from 0.8 to 1.7 kHz.
#[derive(Debug)]
pub struct Slow {
    past: Vec<f32>,
}

impl Slow {
    pub fn new() -> Self {
        Self {
            past: vec![0.0; BAND - 1 + FRAME],
        }
    }

    pub fn run(&mut self, band: &[f32], frame: &Frame) -> [f32; SLOW_FRAME] {
        self.past.copy_within(FRAME.., 0);
        self.past[BAND - 1..].copy_from_slice(frame);
        std::array::from_fn(|n| {
            let from = n * DOWN + DOWN - 1;
            dot(band, &self.past[from..from + BAND])
        })
    }
}

/// A windowed sinc, the same for both sounds.
pub fn band() -> Vec<f32> {
    let low_pass = |rate: f32, n: f32| {
        let x = 2.0 * rate / 48_000.0;
        if n == 0.0 {
            x
        } else {
            (PI * x * n).sin() / (PI * n)
        }
    };
    let middle = (BAND / 2) as f32;
    (0..BAND)
        .map(|n| {
            let n = n as f32 - middle;
            let window = 0.5 + 0.5 * (PI * n / (middle + 1.0)).cos();
            window * (low_pass(1700.0, n) - low_pass(800.0, n))
        })
        .collect()
}

#[derive(Debug)]
pub struct Search {
    band: Vec<f32>,
    slow: [Slow; 2],
    /// The reference, twice behind each other, so that any stretch of it lies in one piece.
    past: Vec<f32>,
    at: usize,
    /// The last number of each belongs to the shortest delay.
    filters: Vec<[f32; TAPS]>,
    votes: Vec<u16>,
    ring: [u16; VOTES],
    next: usize,
    /// In samples of 4 kHz.
    found: Option<usize>,
    is_sure: bool,
    same: usize,
    /// What it would say if it had to say something now.
    guess: Option<usize>,
}

const ROOM: usize = REACH + SLOW_FRAME;

impl Search {
    pub fn new() -> Self {
        Self {
            band: band(),
            slow: [Slow::new(), Slow::new()],
            past: vec![0.0; 2 * ROOM],
            at: 0,
            filters: vec![[0.0; TAPS]; FILTERS],
            votes: vec![0; REACH],
            ring: [NONE; VOTES],
            next: 0,
            found: None,
            is_sure: false,
            same: 0,
            guess: None,
        }
    }

    /// Begins anew, as quick and as easily convinced as at first. What it found stays until it finds something else.
    pub fn restart(&mut self) {
        self.filters.iter_mut().for_each(|filter| filter.fill(0.0));
        self.votes.fill(0);
        self.ring.fill(NONE);
        (self.is_sure, self.same) = (false, 0);
    }

    /// Its guess was right.
    pub fn believe(&mut self, samples: usize) {
        self.found = Some(samples.min(FARTHEST) / DOWN);
        self.same = 0;
    }

    /// The echo is here now, as somebody else found out. Only a sure answer is better.
    pub fn suppose(&mut self, samples: usize) {
        self.restart();
        self.found = Some(samples.min(FARTHEST) / DOWN);
        self.is_sure = true;
    }

    /// There was no echo after all.
    pub fn forget(&mut self) {
        self.restart();
        self.found = None;
    }

    /// Hears 10 ms of both. Gives by how many samples the echo comes later, if there is one. The samples are as 16
    /// bits have them.
    pub fn run(&mut self, reference: &Frame, microphone: &Frame) -> Option<usize> {
        self.guess = None;
        let reference = self.slow[0].run(&self.band, reference);
        let microphone_slow = self.slow[1].run(&self.band, microphone);
        let cut_off = microphone.iter().any(|x| x.abs() >= 32_000.0);
        for (reference, microphone) in reference
            .as_chunks::<STEP>()
            .0
            .iter()
            .zip(microphone_slow.as_chunks::<STEP>().0)
        {
            let winner = self.step(reference, microphone, cut_off);
            self.vote(winner);
        }
        self.found.map(|found| found * DOWN)
    }

    /// Where the echo may be, of the last 10 ms, with too few votes to be believed. Whoever asks has to find out.
    pub fn guess(&self) -> Option<usize> {
        self.guess.map(|guess| guess * DOWN)
    }

    /// Lets all filters learn from 5 ms. Gives the delay of the one that leaves the least, if that is little.
    fn step(&mut self, reference: &[f32; STEP], microphone: &[f32; STEP], cut_off: bool) -> u16 {
        for x in reference {
            self.past[self.at] = *x;
            self.past[self.at + ROOM] = *x;
            self.at = (self.at + 1) % ROOM;
        }
        let loud = dot(microphone, microphone);
        let mut least = LEFT * loud;
        let (mut winner, mut heard) = (NONE, false);
        for (n, filter) in self.filters.iter_mut().enumerate() {
            // The stretch of the reference for the first sample of this step.
            let end = self.at + ROOM - STEP + 1 - n * SHIFT;
            let from = end - TAPS;
            let stretch = &self.past[from..from + TAPS];
            let mut power = f64::from(dot(stretch, stretch));
            let (mut left, mut learned) = (0.0, false);
            for (k, y) in microphone.iter().enumerate() {
                let x = &self.past[from + k..from + k + TAPS];
                let error = y - dot(filter, x);
                left += error * error;
                if power > f64::from(TAPS as f32 * SOFTEST * SOFTEST) && !cut_off {
                    let step = SPEED * error / power as f32;
                    filter.iter_mut().zip(x).for_each(|(h, x)| *h += step * x);
                    learned = true;
                }
                if let Some(new) = self.past.get(from + k + TAPS) {
                    power += f64::from(new * new) - f64::from(x[0] * x[0]);
                }
            }
            heard |= learned;
            let square = |h: f32| h * h;
            let peak = (0..TAPS).max_by(|a, b| square(filter[*a]).total_cmp(&square(filter[*b])));
            let delay = TAPS - 1 - peak.unwrap_or(0);
            if learned && left < least && delay > 2 && delay < TAPS - EDGE {
                least = left;
                winner = (delay + n * SHIFT) as u16;
            }
        }
        if heard { winner } else { SILENCE }
    }

    /// Those for a delay and for its neighbours.
    fn votes_for(&self, delay: usize) -> u16 {
        let to = delay.saturating_add(2).min(REACH);
        let from = delay.saturating_sub(1).min(to);
        self.votes[from..to].iter().sum()
    }

    fn vote(&mut self, winner: u16) {
        // While the reference is silent nothing is learned, and nothing is forgotten.
        if winner == SILENCE {
            return;
        }
        let old = std::mem::replace(&mut self.ring[self.next], winner);
        self.next = (self.next + 1) % VOTES;
        if old != NONE {
            self.votes[usize::from(old)] -= 1;
        }
        if winner == NONE {
            return;
        }
        let winner = usize::from(winner);
        self.votes[winner] += 1;
        // Only what just got a vote can have become the first.
        let votes = self.votes_for(winner);
        if votes > GUESS {
            self.guess = Some(winner);
        }
        let needed = if self.is_sure { SURE } else { FIRST };
        let is_first = match self.found {
            Some(found) => winner.abs_diff(found) > 1 && votes > self.votes_for(found),
            None => true,
        };
        if votes > needed && is_first {
            self.found = Some(winner);
            self.same = 0;
        }
        self.is_sure |= votes > SURE;
        self.same += 1;
        // They begin again now and then, so that they are quick when the delay changes.
        if self.is_sure && self.same > 100 {
            self.same = 0;
            self.filters.iter_mut().for_each(|filter| filter.fill(0.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise that is loud and soft by turns, as speech is.
    fn sound(seed: u32, length: usize) -> Vec<f32> {
        let mut state = seed;
        (0..length)
            .map(|n| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let loud = if (n / 7200) % 3 == 0 {
                    2_000.0
                } else {
                    20_000.0
                };
                loud * (state as f32 / u32::MAX as f32 - 0.5)
            })
            .collect()
    }

    fn frame(sound: &[f32], n: usize) -> Frame {
        std::array::from_fn(|k| sound[n * FRAME + k])
    }

    #[test]
    fn it_finds_every_delay_and_a_jump() {
        let reference = sound(1, 48_000 * 3);
        for delay in [240, 960, 3840, 9600, 20_000] {
            let mut search = Search::new();
            let mut first = None;
            for n in 0..300 {
                // It jumps after 1.5 s.
                let delay = if n < 150 { delay } else { delay + 1000 };
                let echo: Frame = std::array::from_fn(|k| {
                    let at = (n * FRAME + k).checked_sub(delay);
                    at.map_or(0.0, |at| 0.1 * reference[at])
                });
                let found = search.run(&frame(&reference, n), &echo);
                if n < 150 {
                    if let Some(found) = found {
                        first.get_or_insert(n);
                        assert!(found.abs_diff(delay) <= 2 * DOWN, "{found} for {delay}");
                    }
                } else if n == 299 {
                    assert!(
                        found.is_some_and(|found| found.abs_diff(delay) <= 2 * DOWN),
                        "{found:?} for {delay}"
                    );
                }
            }
            let first = first.unwrap_or_else(|| panic!("it does not find {delay}"));
            assert!(first < delay / FRAME + 40, "{delay}: after {first} frames");
        }
    }

    #[test]
    fn it_can_be_told_any_delay() {
        let (reference, voice) = (sound(1, 48_000), sound(2, 48_000));
        for delay in [
            0,
            FARTHEST,
            FARTHEST + 1,
            LONGEST,
            LONGEST + 312,
            usize::MAX,
        ] {
            for believes in [true, false] {
                let mut search = Search::new();
                if believes {
                    search.believe(delay);
                } else {
                    search.suppose(delay);
                }
                for winner in [0, REACH - 1] {
                    search.vote(winner as u16);
                }
                for n in 0..100 {
                    let found = search.run(&frame(&reference, n), &frame(&voice, n));
                    assert!(found.is_some_and(|found| found <= FARTHEST), "{found:?}");
                }
            }
        }
    }

    #[test]
    fn it_finds_nothing_where_there_is_no_echo() {
        let (reference, voice) = (sound(1, 48_000 * 5), sound(2, 48_000 * 5));
        let mut search = Search::new();
        for n in 0..500 {
            assert_eq!(search.run(&frame(&reference, n), &frame(&voice, n)), None);
        }
    }
}
