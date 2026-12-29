//! The echo filter of Speex, `mdf.c`, in Rust: one microphone, one loudspeaker, floating point.
//!
//! Ported from speexdsp at commit `738e17905e1ca2a1fa932ddd9c2a85d089f4e845`, Copyright (C) 2003-2008 Jean-Marc
//! Valin, BSD-3-Clause, see `LICENSE-speex.txt`. The names of `mdf.c` are in the comments where ours differ.
//!
//! What is not as there:
//!
//! - It gives the estimate of the echo and not the sound without it. So the microphone itself goes through no filter
//!   that remembers, and what comes out is not rounded.
//! - No high-pass on the microphone. That one would make every sample depend on all before it.
//! - The reference of the past can be replaced, for when the echo turns out to come at another time.

use crate::fft::{Bin, Fft, ZERO, dot};
use crate::{FRAME, Frame};

const WINDOW: usize = 2 * FRAME;
const BINS: usize = FRAME + 1;
pub const PRE_EMPHASIS: f32 = 0.9;
/// `spec_average`, `beta0` and `beta_max` for 10 ms.
const SPECTRUM_AVERAGE: f32 = 0.01;
const BETA: f32 = 0.02;
const BETA_MOST: f32 = 0.005;
const LEAST_LEAK: f32 = 0.005;

#[derive(Debug)]
pub struct Filter {
    /// `M`, how many blocks of 10 ms it reaches.
    blocks: usize,
    fft: Fft,
    /// `window`.
    fade: Vec<f32>,
    /// The last two blocks of the reference, with emphasis.
    reference: Vec<f32>,
    /// `X`: a spectrum per block, `blocks` + 1 of them. The newest is at `newest`, and older ones follow.
    spectra: Vec<Vec<Bin>>,
    newest: usize,
    /// The same of a reference that does not wait for the echo, see [`Filter::imagine`].
    early: Vec<f32>,
    early_spectra: Vec<Vec<Bin>>,
    earliest: usize,
    /// `W`.
    background: Vec<Vec<Bin>>,
    foreground: Vec<Vec<Bin>>,
    /// `prop`: how fast each block learns.
    share: Vec<f32>,
    power: Vec<f32>,
    /// `power_1`.
    rate: Vec<f32>,
    /// `E`.
    error: Vec<Bin>,
    /// `Eh` and `Yh`.
    error_power: Vec<f32>,
    estimate_power: Vec<f32>,
    /// `Pey` and `Pyy`.
    both: f32,
    own: f32,
    /// `Davg1`, `Davg2`, `Dvar1`, `Dvar2`.
    better: [f32; 2],
    spread: [f32; 2],
    count: usize,
    learned: f32,
    adapted: bool,
    saturated: u32,
    strange: u32,
    /// It forgot everything in the last block.
    is_new: bool,
    /// The emphasis of the reference and the microphone, what takes it off the estimate, and that of `early`.
    memory: [f32; 4],
    /// How much of what it learns counts. Only for a planted fault.
    pub learning: f32,
    // Room for the sums of one block.
    spectrum: Vec<Bin>,
    sound: Vec<f32>,
    estimate: Vec<f32>,
    shown: Vec<f32>,
    left: Vec<f32>,
}

/// Adds up what all blocks of a filter make of the reference.
fn apply(filter: &[Vec<Bin>], spectra: &[Vec<Bin>], newest: usize, sum: &mut [Bin]) {
    sum.fill(ZERO);
    for (j, block) in filter.iter().enumerate() {
        let spectrum = &spectra[(newest + j) % spectra.len()];
        for ((sum, x), w) in sum.iter_mut().zip(spectrum).zip(block) {
            sum.re += x.re * w.re - x.im * w.im;
            sum.im += x.im * w.re + x.re * w.im;
        }
    }
}

fn power(bin: &Bin) -> f32 {
    bin.re * bin.re + bin.im * bin.im
}

impl Filter {
    pub fn new(blocks: usize) -> Self {
        assert!(blocks > 1);
        let turn = |n: usize| std::f64::consts::TAU * n as f64 / WINDOW as f64;
        let mut filter = Self {
            blocks,
            fft: Fft::new(WINDOW),
            fade: (0..WINDOW)
                .map(|n| (0.5 - 0.5 * turn(n).cos()) as f32)
                .collect(),
            reference: vec![0.0; WINDOW],
            spectra: vec![vec![ZERO; BINS]; blocks + 1],
            newest: 0,
            early: vec![0.0; WINDOW],
            early_spectra: vec![vec![ZERO; BINS]; blocks + 1],
            earliest: 0,
            background: vec![vec![ZERO; BINS]; blocks],
            foreground: vec![vec![ZERO; BINS]; blocks],
            share: vec![0.0; blocks],
            power: vec![0.0; BINS],
            rate: vec![1.0; BINS],
            error: vec![ZERO; BINS],
            error_power: vec![0.0; BINS],
            estimate_power: vec![0.0; BINS],
            both: 1.0,
            own: 1.0,
            better: [0.0; 2],
            spread: [0.0; 2],
            count: 0,
            learned: 0.0,
            adapted: false,
            saturated: 0,
            strange: 0,
            is_new: false,
            memory: [0.0; 4],
            learning: 1.0,
            spectrum: vec![ZERO; BINS],
            sound: vec![0.0; WINDOW],
            estimate: vec![0.0; FRAME],
            shown: vec![0.0; FRAME],
            left: vec![0.0; FRAME],
        };
        // The first block learns about ten times as fast as the last one.
        let decay = (-2.4 / blocks as f32).exp();
        let mut share = 0.7;
        for block in &mut filter.share {
            *block = share;
            share *= decay;
        }
        let sum: f32 = filter.share.iter().sum();
        filter.share.iter_mut().for_each(|x| *x *= 0.8 / sum);
        filter
    }

    /// `speex_echo_state_reset`: forgets everything, but not how fast each block learns.
    pub fn reset(&mut self) {
        for spectrum in self.spectra.iter_mut().chain(&mut self.background) {
            spectrum.fill(ZERO);
        }
        self.foreground
            .iter_mut()
            .for_each(|block| block.fill(ZERO));
        self.error.fill(ZERO);
        for list in [
            &mut self.power,
            &mut self.error_power,
            &mut self.estimate_power,
            &mut self.reference,
        ] {
            list.fill(0.0);
        }
        self.rate.fill(1.0);
        (self.both, self.own) = (1.0, 1.0);
        (self.better, self.spread) = ([0.0; 2], [0.0; 2]);
        self.memory[..3].fill(0.0);
        (self.count, self.learned, self.adapted) = (0, 0.0, false);
        (self.saturated, self.strange) = (0, 0);
    }

    /// Whether the last block was so strange that it forgot everything.
    pub fn has_reset(&self) -> bool {
        self.is_new
    }

    /// How many samples of the past [`Filter::replace_reference`] needs.
    pub const fn reach(blocks: usize) -> usize {
        (blocks + 2) * FRAME + 1
    }

    /// From now on this is the reference of the past, oldest first. What the filter has learned stays.
    pub fn replace_reference(&mut self, past: &[f32]) {
        let past = &past[past.len() - Self::reach(self.blocks)..];
        for block in 0..=self.blocks {
            let from = (self.blocks - block) * FRAME;
            for (n, x) in self.sound.iter_mut().enumerate() {
                *x = past[from + n + 1] - PRE_EMPHASIS * past[from + n];
            }
            let at = (self.newest + block) % self.spectra.len();
            self.fft.forward(&self.sound, &mut self.spectra[at]);
            if block == 0 {
                self.reference.copy_from_slice(&self.sound);
            }
        }
        self.memory[0] = past[past.len() - 1];
    }

    /// The sample of the microphone before the next block, when that is not the last one it heard.
    pub fn replace_microphone(&mut self, last: f32) {
        self.memory[1] = last;
    }

    /// `mdf_adjust_prop`: blocks that have learned more also learn faster.
    fn adjust_share(&mut self) {
        let mut most = 1.0f32;
        for (share, block) in self.share.iter_mut().zip(&self.background) {
            *share = (1.0 + block.iter().map(power).sum::<f32>()).sqrt();
            most = most.max(*share);
        }
        let mut sum = 1.0;
        for share in &mut self.share {
            *share += 0.1 * most;
            sum += *share;
        }
        self.share.iter_mut().for_each(|x| *x = 0.99 * *x / sum);
    }

    fn hear(&mut self, reference: &[f32]) {
        self.reference.copy_within(FRAME.., 0);
        for (x, now) in self.reference[FRAME..].iter_mut().zip(reference) {
            *x = now - PRE_EMPHASIS * self.memory[0];
            self.memory[0] = *now;
        }
        self.newest = (self.newest + self.blocks) % (self.blocks + 1);
        self.fft
            .forward(&self.reference, &mut self.spectra[self.newest]);
    }

    /// What the filter in use makes of the reference. `shown` is the end of `e` in Speex, `left` its beginning.
    fn show(&mut self) {
        apply(
            &self.foreground,
            &self.spectra,
            self.newest,
            &mut self.spectrum,
        );
        self.fft.back(&self.spectrum, &mut self.sound);
        self.shown.copy_from_slice(&self.sound[FRAME..]);
    }

    /// What the filter in use makes of a reference that does not wait for the echo, still with the emphasis. It is what
    /// the echo looks like, wherever it is. Learns nothing.
    pub fn imagine(&mut self, reference: &Frame) -> &[f32] {
        self.early.copy_within(FRAME.., 0);
        for (x, now) in self.early[FRAME..].iter_mut().zip(reference) {
            *x = now - PRE_EMPHASIS * self.memory[3];
            self.memory[3] = *now;
        }
        self.earliest = (self.earliest + self.blocks) % (self.blocks + 1);
        self.fft
            .forward(&self.early, &mut self.early_spectra[self.earliest]);
        apply(
            &self.foreground,
            &self.early_spectra,
            self.earliest,
            &mut self.spectrum,
        );
        self.fft.back(&self.spectrum, &mut self.sound);
        &self.sound[FRAME..]
    }

    /// Learns from a block, and gives its estimate of the echo in `microphone`. Both have samples as 16 bits do. It only
    /// learns from it if `learns` says so.
    pub fn run(&mut self, reference: &Frame, microphone: &Frame, learns: bool) -> Frame {
        self.count += 1;
        self.is_new = false;
        let mut sound = [0.0; FRAME];
        for (x, now) in sound.iter_mut().zip(microphone) {
            *x = now - PRE_EMPHASIS * self.memory[1];
            self.memory[1] = *now;
        }
        self.hear(reference);
        let new = &self.reference[FRAME..];
        let loud = dot(new, new);
        self.show();
        for ((left, x), y) in self.left.iter_mut().zip(&sound).zip(&self.shown) {
            *left = x - y;
        }
        let foreground_left = dot(&self.left, &self.left);

        if self.adapted {
            self.adjust_share();
        }
        self.learn(learns);

        apply(
            &self.background,
            &self.spectra,
            self.newest,
            &mut self.spectrum,
        );
        self.fft.back(&self.spectrum, &mut self.sound);
        self.estimate.copy_from_slice(&self.sound[FRAME..]);
        for ((left, a), b) in self.left.iter_mut().zip(&self.shown).zip(&self.estimate) {
            *left = a - b;
        }
        let between = 10.0 + dot(&self.left, &self.left);
        for ((left, x), y) in self.left.iter_mut().zip(&sound).zip(&self.estimate) {
            *left = x - y;
        }
        let background_left = dot(&self.left, &self.left);
        let left = self.choose(&sound, foreground_left, background_left, between);

        let mut out = [0.0; FRAME];
        for (out, y) in out.iter_mut().zip(&self.shown) {
            self.memory[2] = y + PRE_EMPHASIS * self.memory[2];
            *out = self.memory[2];
        }
        if microphone.iter().any(|x| x.abs() >= 32_000.0) && self.saturated == 0 {
            self.saturated = 1;
        }

        let cross = dot(&self.left, &self.estimate);
        let estimate = dot(&self.estimate, &self.estimate);
        let heard = dot(&sound, &sound);
        let most = WINDOW as f32 * 1e9;
        // Also if one of them is not a number.
        let sane = estimate >= 0.0
            && loud >= 0.0
            && left >= 0.0
            && foreground_left < most
            && estimate < most
            && loud < most;
        if !sane {
            self.strange += 50;
            out = [0.0; FRAME];
        } else if foreground_left > heard + WINDOW as f32 * 10_000.0 {
            // It adds a lot of echo. Maybe that gets better.
            self.strange += 1;
        } else {
            self.strange = 0;
        }
        if self.strange >= 50 {
            self.reset();
            self.is_new = true;
            return out;
        }
        self.set_rate(left.max(WINDOW as f32 * 100.0), 2.0 * loud, cross, estimate);
        out
    }

    /// One step of the background filter, and keeps some of its blocks from wrapping around.
    fn learn(&mut self, learns: bool) {
        let count = self.blocks + 1;
        if self.saturated == 0 && learns {
            for (j, block) in self.background.iter_mut().enumerate() {
                let spectrum = &self.spectra[(self.newest + j + 1) % count];
                let share = self.learning * self.share[j];
                for (((w, x), e), rate) in block
                    .iter_mut()
                    .zip(spectrum)
                    .zip(&self.error)
                    .zip(&self.rate)
                {
                    let rate = share * rate;
                    w.re += rate * (x.re * e.re + x.im * e.im);
                    w.im += rate * (x.re * e.im - x.im * e.re);
                }
            }
        }
        self.saturated = self.saturated.saturating_sub(1);
        for (j, block) in self.background.iter_mut().enumerate() {
            if j == 0 || self.count % (self.blocks - 1) == j - 1 {
                self.fft.back(block, &mut self.sound);
                self.sound[FRAME..].fill(0.0);
                self.fft.forward(&self.sound, block);
            }
        }
    }

    /// Takes the background filter into use if it is better for sure, and throws it away if it is much worse. Gives
    /// what the background filter then leaves.
    fn choose(&mut self, sound: &Frame, foreground: f32, background: f32, between: f32) -> f32 {
        let more = foreground - background;
        let spread = foreground * between;
        let [fast, slow] = &mut self.better;
        *fast = 0.6 * *fast + 0.4 * more;
        *slow = 0.85 * *slow + 0.15 * more;
        let (fast, slow) = (*fast, *slow);
        self.spread[0] = 0.36 * self.spread[0] + 0.4 * foreground * (0.4 * between);
        self.spread[1] = 0.7225 * self.spread[1] + 0.15 * foreground * (0.15 * between);
        let squares = [more, fast, slow].map(|x| x * x.abs());
        let limits = [spread, self.spread[0], self.spread[1]];
        let is_better =
            squares[0] > limits[0] || squares[1] > 0.5 * limits[1] || squares[2] > 0.25 * limits[2];
        let is_worse = squares.iter().zip(limits).any(|(x, y)| -x > 4.0 * y);
        if is_better {
            for (to, from) in self.foreground.iter_mut().zip(&self.background) {
                to.copy_from_slice(from);
            }
            for (n, (shown, new)) in self.shown.iter_mut().zip(&self.estimate).enumerate() {
                *shown = self.fade[n + FRAME] * *shown + self.fade[n] * new;
            }
        } else if is_worse {
            for (to, from) in self.background.iter_mut().zip(&self.foreground) {
                to.copy_from_slice(from);
            }
            self.estimate.copy_from_slice(&self.shown);
            for ((left, x), y) in self.left.iter_mut().zip(sound).zip(&self.estimate) {
                *left = x - y;
            }
        }
        if is_better || is_worse {
            (self.better, self.spread) = ([0.0; 2], [0.0; 2]);
        }
        if is_worse && !is_better {
            foreground
        } else {
            background
        }
    }

    /// How fast it may learn from the next block: slowly if what is left is no echo.
    fn set_rate(&mut self, left: f32, loud: f32, cross: f32, estimate: f32) {
        self.sound[..FRAME].fill(0.0);
        self.sound[FRAME..].copy_from_slice(&self.left);
        self.fft.forward(&self.sound, &mut self.error);
        self.sound[FRAME..].copy_from_slice(&self.estimate);
        self.fft.forward(&self.sound, &mut self.spectrum);

        let part = 0.35 / self.blocks as f32;
        let (mut both, mut own) = (1.0f32, 1.0f32);
        for n in (0..BINS).rev() {
            let reference = power(&self.spectra[self.newest][n]);
            self.power[n] = (1.0 - part) * self.power[n] + 1.0 + part * reference;
            let (e, y) = (power(&self.error[n]), power(&self.spectrum[n]));
            let (more_e, more_y) = (e - self.error_power[n], y - self.estimate_power[n]);
            both += more_e * more_y;
            own += more_y * more_y;
            for (average, now) in [
                (&mut self.error_power[n], e),
                (&mut self.estimate_power[n], y),
            ] {
                *average = (1.0 - SPECTRUM_AVERAGE) * *average + SPECTRUM_AVERAGE * now;
            }
        }
        let own = own.sqrt();
        let both = both / own;
        let alpha = (BETA * estimate).min(BETA_MOST * left) / left;
        self.both = (1.0 - alpha) * self.both + alpha * both;
        self.own = ((1.0 - alpha) * self.own + alpha * own).max(1.0);
        self.both = self.both.max(LEAST_LEAK * self.own).min(self.own);
        let leak = self.both / self.own;

        let echo = (0.0001 * loud + 3.0 * leak * estimate) / left;
        let echo = echo.max(cross * cross / (1.0 + left * estimate)).min(0.5);
        if !self.adapted && self.learned > self.blocks as f32 && leak * estimate > 0.03 * estimate {
            self.adapted = true;
        }
        if self.adapted {
            for n in 0..BINS {
                let e = power(&self.error[n]) + 1.0;
                let r = (leak * power(&self.spectrum[n])).min(0.5 * e);
                let r = 0.7 * r + 0.3 * echo * e;
                self.rate[n] = r / (e * (self.power[n] + 10.0));
            }
        } else {
            let rate = if loud > WINDOW as f32 * 1000.0 {
                (0.25 * loud).min(0.25 * left) / left
            } else {
                0.0
            };
            for (out, power) in self.rate.iter_mut().zip(&self.power) {
                *out = rate / (power + 10.0);
            }
            self.learned += rate;
        }
    }
}
