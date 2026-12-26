//! Speech and results as WAV files.

use std::path::Path;

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};

const SPEC: WavSpec = WavSpec {
    channels: 1,
    sample_rate: 48_000,
    bits_per_sample: 32,
    sample_format: SampleFormat::Float,
};

/// Reads one channel at 48 kHz, in 16 bits or as `f32`.
pub fn read_wav(path: &Path) -> Result<Vec<f32>, String> {
    let fail = |error: hound::Error| format!("{}: {error}", path.display());
    let reader = WavReader::open(path).map_err(fail)?;
    let spec = reader.spec();
    if (spec.channels, spec.sample_rate) != (1, 48_000) {
        return Err(format!(
            "{}: {} channels at {} Hz, but it must be 1 at 48000",
            path.display(),
            spec.channels,
            spec.sample_rate
        ));
    }
    let samples: Result<Vec<f32>, _> = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Float, 32) => reader.into_samples::<f32>().collect(),
        (SampleFormat::Int, 16) => reader
            .into_samples::<i16>()
            .map(|sample| sample.map(|sample| f32::from(sample) / 32_768.0))
            .collect(),
        _ => return Err(format!("{}: not 16 bits or float", path.display())),
    };
    samples.map_err(fail)
}

/// Writes channels of 48 kHz audio side by side. A shorter one ends in silence.
pub fn write_wav(path: &Path, channels: &[&[f32]]) -> Result<(), String> {
    let fail = |error: hound::Error| format!("{}: {error}", path.display());
    let spec = WavSpec {
        channels: channels.len() as u16,
        ..SPEC
    };
    let mut writer = WavWriter::create(path, spec).map_err(fail)?;
    let length = channels.iter().map(|channel| channel.len()).max();
    for n in 0..length.unwrap_or(0) {
        for channel in channels {
            let sample = channel.get(n).copied().unwrap_or(0.0);
            writer.write_sample(sample).map_err(fail)?;
        }
    }
    writer.finalize().map_err(fail)
}
