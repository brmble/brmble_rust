//! The place for echo cancellation, noise suppression and gain control. Milestone 6 fills it; until
//! then the sound passes unchanged.
//!
//! In this order:
//!
//! 1. **Echo cancellation** first, because it has to see what the loudspeaker did to the microphone
//!    before anything changes it. It also needs what the loudspeaker plays, which comes from the
//!    mixer through a queue.
//! 2. **Noise suppression**, so that the gain does not follow the noise.
//! 3. **Gain control** last. It is the only one that may cost no delay at all: it can look at the
//!    level of the past.
//!
//! It works on whole frames before the detector, which then judges the cleaned sound. Delay in here
//! counts for every word, so each part has to earn it. The README has what the candidates cost.
//!
//! **It hears everything, also what may not leave**, because it has to know the noise before somebody
//! speaks. So nothing in here may give sound out later than it came in: what was said while muted
//! would then stand at a time that is allowed. A part with a delay has to give that delay to
//! [`Line`](super::line::Line), so that every sample keeps its own time, and needs a case in
//! `tests/permission.rs`.

use crate::codec::FRAME_SAMPLES;

pub(super) struct Processing;

impl Processing {
    pub(super) fn new() -> Self {
        Self
    }

    pub(super) fn run(&mut self, _frame: &mut [f32; FRAME_SAMPLES]) {}
}
