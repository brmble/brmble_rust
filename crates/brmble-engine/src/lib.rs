//! Audio engine without I/O, clock or threads: codec, jitter buffer, capture, playout and mixing.

pub mod capture;
pub mod codec;
mod dsp;
mod limiter;
mod mixer;
pub mod output;
pub mod playout;

/// Time since a start that the caller chooses. It must not run backwards.
pub type Time = std::time::Duration;

/// A length of time in samples, rounded down.
fn samples(time: Time) -> i64 {
    let samples = time.as_nanos() * u128::from(codec::SAMPLE_RATE) / 1_000_000_000;
    i64::try_from(samples).unwrap_or(i64::MAX / 4)
}
