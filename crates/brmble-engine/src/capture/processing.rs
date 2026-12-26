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

use crate::codec::FRAME_SAMPLES;

pub(super) struct Processing;

impl Processing {
    pub(super) fn new() -> Self {
        Self
    }

    pub(super) fn run(&mut self, _frame: &mut [f32; FRAME_SAMPLES]) {}
}
