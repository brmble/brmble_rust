//! An imagined computer with audio devices and a clock that only moves when a test says so.
//!
//! It runs the same code as a real device: a [`Driver`](crate::Driver) opens it, the audio thread's
//! half converts and counts, and the engine side reads and writes. Only the threads are missing. A
//! test moves the clock with [`Fake::advance`], and everything that is due happens in order. The
//! same seed gives the same result, bit for bit.
//!
//! Devices can have a clock that is off, blocks of any size, and audio threads that wake up late.
//! They can disappear, change, be busy, or lose the whole audio service.
//!
//! [`Fake::follow_real_time`] makes the clock run by itself. Then a whole program runs on it with all
//! of its threads, with sound from anywhere, on a computer without a sound card.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::Time;
use crate::backend::{
    Backend, Connect, Connection, DeviceId, DeviceInfo, Direction, Failure, Kind, OpenRequest,
    Periods, Role, Running, StreamInfo, frames_to_time,
};
use crate::capture::CaptureIn;
use crate::playback::{Call, PlaybackOut, Playing};
use crate::prepare::{Shorten, shorten};
use crate::sample::{Layout, SampleFormat};
use crate::wake::Wake;

/// How a device asks for sound or gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounds {
    /// It has a buffer and a period, as on Windows.
    Period,
    /// It calls with any number of frames between these, as phones do.
    Any(u32, u32),
}

/// What a device can do.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub rate: u32,
    pub layout: Layout,
    pub periods: Periods,
    /// Frames in the buffer of the device, or more if the period needs it.
    pub buffer: u32,
    pub rounds: Rounds,
    /// How far the clock of the device is off, in parts per million.
    pub ppm: f64,
    /// Every wake-up of the audio thread is late by a random time up to this.
    pub jitter: Duration,
    /// Delay between the buffer and the outside.
    pub latency: Duration,
    /// The time that a loudspeaker gives with its position is off by a random time up to this.
    pub wobble: Duration,
    /// The time stamp of a microphone packet is that of its end, not of its first sample. Windows does
    /// this with a USB microphone (measured), although it documents the other. If it is not, the
    /// sound begins about five packets later, see [`CaptureIn::push`].
    pub stamps_end: bool,
    /// How long a device with a period needs to change it, after a stream starts that asks for less.
    pub changes: Duration,
    /// The sound of a stream that starts before that change is complete is heard this much later, for
    /// as long as it runs. Windows did this with 8 ms (measured on a USB device).
    pub extra: Duration,
    /// How long it keeps the short period after the last stream that asked for it. On Windows about
    /// 10 s (seen in the times of the runs).
    pub lingers: Duration,
    /// The audio thread hears how long the rounds are, this much after the first one of another length. As
    /// with PulseAudio, which is asked then. Windows never says it.
    pub tells: Option<Duration>,
    /// It never gives a position, as PulseAudio. Only for a loudspeaker. The latency that it tells is then
    /// until the end of the round that it takes, and not until the start.
    pub blind: bool,
    pub connection: Connection,
}

impl Default for Spec {
    /// A device as on the PC that official Mumble was measured on: a period of 10 ms by default
    /// and 3 ms at best, with a buffer of 22 ms.
    fn default() -> Self {
        Self {
            rate: 48_000,
            layout: Layout {
                format: SampleFormat::F32,
                channels: 2,
            },
            periods: Periods {
                default: 480,
                step: 16,
                shortest: 144,
                longest: 480,
            },
            buffer: 1056,
            rounds: Rounds::Period,
            ppm: 0.0,
            jitter: Duration::ZERO,
            latency: Duration::from_millis(1),
            wobble: Duration::ZERO,
            stamps_end: true,
            changes: Duration::ZERO,
            extra: Duration::ZERO,
            lingers: Duration::from_secs(10),
            tells: None,
            blind: false,
            connection: Connection::BuiltIn,
        }
    }
}

/// What came out of a loudspeaker while one stream was open.
#[derive(Debug, Clone, PartialEq)]
pub struct Played {
    /// When the first sample was heard.
    pub start: Time,
    /// Frames per second, as measured by a perfect clock.
    pub rate: f64,
    /// The first channel, including the silence where the device had nothing to play.
    pub samples: Vec<f32>,
    /// Frames for which the device had nothing to play.
    pub starved: u64,
}

impl Played {
    /// When the sample at `index` was heard.
    pub fn time(&self, index: usize) -> Time {
        self.start + Duration::from_secs_f64(index as f64 / self.rate)
    }
}

/// The sound in the room of a microphone at a time in seconds.
type Room = Arc<dyn Fn(f64) -> f32 + Send + Sync>;

/// While the clock follows the real one, that is looked at least this often.
const LOOK: Duration = Duration::from_millis(1);

/// A period below the default that streams have asked for.
#[derive(Clone, Copy)]
struct Short {
    period: u32,
    from: Time,
    /// Known when nobody needs it any more.
    until: Option<Time>,
}

struct Device {
    info: DeviceInfo,
    spec: Spec,
    present: bool,
    refuses: Option<Failure>,
    /// Another program has fixed the period: the shortest round and the longest.
    fixed: Option<(u32, u32)>,
    short: Option<Short>,
    /// Silent streams that are open, and all that ever were.
    silences: (u32, u64),
    opening: Option<Box<dyn FnOnce() + Send>>,
    room: Room,
    /// The next wake-up of the audio thread is late by this much more.
    late: Duration,
    timer_late: Duration,
    filled_late: Duration,
    opened: u64,
    played: Vec<Played>,
    /// Samples of each that [`Fake::take_heard`] gave already.
    given: Vec<u64>,
}

impl Device {
    /// The period that the device works with, in frames.
    fn period(&self, now: Time) -> u32 {
        let short = self
            .short
            .filter(|short| short.from <= now && short.until.is_none_or(|until| now < until));
        let usual = short.map_or(self.spec.periods.default, |short| short.period);
        self.fixed.map_or(usual, |(_, most)| most)
    }

    /// A stream starts that asks for this period. Returns whether the device still has to change.
    fn ask(&mut self, period: u32, now: Time) -> bool {
        let changes = period < self.period(now);
        let known = self
            .short
            .filter(|short| short.until.is_none_or(|until| now < until));
        let from = match known {
            Some(short) if short.period <= period => short.from,
            _ => now + self.spec.changes,
        };
        if period < self.spec.periods.default {
            let period = known.map_or(period, |short| short.period.min(period));
            self.short = Some(Short {
                period,
                from,
                until: None,
            });
        }
        changes
    }
}

enum End {
    Capture {
        half: CaptureIn,
        /// Packets that wait for the audio thread: first frame, length, lost before, and the frame
        /// that the time stamp belongs to.
        packets: VecDeque<(u64, u32, u64, u64)>,
        lost: u64,
    },
    Playback {
        half: Box<PlaybackOut>,
        queue: VecDeque<f32>,
        /// Frames of the stream that the device took before this round, and in it.
        taken: (u64, u64),
        /// The entry in `played`.
        played: usize,
    },
}

struct Stream {
    number: u64,
    device: usize,
    info: StreamInfo,
    rate: f64,
    start: Time,
    /// Frames of the device at the start of the last round and at its end.
    begun: u64,
    frames: u64,
    /// Length of the next round.
    round: u32,
    /// How much later everything is heard, because of the moment that the stream started.
    extra: Duration,
    /// When the audio thread runs, if the device has called it.
    wakes: Option<Time>,
    /// When it runs because the playout thread has delivered.
    filled: Option<Time>,
    /// When its timer ends.
    held: Option<Time>,
    /// The longest round that it knows of, and when it hears that this is another one now.
    known: u32,
    told: Option<Time>,
    /// See [`Spec::blind`].
    blind: bool,
    /// See [`Spec::latency`]. What the device tells about it is in `info`.
    latency: Duration,
    end: End,
    failure: Option<Failure>,
    wake: Arc<Wake>,
    bytes: Vec<u8>,
}

struct Inner {
    now: Time,
    /// The clock follows the real one, which showed this when it was that.
    real: Option<(Instant, Time)>,
    random: u64,
    service: bool,
    devices: Vec<Device>,
    defaults: [[Option<DeviceId>; 2]; 2],
    watchers: Vec<(u64, Arc<Wake>)>,
    streams: Vec<Stream>,
    numbers: u64,
}

/// The imagined computer. All methods take `&self`, so that a test can keep one [`Arc`] and give
/// another to a driver.
pub struct Fake {
    inner: Arc<Mutex<Inner>>,
    /// Has a lock of its own, so that nobody who holds the other one makes the thread look asleep.
    rest: Mutex<Sleep>,
}

/// How well the thread of [`Fake::follow_real_time`] wakes up.
#[derive(Default)]
struct Sleep {
    /// Set while it sleeps: when it has to be awake. What is late from then on was not told yet.
    until: Option<Instant>,
    longest: Duration,
}

impl Sleep {
    fn ends(&mut self, now: Instant) {
        self.look(now);
        self.until = None;
    }

    fn look(&mut self, now: Instant) {
        let late = self.until.map(|until| now.saturating_duration_since(until));
        self.longest = self.longest.max(late.unwrap_or_default());
    }

    /// The longest since the last time. If it still sleeps, the rest counts for the next time.
    fn take(&mut self, now: Instant) -> Duration {
        self.look(now);
        self.until = self.until.map(|until| until.max(now));
        std::mem::take(&mut self.longest)
    }
}

fn lock(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Fake {
    /// A computer without devices. `seed` decides everything that is random.
    pub fn new(seed: u64) -> Arc<Self> {
        let inner = Inner {
            now: Duration::from_secs(1),
            real: None,
            random: seed,
            service: true,
            devices: Vec::new(),
            defaults: [[None, None], [None, None]],
            watchers: Vec::new(),
            streams: Vec::new(),
            numbers: 0,
        };
        Arc::new(Self {
            inner: Arc::new(Mutex::new(inner)),
            rest: Mutex::default(),
        })
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    /// Plugs in a new device. It does not become the default by itself.
    ///
    /// # Panics
    ///
    /// If there is one with that name, also in the other direction.
    pub fn add(&self, direction: Direction, name: &str, spec: Spec) -> DeviceId {
        let id = DeviceId(format!("fake:{name}"));
        let mut inner = self.inner();
        let is_new = inner.devices.iter().all(|device| device.info.id != id);
        assert!(is_new, "two devices with the name {name}");
        inner.devices.push(Device {
            info: DeviceInfo {
                id: id.clone(),
                name: name.into(),
                direction,
                kind: Kind::Unknown,
                connection: spec.connection,
            },
            spec,
            present: true,
            refuses: None,
            fixed: None,
            short: None,
            silences: (0, 0),
            opening: None,
            room: Arc::new(|_| 0.0),
            late: Duration::ZERO,
            timer_late: Duration::ZERO,
            filled_late: Duration::ZERO,
            opened: 0,
            played: Vec::new(),
            given: Vec::new(),
        });
        inner.report();
        id
    }

    /// Makes a device the default for every role, or none.
    pub fn set_default(&self, direction: Direction, device: Option<&DeviceId>) {
        for role in [Role::Voice, Role::Media] {
            self.set_default_for(direction, role, device);
        }
    }

    pub fn set_default_for(&self, direction: Direction, role: Role, device: Option<&DeviceId>) {
        let mut inner = self.inner();
        inner.defaults[direction as usize][role as usize] = device.cloned();
        inner.report();
    }

    pub fn unplug(&self, device: &DeviceId) {
        let mut inner = self.inner();
        let index = inner.index(device);
        inner.devices[index].present = false;
        // Windows says the same for a device that is gone and one that has changed.
        inner.end(index, Failure::Changed);
        inner.report();
    }

    pub fn plug_in(&self, device: &DeviceId) {
        let mut inner = self.inner();
        let index = inner.index(device);
        inner.devices[index].present = true;
        inner.report();
    }

    /// Gives a device other abilities, as when the user changes its format. Streams on it end.
    pub fn change(&self, device: &DeviceId, change: impl FnOnce(&mut Spec)) {
        let mut inner = self.inner();
        let index = inner.index(device);
        change(&mut inner.devices[index].spec);
        inner.end(index, Failure::Changed);
    }

    /// Makes a device refuse new streams, and ends those that run. With [`Failure::Busy`] this is
    /// another program that takes the device for itself. The system reports neither.
    pub fn refuse(&self, device: &DeviceId, why: Option<Failure>) {
        let mut inner = self.inner();
        let index = inner.index(device);
        inner.devices[index].refuses = why;
        if why.is_some() {
            inner.end(index, Failure::Changed);
        }
    }

    /// Another program makes the device work with this period from the next round, or it ends. Nobody
    /// is told.
    pub fn fix_period(&self, device: &DeviceId, period: Option<u32>) {
        self.vary_period(device, period.map(|period| (period, period)));
    }

    /// Like [`Fake::fix_period`], but every round has another length between these two. What a program
    /// sees of PulseAudio is like that.
    pub fn vary_period(&self, device: &DeviceId, rounds: Option<(u32, u32)>) {
        let mut inner = self.inner();
        let index = inner.index(device);
        inner.devices[index].fixed = rounds;
    }

    /// Stops or starts the audio service. Nobody is told that it is back.
    pub fn set_service(&self, runs: bool) {
        let mut inner = self.inner();
        inner.service = runs;
        if !runs {
            for index in 0..inner.devices.len() {
                inner.end(index, Failure::NoService);
            }
            inner.watchers.clear();
        }
    }

    /// Does something while the device is being opened next, before it starts.
    pub fn while_opening(&self, device: &DeviceId, act: impl FnOnce() + Send + 'static) {
        let mut inner = self.inner();
        let index = inner.index(device);
        inner.devices[index].opening = Some(Box::new(act));
    }

    /// The audio threads of this device do not run for `duration`, once.
    pub fn delay(&self, device: &DeviceId, duration: Duration) {
        let mut inner = self.inner();
        let index = inner.index(device);
        inner.devices[index].late = duration;
    }

    /// The next timer that an audio thread of this device waits for ends this much later, once.
    pub fn delay_timer(&self, device: &DeviceId, duration: Duration) {
        let mut inner = self.inner();
        let index = inner.index(device);
        inner.devices[index].timer_late = duration;
    }

    /// An audio thread of this device sees this much later that the playout thread has delivered,
    /// once. If the device takes its next round before that, it sees both at the same time.
    pub fn delay_filled(&self, device: &DeviceId, duration: Duration) {
        let mut inner = self.inner();
        let index = inner.index(device);
        inner.devices[index].filled_late = duration;
    }

    /// The computer sleeps. The clock goes on, the devices do not. Afterwards streams end with
    /// `then`, or go on if that is nothing.
    pub fn sleep(&self, duration: Duration, then: Option<Failure>) {
        let mut inner = self.inner();
        inner.now += duration;
        for stream in &mut inner.streams {
            stream.start += duration;
            stream.wakes = stream.wakes.map(|time| time + duration);
            stream.filled = stream.filled.map(|time| time + duration);
            stream.held = stream.held.map(|time| time + duration);
        }
        if let Some(why) = then {
            for index in 0..inner.devices.len() {
                inner.end(index, why);
            }
        }
    }

    /// What a microphone hears at a time in seconds. It is asked for each sample once.
    pub fn set_room(&self, device: &DeviceId, room: impl Fn(f64) -> f32 + Send + Sync + 'static) {
        let mut inner = self.inner();
        let index = inner.index(device);
        inner.devices[index].room = Arc::new(room);
    }

    /// Takes what a loudspeaker has played since the last time, also while a stream is open on it.
    pub fn take_heard(&self, device: &DeviceId) -> Vec<Played> {
        let mut inner = self.inner();
        let index = inner.index(device);
        let device = &mut inner.devices[index];
        device.given.resize(device.played.len(), 0);
        let mut heard = Vec::new();
        for (played, given) in device.played.iter_mut().zip(&mut device.given) {
            let new = Played {
                start: played.start + Duration::from_secs_f64(*given as f64 / played.rate),
                rate: played.rate,
                samples: std::mem::take(&mut played.samples),
                starved: std::mem::take(&mut played.starved),
            };
            *given += new.samples.len() as u64;
            if !new.samples.is_empty() {
                heard.push(new);
            }
        }
        heard
    }

    /// Takes everything that a loudspeaker has played, one entry for each time it was opened. Only
    /// call it when no stream is open on it.
    pub fn take_played(&self, device: &DeviceId) -> Vec<Played> {
        let mut inner = self.inner();
        let index = inner.index(device);
        assert!(
            inner.streams.iter().all(|stream| stream.device != index),
            "still playing"
        );
        inner.devices[index].given.clear();
        std::mem::take(&mut inner.devices[index].played)
    }

    /// How often a device was opened, also when that failed because it refused.
    pub fn opened(&self, device: &DeviceId) -> u64 {
        let inner = self.inner();
        inner.devices[inner.index(device)].opened
    }

    /// How often a silent stream went first to change the period.
    pub fn silences(&self, device: &DeviceId) -> u64 {
        let inner = self.inner();
        inner.devices[inner.index(device)].silences.1
    }

    /// Whether a stream is open on this device now.
    pub fn is_open(&self, device: &DeviceId) -> bool {
        let inner = self.inner();
        let index = inner.index(device);
        let mut streams = inner.streams.iter();
        streams.any(|stream| stream.device == index && stream.failure.is_none())
    }

    /// When something happens next, if a device is open.
    pub fn next(&self) -> Option<Time> {
        self.inner().next().map(|(time, _)| time)
    }

    /// Moves the clock to `time`. Everything that is due before it happens, each at its own time.
    pub fn advance(&self, time: Time) {
        let mut inner = self.inner();
        while let Some((due, index)) = inner.next().filter(|(due, _)| *due <= time) {
            inner.now = inner.now.max(due);
            inner.happen(index);
        }
        inner.now = inner.now.max(time);
    }

    /// Lets the clock run by itself, until the result is dropped. A thread then does the work of all
    /// audio threads. When it is late, the devices keep their pace and notice.
    ///
    /// Do not call [`Fake::advance`] or [`Fake::sleep`] in the meantime.
    ///
    /// Neither this thread nor those of a call on it get the priority of an audio thread, because tests
    /// must not disturb the real sound of the computer. When it is busy, everything here is late.
    pub fn follow_real_time(self: &Arc<Self>) -> std::io::Result<RealTime> {
        let mut inner = self.inner();
        inner.real = Some((Instant::now(), inner.now));
        drop(inner);
        self.rest().until = Some(Instant::now());
        let stop = Arc::new(AtomicBool::new(false));
        let (fake, stopped) = (self.clone(), stop.clone());
        let thread = thread::Builder::new()
            .name("fake-audio".into())
            .spawn(move || {
                fake.rest().ends(Instant::now());
                while !stopped.load(Ordering::Relaxed) {
                    let mut inner = fake.inner();
                    inner.catch_up();
                    let next = inner.next().map(|(time, _)| time);
                    let pause = next.map_or(LOOK, |next| next.saturating_sub(inner.clock()));
                    drop(inner);
                    // Often, because a stream can be opened meanwhile.
                    fake.rest().until = Some(Instant::now() + pause.min(LOOK));
                    thread::sleep(pause.min(LOOK));
                    fake.rest().ends(Instant::now());
                }
            })?;
        Ok(RealTime {
            fake: self.clone(),
            stop,
            thread: Some(thread),
        })
    }
}

impl Fake {
    /// How much too late the thread of [`Fake::follow_real_time`] woke up at most, since the last time
    /// that somebody asked, also if it still sleeps. That is only the fault of this computer: no work of any
    /// device is in it.
    pub fn take_overslept(&self) -> Duration {
        self.rest().take(Instant::now())
    }

    fn rest(&self) -> MutexGuard<'_, Sleep> {
        self.rest.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// While this exists, the clock of a [`Fake`] follows the real one.
pub struct RealTime {
    fake: Arc<Fake>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for RealTime {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // A panic there was already reported by the thread itself.
            let _ = thread.join();
        }
        let mut inner = self.fake.inner();
        inner.now = inner.clock();
        inner.real = None;
    }
}

impl Inner {
    fn clock(&self) -> Time {
        let real = self.real.map(|(start, then)| then + start.elapsed());
        real.map_or(self.now, |real| real.max(self.now))
    }

    /// Does what is due by now, if the clock follows the real one.
    fn catch_up(&mut self) {
        if self.real.is_none() {
            return;
        }
        let now = self.clock();
        while let Some((_, index)) = self.next().filter(|(due, _)| *due <= now) {
            // The audio thread runs now, also if it should have run before.
            self.now = self.clock();
            self.happen(index);
        }
        self.now = self.clock();
    }

    fn index(&self, device: &DeviceId) -> usize {
        let mut devices = self.devices.iter();
        devices
            .position(|known| known.info.id == *device)
            .expect("no such device")
    }

    /// A stream on this device has ended.
    fn leave(&mut self, device: usize) {
        let used = self.streams.iter().any(|stream| stream.device == device);
        let used = used || self.devices[device].silences.0 > 0;
        let until = (!used).then_some(self.now + self.devices[device].spec.lingers);
        if let Some(short) = &mut self.devices[device].short {
            short.until = until;
        }
    }

    fn report(&self) {
        for (_, wake) in &self.watchers {
            wake.call();
        }
    }

    fn end(&mut self, device: usize, why: Failure) {
        for stream in &mut self.streams {
            if stream.device == device && stream.failure.is_none() {
                stream.failure = Some(why);
                stream.wake.call();
            }
        }
    }

    /// The playout thread has delivered sound for this stream.
    fn filled(&mut self, number: u64) {
        self.catch_up();
        let random = self.random();
        let now = self.now;
        let mut streams = self.streams.iter_mut();
        if let Some(stream) = streams.find(|stream| stream.number == number) {
            let device = &mut self.devices[stream.device];
            let late = device.spec.jitter.mul_f64(random);
            if stream.filled.is_none() {
                stream.filled = Some(now + late + std::mem::take(&mut device.filled_late));
            }
        }
        self.catch_up();
    }

    /// From 0 to 1, without 1.
    fn random(&mut self) -> f64 {
        // SplitMix64.
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.random;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn round(&mut self, info: &StreamInfo, rounds: Rounds, fixed: Option<(u32, u32)>) -> u32 {
        let (least, most) = match (rounds, fixed) {
            (Rounds::Any(least, most), _) => (least, most),
            (Rounds::Period, Some((least, most))) if least < most => (least, most),
            (Rounds::Period, Some((_, most))) => return most,
            (Rounds::Period, None) => return info.longest,
        };
        least + (self.random() * f64::from(most - least + 1)) as u32
    }

    /// The next thing that happens: when, and to which stream.
    fn next(&self) -> Option<(Time, usize)> {
        let running = self.streams.iter().enumerate();
        running
            .filter(|(_, stream)| stream.failure.is_none())
            .map(|(index, stream)| {
                let times = [
                    Some(stream.round_ends()),
                    stream.wakes,
                    stream.filled,
                    stream.held,
                    stream.told,
                ];
                (
                    times.into_iter().flatten().min().unwrap_or(Time::MAX),
                    index,
                )
            })
            .min()
    }

    fn happen(&mut self, index: usize) {
        let now = self.now;
        let stream = &self.streams[index];
        // At the same moment the device comes before its audio thread.
        if stream.round_ends() <= now {
            let device = stream.device;
            let (rounds, fixed) = (self.devices[device].spec.rounds, self.devices[device].fixed);
            let info = stream.info.clone();
            let next = self.round(&info, rounds, fixed);
            let late = self.devices[device].spec.jitter.mul_f64(self.random());
            let device = &mut self.devices[device];
            let stream = &mut self.streams[index];
            let (least, longest) = fixed.unwrap_or((info.longest, info.longest));
            if stream.known != longest && (least..=longest).contains(&stream.round) {
                stream.known = longest;
                stream.told = device.spec.tells.map(|tells| now + tells);
            }
            stream.tick(device, rounds, next);
            // Several calls before the thread runs count as one.
            if stream.wakes.is_none() {
                stream.wakes = Some(now + late + std::mem::take(&mut device.late));
            }
        } else {
            let device = &self.devices[stream.device];
            let (rounds, room) = (device.spec.rounds, device.room.clone());
            let (wobble, jitter) = (device.spec.wobble, device.spec.jitter);
            let wobble = wobble.mul_f64(self.random());
            let late = jitter.mul_f64(self.random());
            let held = self.streams[index].held;
            let stream = &mut self.streams[index];
            if stream.told.is_some_and(|time| time <= now) {
                stream.told = None;
                if let End::Playback { half, .. } = &mut stream.end {
                    let latency =
                        told_latency(stream.latency, stream.blind, stream.known, stream.info.rate);
                    half.set_rounds(stream.known, latency);
                    stream.filled = Some(now);
                }
            }
            stream.run(now, rounds, &room, wobble, late);
            // A new timer.
            if let (None, Some(ends)) = (held, &mut stream.held) {
                *ends += std::mem::take(&mut self.devices[stream.device].timer_late);
            }
        }
    }

    fn open(
        &mut self,
        direction: Direction,
        request: &OpenRequest,
        wake: Arc<Wake>,
        connect: impl FnOnce(&StreamInfo, &mut Device, Time) -> Result<End, Failure>,
    ) -> Result<u64, Failure> {
        self.catch_up();
        let result = self.try_open(direction, request, wake.clone(), connect);
        if result.is_err() {
            // Not needed, but a backend may do it, and it must do no harm.
            wake.call();
        }
        result
    }

    fn try_open(
        &mut self,
        direction: Direction,
        request: &OpenRequest,
        wake: Arc<Wake>,
        connect: impl FnOnce(&StreamInfo, &mut Device, Time) -> Result<End, Failure>,
    ) -> Result<u64, Failure> {
        if !self.service {
            return Err(Failure::NoService);
        }
        let mut devices = self.devices.iter();
        let index = devices.position(|known| known.info.id == request.device && known.present);
        let index = index.ok_or(Failure::NoDevice)?;
        let device = &mut self.devices[index];
        if device.info.direction != direction {
            return Err(Failure::WrongDirection);
        }
        device.opened += 1;
        if let Some(why) = device.refuses {
            return Err(why);
        }
        if let Some(act) = device.opening.take() {
            act();
        }
        let spec = device.spec.clone();
        let period = match spec.rounds {
            Rounds::Period => spec.periods.choose(request),
            Rounds::Any(_, most) => most,
        };
        let info = StreamInfo {
            device: request.device.clone(),
            rate: spec.rate,
            layout: spec.layout,
            period,
            longest: period,
            default_period: spec.periods.default.max(period),
            buffer: spec.buffer.max(period),
            latency: told_latency(spec.latency, spec.blind, period, spec.rate),
            raw: false,
            realtime: true,
        };
        let end = connect(&info, device, self.now)?;
        let blind = spec.blind;
        let mut extra = Duration::ZERO;
        if spec.rounds == Rounds::Period && device.ask(info.period, self.now) {
            extra = spec.extra;
        }
        if let End::Playback { played, .. } = &end {
            device.played[*played].start += extra;
        }
        let fixed = self.devices[index].fixed;
        let round = self.round(&info, spec.rounds, fixed);
        self.numbers += 1;
        self.streams.push(Stream {
            number: self.numbers,
            device: index,
            rate: f64::from(spec.rate) * (1.0 + spec.ppm * 1e-6),
            start: self.now,
            begun: 0,
            frames: 0,
            round,
            extra,
            wakes: None,
            filled: None,
            held: None,
            known: info.longest,
            told: None,
            blind,
            latency: spec.latency,
            end,
            failure: None,
            wake,
            bytes: Vec::new(),
            info,
        });
        Ok(self.numbers)
    }
}

/// What a device with this latency says about it when it takes `round` frames at a time, see [`Spec::blind`].
fn told_latency(latency: Duration, blind: bool, round: u32, rate: u32) -> Duration {
    let covered = if blind { round } else { 0 };
    latency + frames_to_time(covered.into(), rate)
}

impl Stream {
    /// When the frame with this number passes the device.
    fn time(&self, frame: u64) -> Time {
        self.start + Duration::from_secs_f64(frame as f64 / self.rate)
    }

    /// A microphone is called when a round is complete, a loudspeaker when the next one begins.
    fn round_ends(&self) -> Time {
        match self.end {
            End::Capture { .. } => self.time(self.frames + u64::from(self.round)),
            End::Playback { .. } => self.time(self.frames),
        }
    }

    /// The device has recorded or takes a round.
    fn tick(&mut self, device: &mut Device, rounds: Rounds, next: u32) {
        match &mut self.end {
            End::Capture { packets, lost, .. } => {
                let waiting: u32 = packets.iter().map(|packet| packet.1).sum();
                if waiting + self.round > self.info.buffer {
                    *lost += u64::from(self.round);
                } else {
                    let end = u64::from(self.round) * u64::from(device.spec.stamps_end);
                    let lost = std::mem::take(lost);
                    packets.push_back((self.frames, self.round, lost, self.frames + end));
                }
            }
            End::Playback {
                queue,
                taken,
                played,
                ..
            } => {
                let found = queue.len().min(self.round as usize);
                let silence = self.round as usize - found;
                let played = &mut device.played[*played];
                played.samples.extend(queue.drain(..found));
                played.samples.resize(played.samples.len() + silence, 0.0);
                // Without a buffer the first call only asks for the first sound.
                if rounds == Rounds::Period || self.frames > 0 {
                    played.starved += silence as u64;
                }
                *taken = (taken.0 + taken.1, found as u64);
            }
        }
        self.begun = self.frames;
        self.frames += u64::from(self.round);
        self.round = next;
    }

    /// The audio thread runs.
    fn run(&mut self, now: Time, rounds: Rounds, room: &Room, wobble: Duration, late: Duration) {
        // Both can be due. Then the round comes first, as on Windows.
        let call = if self.wakes.is_some_and(|time| time <= now) {
            self.wakes = None;
            Call::Round
        } else if self.filled.is_some_and(|time| time <= now) {
            self.filled = None;
            Call::Filled
        } else {
            self.held = None;
            if let End::Playback { half, .. } = &mut self.end {
                half.release(now);
            }
            return;
        };
        let (start, rate) = (self.start, self.rate);
        let layout = self.info.layout;
        let size = layout.frame_bytes();
        match &mut self.end {
            End::Capture { half, packets, .. } => {
                while let Some((first, frames, lost, stamped)) = packets.pop_front() {
                    let time = |frame: u64| start.as_secs_f64() + (first + frame) as f64 / rate;
                    let sound: Vec<f32> = (0..frames).map(|n| room(time(n.into()))).collect();
                    self.bytes.resize(sound.len() * size, 0);
                    // All channels hear the same, so that the average is the sound itself.
                    let mono = Layout {
                        channels: 1,
                        ..layout
                    };
                    let one = mono.frame_bytes();
                    for (sample, frame) in sound.iter().zip(self.bytes.chunks_exact_mut(size)) {
                        for channel in frame.chunks_exact_mut(one) {
                            mono.spread(&[*sample], channel, f32::INFINITY);
                        }
                    }
                    let time = start + Duration::from_secs_f64(stamped as f64 / rate);
                    half.push(Some(&self.bytes), frames as usize, Some(time), now, lost);
                }
            }
            End::Playback {
                half, queue, taken, ..
            } => {
                // What the device took in a round is heard one latency later. When it has nothing to
                // play, its position stands still.
                let begun = Duration::from_secs_f64(self.begun as f64 / rate);
                let playing = (taken.0 + taken.1 > 0 && !self.blind).then_some(Playing {
                    frame: taken.0,
                    time: start + begun + self.latency + self.extra + wobble,
                });
                let count = match rounds {
                    Rounds::Period => {
                        let room = self.info.buffer as usize - queue.len();
                        half.plan(call, queue.len(), playing, now).min(room)
                    }
                    Rounds::Any(..) => self.round as usize,
                };
                self.bytes.resize(count * size, 0);
                half.write(&mut self.bytes, queue.len(), playing, now);
                half.done(now);
                if call == Call::Round {
                    self.held = half.hold().map(|hold| now + hold + late);
                }
                for frame in self.bytes.chunks_exact(size) {
                    // Any other channel must be equal or silent, but a test for that is elsewhere.
                    let mut sample = [0.0];
                    let first = &frame[..layout.format.bytes()];
                    let mono = Layout {
                        channels: 1,
                        ..layout
                    };
                    mono.mix_down(first, &mut sample);
                    queue.push_back(sample[0]);
                }
            }
        }
    }
}

/// A loudspeaker that is about to be opened.
struct Prepared<'a> {
    fake: &'a Fake,
    request: &'a OpenRequest,
}

/// A stream that plays nothing, on the device with this index, and when it is heard.
struct Silence {
    inner: Arc<Mutex<Inner>>,
    device: usize,
    heard: Time,
}

impl Drop for Silence {
    fn drop(&mut self) {
        let mut inner = lock(&self.inner);
        inner.devices[self.device].silences.0 -= 1;
        inner.leave(self.device);
    }
}

impl Prepared<'_> {
    /// The device with its index, if a stream could open on it, and the period that it would get.
    fn find(&self, inner: &Inner) -> Option<(usize, u32)> {
        let mut devices = inner.devices.iter();
        let index = devices.position(|device| {
            let info = &device.info;
            info.id == self.request.device
                && info.direction == Direction::Playback
                && device.spec.rounds == Rounds::Period
                && device.present
                && device.refuses.is_none()
        })?;
        let period = inner.devices[index].spec.periods.choose(self.request);
        inner.service.then_some((index, period))
    }
}

impl Shorten for Prepared<'_> {
    type Silence = Silence;

    fn now(&self) -> Time {
        self.fake.inner().clock()
    }

    /// Everything else goes on, as on a real computer.
    fn pause(&self, duration: Duration) {
        if self.fake.inner().real.is_some() {
            thread::sleep(duration);
        } else {
            self.fake.advance(self.now() + duration);
        }
    }

    fn period(&self) -> Option<u32> {
        let inner = self.fake.inner();
        let (index, _) = self.find(&inner)?;
        Some(inner.devices[index].period(inner.now))
    }

    fn play_nothing(&self) -> Result<Silence, Failure> {
        let mut inner = self.fake.inner();
        inner.catch_up();
        let (index, period) = self.find(&inner).ok_or(Failure::NoDevice)?;
        let now = inner.now;
        let device = &mut inner.devices[index];
        device.ask(period, now);
        device.silences = (device.silences.0 + 1, device.silences.1 + 1);
        Ok(Silence {
            inner: self.fake.inner.clone(),
            device: index,
            heard: now + device.spec.latency,
        })
    }

    fn is_playing(&self, silence: &Silence) -> Result<bool, Failure> {
        Ok(silence.heard <= self.now())
    }
}

struct Open {
    inner: Arc<Mutex<Inner>>,
    number: u64,
}

impl Running for Open {
    fn failure(&self) -> Option<Failure> {
        let inner = lock(&self.inner);
        let mut streams = inner.streams.iter();
        streams.find(|stream| stream.number == self.number)?.failure
    }

    fn period(&self) -> Option<u32> {
        let inner = lock(&self.inner);
        let mut streams = inner.streams.iter();
        let stream = streams.find(|stream| stream.number == self.number)?;
        let device = &inner.devices[stream.device];
        match device.spec.rounds {
            Rounds::Period => Some(device.fixed.map_or(stream.info.longest, |(_, most)| most)),
            Rounds::Any(..) => None,
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let mut inner = lock(&self.inner);
        let mut streams = inner.streams.iter();
        if let Some(index) = streams.position(|stream| stream.number == self.number) {
            let stream = inner.streams.remove(index);
            inner.leave(stream.device);
        }
    }
}

struct Watch {
    inner: Arc<Mutex<Inner>>,
    number: u64,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut inner = lock(&self.inner);
        inner.watchers.retain(|(number, _)| *number != self.number);
    }
}

impl Backend for Fake {
    fn now(&self) -> Time {
        self.inner().clock()
    }

    fn stamp(&self, time: Time) -> u64 {
        time.as_nanos() as u64
    }

    fn devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, Failure> {
        let inner = self.inner();
        if !inner.service {
            return Err(Failure::NoService);
        }
        let devices = inner.devices.iter();
        let devices = devices.filter(|device| device.present && device.info.direction == direction);
        Ok(devices.map(|device| device.info.clone()).collect())
    }

    fn default_device(
        &self,
        direction: Direction,
        role: Role,
    ) -> Result<Option<DeviceId>, Failure> {
        let inner = self.inner();
        if !inner.service {
            return Err(Failure::NoService);
        }
        Ok(inner.defaults[direction as usize][role as usize].clone())
    }

    fn is_present(&self, direction: Direction, device: &DeviceId) -> Result<bool, Failure> {
        let inner = self.inner();
        if !inner.service {
            return Err(Failure::NoService);
        }
        match inner.devices.iter().find(|known| known.info.id == *device) {
            Some(known) if known.info.direction != direction => Err(Failure::WrongDirection),
            known => Ok(known.is_some_and(|known| known.present)),
        }
    }

    fn watch(&self, wake: Arc<Wake>) -> Result<Box<dyn Send>, Failure> {
        let mut inner = self.inner();
        if !inner.service {
            return Err(Failure::NoService);
        }
        inner.numbers += 1;
        let number = inner.numbers;
        inner.watchers.push((number, wake));
        Ok(Box::new(Watch {
            inner: self.inner.clone(),
            number,
        }))
    }

    fn open_capture(
        &self,
        request: &OpenRequest,
        connect: Connect<CaptureIn>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        let number = self
            .inner()
            .open(Direction::Capture, request, wake, |info, _, _| {
                Ok(End::Capture {
                    half: connect(info)?,
                    packets: VecDeque::new(),
                    lost: 0,
                })
            })?;
        Ok(Box::new(Open {
            inner: self.inner.clone(),
            number,
        }))
    }

    fn open_playback(
        &self,
        request: &OpenRequest,
        connect: Connect<PlaybackOut>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        let prepared = Prepared {
            fake: self,
            request,
        };
        let wanted = prepared.find(&self.inner()).map(|(_, period)| period);
        let _silence = wanted.and_then(|wanted| shorten(&prepared, wanted));
        let mut inner = self.inner();
        // The number that the stream is about to get.
        let number = inner.numbers + 1;
        let theirs = Arc::downgrade(&self.inner);
        let filled = move || {
            if let Some(inner) = theirs.upgrade() {
                lock(&inner).filled(number);
            }
        };
        let number = inner.open(Direction::Playback, request, wake, |info, device, now| {
            let mut half = connect(info)?;
            let mut queue = VecDeque::new();
            if device.spec.rounds == Rounds::Period {
                queue.resize(half.before_start().min(info.buffer as usize), 0.0);
                half.when_filled(filled);
                half.allow_hold();
            }
            device.played.push(Played {
                start: now + device.spec.latency,
                rate: f64::from(info.rate) * (1.0 + device.spec.ppm * 1e-6),
                samples: Vec::new(),
                starved: 0,
            });
            Ok(End::Playback {
                half: Box::new(half),
                queue,
                taken: (0, 0),
                played: device.played.len() - 1,
            })
        })?;
        Ok(Box::new(Open {
            inner: self.inner.clone(),
            number,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_sleep_counts_once_also_if_it_is_not_over() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let late = Duration::from_millis;
        let mut sleep = Sleep::default();
        assert_eq!(sleep.take(after(0)), late(0));
        sleep.until = Some(after(10));
        assert_eq!(sleep.take(after(5)), late(0));
        assert_eq!(sleep.take(after(60)), late(50));
        // Only what came after that.
        sleep.ends(after(67));
        assert_eq!(sleep.take(after(90)), late(7));
        // The longest one, and nothing while it is awake.
        for (until, end) in [(100, 103), (110, 121), (130, 130)] {
            sleep.until = Some(after(until));
            sleep.ends(after(end));
        }
        assert_eq!(sleep.take(after(200)), late(11));
        assert_eq!(sleep.take(after(300)), late(0));
    }

    /// Somebody else has the computer, so the thread waits, but it is awake.
    #[test]
    fn waiting_for_the_computer_is_no_sleep() {
        let fake = Fake::new(1);
        let begin = fake.now();
        let clock = fake.follow_real_time().unwrap();
        let start = Instant::now();
        let wait = || {
            assert!(start.elapsed() < Duration::from_secs(10), "it hangs");
            thread::sleep(Duration::from_micros(100));
        };
        // Takes the computer while the thread sleeps, not before its first round, and keeps it until that is
        // awake.
        let inner = loop {
            let inner = fake.inner();
            if inner.now > begin && fake.rest().until.is_some() {
                break inner;
            }
            drop(inner);
            wait();
        };
        while fake.rest().until.is_some() {
            wait();
        }
        fake.take_overslept();
        thread::sleep(Duration::from_millis(20));
        assert_eq!(fake.take_overslept(), Duration::ZERO);
        drop(inner);
        drop(clock);
    }
}
