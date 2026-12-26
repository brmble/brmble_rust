// `Application::mumble`, `EncoderConfig::mumble` and `to_i16` are ported from Mumble v1.5.939,
// src/mumble/AudioInput.cpp.
// Copyright (C) 2005-2023 The Mumble Developers. BSD-3-Clause, see
// crates/brmble-proto/LICENSE-mumble.txt.

use std::ffi::c_int;

use super::raw::{EncoderSetting, RawEncoder};
use super::{Error, FRAME_SAMPLES, MAX_PACKET_BYTES};

/// Longest packet that the encoder makes: 60 ms.
const MAX_SAMPLES: usize = 6 * FRAME_SAMPLES;
/// `DRED_MAX_FRAMES` in libopus.
const MAX_DRED_FRAMES: u8 = 104;

/// What Opus tunes itself for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Application {
    /// Speech, with a high-pass filter. Look-ahead 6.5 ms.
    Voip,
    /// Close to the input. Look-ahead 6.5 ms.
    Audio,
    /// Look-ahead 2.5 ms, without the speech coder and therefore **without FEC**.
    LowDelay,
}

impl Application {
    /// The choice of official Mumble with "low delay" allowed, which is its default.
    pub fn mumble(bitrate: u32) -> Self {
        match bitrate {
            64_000.. => Self::LowDelay,
            32_000.. => Self::Audio,
            _ => Self::Voip,
        }
    }

    fn code(self) -> c_int {
        match self {
            Self::Voip => opusic_sys::OPUS_APPLICATION_VOIP,
            Self::Audio => opusic_sys::OPUS_APPLICATION_AUDIO,
            Self::LowDelay => opusic_sys::OPUS_APPLICATION_RESTRICTED_LOWDELAY,
        }
    }
}

/// Settings of an [`Encoder`]. Start from [`EncoderConfig::new`] or [`EncoderConfig::mumble`] and
/// change fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderConfig {
    /// The only setting that cannot change smoothly, see [`Encoder::configure`].
    pub application: Application,
    /// Bits per second without network overhead, 8,000 to 510,000. A packet never gets longer than
    /// [`MAX_PACKET_BYTES`], which limits 60 ms packets to 128 kb/s.
    pub bitrate: u32,
    /// Variable bitrate, limited by libopus to about the bitrate over a short time. Otherwise every
    /// packet has the same size.
    pub vbr: bool,
    /// Effort, 0 to 10.
    pub complexity: u8,
    /// Adds a coarse copy of the previous packet to each packet, paid from the same bitrate. Needs
    /// an `expected_loss` above 0 and has no effect with [`Application::LowDelay`].
    pub fec: bool,
    /// Loss that the receivers see, in percent. More makes the stream more robust and, without
    /// loss, a little worse.
    pub expected_loss: u8,
    /// Longest DRED redundancy in units of 10 ms, 0 (off) to 104. Paid from the same bitrate, and
    /// libopus only adds it with an `expected_loss` above 0. [`Decoder`](super::Decoder) does not
    /// use it yet.
    pub dred_frames: u8,
    /// Rounds the input to 16 bits, as Mumble does.
    pub sixteen_bit: bool,
}

impl EncoderConfig {
    /// What official Mumble uses at this bitrate: the packets are the same to the byte.
    pub fn mumble(bitrate: u32) -> Self {
        Self {
            application: Application::mumble(bitrate),
            bitrate,
            vbr: false,
            // Mumble leaves this at the default of libopus.
            complexity: 9,
            fec: false,
            expected_loss: 0,
            dred_frames: 0,
            sixteen_bit: true,
        }
    }

    /// Like [`mumble`](Self::mumble), but with the full resolution of the input.
    pub fn new(bitrate: u32) -> Self {
        Self {
            sixteen_bit: false,
            ..Self::mumble(bitrate)
        }
    }

    fn check(&self) -> Result<(), Error> {
        let valid = (8_000..=510_000).contains(&self.bitrate)
            && self.complexity <= 10
            && self.expected_loss <= 100
            && self.dred_frames <= MAX_DRED_FRAMES;
        if valid {
            Ok(())
        } else {
            Err(Error::InvalidConfig)
        }
    }
}

/// Turns samples into Opus packets.
pub struct Encoder {
    raw: RawEncoder,
    config: EncoderConfig,
}

impl Encoder {
    /// Allocates the only memory that the encoder ever uses.
    pub fn new(config: EncoderConfig) -> Result<Self, Error> {
        config.check()?;
        let mut encoder = Self {
            raw: RawEncoder::new(config.application.code())?,
            config,
        };
        encoder.apply()?;
        Ok(encoder)
    }

    /// Changes settings between two packets.
    ///
    /// Every field may change during speech without a click, except `application`: libopus only
    /// changes that after a [`reset`](Self::reset), which this call then does. Do it in a silence.
    /// The packet duration is no setting but the length of the input of [`encode`](Self::encode).
    pub fn configure(&mut self, config: EncoderConfig) -> Result<(), Error> {
        config.check()?;
        if config.application != self.config.application {
            self.raw.reset()?;
            let code = config.application.code();
            self.raw.set(EncoderSetting::Application, code)?;
        }
        self.config = config;
        self.apply()
    }

    /// The current settings.
    pub fn config(&self) -> &EncoderConfig {
        &self.config
    }

    /// Delay of encoder and decoder together, in samples: 312 (6.5 ms), or 120 (2.5 ms) with
    /// [`Application::LowDelay`].
    pub fn look_ahead(&self) -> usize {
        let samples = self.raw.look_ahead().ok();
        samples.and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
    }

    /// Forgets the audio so far and keeps the settings. Mumble does this at the start of every talk
    /// spurt.
    pub fn reset(&mut self) -> Result<(), Error> {
        self.raw.reset()?;
        // The reset of libopus 1.6.1 also clears the DRED duration.
        self.apply()
    }

    /// Encodes 10, 20, 40 or 60 ms: `pcm` holds 480, 960, 1920 or 2880 samples.
    pub fn encode<'a>(
        &mut self,
        pcm: &[f32],
        out: &'a mut [u8; MAX_PACKET_BYTES],
    ) -> Result<&'a [u8], Error> {
        let samples = pcm.len();
        if ![1, 2, 4, 6].contains(&(samples / FRAME_SAMPLES))
            || !samples.is_multiple_of(FRAME_SAMPLES)
        {
            return Err(Error::InvalidLength);
        }
        let len = if self.config.sixteen_bit {
            let mut rounded = [0i16; MAX_SAMPLES];
            for (out, &sample) in rounded.iter_mut().zip(pcm) {
                *out = to_i16(sample);
            }
            self.raw.encode_i16(&rounded[..samples], out)?
        } else {
            self.raw.encode(pcm, out)?
        };
        Ok(&out[..len])
    }

    fn apply(&mut self) -> Result<(), Error> {
        let config = &self.config;
        for (setting, value) in [
            (EncoderSetting::Bitrate, config.bitrate as i32),
            (EncoderSetting::Vbr, config.vbr.into()),
            (EncoderSetting::Complexity, config.complexity.into()),
            (EncoderSetting::InbandFec, config.fec.into()),
            (EncoderSetting::ExpectedLoss, config.expected_loss.into()),
            (EncoderSetting::DredDuration, config.dred_frames.into()),
        ] {
            self.raw.set(setting, value)?;
        }
        Ok(())
    }
}

/// Mumble's conversion: scale, limit and drop the fraction. The cast does the last two, and turns a
/// value that is no number into 0.
fn to_i16(sample: f32) -> i16 {
    (sample * 32_768.0) as i16
}
