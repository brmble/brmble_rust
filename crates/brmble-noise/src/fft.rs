//! This file is not part of nnnoiseless. It takes the place of the crate `easyfft`, with the names of it that
//! the copied files use.
//!
//! That crate makes its plans and its memory when a thread first asks for a transform, so also when that is
//! an audio thread. Here they belong to the spectrum and are made with it. The sums are done by `realfft`, as
//! there.

pub use realfft::num_complex;

pub mod prelude {
    pub use super::{DynRealFft, DynRealIfft};
}

pub mod dyn_size {
    pub mod realfft {
        pub use crate::fft::DynRealDft;
    }
}

use std::ops::{Deref, MulAssign};
use std::sync::Arc;

use num_complex::Complex;
use realfft::{ComplexToReal, FftNum, RealFftPlanner, RealToComplex};

/// The spectrum of a piece of sound, from 0 Hz up.
#[derive(Clone)]
pub struct DynRealDft<T: FftNum> {
    bins: Vec<Complex<T>>,
    /// The transforms destroy what they are given, so they get a copy.
    sound: Vec<T>,
    spectrum: Vec<Complex<T>>,
    scratch: Vec<Complex<T>>,
    forward: Arc<dyn RealToComplex<T>>,
    back: Arc<dyn ComplexToReal<T>>,
}

impl<T: FftNum> DynRealDft<T> {
    pub fn new(zero: T, bins: &[Complex<T>], length: usize) -> Self {
        assert_eq!(bins.len(), length / 2);
        let mut all = vec![Complex::new(zero, T::zero())];
        all.extend_from_slice(bins);
        let mut planner = RealFftPlanner::new();
        let (forward, back) = (
            planner.plan_fft_forward(length),
            planner.plan_fft_inverse(length),
        );
        let scratch = forward.get_scratch_len().max(back.get_scratch_len());
        DynRealDft {
            sound: vec![T::zero(); length],
            spectrum: all.clone(),
            bins: all,
            scratch: vec![Complex::new(T::zero(), T::zero()); scratch],
            forward,
            back,
        }
    }

    pub fn get_offset(&self) -> &T {
        &self.bins[0].re
    }

    pub fn get_offset_mut(&mut self) -> &mut T {
        &mut self.bins[0].re
    }

    /// Without the first one and the last two, as in `easyfft`.
    pub fn get_frequency_bins(&self) -> &[Complex<T>] {
        &self.bins[1..(self.sound.len() - 1) / 2]
    }

    pub fn get_frequency_bins_mut(&mut self) -> &mut [Complex<T>] {
        &mut self.bins[1..(self.sound.len() - 1) / 2]
    }
}

impl<T: FftNum> Deref for DynRealDft<T> {
    type Target = [Complex<T>];

    fn deref(&self) -> &[Complex<T>] {
        &self.bins
    }
}

impl MulAssign<f32> for DynRealDft<f32> {
    fn mul_assign(&mut self, factor: f32) {
        self.bins.iter_mut().for_each(|bin| *bin *= factor);
    }
}

impl MulAssign<&[f32]> for DynRealDft<f32> {
    fn mul_assign(&mut self, factors: &[f32]) {
        assert_eq!(self.bins.len(), factors.len());
        self.bins
            .iter_mut()
            .zip(factors)
            .for_each(|(bin, factor)| *bin *= factor);
    }
}

pub trait DynRealFft<T: FftNum> {
    fn real_fft_using(&self, output: &mut DynRealDft<T>);
}

impl<T: FftNum> DynRealFft<T> for [T] {
    fn real_fft_using(&self, output: &mut DynRealDft<T>) {
        let DynRealDft {
            bins,
            sound,
            scratch,
            forward,
            ..
        } = output;
        sound.copy_from_slice(self);
        let scratch = &mut scratch[..forward.get_scratch_len()];
        // It can only fail if a length is wrong.
        let done = forward.process_with_scratch(sound, bins, scratch);
        debug_assert!(done.is_ok());
    }
}

pub trait DynRealIfft<T> {
    fn real_ifft_using(&mut self, output: &mut [T]);
}

impl<T: FftNum> DynRealIfft<T> for DynRealDft<T> {
    fn real_ifft_using(&mut self, output: &mut [T]) {
        let DynRealDft {
            bins,
            spectrum,
            scratch,
            back,
            ..
        } = self;
        spectrum.copy_from_slice(bins);
        let scratch = &mut scratch[..back.get_scratch_len()];
        // As above, or if the first or last number is not real. They only get real factors.
        let done = back.process_with_scratch(spectrum, output, scratch);
        debug_assert!(done.is_ok());
    }
}
