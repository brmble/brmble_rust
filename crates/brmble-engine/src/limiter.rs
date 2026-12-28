//! Keeps a mix of loud talkers within full scale. Adds no delay.
//!
//! A usual limiter looks ahead to turn the sound down before a peak comes. This one uses something else that is
//! known without waiting: how loud each talker was of late. Together they cannot get louder than the sum of
//! their peaks, the *reach*. As long as that fits, nothing happens. If it does not:
//!
//! 1. The mix gets so much quieter that the peaks fit that a mix with its power is likely to have. That is
//!    steady while people talk on, and mostly it is nothing.
//! 2. A rare peak above that is pressed together from [`KNEE`] on, just so much that the reach would end at
//!    [`TOP`].
//!
//! Both move only as fast as the waves themselves, and a mix that stays below its reach has no flat tops. One
//! talker alone who is louder than full scale, through a volume above 100%, is as loud as his reach. There the
//! first peak is flat, and the gain stays down for the next ones.
//!
//! Every sample is treated the same, so for the limiter it makes no difference in which blocks they come.

use crate::mixer::Smooth;

/// Highest peak that a mix is likely to have, in parts of its root mean square. Many voices together are close
/// to noise, and noise is above this once in 3 s.
const LIKELY: f32 = 4.5;
/// Peaks are pressed together from here on: -0.9 dB.
const KNEE: f32 = 0.9;
/// Where the loudest mix that is possible ends. Not at 1, so that rounding never cuts anything off.
const TOP: f32 = 0.999;
/// How fast a peak is forgotten: 20 dB per second. So at a fixed volume of everything the gain comes back no
/// faster than that, but for the last 0.009 dB: when the reach gets within full scale, it goes from [`TOP`] to 1
/// at once. Between two periods of a low voice the gain rises by 0.25 dB. When the volume of everything goes
/// down, the gain can rise as fast as that falls, and the sound gets no louder by it.
const FALL: f32 = 0.999_952;
/// The power is a mean over about 250 ms. It falls by 17 dB per second, not faster than the peaks.
const POWER_STEP: f32 = 1.0 / 12_000.0;
/// A peak below this is over: -120 dB.
const SILENT: f32 = 1e-6;
/// No sound is louder than this, not even that of everybody at the highest volume. It keeps a broken sample
/// from having an effect for ever.
const LOUDEST: f32 = 1e4;

/// The highest sample of late.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Peak(f32);

impl Peak {
    fn next(&mut self, size: f32) -> f32 {
        let peak = (self.0 * FALL).max(size);
        self.0 = if peak < SILENT { 0.0 } else { peak };
        self.0
    }

    /// Adds the peak of this talker to the reach of the mix, for every sample of `voice`.
    pub(crate) fn add(&mut self, voice: &[f32], reach: &mut [f32]) {
        for (reach, voice) in reach.iter_mut().zip(voice) {
            *reach += self.next(size(*voice));
        }
    }

    /// So many samples pass that nobody hears.
    pub(crate) fn skip(&mut self, count: usize) {
        self.0 *= FALL.powf(count as f32);
    }

    /// The same for somebody who says nothing now.
    pub(crate) fn fade(&mut self, reach: &mut [f32]) {
        if self.0 > 0.0 {
            for reach in reach {
                *reach += self.next(0.0);
            }
        }
    }
}

fn size(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.abs().min(LOUDEST)
    } else {
        0.0
    }
}

/// How many samples of a mix were changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Changed {
    pub(crate) limited: u64,
    /// Beyond full scale after all, so they were cut off.
    pub(crate) clipped: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Limiter {
    peak: Peak,
    power: f32,
}

impl Limiter {
    /// So many samples pass that nobody hears.
    pub(crate) fn skip(&mut self, count: usize) {
        self.peak.skip(count);
        self.power *= (1.0 - POWER_STEP).powf(count as f32);
    }

    /// The last step before the device: the volume of everything, and nothing beyond full scale.
    /// `reach` has the sum of the peaks of all talkers for every sample of `mix`.
    pub(crate) fn finish(
        &mut self,
        mix: &mut [f32],
        reach: &[f32],
        volume: &mut Smooth,
    ) -> Changed {
        let mut changed = Changed::default();
        for (sample, reach) in mix.iter_mut().zip(reach) {
            let volume = volume.next();
            let gain = self.gain(*sample, *reach, volume);
            let loud = *sample * volume * gain;
            *sample = loud.clamp(-1.0, 1.0);
            changed.limited += u64::from(gain < 1.0);
            changed.clipped += u64::from(*sample != loud);
        }
        changed
    }

    /// With this gain nothing up to the peak of the mix gets above [`TOP`]. If the reach is within full scale,
    /// it is 1.
    fn gain(&mut self, sample: f32, reach: f32, volume: f32) -> f32 {
        let size = size(sample);
        let peak = self.peak.next(size);
        self.power += (size * size - self.power) * POWER_STEP;
        if self.power < SILENT * SILENT {
            // Numbers near zero are slow.
            self.power = 0.0;
        }
        let reach = reach * volume;
        if reach <= 1.0 {
            return 1.0;
        }
        let likely = LIKELY * self.power.sqrt() * volume;
        let gain = (TOP / likely.min(reach)).min(1.0);
        let peak = (peak * volume).min(reach) * gain;
        let highest = reach * gain;
        if highest <= 1.0 || peak <= KNEE {
            return gain;
        }
        // On a scale of decibels, KNEE to `highest` is pressed together to KNEE to TOP.
        let kept = (TOP / KNEE).ln() / (highest / KNEE).ln();
        gain * ((kept - 1.0) * (peak / KNEE).ln()).exp()
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Mixes the voices in blocks of these lengths, over and over.
    fn mix(voices: &[Vec<f32>], blocks: &[usize]) -> (Vec<f32>, Changed) {
        let mut peaks = vec![Peak::default(); voices.len()];
        let mut limiter = Limiter::default();
        let mut volume = Smooth::new(1.0);
        let (mut all, mut sound) = (Changed::default(), sum(voices));
        let mut blocks = blocks.iter().cycle();
        let mut start = 0;
        while start < sound.len() {
            let end = sound.len().min(start + blocks.next().unwrap());
            let mut reach = vec![0.0; end - start];
            for (peak, voice) in peaks.iter_mut().zip(voices) {
                peak.add(&voice[start..end], &mut reach);
            }
            let changed = limiter.finish(&mut sound[start..end], &reach, &mut volume);
            all.limited += changed.limited;
            all.clipped += changed.clipped;
            start = end;
        }
        (sound, all)
    }

    fn sum(voices: &[Vec<f32>]) -> Vec<f32> {
        let sample = |n: usize| voices.iter().map(|voice| voice[n]).sum();
        (0..voices[0].len()).map(sample).collect()
    }

    /// A held vowel: a tone of this pitch with 20 overtones, somewhere in its period. Its highest sample is `peak`.
    fn vowel(pitch: f32, peak: f32, length: usize) -> Vec<f32> {
        let sample = |n: usize| {
            let turns = pitch * (n as f32 / 48_000.0 + 0.37);
            let tone = |k: usize| (std::f32::consts::TAU * (turns * k as f32).fract()).sin();
            (1..=20)
                .map(|k| tone(k) / k as f32 * if k % 3 == 0 { 2.0 } else { 1.0 })
                .sum()
        };
        let voice: Vec<f32> = (0..length).map(sample).collect();
        let highest = voice.iter().fold(0.0f32, |highest, x| highest.max(x.abs()));
        voice.iter().map(|x| x * peak / highest).collect()
    }

    fn decibels(gain: f32) -> f32 {
        20.0 * gain.log10()
    }

    fn voice(loudest: f32) -> impl Strategy<Value = Vec<f32>> {
        let sample = prop_oneof![9 => -1.0f32..=1.0, 1 => Just(1.0f32), 1 => Just(0.0f32)];
        let level = prop_oneof![Just(loudest), 0.0..=loudest];
        // Loud and quiet parts, so that the gain has something to come back from.
        (
            proptest::collection::vec(sample, 3000),
            [level.clone(), level],
        )
            .prop_map(|(mut voice, levels)| {
                for (n, sample) in voice.iter_mut().enumerate() {
                    *sample *= levels[n / 700 % 2];
                }
                voice
            })
    }

    fn blocks() -> impl Strategy<Value = Vec<usize>> {
        proptest::collection::vec(prop_oneof![1usize..=480, 1usize..=4], 1..20)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn one_talker_is_left_alone(voice in voice(1.0), blocks in blocks()) {
            let (sound, changed) = mix(std::slice::from_ref(&voice), &blocks);
            prop_assert_eq!(changed, Changed::default());
            let bits = |sound: &[f32]| sound.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            prop_assert_eq!(bits(&sound), bits(&voice));
        }

        /// Whatever they say, at levels that a volume above 100% gives too.
        #[test]
        fn nothing_is_cut_off_and_the_blocks_make_no_difference(
            voices in proptest::collection::vec(voice(8.0), 1..=8),
            blocks in blocks(),
        ) {
            let (sound, changed) = mix(&voices, &blocks);
            prop_assert_eq!(changed.clipped, 0);
            prop_assert!(sound.iter().all(|sample| sample.abs() <= 1.0));
            prop_assert_eq!((sound, changed), mix(&voices, &[480]));
        }
    }

    /// Eight people who each hold another vowel.
    fn choir() -> [Vec<f32>; 8] {
        let pitches = [87.0, 101.3, 118.9, 131.7, 163.1, 187.3, 211.9, 239.3];
        pitches.map(|pitch| vowel(pitch, 0.708, 3 * 48_000))
    }

    /// A wave that gets louder than ever before is pressed together, but its top stays round.
    #[test]
    fn a_top_is_not_cut_flat() {
        let (sound, _) = mix(&choir(), &[480]);
        let steps: Vec<i32> = sound.iter().map(|x| (x * 32_768.0) as i32).collect();
        let flat = |w: &[i32]| w[0] == w[1] && w[1] == w[2] && w[0].abs() > 30_000;
        assert!(!steps.windows(3).any(flat));
    }

    #[test]
    fn the_gain_comes_back_slowly_and_completely() {
        let mut loud = vec![0.01; 3 * 48_000];
        loud[..480].fill(2.0);
        let voices = [loud.clone(), loud];
        let (sound, changed) = mix(&voices, &[480]);
        let gains: Vec<f32> = sound.iter().zip(sum(&voices)).map(|(a, b)| a / b).collect();
        // Both peaks fall from 2, so together they fit again after 12 dB.
        let whole = gains[480..].iter().position(|gain| *gain == 1.0).unwrap();
        assert!((0.55..0.65).contains(&(whole as f32 / 48_000.0)), "{whole}");
        assert!(gains[480 + whole..].iter().all(|gain| *gain == 1.0));
        assert!(changed.limited as usize <= 480 + whole);
        let second = |w: &[f32]| decibels(w[4800] / w[0]) * 10.0;
        let fastest = gains[480..].windows(4801).map(second).fold(0.0, f32::max);
        assert!(fastest <= 20.1, "{fastest} dB in a second");
    }

    #[test]
    fn the_gain_is_steady_when_everybody_is() {
        let voices = choir();
        let (sound, _) = mix(&voices, &[480]);
        let pairs = sound.iter().zip(sum(&voices)).skip(24_000);
        let mut gains: Vec<f32> = pairs
            .filter(|(_, b)| b.abs() > 0.01)
            .map(|(a, b)| decibels(a / b))
            .collect();
        gains.sort_by(f32::total_cmp);
        let at = |share: f32| gains[(gains.len() as f32 * share) as usize];
        assert!(at(0.5) < -3.0, "{} dB", at(0.5));
        assert!(
            at(0.95) - at(0.05) <= 1.0,
            "{} to {} dB",
            at(0.05),
            at(0.95)
        );
    }

    #[test]
    fn a_broken_sample_has_no_effect_for_ever() {
        let mut voice = vec![0.1; 10 * 48_000];
        voice[5] = f32::INFINITY;
        voice[6] = f32::NAN;
        let (sound, _) = mix(&[voice.clone(), voice], &[480]);
        assert_eq!(sound[5], 1.0);
        assert_eq!(*sound.last().unwrap(), 0.2);
    }
}
