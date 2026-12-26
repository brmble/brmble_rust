//! Reading a signal between its samples.

use std::f64::consts::PI;

/// Samples that the filter needs on each side of the point it reads.
pub(crate) const HALF: usize = 16;
pub(crate) const TAPS: usize = 2 * HALF;
/// Points between two samples for which the filter is stored. Between those it is interpolated.
const PHASES: usize = 256;

/// A windowed sinc: flat to 20 kHz, the highest frequency in Opus.
///
/// The cut-off is half the sample rate, so at a whole sample the result is that sample itself.
/// That is only right for speeds very close to 1, which is all that this is used for.
pub(crate) struct Kernel(Box<[[f32; TAPS]]>);

impl Kernel {
    pub(crate) fn new() -> Self {
        let phase = |phase: usize| {
            let fraction = phase as f64 / PHASES as f64;
            let mut taps = [0.0; TAPS];
            for (n, tap) in taps.iter_mut().enumerate() {
                // Distance from this tap to the point that is read.
                let x = n as f64 - (HALF - 1) as f64 - fraction;
                *tap = (sinc(x) * window(x / HALF as f64)) as f32;
            }
            taps
        };
        Self((0..=PHASES).map(phase).collect())
    }

    /// Draws straight lines between the samples. A fault, to test the tests.
    #[cfg(feature = "faults")]
    pub(crate) fn linear() -> Self {
        let phase = |phase: usize| {
            let mut taps = [0.0; TAPS];
            taps[HALF] = phase as f32 / PHASES as f32;
            taps[HALF - 1] = 1.0 - taps[HALF];
            taps
        };
        Self((0..=PHASES).map(phase).collect())
    }

    /// The signal at `fraction` (0 to 1) after the middle sample `around[HALF - 1]`.
    #[inline]
    pub(crate) fn at(&self, around: &[f32; TAPS], fraction: f64) -> f32 {
        let place = fraction * PHASES as f64;
        let index = (place as usize).min(PHASES - 1);
        let between = (place - index as f64) as f32;
        let (low, high) = (&self.0[index], &self.0[index + 1]);
        let mut lanes = [0.0f32; 8];
        for part in 0..TAPS / 8 {
            for (lane, sum) in lanes.iter_mut().enumerate() {
                let n = part * 8 + lane;
                *sum += around[n] * (low[n] + (high[n] - low[n]) * between);
            }
        }
        lanes.iter().sum()
    }
}

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    }
}

/// Kaiser window from -1 to 1. The shape 8 keeps errors 80 dB down and is narrow enough for 20 kHz.
fn window(x: f64) -> f64 {
    const SHAPE: f64 = 8.0;
    if x.abs() >= 1.0 {
        0.0
    } else {
        bessel(SHAPE * (1.0 - x * x).sqrt()) / bessel(SHAPE)
    }
}

/// The modified Bessel function of order 0, as its power series.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for n in 1..40 {
        term *= (x / (2.0 * f64::from(n))).powi(2);
        sum += term;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(frequency: f64, step: f64) -> (Vec<f64>, Vec<f64>) {
        let kernel = Kernel::new();
        let wave = |at: f64| (2.0 * PI * frequency / 48_000.0 * at).sin();
        let signal: Vec<f32> = (0..5000).map(|n| wave(n as f64) as f32).collect();
        let points = (0..4000).map(|n| 100.0 + n as f64 * step);
        points
            .filter(|at| *at < 4900.0)
            .map(|at| {
                let index = at as usize;
                let around = signal[index + 1 - HALF..=index + HALF].try_into().unwrap();
                (f64::from(kernel.at(around, at.fract())), wave(at))
            })
            .unzip()
    }

    fn error_db(frequency: f64, step: f64) -> f64 {
        let (got, want) = read(frequency, step);
        let error: f64 = got.iter().zip(&want).map(|(g, w)| (g - w).powi(2)).sum();
        let power: f64 = want.iter().map(|w| w * w).sum();
        10.0 * (error / power).log10()
    }

    #[test]
    fn a_whole_sample_comes_back_unchanged() {
        let (got, want) = read(1000.0, 1.0);
        for (got, want) in got.iter().zip(&want) {
            assert_eq!(*got as f32, *want as f32);
        }
    }

    #[test]
    fn between_samples_the_error_is_inaudible() {
        // The filter is weakest just below 20 kHz, where Opus has little left.
        for (frequency, limit) in [(100.0, -85.0), (1000.0, -85.0), (12_000.0, -75.0)] {
            let error = error_db(frequency, 1.0002);
            assert!(error < limit, "{frequency} Hz: {error:.1} dB");
        }
        let error = error_db(18_000.0, 1.0002);
        assert!(error < -40.0, "18 kHz: {error:.1} dB");
    }
}
