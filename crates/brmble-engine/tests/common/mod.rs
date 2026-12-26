//! Test signals and measures, shared by the tests and the benchmark.
#![allow(dead_code)] // Every user takes a part of it.

use std::f32::consts::TAU;

use brmble_engine::codec::{
    Decoder, Encoder, EncoderConfig, MAX_PACKET_BYTES, MAX_PACKET_SAMPLES, Packet, SAMPLE_RATE,
};

const RATE: f32 = SAMPLE_RATE as f32;

/// Packet durations of official Mumble, in units of 10 ms.
pub const DURATIONS: [usize; 4] = [1, 2, 4, 6];

/// Repeatable noise between -1 and 1.
pub struct Noise(u32);

impl Noise {
    pub fn new(seed: u32) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / (1 << 23) as f32 - 1.0
    }
}

/// A resonance at `frequency` with a gain of about 1 at its peak.
#[derive(Default)]
struct Resonator {
    last: [f32; 2],
}

impl Resonator {
    fn next(&mut self, input: f32, frequency: f32, bandwidth: f32) -> f32 {
        let radius = (-std::f32::consts::PI * bandwidth / RATE).exp();
        let angle = TAU * frequency / RATE;
        let gain =
            (1.0 - radius) * (1.0 - 2.0 * radius * (2.0 * angle).cos() + radius * radius).sqrt();
        let output = gain * input + 2.0 * radius * angle.cos() * self.last[0]
            - radius * radius * self.last[1];
        self.last = [output, self.last[0]];
        output
    }
}

/// Something with the properties of speech that matter to the codec: a gliding pitch, moving
/// formants, hissing consonants and short pauses. No recording, so it can live in the repository.
pub fn speech(seconds: f32) -> Vec<f32> {
    // Formants in Hz, voicing and hiss of one sound of 120 ms.
    const SOUNDS: [([f32; 3], f32, f32); 10] = [
        ([730.0, 1090.0, 2440.0], 1.0, 0.0),
        ([270.0, 2290.0, 3010.0], 0.8, 0.0),
        ([400.0, 1800.0, 2600.0], 0.0, 0.25),
        ([530.0, 1840.0, 2480.0], 0.9, 0.0),
        ([570.0, 840.0, 2410.0], 1.0, 0.0),
        ([250.0, 1200.0, 2200.0], 0.5, 0.0),
        ([300.0, 870.0, 2240.0], 0.8, 0.0),
        ([660.0, 1720.0, 2410.0], 1.0, 0.02),
        ([350.0, 1900.0, 2700.0], 0.3, 0.15),
        ([500.0, 1500.0, 2500.0], 0.0, 0.0),
    ];
    let mut noise = Noise::new(1);
    let mut formants: [Resonator; 5] = Default::default();
    let (mut shape, mut voicing, mut hiss) = (SOUNDS[0].0, 0.0f32, 0.0f32);
    let (mut phase, mut last_flow, mut last_noise) = (0.0f32, 0.0f32, 0.0f32);
    let mut out = Vec::with_capacity((seconds * RATE) as usize);
    for n in 0..out.capacity() {
        let time = n as f32 / RATE;
        let target = &SOUNDS[(time / 0.12) as usize % SOUNDS.len()];
        // Glide to the next sound with a time constant of 15 ms.
        let glide = 1.0 / (0.015 * RATE);
        for (now, goal) in shape.iter_mut().zip(target.0) {
            *now += (goal - *now) * glide;
        }
        voicing += (target.1 - voicing) * glide;
        hiss += (target.2 - hiss) * glide;

        let pitch = 125.0 + 25.0 * (TAU * 0.4 * time).sin() + 4.0 * (TAU * 5.0 * time).sin();
        phase = (phase + pitch / RATE).fract();
        // The flow through the vocal folds: opening slowly, closing fast, then closed.
        let flow = match phase {
            p if p < 0.4 => (std::f32::consts::PI * p / 0.8).sin().powi(2),
            p if p < 0.56 => (std::f32::consts::PI * (p - 0.4) / 0.32).cos(),
            _ => 0.0,
        };
        let voice = (flow - last_flow) * 12.0 * voicing + noise.next() * 0.02 * voicing;
        last_flow = flow;

        let mut sample = 0.0;
        for (i, formant) in formants.iter_mut().enumerate() {
            let (frequency, bandwidth, gain) = match i {
                0..3 => (shape[i], 70.0 + 30.0 * i as f32, [1.0, 0.6, 0.4][i]),
                3 => (3500.0, 200.0, 0.2),
                _ => (4700.0, 300.0, 0.1),
            };
            sample += gain * formant.next(voice * 20.0, frequency, bandwidth);
        }
        let white = noise.next();
        sample += (white - 0.9 * last_noise) * hiss * 0.3;
        last_noise = white;
        out.push(sample);
    }
    let peak = out.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    out.iter_mut().for_each(|s| *s *= 0.5 / peak);
    out
}

/// A held vowel with some vibrato: no edges of its own, so an edge in the output is a fault.
pub fn vowel(seconds: f32) -> Vec<f32> {
    let mut phase = 0.0f32;
    (0..(seconds * RATE) as usize)
        .map(|n| {
            let time = n as f32 / RATE;
            phase = (phase + (150.0 + 3.0 * (TAU * 5.0 * time).sin()) / RATE).fract();
            let harmonics = (1..=20).map(|k| {
                let k = k as f32;
                // Formants near 600 and 1200 Hz.
                let level = 1.0 / (1.0 + (k - 4.0).powi(2)) + 0.5 / (1.0 + (k - 8.0).powi(2));
                level * (TAU * k * phase + k * k).sin()
            });
            0.15 * harmonics.sum::<f32>()
        })
        .collect()
}

/// Encodes everything in packets of `samples`.
pub fn encode(config: EncoderConfig, pcm: &[f32], samples: usize) -> Vec<Vec<u8>> {
    let mut encoder = Encoder::new(config).unwrap();
    let mut buffer = [0; MAX_PACKET_BYTES];
    pcm.chunks_exact(samples)
        .map(|frame| encoder.encode(frame, &mut buffer).unwrap().to_vec())
        .collect()
}

/// Decodes a stream without loss.
pub fn decode(packets: &[Vec<u8>]) -> Vec<f32> {
    let mut decoder = Decoder::new().unwrap();
    let mut out = [0.0; MAX_PACKET_SAMPLES];
    let mut pcm = Vec::new();
    for packet in packets {
        let packet = Packet::parse(packet).unwrap();
        let samples = decoder.decode(&packet, &mut out).unwrap();
        assert_eq!(samples, packet.samples());
        pcm.extend_from_slice(&out[..samples]);
    }
    pcm
}

pub fn look_ahead(config: EncoderConfig) -> usize {
    Encoder::new(config).unwrap().look_ahead()
}

/// The sharpest corner in part of a signal: the largest second difference. A click in a smooth
/// signal stands out in it.
pub fn edge(signal: &[f32], part: std::ops::Range<usize>) -> f32 {
    let corners = part.map(|n| (signal[n] - 2.0 * signal[n - 1] + signal[n - 2]).abs());
    corners.fold(0.0, f32::max)
}

/// Level of the signal above the difference from `reference`, in dB.
pub fn snr(reference: &[f32], signal: &[f32]) -> f32 {
    let power: f32 = reference.iter().map(|r| r * r).sum();
    let error: f32 = reference
        .iter()
        .zip(signal)
        .map(|(r, s)| (r - s).powi(2))
        .sum();
    10.0 * ((power + 1e-9) / (error + 1e-9)).log10()
}

/// How different two pieces of audio sound, whatever their phase: the root mean square of the
/// differences in level of 40 bands from 100 Hz to 8 kHz, in dB. Averaged over frames of 10 ms that
/// are not silent.
pub fn band_distance(reference: &[f32], signal: &[f32]) -> f32 {
    let levels = |frame: &[f32; 480]| {
        let mut levels = [0.0; 40];
        for (band, level) in levels.iter_mut().enumerate() {
            let step = TAU * 100.0 * 80f32.powf(band as f32 / 39.0) / RATE;
            let (mut re, mut im) = (0.0, 0.0);
            for (n, sample) in frame.iter().enumerate() {
                let window = 0.5 - 0.5 * (TAU * n as f32 / frame.len() as f32).cos();
                re += window * sample * (step * n as f32).cos();
                im += window * sample * (step * n as f32).sin();
            }
            *level = 10.0 * ((re * re + im * im) / frame.len() as f32 + 1e-6).log10();
        }
        levels
    };
    let frames = reference.as_chunks().0.iter().zip(signal.as_chunks().0);
    let distances: Vec<f32> = frames
        .filter(|(reference, _)| reference.iter().map(|r| r * r).sum::<f32>() > 5e-3)
        .map(|(reference, signal)| {
            let pairs = levels(reference).into_iter().zip(levels(signal));
            (pairs.map(|(a, b)| (a - b).powi(2)).sum::<f32>() / 40.0).sqrt()
        })
        .collect();
    distances.iter().sum::<f32>() / distances.len() as f32
}

/// Which coder made the packet, from its first byte (RFC 6716, section 3.1).
pub fn coder(packet: &[u8]) -> &'static str {
    match packet[0] >> 3 {
        0..12 => "SILK",
        12..16 => "hybrid",
        _ => "CELT",
    }
}
