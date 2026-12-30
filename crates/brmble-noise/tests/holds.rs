//! How long the filter holds what it was given.

use std::convert::TryInto;

use brmble_noise::{Ears, Gains, Mouth};

const FRAME: usize = brmble_noise::FRAME_SIZE;
/// So many samples at the end bring the filter against rumble to rest, so many at a time.
const REST: usize = 240;
const STEP: usize = 60;

/// A voice with noise.
fn sound(frames: usize, seed: u32) -> Vec<f32> {
    let mut state = seed;
    let mut noise = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    let one = |n: usize| {
        let time = n as f32 / 48_000.0;
        let turn = |tone: f32| (std::f32::consts::TAU * (tone * time).fract()).sin();
        let pitch = 120.0 + 10.0 * seed as f32;
        let voice: f32 = (1..20).map(|h| turn(pitch * h as f32) / h as f32).sum();
        0.1 * voice + 0.03 * noise()
    };
    (0..frames * FRAME).map(one).collect()
}

/// The memory of the filter against rumble after this sound, computed as that does it.
fn memory(sound: &[f32], mut memory: [f32; 2]) -> [f32; 2] {
    let (a, b) = ([-1.99599_f32, 0.99600].map(f64::from), [-2.0, 1.0]);
    for sample in sound {
        let x = f64::from(sample * 32_768.0);
        let y = x + f64::from(memory[0]);
        memory[0] = (f64::from(memory[1]) + (b[0] * x - a[0] * y)) as f32;
        memory[1] = (b[1] * x - a[1] * y) as f32;
    }
    memory
}

/// The end of that filter would hide what the rest of it still has. So this makes a sound after which that one has
/// nothing left, by the last 5 ms of it. That is only for this test: real sound does not do that.
fn at_rest(mut sound: Vec<f32>) -> Vec<f32> {
    let from = sound.len() - REST;
    let mut now = memory(&sound[..from], [0.0; 2]);
    for part in sound[from..].chunks_mut(STEP) {
        part.fill(0.0);
        let free = memory(part, now).map(f64::from);
        // What one sample at each place leaves in the memory at the end, and the least that takes all of it away.
        let mut pulse = vec![0.0; STEP];
        let mut effect = Vec::new();
        for n in 0..STEP {
            pulse.fill(0.0);
            pulse[n] = 1.0;
            effect.push(memory(&pulse, [0.0; 2]).map(f64::from));
        }
        let sum = |i: usize, j: usize| effect.iter().map(|e| e[i] * e[j]).sum::<f64>();
        let (a, b, c) = (sum(0, 0), sum(0, 1), sum(1, 1));
        let det = a * c - b * b;
        let (x, y) = (
            (c * free[0] - b * free[1]) / det,
            (a * free[1] - b * free[0]) / det,
        );
        for (sample, effect) in part.iter_mut().zip(&effect) {
            *sample = -(x * effect[0] + y * effect[1]) as f32;
        }
        now = memory(part, now);
    }
    sound
}

/// The tests of the engine count on this to know from the packets alone that a sample is not in the filter any more.
#[test]
fn five_frames_of_silence_push_all_sound_out() {
    let frames = |sound: &[f32]| -> Vec<[f32; FRAME]> {
        let frames = sound.chunks_exact(FRAME);
        frames.map(|frame| frame.try_into().unwrap()).collect()
    };
    let mut ears = Ears::new();
    let after = frames(&sound(60, 7));
    let gains: Vec<Gains> = after.iter().map(|frame| ears.hear(frame)).collect();
    let speak = |mouth: &mut Mouth| -> Vec<u32> {
        let sound = after.iter().zip(&gains);
        let sound = sound.flat_map(|(frame, gains)| mouth.speak(frame, gains).to_vec());
        sound.map(f32::to_bits).collect()
    };
    let as_new = speak(&mut Mouth::new());
    // One frame is not enough, so there was something to push out.
    for (silent, all_gone) in [(1, false), (5, true)] {
        for seed in 1..40 {
            let mut before = sound(20, seed);
            // Mostly at rest already.
            for n in (2..before.len()).rev() {
                before[n] -= 1.99599 * before[n - 1] - 0.99600 * before[n - 2];
            }
            let mut mouth = Mouth::new();
            for frame in frames(&at_rest(before)) {
                mouth.speak(&frame, &Gains::OPEN);
            }
            for _ in 0..silent {
                mouth.speak(&[0.0; FRAME], &Gains::OPEN);
            }
            let same = speak(&mut mouth) == as_new;
            assert_eq!(same, all_gone, "sound {}, {} silent", seed, silent);
        }
    }
}
