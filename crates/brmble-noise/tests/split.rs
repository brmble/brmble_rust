//! The two parts together are the suppressor that they were cut from, and the filter only knows what it was
//! given.

use brmble_noise::{Ears, Gains, Mouth};
use nnnoiseless::DenoiseState;

const FRAME: usize = DenoiseState::FRAME_SIZE;

/// Words with silence between them, in noise that comes and goes. Full scale is 1.
fn sound(frames: usize, seed: u32) -> Vec<[f32; FRAME]> {
    let mut state = seed;
    let mut noise = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    let mut one = |n: usize| {
        let time = n as f32 / 48_000.0;
        let turn = |tone: f32| (std::f32::consts::TAU * (tone * time).fract()).sin();
        let word = (turn(0.7) * 3.0).clamp(0.0, 1.0);
        let pitch = 120.0 + 10.0 * seed as f32;
        let voice: f32 = (1..20).map(|h| turn(pitch * h as f32) / h as f32).sum();
        // Nothing at all for a while, because the network is not asked then.
        let room = if n % 150_000 < 120_000 { 0.03 } else { 0.0 };
        0.1 * word * voice + room * noise()
    };
    let frame = |f: usize| std::array::from_fn(|n| one(f * FRAME + n));
    (0..frames).map(frame).collect()
}

fn bits(frame: &[f32; FRAME]) -> Vec<u32> {
    frame.iter().map(|sample| sample.to_bits()).collect()
}

#[test]
fn both_parts_with_the_same_sound_are_the_original() {
    let mut original = DenoiseState::new();
    let (mut ears, mut mouth) = (Ears::new(), Mouth::new());
    let (mut before, mut after) = (0.0, 0.0);
    let sound = sound(1000, 1);
    let power = |frame: &[f32; FRAME]| frame.iter().map(|sample| sample * sample).sum::<f32>();
    for (n, frame) in sound.iter().enumerate() {
        let mut expected = [0.0; FRAME];
        let scaled: Vec<f32> = frame.iter().map(|sample| sample * 32_768.0).collect();
        original.process_frame(&mut expected, &scaled);
        expected.iter_mut().for_each(|sample| *sample /= 32_768.0);
        let out = mouth.speak(frame, &ears.hear(frame));
        assert_eq!(bits(&out), bits(&expected), "frame {}", n);
        // The noise alone has a power of 0.14. What comes out is the frame before.
        if n > 200 && (n - 2..=n).all(|n| (0.05..0.2).contains(&power(&sound[n]))) {
            before += power(&sound[n - 1]);
            after += power(&out);
        }
    }
    assert!(
        before > 10.0 && after < 0.25 * before,
        "noise: {} {}",
        before,
        after
    );
}

/// The smallest numbers cost a processor more time, and digital silence can last for hours. The original goes on
/// with them, and ours stops. After these 3 s both are the same again. After a shorter silence the next sound can
/// differ, because the original finds the pitch of its first frame in what is left over: see the README.
#[test]
fn nothing_is_left_of_a_sound_after_half_a_second_of_silence() {
    let mut original = DenoiseState::new();
    let (mut ears, mut mouth) = (Ears::new(), Mouth::new());
    let silence = 100..400;
    let mut rests = 0;
    for (n, frame) in sound(600, 2).iter().enumerate() {
        let is_silent = silence.contains(&n);
        let frame = if is_silent { &[0.0; FRAME] } else { frame };
        let mut expected = [0.0; FRAME];
        let scaled: Vec<f32> = frame.iter().map(|sample| sample * 32_768.0).collect();
        original.process_frame(&mut expected, &scaled);
        expected.iter_mut().for_each(|sample| *sample /= 32_768.0);
        let out = mouth.speak(frame, &ears.hear(frame));
        assert!(out.iter().all(|sample| !sample.is_subnormal()), "{}", n);
        if is_silent && bits(&out) != bits(&expected) {
            // -360 dB of full scale.
            let both = out.iter().chain(&expected);
            assert!(both.into_iter().all(|sample| sample.abs() < 1e-18), "{}", n);
            rests += 1;
        } else {
            assert_eq!(bits(&out), bits(&expected), "frame {}", n);
        }
        if is_silent && n >= silence.start + 50 {
            assert_eq!(bits(&out), [0; FRAME], "{}", n);
        }
    }
    assert!(rests > 0, "the original stops too");
}

#[test]
fn a_filter_that_forgot_is_as_new() {
    let mut ears = Ears::new();
    let after = sound(60, 7);
    let gains: Vec<Gains> = after.iter().map(|frame| ears.hear(frame)).collect();
    let mut fresh = Mouth::new();
    let speak = |mouth: &mut Mouth| -> Vec<Vec<u32>> {
        let frames = after.iter().zip(&gains);
        frames
            .map(|(frame, gains)| bits(&mouth.speak(frame, gains)))
            .collect()
    };
    let expected = speak(&mut fresh);
    let mut used = Mouth::new();
    for seed in 1..40 {
        let mut ears = Ears::new();
        for frame in &sound(3 * seed as usize, seed) {
            used.speak(frame, &ears.hear(frame));
        }
        used.forget();
        assert_eq!(speak(&mut used), expected, "after {}", seed);
    }
}

#[test]
fn silence_stays_silence_whatever_the_network_hears() {
    let (mut ears, mut mouth) = (Ears::new(), Mouth::new());
    for frame in &sound(300, 3) {
        let out = mouth.speak(&[0.0; FRAME], &ears.hear(frame));
        assert!(out.iter().all(|sample| *sample == 0.0));
    }
}
