//! This file is not part of nnnoiseless. It does the same as [`DenoiseState`](crate::DenoiseState), in two
//! parts that can hear different sound.

use std::borrow::Cow;

use crate::features::DenoiseFeatures;
use crate::rnn::RnnState;
use crate::util::BIQUAD_HP;
use crate::{interp_band_gain, RnnModel, FRAME_SIZE, FREQ_SIZE, NB_BANDS, PITCH_BUF_SIZE};

/// The network learned from samples of 16 bits.
const SCALE: f32 = 32_768.0;
/// A gain is at least this much of the one before it, as in `DenoiseState`.
const HOLD: f32 = 0.6;

/// How much of each band is speech, for the window of one frame and the one before it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gains {
    /// As the network says it. The pitch filter goes by this.
    now: [f32; NB_BANDS],
    /// The same, but it does not fall too fast.
    held: [f32; NB_BANDS],
    /// There was no sound, so the network was not asked.
    silence: bool,
}

impl Gains {
    /// Changes nothing, for sound that the network did not hear.
    pub const OPEN: Self = Gains {
        now: [1.0; NB_BANDS],
        held: [1.0; NB_BANDS],
        silence: true,
    };
}

/// The network. It says what is noise, and gives no sound out.
pub struct Ears {
    held: [f32; NB_BANDS],
    network: RnnState<'static>,
    features: Box<DenoiseFeatures>,
}

impl Ears {
    /// Allocates all memory.
    pub fn new() -> Self {
        Ears {
            held: [0.0; NB_BANDS],
            network: RnnState::new(Cow::Owned(RnnModel::default())),
            features: Box::new(DenoiseFeatures::new()),
        }
    }

    /// Hears the next 10 ms. Full scale is 1.
    pub fn hear(&mut self, sound: &[f32; FRAME_SIZE]) -> Gains {
        self.features.shift_and_filter_input(&scaled(sound));
        let mut gains = Gains::OPEN;
        if self.features.compute_frame_features() {
            return gains;
        }
        gains.silence = false;
        let mut speech = [0.0];
        self.network
            .compute(&mut gains.now, &mut speech, self.features.features());
        for (held, now) in self.held.iter_mut().zip(&gains.now) {
            *held = now.max(HOLD * *held);
        }
        gains.held = self.held;
        gains
    }
}

/// The filter. Only what it is given can be in what comes out, but it mixes sound of 36 ms and gives it out
/// 10 ms later.
pub struct Mouth {
    high_pass: [f32; 2],
    features: Box<DenoiseFeatures>,
}

impl Mouth {
    /// Allocates all memory.
    pub fn new() -> Self {
        let mut mouth = Mouth {
            high_pass: [0.0; 2],
            features: Box::new(DenoiseFeatures::new()),
        };
        mouth.forget();
        mouth
    }

    /// Forgets all sound, to the last bit.
    pub fn forget(&mut self) {
        self.high_pass = [0.0; 2];
        for _ in 0..PITCH_BUF_SIZE / FRAME_SIZE {
            self.features.shift_input(&[0.0; FRAME_SIZE]);
        }
        // The first time clears what waits to be mixed, and the second time the pitch that was found.
        for _ in 0..2 {
            self.speak(&[0.0; FRAME_SIZE], &Gains::OPEN);
        }
    }

    /// Takes the next 10 ms with the gains of that time, and gives the 10 ms before it.
    pub fn speak(&mut self, sound: &[f32; FRAME_SIZE], gains: &Gains) -> [f32; FRAME_SIZE] {
        // The filter of `shift_and_filter_input`. That one keeps a rest which nothing can clear.
        let mut high = [0.0; FRAME_SIZE];
        BIQUAD_HP.filter(&mut high, &mut self.high_pass, &scaled(sound));
        self.features.shift_input(&high);
        let silence = self.features.compute_frame_features();
        if !gains.silence {
            if !silence {
                self.features.pitch_filter(&gains.now);
            }
            let mut lines = [1.0; FREQ_SIZE];
            interp_band_gain(&mut lines, &gains.held);
            self.features.apply_gain(&lines);
        }
        let mut out = [0.0; FRAME_SIZE];
        self.features.frame_synthesis(&mut out);
        out.iter_mut().for_each(|sample| *sample /= SCALE);
        out
    }
}

fn scaled(sound: &[f32; FRAME_SIZE]) -> [f32; FRAME_SIZE] {
    let mut out = *sound;
    out.iter_mut().for_each(|sample| *sample *= SCALE);
    out
}
