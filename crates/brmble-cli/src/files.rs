//! Sound from a file and into a file, at the pace of real time.
//!
//! The imagined computer of `brmble-device` plays the devices, so everything between the two files is
//! the same as with a sound card.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use brmble_device::fake::{Fake, RealTime, Spec};
use brmble_device::{Backend, DeviceId, Direction};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};

use crate::options::Error;

const RATE: f64 = 48_000.0;

pub struct Files {
    pub fake: Arc<Fake>,
    pub microphone: Option<DeviceId>,
    pub loudspeaker: Option<DeviceId>,
    sound: Arc<[f32]>,
    output: Option<Output>,
    _clock: RealTime,
}

struct Output {
    writer: WavWriter<BufWriter<File>>,
    /// The moment of the first sample in the file, and how many there are.
    start: Duration,
    written: u64,
}

impl Files {
    pub fn open(from: Option<&Path>, to: Option<&Path>) -> Result<Self, Error> {
        let sound: Arc<[f32]> = match from {
            Some(path) => read(path)?.into(),
            None => Arc::new([]),
        };
        let fake = Fake::new(1);
        let add = |direction, name| fake.add(direction, name, Spec::default());
        let microphone = from.map(|_| add(Direction::Capture, "input"));
        let loudspeaker = to.map(|_| add(Direction::Playback, "output"));
        let clock = fake.follow_real_time()?;
        let output = match to {
            Some(path) => Some(Output {
                writer: WavWriter::create(
                    path,
                    WavSpec {
                        channels: 1,
                        sample_rate: 48_000,
                        bits_per_sample: 32,
                        sample_format: SampleFormat::Float,
                    },
                )?,
                start: fake.now(),
                written: 0,
            }),
            None => None,
        };
        Ok(Self {
            fake,
            microphone,
            loudspeaker,
            sound,
            output,
            _clock: clock,
        })
    }

    /// The file begins to play into the microphone. Returns how long that takes.
    pub fn speak(&self) -> Duration {
        let Some(microphone) = &self.microphone else {
            return Duration::ZERO;
        };
        // The microphone records a period before anybody asks for it.
        let start = self.fake.now() + Duration::from_millis(20);
        if let Some(output) = &self.output {
            let place = (start.saturating_sub(output.start)).as_secs_f64();
            println!("the input begins at {place:.6} s in the output");
        }
        let (sound, begin) = (self.sound.clone(), start.as_secs_f64());
        self.fake.set_room(microphone, move |time| {
            let place = ((time - begin) * RATE).round();
            let sample = (place >= 0.0).then(|| sound.get(place as usize));
            sample.flatten().copied().unwrap_or(0.0)
        });
        Duration::from_secs_f64(self.sound.len() as f64 / RATE)
    }

    /// Writes what the loudspeaker played since the last time. Call it a few times per second.
    pub fn write(&mut self) -> Result<(), Error> {
        let (Some(output), Some(loudspeaker)) = (&mut self.output, &self.loudspeaker) else {
            return Ok(());
        };
        for played in self.fake.take_heard(loudspeaker) {
            // Silence while there was no stream.
            let place = played.start.saturating_sub(output.start).as_secs_f64() * RATE;
            while output.written < place.round() as u64 {
                output.writer.write_sample(0.0f32)?;
                output.written += 1;
            }
            for sample in played.samples {
                output.writer.write_sample(sample)?;
                output.written += 1;
            }
        }
        Ok(())
    }

    pub fn close(mut self) -> Result<(), Error> {
        self.write()?;
        if let Some(output) = self.output {
            output.writer.finalize()?;
        }
        Ok(())
    }
}

fn read(path: &Path) -> Result<Vec<f32>, Error> {
    let reader = WavReader::open(path)?;
    let spec = reader.spec();
    if (spec.channels, spec.sample_rate) != (1, 48_000) {
        let what = format!("{} channels at {} Hz", spec.channels, spec.sample_rate);
        return Err(format!("{}: {what}, but it must be 1 at 48000", path.display()).into());
    }
    let samples: Result<Vec<f32>, _> = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Float, 32) => reader.into_samples::<f32>().collect(),
        (SampleFormat::Int, 16) => reader
            .into_samples::<i16>()
            .map(|sample| sample.map(|sample| f32::from(sample) / 32_768.0))
            .collect(),
        _ => return Err(format!("{}: not 16 bits or float", path.display()).into()),
    };
    Ok(samples?)
}
