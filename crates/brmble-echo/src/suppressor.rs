//! Turns down what the filter leaves of the echo, in bands, and only as long as it is about as loud as an echo would
//! be. A louder sound is a voice, and that passes.
//!
//! How loud the echo would be follows from the reference: its power in each band at the time of the echo, with a
//! room that dies out after it, times what of that was seen to get through. The last is what the *softest* moments
//! show, since a voice only ever makes it louder.

use std::f32::consts::PI;

use crate::fft::{Bin, Fft, ZERO};
use crate::{FRAME, Frame};

/// 5 ms.
pub const HOP: usize = FRAME / 2;
const WINDOW: usize = 2 * HOP;
pub const BINS: usize = HOP + 1;
/// Where the bands end, in bins of 100 Hz.
const ENDS: [usize; BANDS] = [
    2, 3, 4, 5, 6, 7, 9, 11, 13, 16, 19, 23, 28, 34, 41, 50, 61, 75, 92, 114, 144, 180, BINS,
];
const BANDS: usize = 23;
/// How many steps of 5 ms are remembered: the longest delay, and half a second to look back on.
const PAST: usize = 240;
const LOOK_BACK: usize = 100;

pub type Gains = [f32; BINS];
type Bands = [f32; BANDS];

/// The settings. They were chosen on the rooms for choosing.
#[derive(Debug, Clone, Copy)]
pub struct Settings {
    /// The most that a band is turned down, in dB.
    pub depth: f32,
    /// How many times the echo is taken off.
    pub times: f32,
    /// By how much what usually gets through is more than what the softest moments show, in dB.
    pub above: f32,
    /// How fast that is followed, in dB for each 5 ms: down, and up.
    pub down: f32,
    pub up: f32,
    /// How much of the reference is still there after 5 ms of room.
    pub room: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            depth: 12.0,
            times: 2.0,
            above: 9.0,
            down: 0.5,
            up: 0.05,
            room: 0.84,
        }
    }
}

/// Puts a sound through gains that change every 5 ms. What comes out is [`HOP`] samples late.
#[derive(Debug)]
pub(crate) struct Weave {
    before: [f32; HOP],
    rest: [f32; HOP],
    spectrum: Vec<Bin>,
}

impl Weave {
    pub fn new() -> Self {
        Self {
            before: [0.0; HOP],
            rest: [0.0; HOP],
            spectrum: vec![ZERO; BINS],
        }
    }

    /// Takes in 5 ms and gives the power of the bands.
    fn hear(&mut self, tools: &mut Tools, sound: &[f32; HOP]) -> Bands {
        for (n, x) in self.before.iter().chain(sound).enumerate() {
            tools.sound[n] = x * tools.window[n];
        }
        self.before = *sound;
        tools.fft.forward(&tools.sound, &mut self.spectrum);
        let mut from = 0;
        ENDS.map(|end| {
            let power = self.spectrum[from..end].iter().map(Bin::norm_sqr).sum();
            from = end;
            power
        })
    }

    /// Gives 5 ms of what was heard, with these gains.
    fn give(&mut self, tools: &mut Tools, gains: &Gains) -> [f32; HOP] {
        for (bin, gain) in self.spectrum.iter_mut().zip(gains) {
            *bin *= gain;
        }
        tools.fft.back(&self.spectrum, &mut tools.sound);
        for (x, window) in tools.sound.iter_mut().zip(&tools.window) {
            *x *= window;
        }
        let out = std::array::from_fn(|n| self.rest[n] + tools.sound[n]);
        self.rest.copy_from_slice(&tools.sound[HOP..]);
        out
    }

    /// Puts a frame through gains that were decided before.
    pub fn run(&mut self, tools: &mut Tools, frame: &Frame, gains: &[Gains; 2]) -> Frame {
        let mut out = [0.0; FRAME];
        for ((sound, out), gains) in halves(frame).iter().zip(halves_mut(&mut out)).zip(gains) {
            self.hear(tools, sound);
            *out = self.give(tools, gains);
        }
        out
    }
}

fn halves(frame: &Frame) -> &[[f32; HOP]] {
    frame.as_chunks().0
}

fn halves_mut(frame: &mut Frame) -> &mut [[f32; HOP]] {
    frame.as_chunks_mut().0
}

/// What every [`Weave`] needs and none has to keep.
#[derive(Debug)]
pub(crate) struct Tools {
    fft: Fft,
    window: Vec<f32>,
    sound: Vec<f32>,
}

impl Tools {
    pub fn new() -> Self {
        Self {
            fft: Fft::new(WINDOW),
            // Its square and that of the next window add up to one.
            window: (0..WINDOW)
                .map(|n| (PI * (n as f32 + 0.5) / WINDOW as f32).sin())
                .collect(),
            sound: vec![0.0; WINDOW],
        }
    }
}

#[derive(Debug)]
pub(crate) struct Suppressor {
    settings: Settings,
    tools: Tools,
    out: Weave,
    reference: Weave,
    /// The powers of the last steps, of the reference and of what the filter left. The newest is at `now`.
    references: Vec<Bands>,
    lefts: Vec<Bands>,
    now: usize,
    /// The delay in steps of 5 ms, if there is an echo.
    delay: Option<usize>,
    /// The reference as the room has it.
    echo: Bands,
    /// The loudest of that lately.
    loudest: Bands,
    /// What of it gets through, in dB.
    through: Bands,
    gains: Bands,
}

fn db(power: f32) -> f32 {
    10.0 * power.max(1e-9).log10()
}

impl Suppressor {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            tools: Tools::new(),
            out: Weave::new(),
            reference: Weave::new(),
            references: vec![[0.0; BANDS]; PAST],
            lefts: vec![[0.0; BANDS]; PAST],
            now: 0,
            delay: None,
            echo: [0.0; BANDS],
            loudest: [0.0; BANDS],
            through: [0.0; BANDS],
            gains: [1.0; BANDS],
        }
    }

    /// The echo comes so many samples after the reference. What was heard until now counts with that.
    pub fn set_delay(&mut self, samples: usize) {
        let delay = (samples / HOP).min(PAST - LOOK_BACK - 1);
        let first = self.delay.is_none();
        self.delay = Some(delay);
        (self.echo, self.loudest) = ([0.0; BANDS], [0.0; BANDS]);
        let mut echoes = [[0.0f32; BANDS]; LOOK_BACK];
        for back in (0..LOOK_BACK).rev() {
            self.follow(delay, back, false);
            echoes[back] = self.echo;
        }
        if first {
            self.look_back(&echoes);
        }
    }

    /// There is no echo any more.
    pub fn forget_delay(&mut self) {
        self.delay = None;
        self.gains = [1.0; BANDS];
    }

    /// A first guess of what gets through: what the softer moments of the last half second show.
    fn look_back(&mut self, echoes: &[Bands; LOOK_BACK]) {
        for band in 0..BANDS {
            let loudest = echoes.iter().map(|echo| echo[band]).fold(1.0, f32::max);
            let (mut seen, mut count) = ([0.0f32; LOOK_BACK], 0);
            for (back, echo) in echoes.iter().enumerate() {
                if echo[band] > 0.01 * loudest {
                    let left = self.lefts[(self.now + PAST - back) % PAST][band];
                    seen[count] = db(left) - db(echo[band]);
                    count += 1;
                }
            }
            let seen = &mut seen[..count];
            seen.sort_unstable_by(f32::total_cmp);
            self.through[band] = seen.get(count / 5).copied().unwrap_or(-20.0);
        }
    }

    /// What the reference was `back` steps ago, as it is in the room, and what then got through.
    fn follow(&mut self, delay: usize, back: usize, learn: bool) {
        let reference = &self.references[(self.now + PAST - back - delay) % PAST];
        let left = &self.lefts[(self.now + PAST - back) % PAST];
        for band in 0..BANDS {
            let echo = self.settings.room * self.echo[band] + reference[band];
            self.echo[band] = echo;
            // It forgets the loudest within some seconds.
            self.loudest[band] = echo.max(0.999 * self.loudest[band]);
            if learn && echo > 0.01 * self.loudest[band] && echo > 1.0 {
                let through = &mut self.through[band];
                *through += if db(left[band]) < db(echo) + *through {
                    -self.settings.down
                } else {
                    self.settings.up
                };
            }
        }
    }

    /// Turns down a frame of what the filter left. Gives that and the gains, which are all 1 as long as nobody said
    /// that there is an echo, and if it may not act.
    pub fn run(&mut self, reference: &Frame, left: &Frame, acts: bool) -> (Frame, [Gains; 2]) {
        let mut out = [0.0; FRAME];
        let mut gains = [[1.0; BINS]; 2];
        for (((reference, left), out), gains) in halves(reference)
            .iter()
            .zip(halves(left))
            .zip(halves_mut(&mut out))
            .zip(&mut gains)
        {
            self.now = (self.now + 1) % PAST;
            self.references[self.now] = self.reference.hear(&mut self.tools, reference);
            self.lefts[self.now] = self.out.hear(&mut self.tools, left);
            if let Some(delay) = self.delay {
                self.follow(delay, 0, acts);
                if acts {
                    self.decide();
                } else {
                    self.gains = [1.0; BANDS];
                }
                spread(&self.gains, gains);
            }
            *out = self.out.give(&mut self.tools, gains);
        }
        (out, gains)
    }

    fn decide(&mut self) {
        let settings = &self.settings;
        let least = 10f32.powf(-settings.depth / 10.0);
        let (now, before) = (
            &self.lefts[self.now],
            &self.lefts[(self.now + PAST - 1) % PAST],
        );
        for band in 0..BANDS {
            let through = 10f32.powf(0.1 * (self.through[band] + settings.above));
            let echo = settings.times * through * self.echo[band];
            // The louder of the two halves, so that the beginning of a word is not lost.
            let left = now[band].max(0.5 * (now[band] + before[band]));
            let power = if left > 0.0 { 1.0 - echo / left } else { 1.0 };
            let gain = power.max(least).sqrt();
            // Whatever the settings are. In doubt the voice passes.
            let gain = if power.is_finite() && gain.is_finite() {
                gain.clamp(0.0, 1.0)
            } else {
                1.0
            };
            // It opens at once and closes within some steps.
            self.gains[band] = if gain > self.gains[band] {
                gain
            } else {
                0.4 * self.gains[band] + 0.6 * gain
            };
        }
    }
}

/// Between the middles of two bands the gain goes over from one to the other.
fn spread(bands: &Bands, gains: &mut Gains) {
    let middle = |band: usize| {
        let from = if band == 0 { 0 } else { ENDS[band - 1] };
        (from + ENDS[band] - 1) as f32 / 2.0
    };
    let mut band = 0;
    for (bin, gain) in gains.iter_mut().enumerate() {
        let at = bin as f32;
        while band + 1 < BANDS && middle(band + 1) <= at {
            band += 1;
        }
        *gain = if band + 1 == BANDS || at <= middle(band) {
            bands[band]
        } else {
            let part = (at - middle(band)) / (middle(band + 1) - middle(band));
            bands[band] + part * (bands[band + 1] - bands[band])
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gain_is_from_0_to_1_whatever_the_settings_are() {
        let odd = [
            f32::NAN,
            f32::INFINITY,
            -f32::INFINITY,
            -20.0,
            0.0,
            1.5,
            1e30,
        ];
        for (n, x) in (0..6).flat_map(|n| odd.map(|x| (n, x))) {
            let mut settings = Settings::default();
            let all = [
                &mut settings.depth,
                &mut settings.times,
                &mut settings.above,
                &mut settings.down,
                &mut settings.up,
                &mut settings.room,
            ];
            *all.into_iter().nth(n).unwrap() = x;
            let mut suppressor = Suppressor::new(settings);
            suppressor.set_delay(960);
            for step in 0..300 {
                let loud = [0.0, 30.0, 30_000.0][step / 7 % 3];
                let sound: Frame = std::array::from_fn(|k| if k % 3 == 0 { loud } else { -loud });
                let (out, gains) = suppressor.run(&sound, &sound.map(|x| 0.1 * x), true);
                assert!(out.iter().all(|x| x.is_finite()), "{settings:?}");
                let right = |gain: &f32| (0.0..=1.0).contains(gain);
                assert!(gains.iter().flatten().all(right), "{settings:?}");
            }
        }
    }
}
