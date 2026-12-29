//! Takes the echo of the loudspeaker out of the microphone, for frames of 10 ms at 48 kHz.
//!
//! Three parts: a [`search`](search::Search) for how much later the echo comes, the [`filter`](filter::Filter) of
//! Speex, which learns what the room makes of the reference, and a light
//! [`suppressor`](suppressor::Suppressor) for what is left. Until the search has found an echo, nothing is done to the
//! microphone.
//!
//! It does no I/O, reads no clock and starts no thread. After [`Canceller::new`] it asks for no memory.

mod again;
mod fft;
pub mod filter;
mod search;
pub mod suppressor;

use again::Again;
use fft::dot;
use filter::{Filter, PRE_EMPHASIS};
use search::{FARTHEST, LONGEST, Search};
use suppressor::{BINS, Gains, HOP, Settings, Suppressor, Tools, Weave};

/// 10 ms at 48 kHz.
pub const FRAME: usize = 480;
/// Samples from -1 to 1. Inside this crate as 16 bits have them.
pub type Frame = [f32; FRAME];
/// How much later the sound comes out, in samples: 5 ms.
pub const DELAY: usize = HOP;

const FULL: f32 = 32_768.0;

/// As 16 bits have it. What is no number would stay in the filters for good, and what is far too loud nearly so.
fn sample(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-4.0, 4.0) * FULL
    } else {
        0.0
    }
}
/// How many blocks of 10 ms the filter reaches, as in Mumble.
const BLOCKS: usize = 12;
/// The filter gets the reference so much before the echo, 5 ms: what is loudest need not come first.
const LEAD: usize = 240;
/// The echo may come so much sooner or later than it was found before the reference moves. The filter follows that by
/// itself, as when two clocks differ.
const SOONER: usize = 144;
const LATER: usize = 960;
/// For so many frames after a move, or without a match, it moves for any other answer than nearly the same.
const CORRECTS: usize = 100;
const SAME: usize = 48;
/// After so many frames without a match it searches anew.
const LOST: usize = 5;
/// After so many good ones it knows the room well enough to find the echo again by that.
const KNOWS: usize = 50;
/// And after so many there is no echo: 1.5 s of loud sound.
const GIVES_UP: usize = 150;
/// So many frames from before the echo was found the filter hears once more, now that it knows where to look.
const HEARS_AGAIN: usize = 10;
/// So much of the last 50 ms the filter has to tell by then, before a guess of the search is believed.
const PROOF: f32 = 0.5;
/// The filter tries a guess at most every so many frames.
const TRIES: usize = 3;
const PAST: usize = LONGEST + Filter::reach(BLOCKS) + (1 + HEARS_AGAIN) * FRAME;
const SOUNDS: usize = (2 + HEARS_AGAIN) * FRAME;
// Also at the longest delay the filter gets all of the past that it asks for.
const _: () = assert!(FARTHEST - LEAD + Filter::reach(BLOCKS) + (1 + HEARS_AGAIN) * FRAME <= PAST);

/// Whether the estimate of the echo is still in the microphone at all. If the echo suddenly comes at another time, it is
/// not. A near voice does not matter: it has nothing to do with the estimate.
#[derive(Debug, Default)]
struct Match {
    /// The estimate times the microphone, and times itself, of about the last 0.1 s.
    both: f32,
    own: f32,
    /// For how many frames it has been lost, and how many were good before that.
    lost: usize,
    good: usize,
    /// Whether the last loud sound had the estimate in it. As long as nobody knows, it is no.
    is_sure: bool,
}

impl Match {
    fn run(&mut self, estimate: &Frame, sound: &Frame) {
        self.both = 0.9 * self.both + dot(estimate, sound);
        self.own = 0.9 * self.own + dot(estimate, estimate);
        // Below -70 dBFS it says nothing.
        let is_loud = self.own > 10.0 * FRAME as f32 * 100.0;
        if is_loud && self.both < 0.3 * self.own {
            self.lost += 1;
            self.is_sure = false;
        } else if self.both > 0.5 * self.own {
            self.lost = 0;
            self.good += usize::from(is_loud);
            self.is_sure |= is_loud;
        }
    }
}

/// Takes the echo of one sound out of another.
#[derive(Debug)]
pub struct Canceller {
    search: Search,
    filter: Filter,
    suppressor: Suppressor,
    /// The reference, oldest first.
    past: Vec<f32>,
    /// The microphone, the same.
    sounds: Vec<f32>,
    again: Again,
    /// Where the echo was when the reference was last moved.
    found: Option<usize>,
    /// How many frames ago that was.
    moved: usize,
    /// And how many frames ago the filter tried a guess of the search.
    tried: usize,
    matches: Match,
    decisions: Decisions,
}

/// What was done to the last frame: what was taken off, and then the gains.
#[derive(Debug, Clone)]
struct Decisions {
    estimate: Frame,
    gains: [Gains; 2],
}

impl Default for Canceller {
    fn default() -> Self {
        Self::new(Settings::default())
    }
}

impl Canceller {
    pub fn new(settings: Settings) -> Self {
        Self {
            search: Search::new(),
            filter: Filter::new(BLOCKS),
            suppressor: Suppressor::new(settings),
            past: vec![0.0; PAST],
            sounds: vec![0.0; SOUNDS],
            again: Again::new(),
            found: None,
            moved: 0,
            tried: 0,
            matches: Match::default(),
            decisions: Decisions {
                estimate: [0.0; FRAME],
                gains: [[1.0; BINS]; 2],
            },
        }
    }

    /// How much of what the filter learns counts. Only for the fault that a measurement has to see.
    pub fn set_learning(&mut self, part: f32) {
        self.filter.learning = part;
    }

    /// Finds out where the echo is, and moves the reference if that is somewhere else.
    fn find(&mut self, reference: &Frame, sound: &Frame) {
        let found = self.search.run(reference, sound);
        self.moved = self.moved.saturating_add(1);
        self.tried = self.tried.saturating_add(1);
        let Some(old) = self.found else {
            if let Some(new) = found {
                self.move_to(new);
                self.hear_again(new);
            } else if let Some(guess) = self.search.guess().filter(|_| self.tried >= TRIES) {
                self.tried = 0;
                if self.hear_again(guess) > PROOF {
                    self.search.believe(guess);
                    self.move_to(guess);
                } else {
                    self.filter.reset();
                }
            }
            return;
        };
        // Just after a move the first answer can still be a pitch of the voice off.
        let is_open = self.moved < CORRECTS || self.matches.lost > 0;
        let is_other = |new: usize| {
            new + SOONER < old || new > old + LATER || is_open && new.abs_diff(old) > SAME
        };
        if let Some(new) = found.filter(|new| is_other(*new)) {
            self.move_to(new);
        } else if self.matches.lost > 0 && self.matches.good >= KNOWS {
            let new = self.again.look().map(|place| place + LEAD);
            // At the same place it is the room that changed. And it looks a little further than the search can follow.
            let is_new = |new: &usize| new.abs_diff(old) > SAME && *new <= FARTHEST;
            if let Some(new) = new.filter(is_new) {
                // The votes were for the old place.
                self.search.suppose(new);
                let moved = self.moved;
                self.move_to(new);
                self.moved = moved;
            }
        }
    }

    /// From now on the echo is there. What the filter knows of the room stays.
    fn move_to(&mut self, new: usize) {
        self.found = Some(new);
        self.moved = 0;
        // All but this frame, which comes later.
        let end = PAST - FRAME - new.saturating_sub(LEAD);
        self.filter.replace_reference(&self.past[..end]);
        self.suppressor.set_delay(new);
        self.matches = Match {
            good: self.matches.good,
            ..Match::default()
        };
    }

    /// Lets the filter learn from the last sound before this frame, which has most of the first words. Says how much of
    /// the end of it the filter could tell before it learned from it.
    fn hear_again(&mut self, delay: usize) -> f32 {
        let end = PAST - FRAME - delay.saturating_sub(LEAD);
        self.filter
            .replace_reference(&self.past[..end - HEARS_AGAIN * FRAME]);
        let start = SOUNDS - (1 + HEARS_AGAIN) * FRAME;
        self.filter.replace_microphone(self.sounds[start - 1]);
        let (mut both, mut own, mut heard) = (0.0, 0.0, 0.0);
        for back in (1..=HEARS_AGAIN).rev() {
            let from = end - back * FRAME;
            let reference = std::array::from_fn(|n| self.past[from + n]);
            let from = SOUNDS - (1 + back) * FRAME;
            let sound = std::array::from_fn(|n| self.sounds[from + n]);
            let estimate = self.filter.run(&reference, &sound, true);
            if back <= HEARS_AGAIN / 2 {
                both += dot(&estimate, &sound);
                own += dot(&estimate, &estimate);
                heard += dot(&sound, &sound);
            }
        }
        both.max(0.0).powi(2) / (own * heard).max(1.0)
    }

    /// By how many samples the echo was found to come later than the reference, or nothing if there is none.
    pub fn delay(&self) -> Option<usize> {
        self.found
    }

    /// Takes the echo of `reference` out of `sound`. The frame that comes out is [`DELAY`] samples late.
    pub fn run(&mut self, reference: &Frame, sound: &Frame) -> Frame {
        let (reference, sound) = (reference.map(sample), sound.map(sample));
        self.past.copy_within(FRAME.., 0);
        self.past[PAST - FRAME..].copy_from_slice(&reference);
        self.sounds.copy_within(FRAME.., 0);
        self.sounds[SOUNDS - FRAME..].copy_from_slice(&sound);
        let mut imagined = [0.0; FRAME];
        imagined.copy_from_slice(self.filter.imagine(&reference));
        self.again.hear(&imagined, &sound, PRE_EMPHASIS);
        self.find(&reference, &sound);
        let estimate = match self.found {
            Some(found) => {
                let from = PAST - FRAME - found.saturating_sub(LEAD);
                let reference = std::array::from_fn(|n| self.past[from + n]);
                // What it knows of the room it keeps for half a second: maybe only the delay changed.
                let knows = self.matches.good >= KNOWS;
                let learns = !knows || self.matches.lost == 0 || self.matches.lost > 50;
                let estimate = self.filter.run(&reference, &sound, learns);
                if self.filter.has_reset() {
                    // It knows nothing any more, so nothing confirms the echo.
                    self.matches = Match::default();
                } else {
                    self.matches.run(&estimate, &sound);
                }
                match self.matches.lost {
                    0 if self.filter.has_reset() => [0.0; FRAME],
                    0 => estimate,
                    lost => {
                        if lost % 500 == LOST {
                            self.search.restart();
                        }
                        // It would only add to the echo.
                        [0.0; FRAME]
                    }
                }
            }
            None => [0.0; FRAME],
        };
        if self.matches.lost > GIVES_UP {
            // There was no echo, or there is none any more.
            self.found = None;
            self.matches = Match::default();
            self.suppressor.forget_delay();
            self.search.forget();
        }
        let left = std::array::from_fn(|n| sound[n] - estimate[n]);
        // In doubt the voice passes.
        let (out, gains) = self.suppressor.run(&reference, &left, self.matches.is_sure);
        self.decisions = Decisions { estimate, gains };
        out.map(|x| x / FULL)
    }
}

/// Uses the decisions of a [`Canceller`] on the two parts of the sound that it got. For a measurement.
#[derive(Debug)]
pub struct Parts {
    tools: Tools,
    near: Weave,
    echo: Weave,
}

impl Default for Parts {
    fn default() -> Self {
        Self {
            tools: Tools::new(),
            near: Weave::new(),
            echo: Weave::new(),
        }
    }
}

impl Parts {
    /// What the frame that `canceller` just gave has of each part. The estimate of the echo comes off the echo.
    pub fn run(&mut self, canceller: &Canceller, near: &Frame, echo: &Frame) -> (Frame, Frame) {
        let Decisions { estimate, gains } = &canceller.decisions;
        let echo = std::array::from_fn(|n| echo[n] * FULL - estimate[n]);
        let near = near.map(|x| x * FULL);
        let mut run =
            |weave: &mut Weave, sound| weave.run(&mut self.tools, sound, gains).map(|x| x / FULL);
        (run(&mut self.near, &near), run(&mut self.echo, &echo))
    }
}
