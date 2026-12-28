//! Noise suppression, in two parts on two sides of the permission.
//!
//! ```text
//! line ─────────────► may this sample leave? ─► filter ─► tape
//!   └─► network ─► gains of each frame ───────────┘
//! ```
//!
//! **The network hears everything, also what may not leave.** It has to know the room before somebody
//! speaks: a network that only hears what may leave cuts many starts, see the README of the test kit. It
//! gives no sound out, but 22 numbers for each frame: how much of each band is speech.
//!
//! **The filter only gets what may leave.** It mixes sound of 36 ms, and one that hears everything would
//! bring sound from before a key press to after it. For the same reason it forgets all sound when an
//! utterance begins, and what it mixed with sound that is taken back is taken back too, see
//! [`Suppression::mixed`].
//!
//! So what was said while nothing may leave has one influence: how loud each band is in what does leave.
//!
//! The filter gives each frame out one frame later. That is the delay of the suppression, 10 ms, and it is only
//! there while the suppression is on.

use brmble_noise::{Ears, Gains, Mouth};

use super::HISTORY;
use crate::codec::FRAME_SAMPLES;

/// Samples that the filter keeps until the next frame.
pub(super) const DELAY: usize = FRAME_SAMPLES;
/// Frames on the line that can still go to the filter.
const FRAMES: usize = HISTORY / FRAME_SAMPLES;
/// So many frames of silence, and there is only silence in the filter.
const EMPTY: u32 = 2;

pub(super) struct Suppression {
    is_on: bool,
    network: Ears,
    filter: Mouth,
    /// Those of the last frames on the line, the newest last.
    gains: [Gains; FRAMES],
    /// Samples at the end of what the filter got that it did not give out yet.
    waiting: usize,
    /// Frames since the filter got something else than silence.
    silent: u32,
}

impl Suppression {
    /// Allocates all memory, also if it is off.
    pub(super) fn new(is_on: bool) -> Self {
        Self {
            is_on,
            network: Ears::new(),
            filter: Mouth::new(),
            gains: [Gains::OPEN; FRAMES],
            waiting: 0,
            silent: EMPTY,
        }
    }

    pub(super) fn is_on(&self) -> bool {
        self.is_on
    }

    /// Only between two utterances, because the delay changes. What the line has already is not filtered.
    pub(super) fn switch(&mut self, is_on: bool) {
        self.is_on = is_on;
        self.gains = [Gains::OPEN; FRAMES];
        self.waiting = 0;
    }

    /// The line has a new frame.
    pub(super) fn hear(&mut self, frame: &[f32; FRAME_SAMPLES]) {
        if self.is_on {
            self.gains.rotate_left(1);
            self.gains[FRAMES - 1] = self.network.hear(frame);
        }
    }

    /// An utterance begins. Nothing from before it can be in it.
    pub(super) fn begin(&mut self) {
        if self.is_on {
            self.filter.forget();
        }
        self.waiting = 0;
        self.silent = EMPTY;
    }

    /// Filters a frame of what may leave. It came `back` frames before the newest one, and the last `count`
    /// samples belong to the utterance. Returns how many samples at the end of `sound` are ready then.
    pub(super) fn filter(
        &mut self,
        sound: &mut [f32; FRAME_SAMPLES],
        count: usize,
        back: usize,
    ) -> usize {
        if !self.is_on {
            return count;
        }
        let silent = sound.iter().all(|sample| *sample == 0.0);
        self.silent = if silent {
            self.silent.saturating_add(1)
        } else {
            0
        };
        let gains = &self.gains[(FRAMES - 1).saturating_sub(back)];
        *sound = self.filter.speak(sound, gains);
        std::mem::replace(&mut self.waiting, count)
    }

    pub(super) fn delay(&self) -> usize {
        if self.is_on { DELAY } else { 0 }
    }

    /// Samples that it got for this utterance and did not give out yet.
    pub(super) fn waiting(&self) -> usize {
        self.waiting
    }

    /// So many samples less than a frame come out with the next one: the utterance began in the middle of the
    /// last frame. The tape has silence for them, and that has to stay there.
    pub(super) fn owes(&self) -> usize {
        self.delay().saturating_sub(self.waiting)
    }

    /// Nothing that could be heard still has to come out.
    pub(super) fn is_empty(&self) -> bool {
        !self.is_on || self.silent >= EMPTY
    }

    /// The last `closed` samples that it got may not leave after all. Returns how many samples at the end of
    /// what it gave out can have something of them.
    ///
    /// Every frame comes out of the window over itself and the next one. So that is the frame before each
    /// frame that has one of those samples, and the newest frame did not come out yet.
    pub(super) fn mixed(&self, closed: usize) -> usize {
        if self.is_on {
            let frames = closed.div_ceil(FRAME_SAMPLES);
            frames.saturating_mul(FRAME_SAMPLES)
        } else {
            closed
        }
    }
}

/// Sound for the network that only depends on the number of the frame: a voice that comes and goes, in noise.
/// See [`Faults::other_ears`](super::Faults::other_ears).
#[cfg(feature = "faults")]
pub(super) fn made(number: u64) -> [f32; FRAME_SAMPLES] {
    let start = (number * FRAME_SAMPLES as u64) as u32;
    std::array::from_fn(|n| {
        let n = start.wrapping_add(n as u32);
        let time = (n % 480_000) as f32 / 48_000.0;
        let turn = |tone: f32| (std::f32::consts::TAU * (tone * time).fract()).sin();
        let loud = (4.0 * turn(1.3)).clamp(0.0, 1.0);
        let voice: f32 = (1..12).map(|h| turn(140.0 * h as f32) / h as f32).sum();
        // The multiplier is the one of a well-known hash.
        let noise = (n ^ (n >> 15)).wrapping_mul(0x9E37_79B1);
        let noise = (noise ^ (noise >> 13)) as f32 / u32::MAX as f32 - 0.5;
        0.1 * loud * voice + 0.02 * noise
    })
}
