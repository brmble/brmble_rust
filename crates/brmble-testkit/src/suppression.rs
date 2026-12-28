//! What noise suppression does to speech, and what it leaves of a click. For the choice of milestone 6.
//!
//! [`Kind`] has the candidates, the one that the engine has, and two fakes that every limit has to refuse,
//! [`clicks`] makes clicks of a mouse, and [`measure`] has the limits and the measures. The README has the reasons, and `examples/suppression.rs` runs it on real speech.

pub mod clicks;
pub mod measure;
pub mod mumble;

use std::ops::Range;
use std::time::Duration;

use brmble_engine::capture::{Capture, CaptureConfig, Input, KeyConfig, Outgoing, Transmit};
use brmble_engine::codec::FRAME_SAMPLES;
use brmble_noise::{Ears, Mouth};
use mumble::{Microphone, Noise};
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
    /// What official Mumble does before its encoder, without its volume control.
    Mumble { noise: Noise },
    /// The sending side of the engine with its noise suppression, up to the encoder. It always sends, and
    /// behind the gate it has a talk key.
    Engine,
}

impl Kind {
    pub fn name(self) -> String {
        match self {
            Self::Nothing => "nothing".into(),
            Self::Mute => "mute".into(),
            Self::Rnnoise { floor: None } => "rnnoise".into(),
            Self::Rnnoise { floor: Some(floor) } => format!("rnnoise-{floor:.0}"),
            Self::WebRtc { level } => format!("webrtc-{level:?}").to_lowercase(),
            Self::Mumble { noise } => format!("mumble-{noise:?}").to_lowercase(),
            Self::Engine => "engine".into(),
        }
    }

    /// Samples that its sound comes later. The one of WebRTC is where the correlation is best, because its
    /// filters do not delay every frequency by the same.
    pub fn delay(self) -> usize {
        match self {
            Self::Nothing | Self::Mute => 0,
            Self::Rnnoise { .. } | Self::Engine => FRAME_SAMPLES,
            Self::WebRtc { .. } => 327,
            Self::Mumble { noise } => Microphone::delay(noise),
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
            Self::Mumble { noise } => Running::Mumble(Box::new(Microphone::new(noise))),
            Self::Engine => unreachable!("it runs as a whole"),
        }
    }

    /// The whole sound, as if the suppressor hears everything all the time. The delay is taken out, so
    /// the result lies on the sound that went in.
    pub fn run(self, sound: &[f32]) -> Vec<f32> {
        if self == Self::Engine {
            return send(sound, None);
        }
        let mut out = vec![0.0; sound.len()];
        self.start().piece(sound, self.delay(), &mut out);
        out
    }

    /// Only these parts of the sound, with [`EMPTY_FRAMES`] before and after each. So the suppressor
    /// never hears what may not leave, and learns the noise from what is sent. The rest is silence.
    pub fn run_behind_the_gate(self, sound: &[f32], open: &[Range<usize>]) -> Vec<f32> {
        if self == Self::Engine {
            return send(sound, Some(open));
        }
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

/// What the engine gives its encoder, each packet at the time that it says itself. With `open` a key is down
/// in those parts and nowhere else.
fn send(sound: &[f32], open: Option<&[Range<usize>]>) -> Vec<f32> {
    let config = CaptureConfig {
        transmit: match open {
            Some(_) => Transmit::PushToTalk,
            None => Transmit::Continuous,
        },
        key: KeyConfig {
            lead: Duration::ZERO,
            tail: Duration::ZERO,
        },
        noise_suppression: true,
        ..CaptureConfig::default()
    };
    let mut capture = Capture::new(config).expect("the usual settings");
    let time = |sample: usize| Duration::from_nanos(sample as u64 * 1_000_000_000 / 48_000);
    let mut out = vec![0.0; sound.len()];
    let mut put = |packet: Outgoing<'_>| {
        let from = (packet.recorded.as_secs_f64() * 48_000.0).round() as usize;
        for (n, sample) in packet.sound.iter().enumerate() {
            if let Some(to) = out.get_mut(from + n) {
                *to = *sample;
            }
        }
    };
    let parts = open.unwrap_or_default().iter();
    let mut keys = parts
        .flat_map(|part| [(part.start, true), (part.end, false)])
        .peekable();
    for number in 0..sound.len().div_ceil(FRAME_SAMPLES) + EMPTY_FRAMES {
        let from = number * FRAME_SAMPLES;
        let to = from + FRAME_SAMPLES;
        while let Some((at, down)) = keys.next_if(|(at, _)| *at < to) {
            if down {
                capture.press(time(at));
            } else {
                capture.release(time(at), &mut put);
            }
        }
        let mut samples = [0.0; FRAME_SAMPLES];
        let given = sound.get(from..).unwrap_or_default();
        let count = given.len().min(FRAME_SAMPLES);
        samples[..count].copy_from_slice(&given[..count]);
        let input = Input {
            samples: &samples,
            time: time(from),
            arrived: time(to),
            lost: 0,
            first: number == 0,
        };
        capture.push(&input, &mut put);
    }
    out
}

/// The suppressor of the engine with two sounds: its network hears `whole`, and its filter gets `part`, as far as
/// that may leave. So this is what happens to one part of a mix, for example the speech in the noise. With the same
/// sound twice it is [`Kind::Engine`].
pub fn part_of_a_mix(whole: &[f32], part: &[f32], open: Option<&[Range<usize>]>) -> Vec<f32> {
    let everything = 0..part.len();
    let open = open.unwrap_or(std::slice::from_ref(&everything));
    let mut open = open.iter().cloned().peekable();
    let (mut network, mut filter) = (Ears::new(), Mouth::new());
    let mut out = vec![0.0; part.len()];
    let mut was_open = false;
    for number in 0..part.len().div_ceil(FRAME_SAMPLES) + EMPTY_FRAMES {
        let from = number * FRAME_SAMPLES;
        let frame = |sound: &[f32], open: &Range<usize>| -> [f32; FRAME_SAMPLES] {
            std::array::from_fn(|n| match sound.get(from + n) {
                Some(sample) if open.contains(&(from + n)) => *sample,
                _ => 0.0,
            })
        };
        let gains = network.hear(&frame(whole, &(0..whole.len())));
        while open.next_if(|open| open.end <= from).is_some() {
            was_open = false;
        }
        let now = open.peek().cloned().unwrap_or_default();
        if !was_open && now.start < from + FRAME_SAMPLES && !now.is_empty() {
            filter.forget();
            was_open = true;
        }
        let mut given = frame(part, &now);
        for (n, sample) in given.iter_mut().enumerate() {
            // The engine lets every utterance rise in 2.5 ms.
            let since = (from + n).saturating_sub(now.start);
            *sample *= rise(since);
        }
        let filtered = filter.speak(&given, &gains);
        if let Some(from) = from.checked_sub(FRAME_SAMPLES) {
            let to = out.iter_mut().skip(from);
            to.zip(filtered).for_each(|(to, sample)| *to = sample);
        }
    }
    out
}

/// As `rise` in the engine, over 2.5 ms.
fn rise(since: usize) -> f32 {
    const LENGTH: usize = 120;
    if since >= LENGTH {
        return 1.0;
    }
    let turn = std::f32::consts::PI * (since as f32 + 0.5) / LENGTH as f32;
    0.5 - 0.5 * turn.cos()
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
    Mumble(Box<Microphone>),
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
            Self::Mumble(microphone) => {
                let flat = microphone.frame(frame).flat;
                *frame = flat.map(|sample| f32::from(sample) / FULL_SCALE);
            }
        }
    }
}
