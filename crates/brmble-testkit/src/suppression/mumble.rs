//! What official Mumble 1.5.939 does to the sound of the microphone, without the client around it.
//!
//! The part of Speex is Mumble's own C code. Around it is a port of `AudioInput.cpp` from Mumble v1.5.939:
//! `resetAudioProcessor`, `selectNoiseCancel` and `encodeAudioFrame`. That code is Copyright The Mumble
//! Developers, BSD-3-Clause, see `crates/brmble-proto/LICENSE-mumble.txt`. For ReNameNoise there is
//! `nnnoiseless`, which has the same network and the same steps.
//!
//! It leaves out the echo canceller, and it always sends. Mumble suppresses noise all the time, also when
//! nothing may leave. A key only changes how fast its volume control may go up.

use std::ffi::{c_int, c_void};
use std::ptr::NonNull;

use brmble_engine::codec::{FRAME_SAMPLES, SAMPLE_RATE};
use nnnoiseless::DenoiseState;

/// `Settings::NoiseCancel`. The default is Speex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Noise {
    Off,
    Speex,
    Rnnoise,
    Both,
}

impl Noise {
    fn has_speex(self) -> bool {
        matches!(self, Self::Speex | Self::Both)
    }

    pub fn has_network(self) -> bool {
        matches!(self, Self::Rnnoise | Self::Both)
    }
}

/// `iSpeexNoiseCancelStrength`, in dB.
const STRENGTH: c_int = -30;
/// `iMinLoudness`. Together with [`TARGET`] it says how much louder the volume control may make a voice.
const MIN_LOUDNESS: f32 = 1000.0;
const TARGET: c_int = 30_000;
/// How fast the volume control may go up and down, in dB per second.
const UP: c_int = 12;
const DOWN: c_int = -60;

/// The requests of `speex_preprocess.h` that Mumble uses. All of them take an `int`.
mod request {
    use std::ffi::c_int;

    pub const SET_DENOISE: c_int = 0;
    pub const SET_AGC: c_int = 2;
    pub const SET_DEREVERB: c_int = 8;
    pub const SET_NOISE_SUPPRESS: c_int = 18;
    pub const SET_AGC_INCREMENT: c_int = 26;
    pub const SET_AGC_DECREMENT: c_int = 28;
    pub const SET_AGC_MAX_GAIN: c_int = 30;
    pub const GET_AGC_GAIN: c_int = 35;
    pub const SET_AGC_TARGET: c_int = 46;
}

unsafe extern "C" {
    fn speex_preprocess_state_init(frame_size: c_int, sampling_rate: c_int) -> *mut c_void;
    fn speex_preprocess_state_destroy(state: *mut c_void);
    fn speex_preprocess_run(state: *mut c_void, sound: *mut i16) -> c_int;
    fn speex_preprocess_ctl(state: *mut c_void, request: c_int, value: *mut c_void) -> c_int;
}

/// `SpeexPreprocessState`: suppression and volume control in one.
struct Preprocessor(NonNull<c_void>);

impl Preprocessor {
    /// As `resetAudioProcessor` makes it, but the volume control is only there if asked for. Mumble also asks for
    /// `SET_VAD`. That only changes what `run` returns, which Mumble does not look at, and prints a warning.
    fn new(noise: Noise, volume_control: bool) -> Self {
        // SAFETY: Has no conditions. The result is null only if there is no memory.
        let raw =
            unsafe { speex_preprocess_state_init(FRAME_SAMPLES as c_int, SAMPLE_RATE as c_int) };
        let mut speex = Self(NonNull::new(raw).expect("memory for the preprocessor"));
        speex.set(request::SET_DENOISE, noise.has_speex().into());
        speex.set(request::SET_AGC, volume_control.into());
        speex.set(request::SET_DEREVERB, 1);
        speex.set(request::SET_AGC_TARGET, TARGET);
        let louder = 20.0 * (TARGET as f32 / MIN_LOUDNESS).log10();
        speex.set(request::SET_AGC_MAX_GAIN, louder.floor() as c_int);
        speex.set(request::SET_AGC_DECREMENT, DOWN);
        speex
    }

    fn set(&mut self, request: c_int, mut value: c_int) {
        // SAFETY: The state is valid, and these requests read an `int`.
        let result =
            unsafe { speex_preprocess_ctl(self.0.as_ptr(), request, (&raw mut value).cast()) };
        assert_eq!(result, 0, "Speex knows request {request}");
    }

    /// What the volume control does now, in whole dB.
    fn gain(&mut self) -> c_int {
        let mut gain: c_int = 0;
        let value = (&raw mut gain).cast();
        // SAFETY: The state is valid, and this request writes an `int`.
        let result = unsafe { speex_preprocess_ctl(self.0.as_ptr(), request::GET_AGC_GAIN, value) };
        assert_eq!(result, 0, "Speex knows this request");
        gain
    }

    fn run(&mut self, sound: &mut [i16; FRAME_SAMPLES]) {
        // SAFETY: The state is valid and was made for frames of this length, which it reads and writes.
        unsafe { speex_preprocess_run(self.0.as_ptr(), sound.as_mut_ptr()) };
    }
}

impl Drop for Preprocessor {
    fn drop(&mut self) {
        // SAFETY: The state is valid and not used after this.
        unsafe { speex_preprocess_state_destroy(self.0.as_ptr()) };
    }
}

/// 10 ms of sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// What Mumble gives to its encoder.
    pub sent: [i16; FRAME_SAMPLES],
    /// The same without its volume control. In each frame the suppression is as strong as in `sent`.
    pub flat: [i16; FRAME_SAMPLES],
    /// What the volume control did before this frame, in whole dB.
    pub gain: i32,
}

/// `AudioInput`, from the sample of the microphone to the encoder.
///
/// The volume control multiplies the spectrum after the suppression, and nothing of that comes back into the
/// suppression, except through its strength: Mumble sets that to -30 dB minus the volume of the moment. So a
/// second preprocessor that gets the same strength, but has no volume control, shows what the suppression
/// does by itself.
pub struct Microphone {
    noise: Noise,
    network: Option<Box<DenoiseState<'static>>>,
    mumble: Preprocessor,
    flat: Preprocessor,
}

impl Microphone {
    pub fn new(noise: Noise) -> Self {
        Self {
            noise,
            network: noise.has_network().then(DenoiseState::new),
            mumble: Preprocessor::new(noise, true),
            flat: Preprocessor::new(noise, false),
        }
    }

    /// Samples that the sound comes later: 10 ms for Speex, which is always there, and 10 ms for the network.
    pub fn delay(noise: Noise) -> usize {
        FRAME_SAMPLES * if noise.has_network() { 2 } else { 1 }
    }

    /// `encodeAudioFrame`, up to the encoder.
    pub fn frame(&mut self, sound: &[f32; FRAME_SAMPLES]) -> Frame {
        // A cast from `float` to `short` leaves out what is behind the point, in C++ and here.
        let mut sound = sound.map(|sample| (sample * 32_768.0).clamp(-32_768.0, 32_767.0) as i16);
        let gain = self.mumble.gain();
        if self.noise.has_speex() {
            for speex in [&mut self.mumble, &mut self.flat] {
                speex.set(request::SET_NOISE_SUPPRESS, STRENGTH - gain);
            }
        }
        if let Some(network) = &mut self.network {
            let mut out = [0.0; FRAME_SAMPLES];
            network.process_frame(&mut out, &sound.map(f32::from));
            sound = out.map(|sample| sample.clamp(-32_768.0, 32_767.0) as i16);
        }
        let (mut sent, mut flat) = (sound, sound);
        self.mumble.run(&mut sent);
        self.flat.run(&mut flat);
        self.mumble.set(request::SET_AGC_INCREMENT, UP);
        Frame { sent, flat, gain }
    }
}
