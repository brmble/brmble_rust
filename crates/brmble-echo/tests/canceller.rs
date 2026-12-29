//! What the whole canceller promises. How good it is, is measured in `brmble-testkit`.

use brmble_echo::{Canceller, DELAY, FRAME, Frame, Parts};

const RATE: usize = 48_000;

/// Noise that is loud and soft by turns, as speech is.
fn sound(seed: u32, length: usize) -> Vec<f32> {
    let mut state = seed;
    let mut soft = 0.0;
    (0..length)
        .map(|n| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            soft = 0.5 * soft + 0.5 * (state as f32 / u32::MAX as f32 - 0.5);
            [0.4, 0.1, 0.003, 0.2][(n / 5_000 + seed as usize) % 4] * soft
        })
        .collect()
}

fn echo(reference: &[f32], late: usize) -> Vec<f32> {
    let at = |n: usize, late| n.checked_sub(late).map_or(0.0, |n: usize| reference[n]);
    (0..reference.len())
        .map(|n| 0.3 * at(n, late) - 0.1 * at(n, late + 700))
        .collect()
}

fn frame(sound: &[f32], start: usize) -> Frame {
    std::array::from_fn(|n| sound[start + n])
}

/// What comes out, the near part and the echo part of it, each on the sound that went in.
fn run(reference: &[f32], near: &[f32], echo: &[f32]) -> [Vec<f32>; 3] {
    let (mut canceller, mut parts) = (Canceller::default(), Parts::default());
    let mut out = [(); 3].map(|()| Vec::new());
    for start in (0..reference.len()).step_by(FRAME) {
        let (near, echo) = (frame(near, start), frame(echo, start));
        let both = std::array::from_fn(|n| near[n] + echo[n]);
        let heard = canceller.run(&frame(reference, start), &both);
        let (near, echo) = parts.run(&canceller, &near, &echo);
        for (out, part) in out.iter_mut().zip([heard, near, echo]) {
            out.extend(part);
        }
    }
    out.map(|mut out| {
        out.drain(..DELAY);
        out
    })
}

fn power(sound: &[f32]) -> f64 {
    sound.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / sound.len() as f64
}

#[test]
fn without_an_echo_the_microphone_stays_as_it_is() {
    let (reference, near) = (sound(1, 6 * RATE), sound(2, 6 * RATE));
    let [heard, ..] = run(&reference, &near, &vec![0.0; 6 * RATE]);
    for (heard, near) in heard.iter().zip(&near) {
        assert!((heard - near).abs() < 1e-6, "{heard} {near}");
    }
}

#[test]
fn an_echo_goes_and_the_voice_stays_and_both_add_up() {
    let reference = sound(1, 8 * RATE);
    let echo = echo(&reference, 4_000);
    let mut near = sound(2, 8 * RATE);
    near[..5 * RATE].fill(0.0);
    let [heard, mine, left] = run(&reference, &near, &echo);
    for ((heard, mine), left) in heard.iter().zip(&mine).zip(&left) {
        assert!((heard - mine - left).abs() < 1e-5, "{heard} {mine} {left}");
    }
    let alone = 3 * RATE..5 * RATE;
    let both = 5 * RATE..8 * RATE - FRAME;
    let less = |after: &[f32], before: &[f32]| 10.0 * (power(after) / power(before)).log10();
    let gone = less(&left[alone.clone()], &echo[alone]);
    assert!(gone < -20.0, "{gone:.1} dB");
    let voice = less(&mine[both.clone()], &near[both.clone()]);
    assert!(voice.abs() < 1.0, "{voice:.1} dB");
    let gone = less(&left[both.clone()], &echo[both]);
    assert!(gone < -10.0, "{gone:.1} dB");
}

/// Where it says that the echo is, for each frame.
fn delays(reference: &[f32], microphone: &[f32]) -> Vec<Option<usize>> {
    let mut canceller = Canceller::default();
    let starts = (0..reference.len()).step_by(FRAME);
    starts
        .map(|start| {
            canceller.run(&frame(reference, start), &frame(microphone, start));
            canceller.delay()
        })
        .collect()
}

#[test]
fn an_echo_that_jumps_is_found_again_soon_and_to_the_sample() {
    let reference = sound(1, 8 * RATE);
    for (before, after) in [(4_000, 1_000), (1_000, 4_000)] {
        let mut microphone = echo(&reference, before);
        microphone[4 * RATE..].copy_from_slice(&echo(&reference, after)[4 * RATE..]);
        let found = delays(&reference, &microphone);
        let right = |delay: &Option<usize>| delay.is_some_and(|delay| delay.abs_diff(after) <= 24);
        let again = found[400..].iter().position(right);
        assert!(again.is_some_and(|frames| frames < 50), "{again:?}");
        assert!(found[450..].iter().all(right), "it stays there");
    }
}

#[test]
fn when_the_echo_is_gone_for_good_the_microphone_is_left_alone() {
    let reference = sound(1, 12 * RATE);
    let mut near = sound(2, 12 * RATE);
    near[..4 * RATE].fill(0.0);
    let mut echo = echo(&reference, 4_000);
    // As when somebody puts on a headset.
    echo[4 * RATE..].fill(0.0);
    let both: Vec<f32> = near.iter().zip(&echo).map(|(a, b)| a + b).collect();
    let found = delays(&reference, &both);
    assert!(found[399].is_some());
    assert_eq!(found[1_199], None);
    let [heard, ..] = run(&reference, &near, &echo);
    for n in 10 * RATE..11 * RATE {
        assert!((heard[n] - near[n]).abs() < 1e-6, "{n}");
    }
}

#[test]
fn nothing_that_comes_in_makes_it_panic_or_stay_silent() {
    let mut canceller = Canceller::default();
    let odd = [
        f32::NAN,
        f32::INFINITY,
        -f32::INFINITY,
        f32::MAX,
        1e30,
        f32::MIN_POSITIVE,
        40.0,
        -1.0,
    ];
    for n in 0..400 {
        let frame = |shift: usize| std::array::from_fn(|k| odd[(k / 7 + n + shift) % odd.len()]);
        canceller.run(&frame(0), &frame(3));
    }
    let (reference, near) = (sound(1, 6 * RATE), sound(2, 6 * RATE));
    let mut last = [0.0; FRAME];
    for start in (0..6 * RATE).step_by(FRAME) {
        last = canceller.run(&frame(&reference, start), &frame(&near, start));
    }
    let start = 6 * RATE - FRAME;
    let less = power(&last) / power(&frame(&near, start));
    assert!(less > 0.5 && less < 2.0, "{less}");
}
