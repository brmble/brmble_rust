//! What noise suppression does to speech, and what it leaves of a click. For the choice of milestone 6.
//!
//! Nothing here is part of the engine. [`Kind`] has the candidates and two fakes that every limit has
//! to refuse, [`clicks`] makes clicks of a mouse, and [`measure`] has the limits and the measures. The
//! README has the reasons, and `examples/suppression.rs` runs it on real speech.

pub mod clicks;
pub mod measure;

use std::ops::Range;

use brmble_engine::codec::FRAME_SAMPLES;
use nnnoiseless::DenoiseState;
use sonora::config::{NoiseSuppression, NoiseSuppressionLevel};
use sonora::{AudioProcessing, Config, StreamConfig};

/// Empty frames before and after everything that a suppressor behind the gate gets. Its memory of the
/// sound reaches back 36 ms: a window of 20 ms and a pitch period of at most 16 ms.
pub const EMPTY_FRAMES: usize = 4;

/// `nnnoiseless` counts in the steps of 16-bit samples.
const FULL_SCALE: f32 = 32_768.0;

/// A way to take noise out of the sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// A fake that changes nothing. It takes out no click.
    Nothing,
    /// A fake that lets nothing through. It loses every word.
    Mute,
    /// `nnnoiseless`. With a `floor`, no sound gets more than so many dB weaker.
    Rnnoise { floor: Option<f32> },
    /// `sonora`, the suppressor of WebRTC, for steady noise.
    WebRtc { level: NoiseSuppressionLevel },
}

impl Kind {
    pub fn name(self) -> String {
        match self {
            Self::Nothing => "nothing".into(),
            Self::Mute => "mute".into(),
            Self::Rnnoise { floor: None } => "rnnoise".into(),
            Self::Rnnoise { floor: Some(floor) } => format!("rnnoise-{floor:.0}"),
            Self::WebRtc { level } => format!("webrtc-{level:?}").to_lowercase(),
        }
    }

    /// Samples that its sound comes later. The one of WebRTC is where the correlation is best, because its
    /// filters do not delay every frequency by the same.
    pub fn delay(self) -> usize {
        match self {
            Self::Nothing | Self::Mute => 0,
            Self::Rnnoise { .. } => FRAME_SAMPLES,
            Self::WebRtc { .. } => 327,
        }
    }

    fn start(self) -> Running {
        match self {
            Self::Nothing => Running::Nothing,
            Self::Mute => Running::Mute,
            Self::Rnnoise { floor } => Running::Rnnoise {
                state: DenoiseState::new(),
                // Without a floor nothing of the sound itself is left.
                part: floor.map_or(0.0, |floor| 10.0f32.powf(-floor / 20.0)),
                last: Box::new([0.0; FRAME_SAMPLES]),
            },
            Self::WebRtc { level } => {
                let config = Config {
                    noise_suppression: Some(NoiseSuppression {
                        level,
                        ..NoiseSuppression::default()
                    }),
                    ..Config::default()
                };
                let stream = StreamConfig::new(48_000, 1);
                let builder = AudioProcessing::builder().config(config);
                let builder = builder.capture_config(stream).render_config(stream);
                Running::WebRtc(Box::new(builder.build()))
            }
        }
    }

    /// The whole sound, as if the suppressor hears everything all the time. The delay is taken out, so
    /// the result lies on the sound that went in.
    pub fn run(self, sound: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; sound.len()];
        self.start().piece(sound, self.delay(), &mut out);
        out
    }

    /// Only these parts of the sound, with [`EMPTY_FRAMES`] before and after each. So the suppressor
    /// never hears what may not leave, and learns the noise from what is sent. The rest is silence.
    pub fn run_behind_the_gate(self, sound: &[f32], open: &[Range<usize>]) -> Vec<f32> {
        let mut out = vec![0.0; sound.len()];
        let mut running = self.start();
        for part in open {
            for _ in 0..EMPTY_FRAMES {
                running.frame(&mut [0.0; FRAME_SAMPLES]);
            }
            let part = part.clone();
            running.piece(&sound[part.clone()], self.delay(), &mut out[part]);
        }
        out
    }
}

enum Running {
    Nothing,
    Mute,
    Rnnoise {
        state: Box<DenoiseState<'static>>,
        part: f32,
        last: Box<[f32; FRAME_SAMPLES]>,
    },
    WebRtc(Box<AudioProcessing>),
}

impl Running {
    /// `sound` and [`EMPTY_FRAMES`] after it. Its result goes to `out` without the delay.
    fn piece(&mut self, sound: &[f32], delay: usize, out: &mut [f32]) {
        let frames = sound.len().div_ceil(FRAME_SAMPLES) + EMPTY_FRAMES;
        for number in 0..frames {
            let at = number * FRAME_SAMPLES;
            let mut frame = [0.0; FRAME_SAMPLES];
            let given = sound.get(at..).unwrap_or_default();
            let count = given.len().min(FRAME_SAMPLES);
            frame[..count].copy_from_slice(&given[..count]);
            self.frame(&mut frame);
            for (n, sample) in frame.into_iter().enumerate() {
                let place = (at + n).checked_sub(delay);
                if let Some(to) = place.and_then(|place| out.get_mut(place)) {
                    *to = sample;
                }
            }
        }
    }

    fn frame(&mut self, frame: &mut [f32; FRAME_SAMPLES]) {
        match self {
            Self::Nothing => {}
            Self::Mute => frame.fill(0.0),
            Self::Rnnoise { state, part, last } => {
                let given = *frame;
                let loud = given.map(|sample| sample * FULL_SCALE);
                state.process_frame(frame, &loud);
                for (sample, before) in frame.iter_mut().zip(last.iter()) {
                    *sample = *sample / FULL_SCALE * (1.0 - *part) + before * *part;
                }
                **last = given;
            }
            Self::WebRtc(processing) => {
                let given = *frame;
                processing
                    .process_capture_f32(&[&given], &mut [frame])
                    .expect("one frame of 10 ms at 48 kHz, as configured");
            }
        }
    }
}
