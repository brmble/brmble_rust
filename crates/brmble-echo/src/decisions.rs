//! What the canceller decides for a block. Ours, and not part of the copy.

use crate::common::{BLOCK_SIZE, FFT_LENGTH_BY_2_PLUS_1};

/// Everything that happens to a block of 4 ms. With comfort noise off nothing else is done to it.
#[derive(Clone, Debug)]
pub(crate) struct Decisions {
    /// Taken away from 0 to 8 kHz, if `linear`.
    pub estimate: [f32; BLOCK_SIZE],
    /// Whether the estimate is taken away at all.
    pub linear: bool,
    /// From 0 to 8 kHz, for each frequency.
    pub gains: [f32; FFT_LENGTH_BY_2_PLUS_1],
    /// For everything above 8 kHz.
    pub high_gain: f32,
}

impl Default for Decisions {
    fn default() -> Self {
        Self {
            estimate: [0.0; BLOCK_SIZE],
            linear: false,
            gains: [1.0; FFT_LENGTH_BY_2_PLUS_1],
            high_gain: 1.0,
        }
    }
}
