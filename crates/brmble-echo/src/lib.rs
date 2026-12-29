//! Takes the echo of the loudspeaker out of the microphone, for frames of 10 ms at 48 kHz.
//!
//! Three parts: a [`search`](search::Search) for how much later the echo comes, the [`filter`](filter::Filter) of
//! Speex, which learns what the room makes of the reference, and a light
//! [`suppressor`](suppressor::Suppressor) for what is left. Until the search has found an echo, nothing is done to the
//! microphone.
//!
//! It does no I/O, reads no clock and starts no thread. After [`Canceller::new`] it asks for no memory.

mod fft;
pub mod filter;
mod search;
pub mod suppressor;

use fft::dot;
use filter::Filter;
use search::{LONGEST, Search};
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
const PAST: usize = LONGEST + Filter::reach(BLOCKS) + FRAME;

/// Whether the estimate of the echo is still in the microphone at all. If the echo suddenly comes at another time, it is
/// not. A near voice does not matter: it has nothing to do with the estimate.
#[derive(Debug, Default)]
struct Match {
    /// The estimate times the microphone, and times itself, of about the last 0.1 s.
    both: f32,
    own: f32,
    /// For how many frames it has been lost.
    lost: usize,
}

impl Match {
    fn run(&mut self, estimate: &Frame, sound: &Frame) {
        self.both = 0.9 * self.both + dot(estimate, sound);
        self.own = 0.9 * self.own + dot(estimate, estimate);
        // Below -70 dBFS it says nothing.
        let is_loud = self.own > 10.0 * FRAME as f32 * 100.0;
        if is_loud && self.both < 0.3 * self.own {
            self.lost += 1;
        } else if self.both > 0.5 * self.own {
            self.lost = 0;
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
    /// Where the echo was when the reference was last moved.
    found: Option<usize>,
    /// How many frames ago that was.
    moved: usize,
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
            found: None,
            moved: 0,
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

    /// By how many samples the echo was found to come later than the reference, or nothing if there is none.
    pub fn delay(&self) -> Option<usize> {
        self.found
    }

    /// Takes the echo of `reference` out of `sound`. The frame that comes out is [`DELAY`] samples late.
    pub fn run(&mut self, reference: &Frame, sound: &Frame) -> Frame {
        let (reference, sound) = (reference.map(sample), sound.map(sample));
        self.past.copy_within(FRAME.., 0);
        self.past[PAST - FRAME..].copy_from_slice(&reference);
        let found = self.search.run(&reference, &sound);
        self.moved = self.moved.saturating_add(1);
        let moved = match (found, self.found) {
            (Some(new), Some(old)) => {
                // Just after a move the first answer can still be a pitch of the voice off.
                let is_new = self.moved < CORRECTS || self.matches.lost > 0;
                new + SOONER < old || new > old + LATER || is_new && new.abs_diff(old) > SAME
            }
            (new, _) => new.is_some(),
        };
        if let Some(new) = found.filter(|_| moved) {
            self.found = Some(new);
            self.moved = 0;
            // All but this frame, which comes below.
            let end = PAST - FRAME - new.saturating_sub(LEAD);
            self.filter.replace_reference(&self.past[..end]);
            self.suppressor.set_delay(new);
            self.matches = Match::default();
        }
        let estimate = match self.found {
            Some(found) => {
                let from = PAST - FRAME - found.saturating_sub(LEAD);
                let reference = std::array::from_fn(|n| self.past[from + n]);
                // For half a second it unlearns nothing: maybe only the delay changed.
                let learns = self.matches.lost == 0 || self.matches.lost > 50;
                let estimate = self.filter.run(&reference, &sound, learns);
                self.matches.run(&estimate, &sound);
                match self.matches.lost {
                    0 => estimate,
                    lost => {
                        if lost % 100 == LOST {
                            self.search.restart();
                        }
                        // It would only add to the echo.
                        [0.0; FRAME]
                    }
                }
            }
            None => [0.0; FRAME],
        };
        let left = std::array::from_fn(|n| sound[n] - estimate[n]);
        let (out, gains) = self.suppressor.run(&reference, &left);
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
