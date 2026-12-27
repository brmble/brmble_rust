//! Between the bytes of a device and the mono `f32` of the engine.

/// How a device writes one sample. All are little-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleFormat {
    F32,
    I16,
    /// Three bytes.
    I24,
    /// Also 24 bits in the upper part of four bytes.
    I32,
}

impl SampleFormat {
    pub fn bytes(self) -> usize {
        match self {
            SampleFormat::I16 => 2,
            SampleFormat::I24 => 3,
            SampleFormat::F32 | SampleFormat::I32 => 4,
        }
    }
}

/// How the samples of a stream lie in memory: a sample for each channel, then the next frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Layout {
    pub format: SampleFormat,
    pub channels: u16,
}

impl Layout {
    pub fn frame_bytes(self) -> usize {
        self.format.bytes() * usize::from(self.channels)
    }

    /// Makes one channel, the average of all, as official Mumble does. A microphone on one of two
    /// channels therefore becomes 6 dB softer, and one that is on both keeps its level.
    pub(crate) fn mix_down(self, bytes: &[u8], mono: &mut [f32]) {
        const INT: f32 = 1.0 / 2_147_483_648.0;
        let channels = usize::from(self.channels);
        match self.format {
            SampleFormat::F32 => down(bytes, channels, mono, f32::from_le_bytes),
            SampleFormat::I16 => down(bytes, channels, mono, |b| {
                f32::from(i16::from_le_bytes(b)) / 32_768.0
            }),
            SampleFormat::I24 => down(bytes, channels, mono, |[a, b, c]| {
                i32::from_le_bytes([0, a, b, c]) as f32 * INT
            }),
            SampleFormat::I32 => down(bytes, channels, mono, |b| {
                i32::from_le_bytes(b) as f32 * INT
            }),
        }
    }

    /// Puts one channel on the first two, front left and right, at full level. The others are
    /// silent. No sample goes beyond `loudest`, and what is no number becomes silence.
    pub(crate) fn spread(self, mono: &[f32], bytes: &mut [u8], loudest: f32) {
        let channels = usize::from(self.channels);
        let mono = mono.iter().map(|sample| match sample.is_nan() {
            true => 0.0,
            false => sample.clamp(-loudest, loudest),
        });
        // `as` keeps an integer within its range.
        match self.format {
            SampleFormat::F32 => up(mono, channels, bytes, f32::to_le_bytes),
            SampleFormat::I16 => up(mono, channels, bytes, |s| {
                ((s * 32_768.0) as i16).to_le_bytes()
            }),
            SampleFormat::I24 => up(mono, channels, bytes, |s| {
                // Toward zero, as the others. To cut off the lowest of four bytes rounds down, and
                // then a negative sample goes beyond `loudest`.
                let sample = (s * 8_388_608.0).clamp(-8_388_608.0, 8_388_607.0) as i32;
                let [a, b, c, _] = sample.to_le_bytes();
                [a, b, c]
            }),
            SampleFormat::I32 => up(mono, channels, bytes, |s| {
                ((s * 2_147_483_648.0) as i32).to_le_bytes()
            }),
        }
    }
}

fn down<const N: usize>(
    bytes: &[u8],
    channels: usize,
    mono: &mut [f32],
    read: impl Fn([u8; N]) -> f32,
) {
    let scale = 1.0 / channels.max(1) as f32;
    let frames = bytes.chunks_exact((N * channels).max(1));
    for (frame, mono) in frames.zip(mono) {
        let samples = frame.as_chunks::<N>().0;
        let sum: f32 = samples.iter().map(|sample| read(*sample)).sum();
        // A broken driver must not reach the encoder.
        *mono = if sum.is_finite() { sum * scale } else { 0.0 };
    }
}

fn up<const N: usize>(
    mono: impl Iterator<Item = f32>,
    channels: usize,
    bytes: &mut [u8],
    write: impl Fn(f32) -> [u8; N],
) {
    let frames = bytes.chunks_exact_mut((N * channels).max(1));
    for (frame, mono) in frames.zip(mono) {
        let sample = write(mono);
        for (channel, out) in frame.as_chunks_mut::<N>().0.iter_mut().enumerate() {
            *out = if channel < 2 { sample } else { [0; N] };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMATS: [(SampleFormat, f32); 4] = [
        (SampleFormat::F32, 0.0),
        (SampleFormat::I16, 1.0 / 32_768.0),
        (SampleFormat::I24, 1.0 / 8_388_608.0),
        (SampleFormat::I32, 1.0 / 8_388_608.0),
    ];

    #[test]
    fn every_format_and_channel_count_keeps_the_level() {
        let mono: Vec<f32> = (0..200).map(|n| (n as f32 * 0.1).sin() * 0.9).collect();
        for (format, step) in FORMATS {
            for channels in [1, 2, 6, 8] {
                let layout = Layout { format, channels };
                let mut bytes = vec![0xaa; mono.len() * layout.frame_bytes()];
                layout.spread(&mono, &mut bytes, f32::INFINITY);
                let mut back = vec![9.0; mono.len()];
                layout.mix_down(&bytes, &mut back);
                // The sound is on at most two channels, and the average is over all.
                let share = f32::from(channels.min(2)) / f32::from(channels);
                for (back, mono) in back.iter().zip(&mono) {
                    let error = (back / share - mono).abs();
                    assert!(error <= step + 3e-7, "{layout:?}: {error}");
                }
            }
        }
    }

    #[test]
    fn full_scale_and_beyond_do_not_wrap_around() {
        for (format, step) in FORMATS {
            let layout = Layout {
                format,
                channels: 1,
            };
            let mut bytes = vec![0; 5 * layout.frame_bytes()];
            layout.spread(&[1.0, -1.0, 1.5, -1.5, f32::NAN], &mut bytes, f32::INFINITY);
            let mut back = [9.0; 5];
            layout.mix_down(&bytes, &mut back);
            assert!(back[0] >= 1.0 - step && back[1] == -1.0, "{back:?}");
            assert!(back[2] >= 1.0 - step && back[3] <= -1.0, "{back:?}");
            assert_eq!(back[4], 0.0);
        }
    }

    #[test]
    fn nothing_goes_beyond_the_limit() {
        let loudest = 10f32.powf(-90.0 / 20.0);
        for (format, step) in FORMATS {
            let layout = Layout {
                format,
                channels: 2,
            };
            let mut bytes = vec![0; 5 * layout.frame_bytes()];
            let mono = [1.0, -70.0, f32::NAN, f32::INFINITY, loudest / 2.0];
            layout.spread(&mono, &mut bytes, loudest);
            let mut back = [9.0; 5];
            layout.mix_down(&bytes, &mut back);
            let wanted = [loudest, -loudest, 0.0, loudest, loudest / 2.0];
            for (back, wanted) in back.iter().zip(wanted) {
                assert!(back.abs() <= loudest, "{layout:?}: {back}");
                assert!((back - wanted).abs() <= step, "{layout:?}: {back}");
            }
        }
    }

    #[test]
    fn a_short_buffer_is_no_problem() {
        let layout = Layout {
            format: SampleFormat::F32,
            channels: 2,
        };
        let mut mono = [7.0; 4];
        layout.mix_down(&[0; 20], &mut mono);
        assert_eq!(mono, [0.0, 0.0, 7.0, 7.0]);
        let mut bytes = [1; 20];
        layout.spread(&[0.0; 9], &mut bytes, f32::INFINITY);
        assert_eq!(bytes[..16], [0; 16]);
    }
}
