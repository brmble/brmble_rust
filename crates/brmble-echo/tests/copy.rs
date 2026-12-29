//! The marked changes change nothing until they are asked for, and the decisions are all that happens to a
//! sound. How good the canceller is, is measured in `brmble-testkit`.

use brmble_echo::block::Block;
use brmble_echo::block_processor::BlockProcessor;
use brmble_echo::config::EchoCanceller3Config;
use brmble_echo::{Canceller, DELAY, FRAME, Frame, Parts};
use sonora_aec3::block::Block as TheirBlock;
use sonora_aec3::block_processor::BlockProcessor as TheirBlockProcessor;
use sonora_aec3::config::EchoCanceller3Config as TheirConfig;

/// Noise that swells and fades, so that a delay can be found in it.
struct Noise(u64);

impl Noise {
    fn draw(&mut self) -> f32 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 40) as f32 / 8_388_608.0 - 1.0
    }

    fn sound(seed: u64, length: usize, period: usize) -> Vec<f32> {
        let mut noise = Self(seed);
        let mut last = 0.0;
        (0..length)
            .map(|n| {
                last = 0.8 * last + 0.2 * noise.draw();
                let turn = n as f32 / period as f32 * std::f32::consts::TAU;
                0.3 * last * (0.5 - 0.5 * turn.cos())
            })
            .collect()
    }
}

fn frame(sound: &[f32], n: usize) -> Frame {
    std::array::from_fn(|k| sound[n * FRAME + k])
}

/// A reference, its echo 40 ms later through a filter of a few taps, and a voice from the second half on.
fn material(seconds: usize) -> [Vec<f32>; 3] {
    let length = seconds * 48_000;
    let reference = Noise::sound(1, length, 17_000);
    let mut near = Noise::sound(2, length, 23_000);
    near[..length / 2].fill(0.0);
    let echo = (0..length)
        .map(|n| {
            let taps = [(1920, 0.4), (2107, -0.2), (3001, 0.1)];
            let heard =
                taps.map(|(late, part)| n.checked_sub(late).map_or(0.0, |n| part * reference[n]));
            heard.iter().sum()
        })
        .collect();
    [reference, near, echo]
}

#[test]
fn with_comfort_noise_every_sample_is_that_of_the_crate() {
    let mut ours = BlockProcessor::new(&EchoCanceller3Config::default(), 48_000, 1, 1);
    let mut theirs = TheirBlockProcessor::new(&TheirConfig::default(), 48_000, 1, 1);
    // The bands are three sounds here. What is in them does not matter for this.
    let [reference, near, echo] = material(5);
    let mut changed = false;
    for start in (0..reference.len() - 192).step_by(192) {
        let (mut far, mut far_theirs) = (Block::new(3, 1), TheirBlock::new(3, 1));
        let (mut sound, mut sound_theirs) = (Block::new(3, 1), TheirBlock::new(3, 1));
        for band in 0..3 {
            for k in 0..64 {
                let n = start + band * 64 + k;
                far.view_mut(band, 0)[k] = 32_768.0 * reference[n];
                far_theirs.view_mut(band, 0)[k] = 32_768.0 * reference[n];
                sound.view_mut(band, 0)[k] = 32_768.0 * (near[n] + echo[n]);
                sound_theirs.view_mut(band, 0)[k] = 32_768.0 * (near[n] + echo[n]);
            }
        }
        let before = sound.clone();
        ours.buffer_render(&far);
        theirs.buffer_render(&far_theirs);
        ours.process_capture(false, false, None, &mut sound);
        theirs.process_capture(false, false, None, &mut sound_theirs);
        for band in 0..3 {
            assert_eq!(
                sound.view(band, 0),
                sound_theirs.view(band, 0),
                "at {start}"
            );
            changed |= sound.view(band, 0) != before.view(band, 0);
        }
    }
    assert!(changed);
}

#[test]
fn both_parts_added_up_are_what_came_out() {
    let [reference, near, echo] = material(8);
    let mut canceller = Canceller::new(&EchoCanceller3Config::default());
    let mut parts = Parts::default();
    let (mut wrong, mut power, mut taken) = (0.0, 0.0, 0.0);
    for n in 0..reference.len() / FRAME {
        let (near, echo) = (frame(&near, n), frame(&echo, n));
        let sound: Frame = std::array::from_fn(|k| near[k] + echo[k]);
        let out = canceller.run(&frame(&reference, n), &sound);
        let (near, echo) = parts.run(&canceller, &near, &echo);
        for k in 0..FRAME {
            wrong += f64::from(near[k] + echo[k] - out[k]).powi(2);
            power += f64::from(sound[k]).powi(2);
            taken += f64::from(out[k]).powi(2);
        }
    }
    // Else it did nothing, and there was nothing to add up.
    assert!(taken < 0.9 * power, "{taken} of {power}");
    let error = 10.0 * (wrong / power).log10();
    assert!(error < -90.0, "{error} dB");
}

/// The loudest sample of the near part, and the power of the sum of the parts less what came out, against that of
/// the near part, in dB.
fn loudest_and_error(near: &[f32], echo: &[f32]) -> (f32, f64) {
    let mut canceller = Canceller::new(&EchoCanceller3Config::default());
    let mut parts = Parts::default();
    let (mut loudest, mut wrong, mut power) = (0.0f32, 0.0, 0.0);
    for n in 0..near.len() / FRAME {
        let (near, echo) = (frame(near, n), frame(echo, n));
        let sound: Frame = std::array::from_fn(|k| near[k] + echo[k]);
        let out = canceller.run(&[0.0; FRAME], &sound);
        let (near, echo) = parts.run(&canceller, &near, &echo);
        for k in 0..FRAME {
            loudest = loudest.max(near[k].abs());
            wrong += f64::from(near[k] + echo[k] - out[k]).powi(2);
            power += f64::from(near[k]).powi(2);
        }
    }
    (loudest, 10.0 * (wrong / power).log10())
}

#[test]
fn loud_parts_that_take_each_other_away_are_not_cut_off() {
    let near: Vec<f32> = Noise::sound(4, 96_000, 9_000)
        .iter()
        .map(|x| 20.0 * x)
        .collect();
    let rest = Noise::sound(5, 96_000, 7_000);
    let echo: Vec<f32> = near
        .iter()
        .zip(&rest)
        .map(|(near, rest)| 0.1 * rest - near)
        .collect();
    let (loudest, error) = loudest_and_error(&near, &echo);
    assert!(loudest > 1.5, "{loudest}");
    assert!(error < -100.0, "{error} dB");
}

#[test]
fn a_canceller_that_cuts_off_does_not_add_up() {
    let near: Vec<f32> = Noise::sound(4, 96_000, 9_000)
        .iter()
        .map(|x| 20.0 * x)
        .collect();
    let (loudest, error) = loudest_and_error(&near, &vec![0.0; 96_000]);
    assert!(loudest > 1.5, "{loudest}");
    assert!(error > -40.0, "{error} dB");
}

#[test]
fn a_sound_without_a_reference_comes_out_that_much_later() {
    let sound = Noise::sound(3, 2 * 48_000, 5_000);
    let mut canceller = Canceller::new(&EchoCanceller3Config::default());
    let out: Vec<f32> = (0..sound.len() / FRAME)
        .flat_map(|n| canceller.run(&[0.0; FRAME], &frame(&sound, n)))
        .collect();
    let likeness = |late: usize| -> f64 {
        let pairs = out[48_000..].iter().zip(&sound[48_000 - late..]);
        pairs.map(|(out, sound)| f64::from(out * sound)).sum()
    };
    let best = (0..1_000).max_by(|a, b| likeness(*a).total_cmp(&likeness(*b)));
    assert_eq!(best, Some(DELAY));
}

#[test]
fn nothing_is_learned_when_nothing_of_it_counts() {
    let [reference, _, echo] = material(4);
    let mut canceller = Canceller::new(&EchoCanceller3Config::default());
    canceller.set_learning(0.0);
    let mut parts = Parts::default();
    for n in 0..reference.len() / FRAME {
        let sound = frame(&echo, n);
        let out = canceller.run(&frame(&reference, n), &sound);
        // The estimate is what the echo part has more than the near part, with the same sound in both.
        let (without, with) = parts.run(&canceller, &sound, &sound);
        assert_eq!(without, with, "frame {n}");
        assert_eq!(without, out, "frame {n}");
    }
}

#[test]
#[should_panic(expected = "finds the delay itself")]
fn a_delay_from_outside_is_refused() {
    let mut config = EchoCanceller3Config::default();
    config.delay.use_external_delay_estimator = true;
    Canceller::new(&config);
}
