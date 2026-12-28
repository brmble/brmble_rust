//! Clicks of a mouse button, made and not recorded, so they can live in the repository.
//!
//! A press is one or two impacts within 5 ms. Each is a burst of noise and a few resonances of the
//! housing between 1.5 and 9 kHz that die out in milliseconds, with a soft thump below them. The
//! release comes 90 to 150 ms later and is usually weaker. How loud a real click is next to a voice, and
//! how long before the event of the button it sounds, is not known yet. So nothing here says anything
//! about clicks at the talk key.

use std::f32::consts::TAU;

use brmble_engine::codec::SAMPLE_RATE;

const RATE: f32 = SAMPLE_RATE as f32;
/// Longest click: 30 ms.
pub const LENGTH: usize = 1440;

/// Numbers that look random and are the same every time.
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        // The first numbers of similar seeds would be alike.
        let mut dice = Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for _ in 0..8 {
            dice.roll();
        }
        dice
    }

    /// From 0 up to 1.
    pub fn roll(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn between(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.roll()
    }
}

/// A press and its release.
#[derive(Debug, Clone)]
pub struct Click {
    pub press: Vec<f32>,
    pub release: Vec<f32>,
    /// Samples from the start of the press to that of the release.
    pub apart: usize,
}

impl Click {
    /// The press has its highest sample between -40 and -15 dB of full scale.
    pub fn new(dice: &mut Dice) -> Self {
        let peak = dice.between(-40.0, -15.0);
        let weaker = dice.between(0.0, 12.0);
        Self {
            press: impact(dice, peak),
            release: impact(dice, peak - weaker),
            apart: (dice.between(0.09, 0.15) * RATE) as usize,
        }
    }

    /// Samples from the start of the press to the end of the release.
    pub fn length(&self) -> usize {
        self.apart + LENGTH
    }

    /// Adds it to the sound, from `at` on. `sign` is 1, or -1 for the same click upside down.
    pub fn add(&self, sound: &mut [f32], at: usize, sign: f32) {
        for (from, click) in [(at, &self.press), (at + self.apart, &self.release)] {
            for (to, sample) in sound[from..].iter_mut().zip(click) {
                *to += sign * sample;
            }
        }
    }
}

fn impact(dice: &mut Dice, peak: f32) -> Vec<f32> {
    let mut sound = vec![0.0f32; LENGTH];
    let second = (dice.between(0.001, 0.005) * RATE) as usize;
    let strikes = [(0, 1.0), (second, dice.between(0.0, 0.8))];
    let resonances: [_; 3] = std::array::from_fn(|_| {
        let frequency = dice.between(1500.0, 9000.0);
        (
            frequency,
            dice.between(0.001, 0.004),
            dice.between(0.3, 1.0),
        )
    });
    let thump = (dice.between(150.0, 400.0), 0.006, dice.between(0.0, 0.3));
    for (from, strength) in strikes {
        for (n, sample) in sound[from..].iter_mut().enumerate() {
            let time = n as f32 / RATE;
            let ring = |(frequency, decay, part): (f32, f32, f32)| {
                part * (-time / decay).exp() * (TAU * frequency * time).sin()
            };
            let hiss = dice.between(-1.0, 1.0) * (-time / 0.0008).exp();
            let rings: f32 = resonances.iter().copied().map(ring).sum();
            *sample += strength * (hiss + rings + ring(thump));
        }
    }
    let highest = sound.iter().fold(0.0f32, |most, now| most.max(now.abs()));
    let gain = 10.0f32.powf(peak / 20.0) / highest;
    sound.iter_mut().for_each(|sample| *sample *= gain);
    // It would end with a step otherwise.
    for (n, sample) in sound.iter_mut().rev().take(240).enumerate() {
        *sample *= n as f32 / 240.0;
    }
    sound
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_are_short_as_loud_as_asked_and_the_same_every_time() {
        let mut dice = Dice::new(7);
        let clicks: Vec<Click> = (0..50).map(|_| Click::new(&mut dice)).collect();
        let mut again = Dice::new(7);
        for click in &clicks {
            assert_eq!(click.press, Click::new(&mut again).press);
            let highest =
                |sound: &[f32]| sound.iter().fold(0.0f32, |most, now| most.max(now.abs()));
            let peak = 20.0 * highest(&click.press).log10();
            assert!((-40.1..=-14.9).contains(&peak), "{peak}");
            assert!(highest(&click.release) <= highest(&click.press) * 1.001);
            let energy = |part: &[f32]| part.iter().map(|sample| sample * sample).sum::<f32>();
            // Nearly all of it is within 15 ms.
            assert!(energy(&click.press[720..]) < 0.05 * energy(&click.press));
            assert!((4320..=7200).contains(&click.apart), "{}", click.apart);
        }
        assert_ne!(clicks[0].press, clicks[1].press);
    }

    #[test]
    fn a_click_and_its_mirror_are_nothing_together() {
        let click = Click::new(&mut Dice::new(3));
        let mut sound = vec![0.0; click.length() + 100];
        click.add(&mut sound, 50, 1.0);
        assert!(sound.iter().any(|sample| *sample != 0.0));
        click.add(&mut sound, 50, -1.0);
        assert!(sound.iter().all(|sample| *sample == 0.0));
    }
}
