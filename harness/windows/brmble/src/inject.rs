//! A microphone whose sound never gets into the client: only the test signal does. And a loudspeaker with a
//! hard limit, so that nobody hears it.
//!
//! The real microphone runs, because its packets and its time stamps decide the delay. A thread of ours takes
//! each packet, throws its sound away, and gives the client the next part of the signal with the time of that
//! packet. The rule is the one of the plugin for Mumble, and even the same code: silence, unless everything is
//! right.
//!
//! This costs one more wake-up of a thread than the client has by itself, so Brmble is measured a little too
//! slow. How much is visible: `sending.microphone` in the report holds both.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use brmble_device::{
    Backend, CaptureIn, CaptureReader, Connect, DeviceId, DeviceInfo, Direction, Event, Failure,
    Layout, OpenRequest, PlaybackOut, Priority, Role, Running, SampleFormat, Selection, Status,
    Stream, StreamConfig, StreamInfo, Time, Wake, capture,
};
use m1win_plugin::{FRAME, Link, RATE, replace};

/// Opening a device can take long when the audio service is in trouble.
const OPENS: Duration = Duration::from_secs(8);

/// All devices of `real`, but every microphone gives the signal of `link`, and no loudspeaker gets a sample
/// beyond `loudest`.
pub struct Injecting {
    pub real: Arc<dyn Backend>,
    /// Without it no microphone opens.
    pub link: Option<&'static Link>,
    /// The performance counter, or something else that `link` may note.
    pub ticks: fn() -> i64,
    pub loudest: f32,
}

impl Backend for Injecting {
    fn now(&self) -> Time {
        self.real.now()
    }

    fn stamp(&self, time: Time) -> u64 {
        self.real.stamp(time)
    }

    fn devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, Failure> {
        self.real.devices(direction)
    }

    fn default_device(
        &self,
        direction: Direction,
        role: Role,
    ) -> Result<Option<DeviceId>, Failure> {
        self.real.default_device(direction, role)
    }

    fn is_present(&self, direction: Direction, device: &DeviceId) -> Result<bool, Failure> {
        self.real.is_present(direction, device)
    }

    fn watch(&self, wake: Arc<Wake>) -> Result<Box<dyn Send>, Failure> {
        self.real.watch(wake)
    }

    fn open_playback(
        &self,
        request: &OpenRequest,
        connect: Connect<PlaybackOut>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        let loudest = self.loudest;
        let limited: Connect<PlaybackOut> = Box::new(move |info| {
            let mut out = connect(info)?;
            out.limit(loudest);
            Ok(out)
        });
        self.real.open_playback(request, limited, wake)
    }

    fn raise_priority(&self) -> Option<Priority> {
        self.real.raise_priority()
    }

    fn open_capture(
        &self,
        request: &OpenRequest,
        connect: Connect<CaptureIn>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        let link = self.link.ok_or(Failure::Stalled)?;
        let (tell, told) = channel();
        let tell = Mutex::new(tell);
        let config = StreamConfig {
            device: Selection::Fixed(request.device.clone()),
            period: request.period,
            processing: request.processing,
            duck_others: request.duck_others,
            ..StreamConfig::default()
        };
        let when = move |event| {
            let result = match event {
                Event::Started(info) => Ok(info),
                Event::Stopped { why, .. } => Err(why),
                _ => return,
            };
            // Only the first one is waited for.
            let _ = tell.lock().map(|tell| tell.send(result));
        };
        let (driver, reader) = capture(self.real.clone(), config, when);
        let stream = driver.spawn().map_err(|_| Failure::Stalled)?;
        let started = told.recv_timeout(OPENS).unwrap_or(Err(Failure::Stalled));
        let half = started.and_then(|info| {
            connect(&StreamInfo {
                rate: RATE,
                layout: Layout {
                    format: SampleFormat::F32,
                    channels: 1,
                },
                ..info
            })
        });
        let end = Arc::new(AtomicBool::new(false));
        let mut microphone = Microphone {
            stream: Some(stream),
            end: end.clone(),
            thread: None,
        };
        let (real, ticks) = (self.real.clone(), self.ticks);
        let mut pump = Pump {
            half: half?,
            link,
            ticks,
        };
        let body = move || {
            let _priority = real.raise_priority();
            pump.run(reader, &*real, &end);
            wake.call();
        };
        let thread = thread::Builder::new().name("inject".into());
        let thread: io::Result<_> = thread.spawn(body);
        microphone.thread = Some(thread.map_err(|_| Failure::Stalled)?);
        Ok(Box::new(microphone))
    }
}

struct Pump {
    half: CaptureIn,
    link: &'static Link,
    ticks: fn() -> i64,
}

impl Pump {
    fn run(&mut self, mut reader: CaptureReader, backend: &dyn Backend, end: &AtomicBool) {
        while !end.load(Ordering::Relaxed) {
            reader.wait(Duration::from_millis(50));
            reader.read(|block| self.pass_on(block.samples.len(), block.time, block.lost, backend));
        }
    }

    /// Gets everything about a packet except its sound.
    fn pass_on(&mut self, length: usize, time: Time, lost: u64, backend: &dyn Backend) {
        // An unknown length counts as refused, and then the harness cuts us off.
        let mut signal = [0; FRAME];
        if lost > 0 {
            self.link.lose();
        } else {
            let known = if length == FRAME {
                &mut signal[..]
            } else {
                &mut []
            };
            replace(Some(self.link), known, 1, RATE, (self.ticks)());
        }
        let mut bytes = [0; 4 * FRAME];
        for (place, sample) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(signal) {
            *place = (f32::from(sample) / 32768.0).to_le_bytes();
        }
        let bytes = (length == FRAME).then_some(&bytes[..]);
        self.half
            .push(bytes, length, Some(time), backend.now(), lost);
    }
}

struct Microphone {
    /// Gone once it is closed.
    stream: Option<Stream>,
    end: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Running for Microphone {
    fn failure(&self) -> Option<Failure> {
        match self.stream.as_ref()?.status() {
            Status::Stopped { why, .. } => Some(why),
            _ if self.thread.as_ref().is_some_and(JoinHandle::is_finished) => {
                Some(Failure::Stalled)
            }
            _ => None,
        }
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take() {
            stream.close();
        }
        self.end.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use brmble_device::fake::{Fake, Spec};
    use brmble_device::playback;
    use m1win_plugin::ticks;

    use super::*;

    /// The samples of a block, their time, and when we had it.
    type Heard = (Vec<f32>, Time, Time);

    /// Opens a microphone in a loud room, and reads this many blocks.
    fn read(capacity: u64, blocks: usize) -> (&'static Link, Vec<Heard>) {
        let fake = Fake::new(1);
        // Room for a PC that is busy with other tests.
        let buffer = RATE;
        let device = fake.add(
            Direction::Capture,
            "one",
            Spec {
                buffer,
                ..Spec::default()
            },
        );
        fake.set_room(&device, |_| 0.5);
        let _clock = fake.follow_real_time().unwrap();
        // Every sample says in which frame it is.
        let signal: Vec<i16> = (0..100 * FRAME).map(|n| (n / FRAME) as i16 + 1).collect();
        let link = Link::alone(&signal, capacity).unwrap();
        let backend = Arc::new(Injecting {
            real: fake,
            link: Some(link),
            ticks,
            loudest: 0.0,
        });
        let config = StreamConfig {
            device: Selection::Fixed(device),
            period: brmble_device::Period::Default,
            ..StreamConfig::default()
        };
        let (driver, mut reader) = capture(backend.clone(), config, |_| ());
        let stream = driver.spawn().unwrap();
        let (mut heard, limit) = (Vec::new(), Instant::now() + Duration::from_secs(20));
        while heard.len() < blocks && Instant::now() < limit {
            reader.wait(Duration::from_millis(50));
            let now = backend.now();
            reader.read(|block| heard.push((block.samples.to_vec(), block.time, now)));
        }
        stream.close();
        assert!(heard.len() >= blocks, "only {}", heard.len());
        (link, heard)
    }

    #[test]
    fn only_the_signal_gets_in_and_it_has_the_time_of_the_packet() {
        let (link, heard) = read(1000, 60);
        assert_eq!(link.counts().1, 0);
        let first = heard[0].0[0] * 32768.0;
        for (number, (samples, time, now)) in heard.iter().enumerate() {
            assert_eq!(samples.len(), FRAME);
            let frame = (first + number as f32) / 32768.0;
            assert!(
                samples.iter().all(|sample| *sample == frame),
                "{number}: {}",
                samples[0]
            );
            assert!(*time + Duration::from_millis(10) <= *now);
            let since = (*time - heard[0].1).as_secs_f64();
            assert!(
                (since - number as f64 / 100.0).abs() < 1e-5,
                "{number}: {since}"
            );
        }
    }

    /// Whatever the engine delivers, and however loud.
    #[test]
    fn no_sample_of_the_loudspeaker_goes_beyond_the_limit() {
        let fake = Fake::new(1);
        let device = fake.add(Direction::Playback, "one", Spec::default());
        let clock = fake.follow_real_time().unwrap();
        let loudest = 10f32.powf(-90.0 / 20.0);
        let backend = Arc::new(Injecting {
            real: fake.clone(),
            link: None,
            ticks,
            loudest,
        });
        let config = StreamConfig {
            device: Selection::Fixed(device.clone()),
            ..StreamConfig::default()
        };
        let (driver, mut writer) = playback(backend, config, |_| ());
        let stream = driver.spawn().unwrap();
        let limit = Instant::now() + Duration::from_millis(500);
        while Instant::now() < limit {
            writer.wait(Duration::from_millis(5));
            writer.fill(|sound| {
                for (sample, loud) in sound.iter_mut().zip([1.0, -40.0, f32::NAN].iter().cycle()) {
                    *sample = *loud;
                }
            });
        }
        stream.close();
        drop(clock);
        let played: Vec<f32> = fake
            .take_played(&device)
            .into_iter()
            .flat_map(|played| played.samples)
            .collect();
        let peak = played
            .iter()
            .fold(0f32, |peak, sample| peak.max(sample.abs()));
        assert_eq!(peak, loudest);
        assert!(played.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn a_client_without_a_signal_opens_no_microphone() {
        let fake = Fake::new(1);
        let device = fake.add(Direction::Capture, "one", Spec::default());
        let clock = fake.follow_real_time().unwrap();
        let backend = Arc::new(Injecting {
            real: fake.clone(),
            link: None,
            ticks,
            loudest: 0.0,
        });
        let config = StreamConfig {
            device: Selection::Fixed(device.clone()),
            ..StreamConfig::default()
        };
        let (driver, _reader) = capture(backend, config, |_| ());
        let stream = driver.spawn().unwrap();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(fake.opened(&device), 0);
        stream.close();
        drop(clock);
    }

    #[test]
    fn what_cannot_be_replaced_becomes_silence_and_is_told() {
        let (link, heard) = read(30, 60);
        let (count, refused) = link.counts();
        assert!(count == 30 && refused >= 20, "{count} {refused}");
        assert!(
            heard[40..]
                .iter()
                .all(|block| block.0.iter().all(|sample| *sample == 0.0))
        );
    }
}
