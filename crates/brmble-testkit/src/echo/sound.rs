//! Sound that is made, and how loud sound is.

use std::f64::consts::TAU;
use std::ops::Range;

use realfft::RealFftPlanner;

use super::{BLOCK, RATE, db};
use crate::sim::device::Random;

/// 20 ms.
pub const FRAME: usize = 2 * BLOCK;
/// Rounding off begins to count near this: -1 dBFS.
const CEILING: f64 = 0.891_250_938;

pub(super) struct Draws(Random);

impl Draws {
    pub fn new(seed: u64) -> Self {
        Self(Random(seed))
    }

    /// From 0 to 1, without 1.
    pub fn unit(&mut self) -> f64 {
        (self.0.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn between(&mut self, low: f64, high: f64) -> f64 {
        low + self.unit() * (high - low)
    }

    pub fn below(&mut self, limit: u64) -> u64 {
        self.0.below(limit)
    }

    /// Two numbers of a normal distribution.
    fn normal(&mut self) -> (f64, f64) {
        let (one, two) = (1.0 - self.unit(), self.unit());
        let radius = (-2.0 * one.ln()).sqrt();
        (radius * (TAU * two).cos(), radius * (TAU * two).sin())
    }
}

pub fn power(sound: &[f32]) -> f64 {
    let sum: f64 = sound.iter().map(|x| f64::from(*x).powi(2)).sum();
    sum / sound.len().max(1) as f64
}

/// The mean power of each whole frame.
pub fn frames(sound: &[f32]) -> Vec<f64> {
    sound
        .as_chunks::<FRAME>()
        .0
        .iter()
        .map(|frame| power(frame))
        .collect()
}

/// The frames that are less than 25 dB below the loud level, which is the 95th percentile.
pub fn active(sound: &[f32]) -> Vec<bool> {
    let frames = frames(sound);
    let mut sorted = frames.clone();
    sorted.sort_by(f64::total_cmp);
    let loud = sorted[(sorted.len() - 1) * 95 / 100];
    frames
        .iter()
        .map(|power| *power > loud * 10f64.powf(-2.5))
        .collect()
}

/// The mean power of the frames that `count`, in this part of the sound. Not a number if there are none.
pub fn power_where(sound: &[f32], count: &[bool], part: Range<usize>) -> f64 {
    let powers = frames(sound);
    let used = (part.start / FRAME)..(part.end / FRAME);
    let (sum, frames) = used
        .filter(|n| count[*n])
        .fold((0.0, 0), |(sum, frames), n| (sum + powers[n], frames + 1));
    sum / f64::from(frames)
}

pub fn active_level(sound: &[f32]) -> f64 {
    db(power_where(sound, &active(sound), 0..sound.len()))
}

/// Makes the active level so many dBFS.
pub fn set_level(sound: &mut [f32], level: f64) {
    turn(sound, level - active_level(sound));
}

pub fn turn(sound: &mut [f32], by: f64) {
    let gain = 10f64.powf(by / 20.0) as f32;
    sound.iter_mut().for_each(|x| *x *= gain);
}

fn set_mean(sound: &mut [f32], level: f64) {
    turn(sound, level - db(power(sound)));
}

/// Changes each frequency by a factor.
fn shape(sound: &[f32], gain: impl Fn(f64) -> f64) -> Vec<f32> {
    let length = sound.len().next_power_of_two();
    let mut planner = RealFftPlanner::<f32>::new();
    let mut time = sound.to_vec();
    time.resize(length, 0.0);
    let forward = planner.plan_fft_forward(length);
    let mut spectrum = forward.make_output_vec();
    forward
        .process(&mut time, &mut spectrum)
        .expect("the lengths fit");
    for (n, value) in spectrum.iter_mut().enumerate() {
        *value *= (gain(n as f64 * RATE as f64 / length as f64) / length as f64) as f32;
    }
    planner
        .plan_fft_inverse(length)
        .process(&mut spectrum, &mut time)
        .expect("the lengths fit");
    time.truncate(sound.len());
    time
}

/// Only what lies between these frequencies.
pub fn band(sound: &[f32], from: f64, to: f64) -> Vec<f32> {
    shape(sound, |f| if f >= from && f < to { 1.0 } else { 0.0 })
}

pub fn convolve(sound: &[f32], answer: &[f32]) -> Vec<f32> {
    let length = (sound.len() + answer.len()).next_power_of_two();
    let mut planner = RealFftPlanner::<f32>::new();
    let forward = planner.plan_fft_forward(length);
    let [mut one, two] = [sound, answer].map(|part| {
        let mut time = part.to_vec();
        time.resize(length, 0.0);
        let mut spectrum = forward.make_output_vec();
        forward
            .process(&mut time, &mut spectrum)
            .expect("the lengths fit");
        spectrum
    });
    for (one, two) in one.iter_mut().zip(&two) {
        *one = *one * *two / length as f32;
    }
    let mut time = vec![0.0; length];
    planner
        .plan_fft_inverse(length)
        .process(&mut one, &mut time)
        .expect("the lengths fit");
    time.truncate(sound.len());
    time
}

fn white(draws: &mut Draws, length: usize) -> Vec<f32> {
    let mut sound = Vec::with_capacity(length + 1);
    while sound.len() < length {
        let (one, two) = draws.normal();
        sound.extend([one as f32, two as f32]);
    }
    sound.truncate(length);
    sound
}

/// The noise of a microphone: steady, -3 dB per octave from 100 Hz on, -70 dBFS.
pub fn noise(seed: u64, length: usize) -> Vec<f32> {
    let mut sound = shape(&white(&mut Draws::new(seed), length), |f| {
        (100.0 / f.max(100.0)).sqrt()
    });
    set_mean(&mut sound, -70.0);
    sound
}

/// Loud sound of a game that never stops: a rumble, chords and bursts, equally loud. -14 dBFS.
pub fn game(seed: u64, length: usize) -> Vec<f32> {
    let mut draws = Draws::new(seed);
    let mut rumble = band(&white(&mut draws, length), 20.0, 200.0);
    let (speed, start) = (draws.between(0.2, 0.5), draws.unit());
    for (n, x) in rumble.iter_mut().enumerate() {
        let swell = (TAU * (start + speed * n as f64 / RATE as f64)).sin();
        *x *= (0.6 + 0.4 * swell) as f32;
    }
    let mut chords = vec![0.0f32; length];
    for part in chords.chunks_mut(RATE / 2) {
        for _ in 0..4 {
            // From 110 to 880 Hz.
            let step = 110.0 * 8f64.powf(draws.unit()) / RATE as f64;
            let mut phase = draws.unit();
            for x in part.iter_mut() {
                *x += (2.0 * phase - 1.0) as f32;
                phase = (phase + step).fract();
            }
        }
    }
    let mut bursts = vec![0.0f32; length];
    for start in (0..length).step_by(BLOCK) {
        // Two in a second.
        if draws.unit() < 0.02 {
            // 60 dB weaker after 80 ms.
            let fade = 0.001f64.powf(1.0 / (0.08 * RATE as f64));
            let mut loud = 1.0;
            for x in bursts[start..].iter_mut().take(RATE * 8 / 100) {
                *x += (loud * draws.normal().0) as f32;
                loud *= fade;
            }
        }
    }
    let mut sound = vec![0.0f32; length];
    for mut part in [rumble, chords, bursts] {
        set_mean(&mut part, -20.0);
        sound.iter_mut().zip(&part).for_each(|(sum, x)| *sum += x);
    }
    set_mean(&mut sound, -14.0);
    sound
        .iter_mut()
        .for_each(|x| *x = (CEILING * (f64::from(*x) / CEILING).tanh()) as f32);
    sound
}

/// Sentences one after the other with 0.2 s between them, until `length`.
pub fn talk(sentences: &[Vec<f32>], length: usize) -> Vec<f32> {
    let mut sound = Vec::with_capacity(length);
    for sentence in sentences {
        sound.extend_from_slice(sentence);
        sound.resize(sound.len() + RATE / 5, 0.0);
        if sound.len() >= length {
            break;
        }
    }
    assert!(
        sound.len() >= length,
        "not enough speech for {length} samples"
    );
    sound.truncate(length);
    sound
}

/// A small loudspeaker: `tanh(0.7 x) / 0.7` and a high-pass of second order (Butterworth) at 150 Hz.
pub fn loudspeaker(sound: &[f32]) -> Vec<f32> {
    let turn = TAU * 150.0 / RATE as f64;
    let wide = turn.sin() / std::f64::consts::SQRT_2;
    let (b, a0) = ((1.0 + turn.cos()) / 2.0, 1.0 + wide);
    let (a1, a2) = (-2.0 * turn.cos() / a0, (1.0 - wide) / a0);
    let b = b / a0;
    let [mut x1, mut x2, mut y1, mut y2] = [0.0; 4];
    let step = |x: &f32| {
        let x = (0.7 * f64::from(*x)).tanh() / 0.7;
        let y = b * (x - 2.0 * x1 + x2) - a1 * y1 - a2 * y2;
        (x2, x1, y2, y1) = (x1, x, y1, y);
        y as f32
    };
    sound.iter().map(step).collect()
}
