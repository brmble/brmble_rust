//! The rules of an audio thread: after the start nothing is allocated or freed, on either side of the
//! rings. Also when a device is replaced by another one.

use std::alloc::{GlobalAlloc, Layout as Memory, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use brmble_device::{
    AudioThread, Backend, Call, CaptureIn, Connect, DeviceId, DeviceInfo, Direction, Failure,
    Layout, Life, OpenRequest, PlaybackOut, Playing, Role, Running, SampleFormat, Selection,
    StreamConfig, StreamInfo, Time, Wake, capture, playback,
};

struct Counting;

thread_local! {
    /// Uses of the memory of this program by the current thread.
    static USES: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    let _ = USES.try_with(|uses| uses.set(uses.get() + 1));
}

// SAFETY: everything is passed on to the allocator of the system. Counting uses no memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Memory) -> *mut u8 {
        count();
        // SAFETY: the caller keeps the rules for this function, which are the same.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Memory) {
        count();
        // SAFETY: as above.
        unsafe { System.dealloc(memory, layout) }
    }

    unsafe fn realloc(&self, memory: *mut u8, layout: Memory, size: usize) -> *mut u8 {
        count();
        // SAFETY: as above.
        unsafe { System.realloc(memory, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Runs `work` and fails if it used the allocator.
fn without_memory<T>(work: impl FnOnce() -> T) -> T {
    let before = USES.get();
    let result = work();
    assert_eq!(USES.get(), before, "an audio thread used the allocator");
    result
}

/// A backend that hands the halves of the audio thread to the test.
#[derive(Default)]
struct Bare {
    rate: Mutex<u32>,
    capture: Mutex<Option<CaptureIn>>,
    playback: Mutex<Option<PlaybackOut>>,
}

struct Silent;

impl Running for Silent {
    fn failure(&self) -> Option<Failure> {
        None
    }
}

impl Bare {
    fn info(&self, device: &DeviceId) -> StreamInfo {
        let rate = *self.rate.lock().unwrap();
        StreamInfo {
            device: device.clone(),
            rate,
            layout: Layout {
                format: SampleFormat::I16,
                channels: 2,
            },
            // Long enough for a timer in playback.
            period: rate / 125,
            longest: rate / 125,
            default_period: rate / 100,
            buffer: rate / 50,
            latency: Time::ZERO,
            raw: false,
            realtime: false,
        }
    }
}

impl Backend for Bare {
    fn now(&self) -> Time {
        Time::ZERO
    }

    fn stamp(&self, time: Time) -> u64 {
        time.as_nanos() as u64
    }

    fn devices(&self, _: Direction) -> Result<Vec<DeviceInfo>, Failure> {
        Ok(Vec::new())
    }

    fn default_device(&self, _: Direction, _: Role) -> Result<Option<DeviceId>, Failure> {
        Ok(Some(DeviceId("bare".into())))
    }

    fn is_present(&self, _: Direction, _: &DeviceId) -> Result<bool, Failure> {
        Ok(true)
    }

    fn watch(&self, _: Arc<Wake>) -> Result<Box<dyn Send>, Failure> {
        Ok(Box::new(()))
    }

    fn open_capture(
        &self,
        request: &OpenRequest,
        connect: Connect<CaptureIn>,
        _: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        *self.capture.lock().unwrap() = Some(connect(&self.info(&request.device))?);
        Ok(Box::new(Silent))
    }

    fn open_playback(
        &self,
        request: &OpenRequest,
        connect: Connect<PlaybackOut>,
        _: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        *self.playback.lock().unwrap() = Some(connect(&self.info(&request.device))?);
        Ok(Box::new(Silent))
    }
}

/// Rates with and without a converter.
const RATES: [u32; 3] = [48_000, 44_100, 96_000];

#[test]
fn capture_uses_no_memory() {
    let backend = Arc::new(Bare::default());
    let (mut driver, mut reader) = capture(backend.clone(), StreamConfig::default(), |_| ());
    let stream = driver.handle();
    let bytes = vec![1; 4 * 5000];
    for (turn, rate) in RATES.into_iter().cycle().take(12).enumerate() {
        *backend.rate.lock().unwrap() = rate;
        stream.select(Selection::Default(Role::Voice));
        driver.step(Time::from_secs(turn as u64 * 10));
        let mut half = backend.capture.lock().unwrap().take().unwrap();
        let mut samples = 0;
        without_memory(|| {
            for round in 0..500 {
                let frames = [1, 48, 480, 1024, 1025, 5000][round % 6];
                let time = Time::from_millis(round as u64 * 5);
                let sound = (round % 5 != 0).then_some(&bytes[..frames * 4]);
                half.push(sound, frames, Some(time), time, u64::from(round == 100));
                assert!(reader.is_awake());
                reader.read(|piece| samples += piece.samples.len());
                let _ = (reader.clock(), reader.info(), reader.converter_delay());
            }
        });
        assert!(samples > 0);
        // More than fits, so that sound is lost.
        without_memory(|| {
            for _ in 0..100 {
                half.push(Some(&bytes), 5000, None, Time::from_secs(5), 0);
            }
        });
    }
    assert!(stream.stats().dropped > 0);
}

#[test]
fn playback_uses_no_memory() {
    let backend = Arc::new(Bare::default());
    let (mut driver, mut writer) = playback(backend.clone(), StreamConfig::default(), |_| ());
    let stream = driver.handle();
    let mut bytes = vec![0; 4 * 5000];
    for (turn, rate) in RATES.into_iter().cycle().take(12).enumerate() {
        *backend.rate.lock().unwrap() = rate;
        stream.select(Selection::Default(Role::Voice));
        driver.step(Time::from_secs(turn as u64 * 10));
        let mut half = backend.playback.lock().unwrap().take().unwrap();
        let (mut samples, mut holds) = (0, 0);
        half.when_filled(|| ());
        half.allow_hold();
        without_memory(|| {
            let mut position = half.before_start() as u64;
            let mut taken = 0;
            for round in 0..500u64 {
                // Now and then the engine is late, so that sound is missing.
                if round % 7 != 0 {
                    writer.fill(|out| {
                        out.fill(0.1);
                        samples += out.len();
                    });
                }
                // The device takes what it gets, and once this thread is 30 ms late.
                let late = u64::from(round >= 90) * 30;
                let now = Time::from_micros(taken * 1_000_000 / u64::from(rate) + late * 1_000);
                // First as a device does it: a round, and then what the engine delivers. After that
                // anything.
                let orderly = round < 60;
                let queued = if orderly {
                    0
                } else {
                    (round % 3) as usize * 100
                };
                let playing = Playing {
                    frame: position,
                    time: now,
                };
                let filled = if orderly {
                    round % 2 == 1
                } else {
                    round % 11 == 10
                };
                let call = if filled { Call::Filled } else { Call::Round };
                // Half of the time like a device with a buffer, half like one with callbacks.
                let frames = match round {
                    0..125 => half.plan(call, queued, None, now),
                    125..250 => half.plan(call, queued, Some(playing), now),
                    _ => [1, 480, 5000, 7][round as usize % 4],
                };
                half.write(&mut bytes[..frames * 4], queued, Some(playing), now);
                half.done(now);
                holds += u32::from(half.hold().is_some());
                half.release(now);
                position += frames as u64;
                taken += frames as u64;
                assert!(writer.is_awake() || call == Call::Filled);
                let _ = writer.heard_at();
                let _ = (writer.clock(), writer.info(), writer.level());
            }
        });
        assert!(samples > 0 && holds > 0);
    }
    assert!(stream.stats().missed > 0 && stream.stats().late > 0);
}

/// The first moments count too: saying that the device runs, and the first sound.
/// More after a shortage, and less again after a minute without one.
#[test]
fn the_way_back_after_a_shortage_uses_no_memory() {
    let backend = Arc::new(Bare::default());
    *backend.rate.lock().unwrap() = 48_000;
    let (mut driver, mut writer) = playback(backend.clone(), StreamConfig::default(), |_| ());
    driver.step(Time::ZERO);
    let mut half = backend.playback.lock().unwrap().take().unwrap();
    let mut bytes = vec![0; 4 * 5000];
    half.when_filled(|| ());
    let mut standing = half.before_start();
    let mut levels = [0; 3];
    without_memory(|| {
        // Rounds of 8 ms, 70 s in all.
        for round in 0..8_750 {
            let now = Time::from_millis(8 * round);
            standing = usize::saturating_sub(standing, 384);
            for call in [Call::Round, Call::Filled] {
                let frames = half.plan(call, standing, None, now);
                half.write(&mut bytes[..frames * 4], standing, None, now);
                half.done(now);
                standing += frames;
                if call == Call::Round && !(100..103).contains(&round) {
                    writer.fill(|out| out.fill(0.1));
                }
            }
            match round {
                99 => levels[0] = writer.level(),
                200 => levels[1] = writer.level(),
                _ => levels[2] = writer.level(),
            }
        }
    });
    assert_eq!(levels, [384, 768, 384]);
    assert!(driver.handle().stats().underruns > 0);
}

#[test]
fn the_start_uses_no_memory() {
    let backend = Arc::new(Bare::default());
    *backend.rate.lock().unwrap() = 48_000;
    for _ in 0..50 {
        let (mut driver, _reader) = capture(backend.clone(), StreamConfig::default(), |_| ());
        driver.step(Time::ZERO);
        let mut half = backend.capture.lock().unwrap().take().unwrap();
        let bytes = vec![1; 4 * 480];
        let used = Arc::new(AtomicU64::new(u64::MAX));
        let theirs = used.clone();
        let body = move |life: &Life| {
            assert!(life.may_start());
            let before = USES.get();
            life.has_started();
            while !life.must_stop() {
                half.push(Some(&bytes), 480, None, Time::ZERO, 0);
            }
            theirs.store(USES.get() - before, Ordering::Relaxed);
            Ok(())
        };
        let limit = Time::from_secs(20);
        let stream = AudioThread::start(limit, || (), Arc::new(Wake::new()), body).unwrap();
        std::thread::sleep(Time::from_millis(1));
        drop(stream);
        assert_eq!(used.load(Ordering::Relaxed), 0);
    }
}

/// Without this the tests above could pass because nothing is counted.
#[test]
#[should_panic(expected = "an audio thread used the allocator")]
fn the_count_works() {
    without_memory(|| drop(std::hint::black_box(Box::new(1))));
}
