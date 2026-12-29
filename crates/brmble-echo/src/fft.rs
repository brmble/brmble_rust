//! Transforms of real sound that ask for no memory after they are made.

use std::fmt;
use std::sync::Arc;

pub use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

pub type Bin = Complex<f32>;
pub const ZERO: Bin = Bin::new(0.0, 0.0);

pub struct Fft {
    forward: Arc<dyn RealToComplex<f32>>,
    back: Arc<dyn ComplexToReal<f32>>,
    // The transforms destroy what they are given, so they get a copy.
    sound: Vec<f32>,
    spectrum: Vec<Bin>,
    scratch: Vec<Bin>,
}

impl Fft {
    pub fn new(length: usize) -> Self {
        let mut planner = RealFftPlanner::new();
        let forward = planner.plan_fft_forward(length);
        let back = planner.plan_fft_inverse(length);
        let scratch = forward.get_scratch_len().max(back.get_scratch_len());
        Self {
            forward,
            back,
            sound: vec![0.0; length],
            spectrum: vec![ZERO; length / 2 + 1],
            scratch: vec![ZERO; scratch],
        }
    }

    /// The spectrum of `sound`, divided by its length, as Speex has it.
    pub fn forward(&mut self, sound: &[f32], spectrum: &mut [Bin]) {
        let part = 1.0 / sound.len() as f32;
        for (copy, x) in self.sound.iter_mut().zip(sound) {
            *copy = part * x;
        }
        let scratch = &mut self.scratch[..self.forward.get_scratch_len()];
        // It can only fail if a length is wrong.
        let done = self
            .forward
            .process_with_scratch(&mut self.sound, spectrum, scratch);
        debug_assert!(done.is_ok());
    }

    /// The sound of a spectrum of [`Fft::forward`].
    pub fn back(&mut self, spectrum: &[Bin], sound: &mut [f32]) {
        self.spectrum.copy_from_slice(spectrum);
        // These two are real in every spectrum of a real sound, and rounding must not change that.
        self.spectrum[0].im = 0.0;
        if let Some(last) = self.spectrum.last_mut() {
            last.im = 0.0;
        }
        let scratch = &mut self.scratch[..self.back.get_scratch_len()];
        let done = self
            .back
            .process_with_scratch(&mut self.spectrum, sound, scratch);
        debug_assert!(done.is_ok());
    }
}

impl fmt::Debug for Fft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fft({})", self.sound.len())
    }
}

/// The sum of the products. In eight lanes, so that the compiler can use the wide registers.
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0.0f32; 8];
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (a, b) in a.iter().zip(b) {
        for ((lane, a), b) in lanes.iter_mut().zip(a).zip(b) {
            *lane += a * b;
        }
    }
    let rest: f32 = a_rest.iter().zip(b_rest).map(|(a, b)| a * b).sum();
    lanes.iter().sum::<f32>() + rest
}
