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

/// The microphone for a reference of which the echo comes at another of these delays every two seconds.
fn wanders(reference: &[f32], delays: &[usize]) -> Vec<f32> {
    let at = |n: usize, late| n.checked_sub(late).map_or(0.0, |n: usize| reference[n]);
    (0..reference.len())
        .map(|n| {
            let late = delays[n / (2 * RATE) % delays.len()];
            0.3 * at(n, late) - 0.1 * at(n, late + 700)
        })
        .collect()
}

/// The search finds up to 26,748 samples, and what looks for a known room could once say up to 27,192.
#[test]
fn an_echo_at_the_end_of_what_it_can_find_or_past_it_breaks_nothing() {
    let ends = [
        26_000, 26_700, 26_748, 26_880, 26_960, 27_100, 27_192, 28_000,
    ];
    let mut heard_at_the_end = 0;
    for far in ends {
        for near in [0, 200, 4_000, 26_000] {
            let reference = sound(1, 12 * RATE);
            let microphone = wanders(&reference, &[near, near, far]);
            let mut canceller = Canceller::default();
            for start in (0..reference.len()).step_by(FRAME) {
                let out = canceller.run(&frame(&reference, start), &frame(&microphone, start));
                assert!(out.iter().all(|x| x.is_finite()));
                heard_at_the_end += usize::from(canceller.delay() > Some(26_400));
            }
        }
    }
    assert!(heard_at_the_end > 100, "it never got there");
}

#[test]
fn minutes_of_anything_do_not_make_it_panic() {
    let mut state = 7u32;
    let mut draw = |most: usize| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((u64::from(state) * most as u64) >> 32) as usize
    };
    let odd = [
        f32::NAN,
        f32::INFINITY,
        -f32::INFINITY,
        f32::MAX,
        1.0,
        -1.0,
        0.0,
    ];
    let mut canceller = Canceller::default();
    let mut found = 0;
    for round in 0..40 {
        let reference = sound(round, 6 * RATE);
        let delays = [draw(30_000), 24_000 + draw(4_000), draw(2_000)];
        let mut microphone = wanders(&reference, &delays);
        if round % 3 == 0 {
            let near = sound(round + 1, 6 * RATE);
            microphone.iter_mut().zip(near).for_each(|(x, y)| *x += y);
        }
        for start in (0..reference.len()).step_by(FRAME) {
            let mut both = [frame(&reference, start), frame(&microphone, start)];
            // Now and then something strange, in one of them or in both.
            if draw(60) == 0 {
                let (which, what) = (draw(3), draw(odd.len() + 3));
                for (n, frame) in both.iter_mut().enumerate() {
                    if which != n {
                        for (k, x) in frame.iter_mut().enumerate() {
                            *x = match what.checked_sub(odd.len()) {
                                None => odd[what],
                                Some(0) => [1.0, -1.0][k % 2],
                                Some(1) => odd[k % odd.len()],
                                Some(_) => *x * 1e6,
                            };
                        }
                    }
                }
            }
            let out = canceller.run(&both[0], &both[1]);
            assert!(out.iter().all(|x| x.is_finite()));
            found += usize::from(canceller.delay().is_some());
        }
    }
    assert!(found > 1_000, "it mostly had nothing to do: {found}");
}

/// The filter forgets everything when the reference is far too loud for it. Then nothing confirms the echo any more.
#[test]
fn when_the_filter_starts_again_the_voice_is_not_turned_down() {
    let mut reference = sound(1, 8 * RATE);
    let late = 4_080;
    let mut echo = echo(&reference, late);
    let mut near = sound(2, 8 * RATE);
    near[..5 * RATE].fill(0.0);
    // The echo of what came before is still there, so until the filter starts again all is well.
    echo[5 * RATE + late..].fill(0.0);
    for (n, x) in reference.iter_mut().enumerate().skip(5 * RATE) {
        *x = [1.0, -1.0][n % 2];
    }
    let [heard, ..] = run(&reference, &near, &echo);
    for n in 5 * RATE + RATE / 2..7 * RATE {
        assert!(
            (heard[n] - near[n]).abs() < 1e-5,
            "{n}: {} {}",
            heard[n],
            near[n]
        );
    }
}
