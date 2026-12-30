//! Does somebody speak?
//!
//! The sound is split into five bands. In each, the quietest moment of the last two seconds is taken
//! as noise, and speech is what rises above that. Only the difference counts, so a quiet microphone
//! works like a loud one, and a hum in one band does not hide a voice in the others.
//!
//! A voice has to stand out for four frames in a row before it counts. That keeps out the click of a
//! mouse or a key if it is short or not much louder than the room. It does not if the microphone is
//! silent between sounds: there every bit of a click stands out, and 32 ms is enough. The four frames
//! lose nothing: the answer comes with how far back the sound began, and
//! [`Capture`](super::Capture) sends that part as well.
//!
//! The numbers were chosen on the calibration part of the speech corpus of the harness, with eight
//! kinds of noise. The README has the results on the other part.

use std::f32::consts::PI;

use crate::codec::{FRAME_SAMPLES, SAMPLE_RATE};

/// Lowest and highest frequency in Hz, and how far noise goes above its own quietest moment, in dB.
const BANDS: [(f32, f32, f32); 5] = [
    (100.0, 350.0, 6.0),
    (350.0, 900.0, 5.0),
    (900.0, 2200.0, 4.0),
    (2200.0, 5000.0, 3.0),
    (5000.0, 11_000.0, 3.0),
];
/// Power that every band has at least: -100 dBFS. Below that is only the rounding to 16 bits.
const LOWEST: f32 = 1e-10;
/// Weight of a new frame in the power that is searched for its quietest moment.
const SMOOTH: f32 = 0.25;
/// The quietest moment is remembered for ten parts of 200 ms.
const PARTS: usize = 10;
const PART: usize = 20;
/// A band counts for at most this many dB.
const MOST: f32 = 15.0;

/// Frames in a row that must stand out, by this many dB together over all bands and frames on
/// average, and at least in each.
const IN_A_ROW: usize = 4;
const AVERAGE: f32 = 10.0;
const EACH: f32 = 8.0;
/// Speech goes on while a frame stands out by this much.
const GOES_ON: f32 = 5.0;
/// Looking back, speech began where the sound first stood out by this much, and some frames earlier.
const MARGIN: usize = 2;
const BEGAN: f32 = 4.0;
/// The furthest look back, in frames.
pub(super) const BACK: usize = 10;

/// What the detector says about the newest frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Heard {
    /// There is speech in this frame, if there was some before it.
    pub speech: bool,
    /// Speech has begun, this many frames before this one.
    pub began: Option<usize>,
    /// How clearly the sound stands out. Speech begins from 1 on.
    pub clearness: f32,
}

#[derive(Clone)]
pub(super) struct Detector {
    bands: [Band; BANDS.len()],
    /// How much a sound must stand out in each band before it opens the microphone, in dB on top of
    /// what noise does by itself.
    above_noise: f32,
    /// For the last frames, newest first: how much they stood out, by the rule for going on and by
    /// the stricter one for opening.
    stood_out: [f32; BACK + 1],
    opening: [f32; IN_A_ROW],
    noise: f32,
}

impl Detector {
    pub(super) fn new(above_noise: f32) -> Self {
        Self {
            bands: BANDS.map(|(low, high, _)| Band::new(low, high)),
            above_noise,
            stood_out: [0.0; BACK + 1],
            opening: [0.0; IN_A_ROW],
            noise: 0.0,
        }
    }

    pub(super) fn set_above_noise(&mut self, above_noise: f32) {
        self.above_noise = above_noise;
    }

    /// Forgets the noise, for another microphone.
    pub(super) fn restart(&mut self) {
        *self = Self::new(self.above_noise);
    }

    pub(super) fn hear(&mut self, frame: &[f32; FRAME_SAMPLES]) -> Heard {
        let (mut stands_out, mut opens) = (0.0, 0.0);
        self.noise = 0.0;
        for (band, (_, _, usual)) in self.bands.iter_mut().zip(BANDS) {
            let (power, quietest) = band.hear(frame);
            let above = 10.0 * (power / quietest).log10() - usual;
            let above = above.clamp(0.0, MOST);
            stands_out += above;
            opens += (above - self.above_noise).max(0.0);
            self.noise += quietest;
        }
        self.stood_out.rotate_right(1);
        self.stood_out[0] = stands_out;
        self.opening.rotate_right(1);
        self.opening[0] = opens;

        let average = self.opening.iter().sum::<f32>() / IN_A_ROW as f32;
        let least = self.opening.iter().copied().fold(f32::INFINITY, f32::min);
        let clearness = (average / AVERAGE).min(least / EACH);
        Heard {
            speech: stands_out > GOES_ON,
            began: (clearness > 1.0).then(|| self.look_back()),
            clearness,
        }
    }

    /// Power of the noise in all bands together, in its quietest moment.
    pub(super) fn noise(&self) -> f32 {
        self.noise
    }

    /// For a run with what the detector said in another one.
    #[cfg(feature = "faults")]
    pub(super) fn set_noise(&mut self, noise: f32) {
        self.noise = noise;
    }

    fn look_back(&self) -> usize {
        let before = self.stood_out[1..].iter();
        let frames = before.take_while(|stood_out| **stood_out > BEGAN).count();
        (frames + MARGIN).min(BACK)
    }
}

/// One band: a filter, and the quietest moment of its power.
#[derive(Clone)]
struct Band {
    /// A second-order band-pass, `b1` is zero and `b2` is `-b0`.
    b0: f32,
    a1: f32,
    a2: f32,
    state: [f32; 2],
    smooth: Option<f32>,
    quietest: [f32; PARTS],
    part: usize,
    frames: usize,
}

impl Band {
    fn new(low: f32, high: f32) -> Self {
        let centre = (low * high).sqrt();
        let turn = 2.0 * PI * centre / SAMPLE_RATE as f32;
        let alpha = turn.sin() * (high - low) / (2.0 * centre);
        Self {
            b0: alpha / (1.0 + alpha),
            a1: -2.0 * turn.cos() / (1.0 + alpha),
            a2: (1.0 - alpha) / (1.0 + alpha),
            state: [0.0; 2],
            smooth: None,
            quietest: [f32::INFINITY; PARTS],
            part: 0,
            frames: 0,
        }
    }

    /// Mean power of the frame in this band, and in its quietest moment lately.
    fn hear(&mut self, frame: &[f32; FRAME_SAMPLES]) -> (f32, f32) {
        let [mut one, mut two] = self.state;
        let mut sum = 0.0;
        for &sample in frame {
            let out = self.b0 * sample + one;
            one = two - self.a1 * out;
            two = -self.b0 * sample - self.a2 * out;
            sum += out * out;
        }
        // Numbers this small make a processor slow, and one that is not finite would stay forever.
        let keep = |state: f32| {
            if state.is_finite() && state.abs() > 1e-20 {
                state
            } else {
                0.0
            }
        };
        self.state = [keep(one), keep(two)];
        let power = sum / FRAME_SAMPLES as f32;
        let power = if power.is_finite() { power } else { 0.0 } + LOWEST;

        let smooth = self.smooth.unwrap_or(power);
        let smooth = smooth + (power - smooth) * SMOOTH;
        self.smooth = Some(smooth);
        if self.frames == PART {
            self.frames = 0;
            self.part = (self.part + 1) % PARTS;
            self.quietest[self.part] = f32::INFINITY;
        }
        self.frames += 1;
        self.quietest[self.part] = self.quietest[self.part].min(smooth);
        let quietest = self.quietest.iter().copied().fold(f32::INFINITY, f32::min);
        (power, quietest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Repeatable noise between -1 and 1.
    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / (1 << 23) as f32 - 1.0
    }

    /// A buzz with many harmonics, as from vocal cords.
    fn voice(n: usize) -> f32 {
        let phase = (n % 320) as f32 / 320.0;
        (1.0 - 2.0 * phase) * 0.5
    }

    /// Frames of noise with a voice in some of them, both with a given amplitude.
    fn hear(detector: &mut Detector, frames: usize, noisy: f32, loud: f32) -> Vec<Heard> {
        let mut seed = 7;
        let mut heard = Vec::new();
        for n in 0..frames {
            let mut frame = [0.0; FRAME_SAMPLES];
            for (i, sample) in frame.iter_mut().enumerate() {
                *sample = noisy * noise(&mut seed) + loud * voice(n * FRAME_SAMPLES + i);
            }
            heard.push(detector.hear(&frame));
        }
        heard
    }

    #[test]
    fn a_voice_counts_after_four_frames_and_the_answer_says_where_it_began() {
        // From a normal microphone to one that is 40 dB quieter.
        for gain in [1.0, 0.1, 0.01] {
            let mut detector = Detector::new(5.0);
            let before = hear(&mut detector, 300, 0.001 * gain, 0.0);
            assert!(before.iter().skip(20).all(|heard| heard.began.is_none()));
            let speech = hear(&mut detector, 10, 0.001 * gain, 0.1 * gain);
            let first = speech.iter().position(|heard| heard.began.is_some());
            assert_eq!(first, Some(3), "gain {gain}");
            assert_eq!(speech[3].began, Some(5), "gain {gain}");
            assert!(speech.iter().all(|heard| heard.speech));
        }
    }

    #[test]
    fn a_click_of_20_ms_does_not_count() {
        let mut detector = Detector::new(5.0);
        hear(&mut detector, 300, 0.001, 0.0);
        let click = hear(&mut detector, 2, 0.2, 0.0);
        let after = hear(&mut detector, 50, 0.001, 0.0);
        let all = click.iter().chain(&after);
        assert!(all.into_iter().all(|heard| heard.began.is_none()));
    }

    #[test]
    fn noise_that_stays_is_noise_after_two_seconds() {
        let mut detector = Detector::new(5.0);
        hear(&mut detector, 300, 0.001, 0.0);
        let louder = hear(&mut detector, 400, 0.05, 0.0);
        assert!(louder[10].speech);
        assert!(louder[210..].iter().all(|heard| heard.began.is_none()));
        // And a voice is still heard above it.
        let speech = hear(&mut detector, 10, 0.05, 0.5);
        assert!(speech[3].began.is_some());
    }

    #[test]
    fn samples_that_are_no_numbers_do_no_lasting_harm() {
        let mut detector = Detector::new(5.0);
        hear(&mut detector, 300, 0.001, 0.0);
        detector.hear(&[f32::NAN; FRAME_SAMPLES]);
        detector.hear(&[f32::INFINITY; FRAME_SAMPLES]);
        detector.hear(&[f32::MAX; FRAME_SAMPLES]);
        hear(&mut detector, 300, 0.001, 0.0);
        let speech = hear(&mut detector, 10, 0.001, 0.1);
        assert_eq!(speech[3].began, Some(5));
    }
}
