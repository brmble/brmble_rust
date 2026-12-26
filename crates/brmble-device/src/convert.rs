//! Between the sample rate of a device and the 48 kHz of the engine.
//!
//! Only for devices that do not run at 48 kHz, and never on an audio thread.

use std::time::Duration;

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Resampler, Resizable, SincInterpolationParameters, WindowFunction,
};

use crate::backend::{Failure, frames_to_time};

/// Length of the filter in samples of the lower of the two rates. Half of it is delay: 0.7 ms at
/// 44.1 kHz. Longer keeps more above 16 kHz.
const TAPS: usize = 64;
/// Rates that make sense for speech. Anything else is a broken driver.
const RATES: std::ops::RangeInclusive<u32> = 8_000..=384_000;

/// Which side has the number of samples that the caller chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fixed {
    Input,
    Output,
}

pub(crate) struct Converter {
    inner: Async<f32>,
    delay: Duration,
    from: u32,
    to: u32,
    /// Samples that went in and came out since the start.
    taken: u64,
    made: u64,
}

impl Converter {
    /// Nothing if the rates are the same. `most` is the largest number for [`Converter::plan`].
    pub(crate) fn new(
        from: u32,
        to: u32,
        most: usize,
        fixed: Fixed,
    ) -> Result<Option<Self>, Failure> {
        if !RATES.contains(&from) || !RATES.contains(&to) {
            return Err(Failure::Unsupported);
        }
        if from == to {
            return Ok(None);
        }
        // rubato works with multiples of 8.
        let taps = (TAPS * from as usize).div_ceil(to as usize);
        let taps = taps.max(TAPS).next_multiple_of(8);
        let parameters = SincInterpolationParameters::new(taps, WindowFunction::BlackmanHarris);
        let fixed = match fixed {
            Fixed::Input => FixedAsync::Input,
            Fixed::Output => FixedAsync::Output,
        };
        let ratio = f64::from(to) / f64::from(from);
        let inner = Async::new_sinc(ratio, 1.0, &parameters, most.max(1), 1, fixed)
            .map_err(|_| Failure::Unsupported)?;
        Ok(Some(Self {
            inner,
            // Half of the filter, but rubato begins one sample of the output later than that.
            delay: frames_to_time(taps as u64 / 2, from) - frames_to_time(1, to),
            from,
            to,
            taken: 0,
            made: 0,
        }))
    }

    /// How long the filter holds back the sound.
    pub(crate) fn delay(&self) -> Duration {
        self.delay
    }

    /// How much older the next sample that comes out is than the next one that goes in. That is the
    /// delay, and a part of a sample that changes with every run.
    pub(crate) fn lag(&self) -> Duration {
        let input = self.delay + frames_to_time(self.taken, self.from);
        input.saturating_sub(frames_to_time(self.made, self.to))
    }

    /// Forgets all sound, as if it were new. Does not allocate.
    pub(crate) fn reset(&mut self) {
        self.inner.reset();
        self.taken = 0;
        self.made = 0;
    }

    /// The longest input and output of one [`Converter::run`].
    pub(crate) fn most(&self) -> (usize, usize) {
        (
            self.inner.input_frames_max(),
            self.inner.output_frames_max(),
        )
    }

    /// Sets the samples on the fixed side of the next run. Returns those that it takes and makes.
    pub(crate) fn plan(&mut self, count: usize) -> (usize, usize) {
        // Fails for 0 and for more than `most`. Then the plan stays as it was, and is still valid.
        let _ = self.inner.set_chunk_size(count);
        (
            self.inner.input_frames_next(),
            self.inner.output_frames_next(),
        )
    }

    /// Converts exactly what [`Converter::plan`] said.
    pub(crate) fn run(&mut self, input: &[f32], output: &mut [f32]) {
        let (inputs, outputs) = (input.len(), output.len());
        let done = InterleavedSlice::new(input, 1, inputs)
            .ok()
            .and_then(|from| {
                let mut to = InterleavedSlice::new_mut(&mut *output, 1, outputs).ok()?;
                self.inner.process_into_buffer(&from, &mut to, None).ok()
            });
        debug_assert_eq!(done, Some((inputs, outputs)));
        self.taken += inputs as u64;
        self.made += outputs as u64;
        if done.is_none() {
            output.fill(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;
    use crate::RATE;

    /// Runs `input` through the converter in pieces of changing length.
    fn convert(from: u32, to: u32, fixed: Fixed, input: &[f32]) -> (Vec<f32>, Duration) {
        let mut converter = Converter::new(from, to, 1024, fixed).unwrap().unwrap();
        let (most_in, most_out) = converter.most();
        let mut buffer = vec![0.0; most_out];
        let mut output = Vec::new();
        let mut at = 0;
        for n in 0usize.. {
            let count = 1 + n * 7919 % 1024;
            let (takes, makes) = converter.plan(count);
            assert!(takes <= most_in && makes <= most_out);
            let Some(piece) = input.get(at..at + takes) else {
                break;
            };
            converter.run(piece, &mut buffer[..makes]);
            output.extend_from_slice(&buffer[..makes]);
            at += takes;
        }
        (output, converter.delay())
    }

    /// Level in dB and delay in seconds of a tone after conversion.
    fn tone(from: u32, to: u32, fixed: Fixed, frequency: f64) -> (f64, f64) {
        let wave = |n: usize| (TAU * frequency * n as f64 / f64::from(from)).sin() as f32;
        let input: Vec<f32> = (0..from as usize).map(wave).collect();
        let (output, _) = convert(from, to, fixed, &input);
        let start = to as usize / 10;
        let (mut real, mut imaginary) = (0.0, 0.0);
        // A whole number of periods, for every frequency that is a multiple of 100 Hz.
        let part = &output[start..start + to as usize / 2];
        for (n, sample) in part.iter().enumerate() {
            let turn = TAU * frequency * (start + n) as f64 / f64::from(to);
            real += f64::from(*sample) * turn.sin();
            imaginary -= f64::from(*sample) * turn.cos();
        }
        let level = 2.0 * real.hypot(imaginary) / part.len() as f64;
        let delay = imaginary.atan2(real) / (TAU * frequency);
        (20.0 * level.log10(), delay)
    }

    const PAIRS: [(u32, u32, Fixed); 8] = [
        (44_100, RATE, Fixed::Input),
        (96_000, RATE, Fixed::Input),
        (16_000, RATE, Fixed::Input),
        (192_000, RATE, Fixed::Input),
        (RATE, 44_100, Fixed::Output),
        (RATE, 96_000, Fixed::Output),
        (RATE, 16_000, Fixed::Output),
        (RATE, 192_000, Fixed::Output),
    ];

    #[test]
    fn the_delay_is_what_it_says() {
        for (from, to, fixed) in PAIRS {
            // One period of 100 Hz is longer than any delay here, so the phase shows it.
            let (level, delay) = tone(from, to, fixed, 100.0);
            let said = Converter::new(from, to, 1024, fixed).unwrap().unwrap();
            let said = said.delay().as_secs_f64();
            println!("{from} to {to}: {:.3} ms, {level:.3} dB", delay * 1e3);
            // Within a twentieth of a sample of the engine.
            assert!((delay - said).abs() < 1e-6, "{delay} {said}");
            assert!(said < 0.0021, "{said}");
            assert!(level.abs() < 0.1, "{level}");
        }
    }

    #[test]
    fn speech_keeps_its_treble_and_gets_no_mirror_image() {
        for (from, to, fixed) in PAIRS {
            let lower = f64::from(from.min(to));
            for frequency in [1_000.0, 4_000.0, 6_000.0, 12_000.0, 16_000.0] {
                if frequency > lower * 0.38 {
                    continue;
                }
                let (level, _) = tone(from, to, fixed, frequency);
                assert!(level.abs() < 0.5, "{from} to {to}, {frequency}: {level:.2}");
            }
            // Above half of the lower rate nothing may remain. Its power shows up anywhere.
            if from > to {
                // Between the two halves, or the input itself would have a mirror image already.
                let frequency = (lower * 0.6).min((lower + f64::from(from)) / 4.0);
                let wave = |n: usize| (TAU * frequency * n as f64 / f64::from(from)).sin() as f32;
                let input: Vec<f32> = (0..from as usize).map(wave).collect();
                let (output, _) = convert(from, to, fixed, &input);
                let part = &output[to as usize / 10..to as usize / 2];
                let power = part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32;
                assert!(power < 1e-7, "{from} to {to}: {power:e}");
            }
        }
    }

    #[test]
    fn no_sample_is_lost_or_added() {
        for (from, to, fixed) in PAIRS {
            let seconds = 3;
            let input = vec![0.1; from as usize * seconds];
            let (output, _) = convert(from, to, fixed, &input);
            let missing = to as i64 * seconds as i64 - output.len() as i64;
            // Only the last piece that was not complete.
            let piece = i64::from(to) * 1025 / i64::from(from.min(to)) + 100;
            assert!(
                (-2..piece * 12).contains(&missing),
                "{from} to {to}: {missing}"
            );
        }
    }

    #[test]
    fn impossible_rates_are_refused() {
        for (from, to) in [(0, RATE), (RATE, 0), (u32::MAX, RATE), (100, RATE)] {
            let converter = Converter::new(from, to, 1024, Fixed::Input);
            assert_eq!(converter.err(), Some(Failure::Unsupported));
        }
        assert!(
            Converter::new(RATE, RATE, 1, Fixed::Input)
                .unwrap()
                .is_none()
        );
    }
}
