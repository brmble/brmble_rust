//! Keeping a stream alive: which device to open, when to try again, and what to tell the caller.
//!
//! [`Driver`] decides. It reads no clock and starts no thread, so a test can run it on a virtual
//! clock. [`Driver::spawn`] gives it a thread of its own, with normal priority, for real devices.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::Time;
use crate::backend::{
    Backend, DeviceId, Direction, Failure, OpenRequest, Period, Processing, Role, Running,
    StreamInfo,
};
use crate::capture::{self, CaptureLink, CaptureReader};
use crate::caution::INCIDENT;
use crate::link::{Outbox, mailbox};
use crate::playback::{self, PlaybackLink, PlaybackWriter};
use crate::stats::{Counters, Stats, add};
use crate::wake::Wake;

/// First pause after a failure. Each further one is twice as long.
const RETRY: Duration = Duration::from_millis(50);
/// Longest pause, and also the time between two looks at a stream that runs.
const CHECK: Duration = Duration::from_secs(5);
/// Pause after the system reported a change, because those reports come in groups.
const SOON: Duration = Duration::from_millis(100);
/// Least time between two attempts when the caller chooses again and again, such as an event handler
/// that answers every failure with a choice.
const AGAIN: Duration = Duration::from_millis(100);
/// How long a new default device must stay the default, with the old one still there, before the
/// stream moves. When a headset is unplugged, the default can change before the headset is gone.
const SETTLE: Duration = Duration::from_secs(1);
/// A stream that ran this long was a success. Until then the pauses keep growing.
const STABLE: Duration = Duration::from_secs(5);
/// This many bad moments within this time ask for a longer period. What follows within [`INCIDENT`]
/// is still the same moment.
const BAD_MOMENTS: u32 = 3;
const BAD_TIME: Duration = Duration::from_secs(10);

/// Which device to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// The default device, also when the user makes another one the default.
    Default(Role),
    /// This device and no other.
    Fixed(DeviceId),
}

/// What to do when the default device disappears and the system offers another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhenLost {
    /// Stay silent until the device is back or the caller chooses, with [`Stream::select`]. A
    /// headset that is unplugged does not make the loudspeakers play.
    #[default]
    Wait,
    /// Go to the new default device.
    Follow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamConfig {
    pub device: Selection,
    /// Only for [`Selection::Default`]. A fixed device is always waited for.
    pub when_lost: WhenLost,
    pub period: Period,
    pub processing: Processing,
    /// Let the system turn down other programs while the stream is open.
    pub duck_others: bool,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            device: Selection::Default(Role::Voice),
            when_lost: WhenLost::default(),
            period: Period::default(),
            processing: Processing::default(),
            duck_others: false,
        }
    }
}

/// What happens after a stream stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// The stream tries again by itself.
    Retry,
    /// The device is gone. The stream starts again when it is back, or when the caller chooses
    /// another one.
    WaitForDevice,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Sound runs, for the first time or again. Rate and period can differ from before.
    Started(StreamInfo),
    /// There is no sound. Reported again only if the reason changes.
    Stopped {
        /// Nothing if there is no default device.
        device: Option<DeviceId>,
        why: Failure,
        next: Next,
    },
    /// The stream is about to go to another device, because the default changed. Never happens with
    /// [`Selection::Fixed`].
    Moving { from: DeviceId, to: DeviceId },
    /// The device is opened again with a longer period, because sound was lost.
    Slower { stretch: u32 },
    /// The device works with another period from now on, because another program needs it or no
    /// longer needs it. The sound goes on.
    Period(StreamInfo),
}

/// What a stream does now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Running(StreamInfo),
    Stopped {
        why: Failure,
        next: Next,
    },
    /// Not opened yet.
    Starting,
    Closed,
}

struct Shared {
    /// Wakes the driver: a command, a change of devices, or something from the audio thread.
    wake: Arc<Wake>,
    counters: Arc<Counters>,
    state: Mutex<State>,
}

struct State {
    status: Status,
    select: Option<Selection>,
    close: bool,
}

impl State {
    fn is_overtaken(&self) -> bool {
        self.close || self.select.is_some()
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The caller's grip on a stream. Closing or dropping it stops the sound.
pub struct Stream {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Stream {
    pub fn status(&self) -> Status {
        self.shared.state().status.clone()
    }

    pub fn stats(&self) -> Stats {
        self.shared.counters.read()
    }

    /// Chooses another device, or the same one again. This is how the caller allows sound on
    /// another device after [`Next::WaitForDevice`].
    pub fn select(&self, device: Selection) {
        self.shared.state().select = Some(device);
        self.shared.wake.call();
    }

    /// Stops the sound and waits until the device is free. With a [`Driver`] that the caller
    /// steps itself, the next step does the work.
    pub fn close(mut self) {
        self.end();
    }

    fn end(&mut self) {
        self.shared.state().close = true;
        self.shared.wake.call();
        if let Some(thread) = self.thread.take()
            // An event handler may close its own stream. Then the thread ends after the handler.
            && thread.thread().id() != thread::current().id()
        {
            // A panic there was already reported by the thread itself.
            let _ = thread.join();
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.end();
    }
}

/// Where the rings of a newly opened device go.
enum Port {
    Capture(Arc<Mutex<Outbox<CaptureLink>>>),
    Playback(Arc<Mutex<Outbox<PlaybackLink>>>),
}

fn lock<T>(outbox: &Mutex<Outbox<T>>) -> MutexGuard<'_, Outbox<T>> {
    outbox.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Open {
    stream: Box<dyn Running>,
    since: Time,
    info: StreamInfo,
    /// A longer period is still possible.
    can_slow_down: bool,
}

/// Decides everything about a stream. Call [`Driver::step`] whenever it asks for it, or use
/// [`Driver::spawn`].
pub struct Driver {
    backend: Arc<dyn Backend>,
    config: StreamConfig,
    port: Port,
    /// Wakes the thread of the engine.
    engine: Arc<Wake>,
    shared: Arc<Shared>,
    on_event: Box<dyn FnMut(Event) + Send>,
    watch: Option<Box<dyn Send>>,
    /// Called when devices changed. Unlike other calls, this is a reason to try again.
    news: Arc<Wake>,
    /// The device that is used, or waited for.
    device: Option<DeviceId>,
    open: Option<Open>,
    retry_at: Time,
    /// The last time that something was opened, or should have been.
    attempt: Option<Time>,
    failures: u32,
    /// Another device became the default, and when.
    other: Option<(DeviceId, Time)>,
    stretch: u32,
    /// The longest period that was too short for this device.
    too_short: u32,
    /// Bad moments that were seen, how many since when.
    seen: u64,
    bad: u32,
    bad_since: Time,
    bad_last: Time,
    reported: Option<(Option<DeviceId>, Failure, Next)>,
}

/// A microphone. Nothing is opened before the first [`Driver::step`]. `on_event` runs on the thread
/// that steps the driver.
pub fn capture(
    backend: Arc<dyn Backend>,
    config: StreamConfig,
    on_event: impl FnMut(Event) + Send + 'static,
) -> (Driver, CaptureReader) {
    let (outbox, inbox) = mailbox();
    let engine = Arc::new(Wake::new());
    let port = Port::Capture(Arc::new(Mutex::new(outbox)));
    let driver = Driver::new(backend, config, port, engine.clone(), Box::new(on_event));
    (driver, CaptureReader::new(inbox, engine))
}

/// A loudspeaker. Nothing is opened before the first [`Driver::step`]. `on_event` runs on the
/// thread that steps the driver.
pub fn playback(
    backend: Arc<dyn Backend>,
    config: StreamConfig,
    on_event: impl FnMut(Event) + Send + 'static,
) -> (Driver, PlaybackWriter) {
    let (outbox, inbox) = mailbox();
    let engine = Arc::new(Wake::new());
    let port = Port::Playback(Arc::new(Mutex::new(outbox)));
    let driver = Driver::new(backend, config, port, engine.clone(), Box::new(on_event));
    let counters = driver.shared.counters.clone();
    (driver, PlaybackWriter::new(inbox, counters, engine))
}

impl Driver {
    fn new(
        backend: Arc<dyn Backend>,
        config: StreamConfig,
        port: Port,
        engine: Arc<Wake>,
        on_event: Box<dyn FnMut(Event) + Send>,
    ) -> Self {
        let wake = Arc::new(Wake::new());
        let news = Arc::new(Wake::passing_on(wake.clone()));
        let shared = Shared {
            wake,
            counters: Arc::new(Counters::default()),
            state: Mutex::new(State {
                status: Status::Starting,
                select: None,
                close: false,
            }),
        };
        Self {
            backend,
            config,
            port,
            engine,
            shared: Arc::new(shared),
            on_event,
            watch: None,
            news,
            device: None,
            open: None,
            retry_at: Time::ZERO,
            attempt: None,
            failures: 0,
            other: None,
            stretch: 1,
            too_short: 0,
            seen: 0,
            bad: 0,
            bad_since: Time::ZERO,
            bad_last: Time::ZERO,
            reported: None,
        }
    }

    /// A handle for a driver that the caller steps itself, as in a simulation.
    pub fn handle(&self) -> Stream {
        Stream {
            shared: self.shared.clone(),
            thread: None,
        }
    }

    /// Runs the driver on its own thread until the stream is closed.
    pub fn spawn(mut self) -> std::io::Result<Stream> {
        let shared = self.shared.clone();
        let thread = thread::Builder::new()
            .name("audio-control".into())
            .spawn(move || {
                while let Some(next) = self.step(self.backend.now()) {
                    let pause = next.saturating_sub(self.backend.now());
                    self.shared.wake.wait(pause);
                }
            })?;
        Ok(Stream {
            shared,
            thread: Some(thread),
        })
    }

    /// Whether something happened, so that [`Driver::step`] should run before the time it asked
    /// for.
    pub fn is_awake(&self) -> bool {
        self.shared.wake.take()
    }

    /// Does what is due at `now`. Returns when to call it again at the latest, or nothing once the
    /// stream is closed. Also call it as soon as [`Driver::is_awake`] says so.
    pub fn step(&mut self, now: Time) -> Option<Time> {
        let news = self.news.take();
        let (select, close) = {
            let mut state = self.shared.state();
            (state.select.take(), state.close)
        };
        if close {
            self.open = None;
            self.watch = None;
            self.shared.state().status = Status::Closed;
            return None;
        }
        if let Some(selection) = select {
            self.choose(selection, now);
        }
        if self.watch.is_none() {
            // If this fails, the regular look every few seconds still notices everything.
            self.watch = self.backend.watch(self.news.clone()).ok();
        }

        let failure = self.open.as_ref().and_then(|open| open.stream.failure());
        if let Some(why) = failure {
            self.fail(why, now);
        } else if self.open.is_none() && news {
            // It may work now. The second part limits the damage if our own attempts are what the
            // system reports.
            let soon = SOON.max(self.pause() / 10);
            self.retry_at = self.retry_at.min(now + soon);
        }
        self.look();
        // Each of these can call the event handler, and that may close the stream or choose again.
        if !self.is_overtaken() {
            self.listen(now);
        }
        if !self.is_overtaken() {
            self.follow(now);
        }
        if self.open.is_none() && now >= self.retry_at && !self.is_overtaken() {
            self.start(now);
        }
        Some(self.next(now))
    }

    /// Whether the caller wants something else by now. The next step does that, and it comes at
    /// once. Until then nothing may open: a microphone that opens after the user closed it is a
    /// breach of trust, however short.
    fn is_overtaken(&self) -> bool {
        self.shared.state().is_overtaken()
    }

    fn next(&self, now: Time) -> Time {
        let mut next = now + CHECK;
        if self.open.is_none() {
            next = next.min(self.retry_at);
        }
        if let Some((_, since)) = &self.other {
            next = next.min(*since + SETTLE);
        }
        next
    }

    /// How long to wait after the failures so far.
    fn pause(&self) -> Duration {
        let doubled = self.failures.saturating_sub(1).min(10);
        (RETRY * (1 << doubled)).min(CHECK)
    }

    fn choose(&mut self, selection: Selection, now: Time) {
        self.config.device = selection;
        self.device = None;
        self.go(now);
        if let Some(last) = self.attempt {
            self.retry_at = now.max(last + AGAIN);
        }
    }

    /// Closes what is open and starts again at once.
    fn go(&mut self, now: Time) {
        self.open = None;
        self.other = None;
        self.failures = 0;
        self.stretch = 1;
        self.too_short = 0;
        self.bad = 0;
        self.reported = None;
        self.retry_at = now;
    }

    fn direction(&self) -> Direction {
        match self.port {
            Port::Capture(_) => Direction::Capture,
            Port::Playback(_) => Direction::Playback,
        }
    }

    fn default_device(&self) -> Result<Option<DeviceId>, Failure> {
        match &self.config.device {
            Selection::Default(role) => self.backend.default_device(self.direction(), *role),
            Selection::Fixed(device) => Ok(Some(device.clone())),
        }
    }

    /// Moves to a new default device, but only if the old one is still there. Then it was a choice
    /// of the user, or a new device that was plugged in, and not the loss of the old one.
    fn follow(&mut self, now: Time) {
        let (Selection::Default(_), Some(device)) = (&self.config.device, &self.device) else {
            return;
        };
        let default = match self.default_device() {
            Ok(Some(default)) if default != *device => default,
            _ => {
                self.other = None;
                return;
            }
        };
        // The time counts only while both are there. Otherwise a headset that is plugged in again
        // would lose to the loudspeakers, which are still the default at that moment.
        if self.backend.is_present(self.direction(), device) != Ok(true) {
            self.other = None;
            return;
        }
        let since = match &self.other {
            Some((other, since)) if *other == default => *since,
            _ => now,
        };
        if now >= since + SETTLE {
            self.move_to(default, now);
        } else {
            self.other = Some((default, since));
        }
    }

    fn move_to(&mut self, to: DeviceId, now: Time) {
        let from = self.device.replace(to.clone());
        self.go(now);
        if let Some(from) = from {
            (self.on_event)(Event::Moving { from, to });
        }
    }

    /// Notices that another program changed the period of the device.
    fn look(&mut self) {
        let Some(open) = &mut self.open else {
            return;
        };
        let period = open.stream.period().unwrap_or(open.info.period);
        if period != open.info.period {
            open.info.period = period;
            let info = open.info.clone();
            self.shared.state().status = Status::Running(info.clone());
            (self.on_event)(Event::Period(info));
        }
    }

    /// Asks for a longer period when the audio thread or the device cannot keep up.
    fn listen(&mut self, now: Time) {
        let seen = self.shared.counters.too_slow();
        let new = seen != self.seen;
        self.seen = seen;
        let Some(open) = &self.open else {
            return;
        };
        if now >= open.since + STABLE {
            self.failures = 0;
        }
        if !new {
            return;
        }
        if self.bad == 0 || now > self.bad_since + BAD_TIME {
            self.bad = 0;
            self.bad_since = now;
        } else if now < self.bad_last + INCIDENT {
            return;
        }
        self.bad_last = now;
        self.bad += 1;
        if self.bad >= BAD_MOMENTS && open.can_slow_down {
            self.too_short = open.info.longest;
            self.open = None;
            self.bad = 0;
            self.stretch = self.stretch.saturating_mul(2);
            self.retry_at = now;
            (self.on_event)(Event::Slower {
                stretch: self.stretch,
            });
        }
    }

    fn start(&mut self, now: Time) {
        self.attempt = Some(now);
        let device = match self.target(now) {
            Ok(device) => device,
            Err(why) => return self.fail(why, now),
        };
        if self.is_overtaken() {
            return;
        }
        match self.open(&device) {
            Ok((stream, mut info)) => {
                info.period = stream.period().unwrap_or(info.period);
                self.open = Some(Open {
                    stream,
                    since: now,
                    // If asking for more did not help, another program decides about the period.
                    can_slow_down: info.longest < info.default_period
                        && info.longest > self.too_short,
                    info: info.clone(),
                });
                self.device = Some(device);
                self.reported = None;
                add(&self.shared.counters.opened, 1);
                self.shared.state().status = Status::Running(info.clone());
                (self.on_event)(Event::Started(info));
            }
            // Not a failure of the device.
            Err(_) if self.is_overtaken() => (),
            Err(why) => {
                self.device = Some(device);
                self.fail(why, now);
            }
        }
    }

    /// The device to open now.
    fn target(&mut self, now: Time) -> Result<DeviceId, Failure> {
        if let Some(device) = self.device.clone() {
            if self.backend.is_present(self.direction(), &device)? {
                return Ok(device);
            }
            let may_follow = self.config.when_lost == WhenLost::Follow
                && matches!(self.config.device, Selection::Default(_));
            if !may_follow {
                return Err(Failure::NoDevice);
            }
            let default = self.default_device()?.ok_or(Failure::NoDevice)?;
            if default != device {
                self.move_to(default.clone(), now);
            }
            return Ok(default);
        }
        let device = self.default_device()?.ok_or(Failure::NoDevice)?;
        // Remember a fixed device also when it is not there, so that events can name it.
        if matches!(self.config.device, Selection::Fixed(_)) {
            self.device = Some(device.clone());
        }
        if self.backend.is_present(self.direction(), &device)? {
            Ok(device)
        } else {
            Err(Failure::NoDevice)
        }
    }

    fn open(&mut self, device: &DeviceId) -> Result<(Box<dyn Running>, StreamInfo), Failure> {
        let request = OpenRequest {
            device: device.clone(),
            period: self.config.period,
            stretch: self.stretch,
            processing: self.config.processing,
            duck_others: self.config.duck_others,
        };
        let counters = self.shared.counters.clone();
        let (engine, trouble) = (self.engine.clone(), self.shared.wake.clone());
        let wake = self.shared.wake.clone();
        let known = Arc::new(Mutex::new(None));
        let learn = known.clone();
        let shared = self.shared.clone();
        let learn = move |info: &StreamInfo| {
            // Opening can take long. This is the last moment before the device starts.
            if shared.state().is_overtaken() {
                return Err(Failure::Interrupted);
            }
            *learn.lock().unwrap_or_else(PoisonError::into_inner) = Some(info.clone());
            Ok(())
        };
        let stream = match &self.port {
            Port::Capture(outbox) => {
                if !lock(outbox).ready() {
                    return Err(Failure::Stalled);
                }
                let outbox = outbox.clone();
                let connect = Box::new(move |info: &StreamInfo| {
                    learn(info)?;
                    capture::connect(info, counters, engine, trouble, &mut lock(&outbox))
                });
                self.backend.open_capture(&request, connect, wake)
            }
            Port::Playback(outbox) => {
                if !lock(outbox).ready() {
                    return Err(Failure::Stalled);
                }
                let outbox = outbox.clone();
                let connect = Box::new(move |info: &StreamInfo| {
                    learn(info)?;
                    playback::connect(info, counters, engine, trouble, &mut lock(&outbox))
                });
                self.backend.open_playback(&request, connect, wake)
            }
        }?;
        let info = known.lock().unwrap_or_else(PoisonError::into_inner).take();
        // A backend that never asked for the rings has no sound to give.
        Ok((stream, info.ok_or(Failure::Stalled)?))
    }

    /// Notes that there is no sound, and plans the next attempt.
    fn fail(&mut self, why: Failure, now: Time) {
        // First free the device, so that the next attempt finds it free.
        self.open = None;
        if why == Failure::NoService {
            // The reports about changes may have ended together with the service.
            self.watch = None;
        }
        self.failures = self.failures.saturating_add(1);
        self.retry_at = now + self.pause();

        // Trying again does not help until the devices or the choice change.
        let gone = matches!(why, Failure::NoDevice | Failure::WrongDirection);
        let gone = gone && self.device.is_some();
        let next = if gone {
            Next::WaitForDevice
        } else {
            Next::Retry
        };
        let report = (self.device.clone(), why, next);
        self.shared.state().status = Status::Stopped { why, next };
        if self.reported.as_ref() != Some(&report) {
            self.reported = Some(report.clone());
            let (device, why, next) = report;
            (self.on_event)(Event::Stopped { device, why, next });
        }
    }
}
