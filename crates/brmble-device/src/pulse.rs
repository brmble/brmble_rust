//! PulseAudio, only for the test rig.
//!
//! The rig compares us with official Mumble in a container, where both have to play and record through
//! the same PulseAudio. An imagined device would make us look faster than we are. This is no backend
//! for users of Linux, and no release contains it: it is behind the feature `pulse`, which is off.
//!
//! What it leaves out, because the rig does not need it:
//!
//! - It always asks for [`PERIOD`], whatever it is told to use.
//! - It does not notice new devices by itself. The driver looks every few seconds anyway.
//! - It gives no time stamps and no position, because PulseAudio only estimates them. So a thread that
//!   is late by more than half of what the device takes at a time can count as silence that was not
//!   there. That makes the delay longer for a while, and never shorter.
//!
//! All programs share a device, and it takes as little at a time as any of them wants. That can change
//! at every moment, and what PulseAudio says about our stream is only what we asked for. So this asks
//! about the device of a loudspeaker, when it opens and each time that a round has another length than
//! before ([`Pace`]). Both sides of a call in the rig play on virtual devices that pass everything on to
//! one other device. Those only know what their own streams want, so it asks about the one behind them.
//! A microphone keeps the [`PERIOD`] that it asked for: its sound comes in smaller pieces then, and
//! nothing waits for more.
//!
//! libpulse allocates memory in its calls, also on the audio thread. That cannot be avoided, and it is
//! the same for Mumble.
//!
//! Source: the documentation of libpulse, <https://freedesktop.org/software/pulseaudio/doxygen/>.

use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{null, null_mut};
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use libpulse_sys::*;

use crate::Time;
use crate::audio_thread::{AudioThread, Life};
use crate::backend::{
    Backend, Connect, Connection, DeviceId, DeviceInfo, Direction, Failure, Kind, OpenRequest,
    Role, Running, StreamInfo,
};
use crate::capture::CaptureIn;
use crate::playback::{Call, PlaybackOut};
use crate::sample::{Layout, SampleFormat};
use crate::wake::Wake;

/// What official Mumble takes from its microphone at a time (measured in the rig). All streams there
/// end in one device, and PulseAudio runs that at the shortest period that anybody wants. So with
/// less than this, a call with Brmble would also change the timing of Mumble on the other side.
const PERIOD: Duration = Duration::from_millis(10);
/// PulseAudio tells about a round only when it was at least this long.
const STEP: Duration = Duration::from_millis(1);
/// The server is not asked more often than this how much the device takes at a time, unless the rounds
/// became longer.
const ASK: Duration = Duration::from_millis(100);
/// A running device that does nothing for this long has stopped.
const QUIET: Duration = Duration::from_secs(1);
/// The server should answer sooner. Opening takes several answers, and less than [`OPENING`].
const ANSWER: Duration = Duration::from_secs(3);
/// After this the caller gets an answer anyway.
const OPENING: Duration = Duration::from_secs(10);

fn failure(code: i32) -> Failure {
    let known = [
        (PA_ERR_ACCESS, Failure::Denied),
        (PA_ERR_AUTHKEY, Failure::Denied),
        (PA_ERR_NOENTITY, Failure::NoDevice),
        (PA_ERR_KILLED, Failure::Changed),
        (PA_ERR_BUSY, Failure::Busy),
        (PA_ERR_INVALID, Failure::Unsupported),
        (PA_ERR_NOTSUPPORTED, Failure::Unsupported),
        (PA_ERR_CONNECTIONREFUSED, Failure::NoService),
        (PA_ERR_CONNECTIONTERMINATED, Failure::NoService),
        (PA_ERR_INVALIDSERVER, Failure::NoService),
        (PA_ERR_TIMEOUT, Failure::NoService),
    ];
    let found = known.iter().find(|(known, _)| *known as i32 == code);
    found.map_or(Failure::Other(code), |(_, failure)| *failure)
}

/// The monotonic clock of the system, as libpulse reads it.
#[derive(Debug, Clone, Copy)]
struct Clock {
    /// In microseconds.
    start: u64,
}

impl Clock {
    fn new() -> Self {
        Self {
            start: Self::micros(),
        }
    }

    fn micros() -> u64 {
        // SAFETY: a plain call.
        unsafe { pa_rtclock_now() }
    }

    fn now(self) -> Time {
        Time::from_micros(Self::micros().saturating_sub(self.start))
    }
}

/// What makes libpulse work. It only does something during [`Mainloop::turn`].
struct Mainloop(*mut pa_mainloop);

// SAFETY: it belongs to no thread. Whoever has a `Server` turns it, and that type stays on its
// thread. The others only have `wake`, which libpulse made for being called from another thread.
unsafe impl Send for Mainloop {}
// SAFETY: as above.
unsafe impl Sync for Mainloop {}

impl Mainloop {
    fn new() -> Result<Arc<Self>, Failure> {
        // SAFETY: a plain call.
        let mainloop = unsafe { pa_mainloop_new() };
        match mainloop.is_null() {
            true => Err(failure(PA_ERR_INTERNAL as i32)),
            false => Ok(Arc::new(Self(mainloop))),
        }
    }

    /// Ends the wait in `turn`. Writes one byte to a pipe and never waits.
    fn wake(&self) {
        // SAFETY: the main loop lives as long as `self`.
        unsafe { pa_mainloop_wakeup(self.0) };
    }

    /// Waits until there is something to do, but no longer than `time`, and does it.
    ///
    /// Whoever calls `wake` first sets something that `is_called` sees. libpulse forgets a call from
    /// before it is ready to wait, so that is looked at once more after that moment.
    fn turn(&self, time: Duration, is_called: impl Fn() -> bool) -> Result<(), Failure> {
        let micros = i32::try_from(time.as_micros()).unwrap_or(i32::MAX);
        // SAFETY: the main loop lives as long as `self`, and only one thread does this.
        let prepared = unsafe { pa_mainloop_prepare(self.0, micros) >= 0 };
        if is_called() {
            self.wake();
        }
        // SAFETY: as above.
        let done = prepared
            && unsafe { pa_mainloop_poll(self.0) >= 0 && pa_mainloop_dispatch(self.0) >= 0 };
        match done {
            true => Ok(()),
            false => Err(failure(PA_ERR_INTERNAL as i32)),
        }
    }
}

impl Drop for Mainloop {
    fn drop(&mut self) {
        // SAFETY: nobody else has it any more. A `Server` ends its connection first.
        unsafe { pa_mainloop_free(self.0) };
    }
}

/// A connection to the server.
struct Server {
    context: *mut pa_context,
    mainloop: Arc<Mainloop>,
    clock: Clock,
}

impl Server {
    fn connect(
        address: Option<&CStr>,
        mainloop: Arc<Mainloop>,
        clock: Clock,
    ) -> Result<Self, Failure> {
        // SAFETY: plain calls. The main loop lives longer than the context, because both are in
        // `Self` and its `drop` ends the context.
        let context =
            unsafe { pa_context_new(pa_mainloop_get_api(mainloop.0), c"Brmble".as_ptr()) };
        if context.is_null() {
            return Err(failure(PA_ERR_INTERNAL as i32));
        }
        let server = Self {
            context,
            mainloop,
            clock,
        };
        let address = address.map_or(null(), CStr::as_ptr);
        // SAFETY: the address is a text with a zero at the end, or null for the usual server.
        let begun = unsafe { pa_context_connect(context, address, PA_CONTEXT_NOAUTOSPAWN, null()) };
        if begun < 0 {
            return Err(server.why());
        }
        // SAFETY: the context lives as long as `server`.
        server.until(|| match unsafe { pa_context_get_state(context) } {
            PA_CONTEXT_READY => Some(Ok(())),
            PA_CONTEXT_FAILED | PA_CONTEXT_TERMINATED => Some(Err(server.why())),
            _ => None,
        })?;
        Ok(server)
    }

    /// Why the last call failed, or the connection.
    fn why(&self) -> Failure {
        // SAFETY: the context lives as long as `self`.
        failure(unsafe { pa_context_errno(self.context) })
    }

    /// Works until `look` has an answer.
    fn until(&self, mut look: impl FnMut() -> Option<Result<(), Failure>>) -> Result<(), Failure> {
        let end = self.clock.now() + ANSWER;
        loop {
            if let Some(answer) = look() {
                return answer;
            }
            let left = end.checked_sub(self.clock.now());
            let left = left.filter(|left| !left.is_zero());
            self.mainloop
                .turn(left.ok_or(Failure::NoService)?, || false)?;
        }
    }

    fn begun(&self, operation: *mut pa_operation) -> Result<Operation, Failure> {
        match operation.is_null() {
            true => Err(self.why()),
            false => Ok(Operation(operation)),
        }
    }

    /// Waits for something that was asked for. After this its callback is never called.
    fn finish(&self, operation: *mut pa_operation) -> Result<(), Failure> {
        let operation = self.begun(operation)?;
        self.await_end(&operation)
    }

    fn await_end(&self, operation: &Operation) -> Result<(), Failure> {
        // SAFETY: the operation lives until the end of this function.
        self.until(|| match unsafe { pa_operation_get_state(operation.0) } {
            PA_OPERATION_RUNNING => None,
            PA_OPERATION_DONE => Some(Ok(())),
            _ => Some(Err(self.why())),
        })
    }

    fn devices(&self, direction: Direction) -> Result<Vec<Found>, Failure> {
        let mut list: Vec<Found> = Vec::new();
        let place = (&raw mut list).cast();
        // SAFETY: the list lives longer than the callbacks, because `finish` ends them.
        let asked = unsafe {
            match direction {
                Direction::Playback => {
                    pa_context_get_sink_info_list(self.context, Some(note_sink), place)
                }
                Direction::Capture => {
                    pa_context_get_source_info_list(self.context, Some(note_source), place)
                }
            }
        };
        self.finish(asked)?;
        Ok(list)
    }

    /// The device with this id, if it is there. An error if it is for the other direction.
    fn find(&self, id: &DeviceId, direction: Direction) -> Result<Option<Found>, Failure> {
        let look = |direction| {
            let devices = self.devices(direction)?;
            Ok(devices.into_iter().find(|found| found.info.id == *id))
        };
        if let Some(found) = look(direction)? {
            return Ok(Some(found));
        }
        let other = match direction {
            Direction::Capture => Direction::Playback,
            Direction::Playback => Direction::Capture,
        };
        match look(other)? {
            Some(_) => Err(Failure::WrongDirection),
            None => Ok(None),
        }
    }

    /// The device that takes the sound of this loudspeaker. That is another one if it only passes
    /// everything on.
    fn behind(&self, loudspeaker: CString) -> Result<CString, Failure> {
        let mut name = loudspeaker;
        // Nobody makes a longer chain, and one without an end is not possible.
        for _ in 0..8 {
            let mut next: Option<String> = None;
            let place = (&raw mut next).cast();
            // SAFETY: the name lives during the call. `next` lives longer than the callback, because
            // `finish` ends it.
            self.finish(unsafe {
                let name = name.as_ptr();
                pa_context_get_sink_info_by_name(self.context, name, Some(note_behind), place)
            })?;
            let Some(next) = next.and_then(|next| CString::new(next).ok()) else {
                break;
            };
            name = next;
        }
        Ok(name)
    }

    fn default_device(&self, direction: Direction) -> Result<Option<DeviceId>, Failure> {
        let mut names = Defaults::default();
        let place = (&raw mut names).cast();
        // SAFETY: the names live longer than the callback, because `finish` ends it.
        self.finish(unsafe {
            pa_context_get_server_info(self.context, Some(note_defaults), place)
        })?;
        let name = match direction {
            Direction::Capture => names.source,
            Direction::Playback => names.sink,
        };
        Ok(name.map(DeviceId))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // SAFETY: the context is ours, and this is its last use. The main loop still lives.
        unsafe {
            pa_context_disconnect(self.context);
            pa_context_unref(self.context);
        }
    }
}

/// Something that the server was asked for. Its callback is never called after this is gone.
struct Operation(*mut pa_operation);

impl Operation {
    /// The answer did not come yet. If the connection ends, this ends too.
    fn is_open(&self) -> bool {
        // SAFETY: it is ours.
        unsafe { pa_operation_get_state(self.0) == PA_OPERATION_RUNNING }
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        // SAFETY: it is ours, and this is its last use. Cancelling one that is done does nothing.
        unsafe {
            pa_operation_cancel(self.0);
            pa_operation_unref(self.0);
        }
    }
}

/// When the server is asked. Apart from the rest, because a test with a real server does not find the
/// moments that matter.
struct Asking {
    /// When the last question was, and the round that it was about.
    since: Time,
    about: usize,
}

impl Asking {
    /// The device `took` this much in a round. Should the server be asked, if it `told` this before? `open`
    /// says that the last question has no answer yet.
    fn wants(&mut self, took: usize, told: usize, open: bool, now: Time) -> bool {
        // A new question would end the open one. If an answer takes longer than a round, none would come.
        if took == told || open {
            return false;
        }
        // For longer rounds too little is ready until the server tells them, so that does not wait. But
        // a late thread sees two rounds as one. If the last question was about such a round, the server
        // has just said that it was no longer one.
        let longer = took > told.max(self.about);
        if !longer && now < self.since + ASK {
            return false;
        }
        (self.since, self.about) = (now, took);
        true
    }
}

/// How much a loudspeaker takes at a time, as the server says.
struct Pace<'a> {
    server: &'a Server,
    device: &'a CStr,
    // Goes before the answer, which its callback writes.
    asked: Option<Operation>,
    answer: Box<Cell<Option<u64>>>,
    asking: Asking,
    rate: u32,
    /// Frames in a round, and how long after a round its sound is heard.
    told: (u32, Duration),
}

impl<'a> Pace<'a> {
    /// The stream tells what it asked for. That is the most, because our own wish counts too.
    fn new(stream: &'a Stream, info: &StreamInfo) -> Self {
        Self {
            server: stream.server,
            device: &stream.behind,
            asked: None,
            answer: Box::default(),
            asking: Asking {
                since: Time::ZERO,
                about: 0,
            },
            rate: info.rate,
            told: (info.longest, info.latency),
        }
    }

    /// Asks the server. It does not wait for the answer.
    fn ask(&mut self) -> Result<&Operation, Failure> {
        // The one before has its answer.
        self.asked = None;
        let answer = (&raw const *self.answer).cast_mut().cast();
        // SAFETY: the name lives during the call. The answer lives longer than the callback, because
        // `asked` goes first and ends that.
        let asked = unsafe {
            let (context, name) = (self.server.context, self.device.as_ptr());
            pa_context_get_sink_info_by_name(context, name, Some(note_latency), answer)
        };
        Ok(self.asked.insert(self.server.begun(asked)?))
    }

    /// The device took this much in a round. If that is not what the server said, it asks again.
    fn note(&mut self, took: usize, now: Time) -> Result<(), Failure> {
        let open = self.asked.as_ref().is_some_and(Operation::is_open);
        if self.asking.wants(took, self.told.0 as usize, open, now) {
            self.ask()?;
        }
        Ok(())
    }

    /// The new length and latency, if an answer came that is not the same as before.
    fn news(&mut self) -> Option<(u32, Duration)> {
        // 0 is a device that sleeps, and the highest number one that nobody wants anything of.
        let latency = self
            .answer
            .take()
            .filter(|told| (1..1_000_000).contains(told))?;
        let told = round(latency, self.rate);
        if told == self.told {
            return None;
        }
        self.told = told;
        Some(told)
    }
}

/// What a stream sees of a device that takes this much at a time, in microseconds: the server tells
/// about it when that adds up to a [`STEP`]. And the latency.
fn round(latency: u64, rate: u32) -> (u32, Duration) {
    let latency = Duration::from_micros(latency);
    let once = frames(latency, rate);
    (
        frames(STEP, rate).div_ceil(once).saturating_mul(once),
        latency,
    )
}

extern "C" fn note_latency(
    _: *mut pa_context,
    info: *const pa_sink_info,
    _: i32,
    answer: *mut c_void,
) {
    // The end of the list.
    if info.is_null() {
        return;
    }
    // SAFETY: `Pace` gave the answer, and it still lives. libpulse gives a valid description, of which
    // only this field is read.
    unsafe { (*answer.cast::<Cell<Option<u64>>>()).set(Some((*info).configured_latency)) };
}

/// The server says this once for each time that it runs out.
extern "C" fn note_dry(_: *mut pa_stream, dry: *mut c_void) {
    // SAFETY: `Stream::open` gave it, and it still lives. Both run on the same thread.
    unsafe { (*dry.cast::<Cell<bool>>()).set(true) };
}

extern "C" fn note_behind(
    _: *mut pa_context,
    info: *const pa_sink_info,
    _: i32,
    next: *mut c_void,
) {
    if info.is_null() {
        return;
    }
    // SAFETY: `Server::behind` gave `next`, and nobody else has it during a callback. libpulse gives a
    // valid description, with a list that lives as long.
    unsafe {
        let name = pa_proplist_gets((*info).proplist, c"device.master_device".as_ptr());
        *next.cast::<Option<String>>() = read(name);
    }
}

/// A device, and what it needs to be opened.
struct Found {
    info: DeviceInfo,
    rate: u32,
    channels: u8,
}

#[derive(Default)]
struct Defaults {
    sink: Option<String>,
    source: Option<String>,
}

/// # Safety
///
/// `text` must be null or a text with a zero at the end.
unsafe fn read(text: *const c_char) -> Option<String> {
    // SAFETY: the caller promises it.
    let text = (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) });
    text.map(|text| text.to_string_lossy().into_owned())
}

/// What the lists of sinks and of sources have in common.
struct Entry {
    name: *const c_char,
    description: *const c_char,
    rate: u32,
    channels: u8,
    hardware: bool,
}

/// # Safety
///
/// `list` must be the `Vec` of [`Server::devices`], and the texts of `entry` as for [`read`].
unsafe fn note(list: *mut c_void, direction: Direction, entry: &Entry) {
    // SAFETY: the caller promises it, and nobody else has the list during a callback.
    let list = unsafe { &mut *list.cast::<Vec<Found>>() };
    // SAFETY: the caller promises it.
    let (id, name) = unsafe { (read(entry.name), read(entry.description)) };
    let Some(id) = id else { return };
    list.push(Found {
        info: DeviceInfo {
            name: name.unwrap_or_else(|| id.clone()),
            id: DeviceId(id),
            direction,
            kind: Kind::Unknown,
            connection: match entry.hardware {
                true => Connection::Unknown,
                false => Connection::Virtual,
            },
        },
        rate: entry.rate,
        channels: entry.channels,
    });
}

extern "C" fn note_sink(_: *mut pa_context, info: *const pa_sink_info, _: i32, list: *mut c_void) {
    // The end of the list.
    if info.is_null() {
        return;
    }
    // SAFETY: libpulse gives a valid description. Only single fields are read, because another one
    // may have a value that the type does not know.
    let entry = unsafe {
        Entry {
            name: (*info).name,
            description: (*info).description,
            rate: (*info).sample_spec.rate,
            channels: (*info).sample_spec.channels,
            hardware: (*info).flags & PA_SINK_HARDWARE != 0,
        }
    };
    // SAFETY: `Server::devices` gave the list, and libpulse the texts.
    unsafe { note(list, Direction::Playback, &entry) };
}

extern "C" fn note_source(
    _: *mut pa_context,
    info: *const pa_source_info,
    _: i32,
    list: *mut c_void,
) {
    if info.is_null() {
        return;
    }
    // SAFETY: as in `note_sink`.
    let entry = unsafe {
        Entry {
            name: (*info).name,
            description: (*info).description,
            rate: (*info).sample_spec.rate,
            channels: (*info).sample_spec.channels,
            hardware: (*info).flags & PA_SOURCE_HARDWARE != 0,
        }
    };
    // SAFETY: as in `note_sink`.
    unsafe { note(list, Direction::Capture, &entry) };
}

extern "C" fn note_defaults(_: *mut pa_context, info: *const pa_server_info, names: *mut c_void) {
    if info.is_null() {
        return;
    }
    // SAFETY: `Server::default_device` gave the names, and nobody else has them during a callback.
    // libpulse gives a valid description.
    unsafe {
        *names.cast::<Defaults>() = Defaults {
            sink: read((*info).default_sink_name),
            source: read((*info).default_source_name),
        };
    }
}

/// PulseAudio, for the test rig.
pub struct Pulse {
    address: Option<CString>,
    clock: Clock,
}

impl Pulse {
    /// Connects to nothing yet. Without an address it will be the usual server of the user, or that of
    /// the variable `PULSE_SERVER`.
    ///
    /// # Panics
    ///
    /// If the address contains a zero byte.
    pub fn new(address: Option<&str>) -> Self {
        Self {
            address: address.map(|address| CString::new(address).expect("no zero byte")),
            clock: Clock::new(),
        }
    }

    fn connect(&self) -> Result<Server, Failure> {
        Server::connect(self.address.as_deref(), Mainloop::new()?, self.clock)
    }

    fn open<T: End>(
        &self,
        request: &OpenRequest,
        connect: Connect<T>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        let mainloop = Mainloop::new()?;
        let interrupt = {
            let mainloop = mainloop.clone();
            move || mainloop.wake()
        };
        let (address, clock) = (self.address.clone(), self.clock);
        let device = request.device.clone();
        let period = Arc::new(AtomicU32::new(0));
        let told = period.clone();
        let audio = move |life: &Life| {
            let server = Server::connect(address.as_deref(), mainloop, clock)?;
            let (stream, info) = Stream::open(&server, &device, T::DIRECTION)?;
            if life.must_stop() {
                return Ok(());
            }
            told.store(info.period, Ordering::Relaxed);
            connect(&info)?.run(&stream, &info, life, &told)
        };
        let thread = AudioThread::start(OPENING, interrupt, wake, audio)?;
        Ok(Box::new(Open { thread, period }))
    }
}

struct Open {
    thread: AudioThread,
    /// What the audio thread knows about it.
    period: Arc<AtomicU32>,
}

impl Running for Open {
    fn failure(&self) -> Option<Failure> {
        self.thread.failure()
    }

    fn period(&self) -> Option<u32> {
        Some(self.period.load(Ordering::Relaxed))
    }
}

impl Backend for Pulse {
    fn now(&self) -> Time {
        self.clock.now()
    }

    fn stamp(&self, time: Time) -> u64 {
        (self.clock.start * 1000).saturating_add(time.as_nanos() as u64)
    }

    fn devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, Failure> {
        let devices = self.connect()?.devices(direction)?;
        Ok(devices.into_iter().map(|found| found.info).collect())
    }

    /// PulseAudio has one for each direction.
    fn default_device(&self, direction: Direction, _: Role) -> Result<Option<DeviceId>, Failure> {
        self.connect()?.default_device(direction)
    }

    fn is_present(&self, direction: Direction, device: &DeviceId) -> Result<bool, Failure> {
        let found = self.connect()?.find(device, direction)?;
        Ok(found.is_some())
    }

    /// Not possible with this backend.
    fn watch(&self, _: Arc<Wake>) -> Result<Box<dyn Send>, Failure> {
        Err(Failure::Unsupported)
    }

    fn open_capture(
        &self,
        request: &OpenRequest,
        connect: Connect<CaptureIn>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        self.open(request, connect, wake)
    }

    fn open_playback(
        &self,
        request: &OpenRequest,
        connect: Connect<PlaybackOut>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        self.open(request, connect, wake)
    }
}

/// A time in frames, at least one.
fn frames(time: Duration, rate: u32) -> u32 {
    ((time.as_micros() * u128::from(rate) / 1_000_000) as u32).max(1)
}

/// What to ask of a device whose frames have this many bytes.
///
/// PulseAudio splits what we ask for between the buffer of the stream and the device: the device gets
/// half of what is left of `tlength` after two times `minreq`, and the stream keeps the rest. So this
/// gives a device that takes a [`PERIOD`] at a time, from a buffer that holds a little more than that.
fn attributes(rate: u32, frame_bytes: u32) -> pa_buffer_attr {
    let (period, step) = (frames(PERIOD, rate), frames(STEP, rate));
    pa_buffer_attr {
        maxlength: u32::MAX,
        tlength: 2 * (period + step) * frame_bytes,
        // After a hole the device goes on with the first frame that comes, like every other backend.
        // With 0 it would throw away as much as was missing, and more would wait for the usual -1.
        prebuf: frame_bytes,
        minreq: step * frame_bytes,
        fragsize: period * frame_bytes,
    }
}

struct Stream<'a> {
    stream: *mut pa_stream,
    server: &'a Server,
    /// The device that takes its sound, see [`Server::behind`]. Only for a loudspeaker.
    behind: CString,
    frame_bytes: usize,
    /// The server had no sound of ours when the device wanted some. Only for a loudspeaker.
    dry: Box<Cell<bool>>,
}

impl<'a> Stream<'a> {
    /// Opens the device, but does not start it.
    fn open(
        server: &'a Server,
        device: &DeviceId,
        direction: Direction,
    ) -> Result<(Self, StreamInfo), Failure> {
        let found = server.find(device, direction)?.ok_or(Failure::NoDevice)?;
        let layout = Layout {
            format: SampleFormat::F32,
            channels: found.channels.into(),
        };
        let format = pa_sample_spec {
            format: PA_SAMPLE_FLOAT32LE,
            rate: found.rate,
            channels: found.channels,
        };
        let name = CString::new(device.0.as_str()).map_err(|_| Failure::NoDevice)?;
        let behind = match direction {
            Direction::Playback => server.behind(name.clone())?,
            Direction::Capture => CString::default(),
        };
        // SAFETY: the pointers are valid during the call. Without a channel map it is the usual one
        // for that number of channels.
        let stream =
            unsafe { pa_stream_new(server.context, c"voice".as_ptr(), &raw const format, null()) };
        if stream.is_null() {
            return Err(server.why());
        }
        let stream = Self {
            stream,
            server,
            behind,
            frame_bytes: layout.frame_bytes(),
            dry: Box::default(),
        };
        // SAFETY: a plain call. `dry` lives longer than the callback, because `drop` ends that.
        unsafe {
            let dry = (&raw const *stream.dry).cast_mut().cast();
            pa_stream_set_underflow_callback(stream.stream, Some(note_dry), dry);
        }
        let wanted = attributes(found.rate, layout.frame_bytes() as u32);
        // It never moves to another device: whoever uses this crate chose this one.
        let flags = PA_STREAM_START_CORKED | PA_STREAM_ADJUST_LATENCY | PA_STREAM_DONT_MOVE;
        // SAFETY: as above.
        let begun = unsafe {
            let (stream, name, wanted) = (stream.stream, name.as_ptr(), &raw const wanted);
            match direction {
                Direction::Playback => {
                    pa_stream_connect_playback(stream, name, wanted, flags, null(), null_mut())
                }
                Direction::Capture => pa_stream_connect_record(stream, name, wanted, flags),
            }
        };
        if begun < 0 {
            return Err(server.why());
        }
        server.until(|| match stream.is_ready() {
            Ok(false) => None,
            Ok(true) => Some(Ok(())),
            Err(why) => Some(Err(why)),
        })?;
        let mut info = stream.describe(device, direction, found.rate, layout)?;
        if direction == Direction::Playback {
            let mut pace = Pace::new(&stream, &info);
            server.await_end(pace.ask()?)?;
            if let Some((period, latency)) = pace.news() {
                info.latency = latency;
                (info.period, info.longest, info.default_period) = (period, period, period);
            }
        }
        Ok((stream, info))
    }

    /// What the server made of the request.
    fn describe(
        &self,
        device: &DeviceId,
        direction: Direction,
        rate: u32,
        layout: Layout,
    ) -> Result<StreamInfo, Failure> {
        // SAFETY: plain calls on a stream that is ready. The results belong to the stream, and are
        // copied before anything else happens.
        let (buffer, configured) = unsafe {
            let asked = pa_stream_update_timing_info(self.stream, None, null_mut());
            self.server.finish(asked)?;
            let timing = pa_stream_get_timing_info(self.stream);
            let buffer = pa_stream_get_buffer_attr(self.stream);
            if timing.is_null() || buffer.is_null() {
                return Err(self.server.why());
            }
            match direction {
                Direction::Playback => ((*buffer).tlength, (*timing).configured_sink_usec),
                Direction::Capture => ((*buffer).fragsize, (*timing).configured_source_usec),
            }
        };
        let latency = Duration::from_micros(configured);
        let period = frames(latency, rate);
        let buffer = buffer / self.frame_bytes as u32;
        Ok(StreamInfo {
            device: device.clone(),
            rate,
            layout,
            period,
            longest: period,
            default_period: period,
            buffer: match direction {
                Direction::Playback => buffer,
                // What the server keeps for us is much more, but it never uses that.
                Direction::Capture => buffer.max(period),
            },
            latency,
            raw: false,
            realtime: false,
        })
    }

    fn is_ready(&self) -> Result<bool, Failure> {
        // SAFETY: the stream lives as long as `self`.
        match unsafe { pa_stream_get_state(self.stream) } {
            PA_STREAM_READY => Ok(true),
            PA_STREAM_FAILED | PA_STREAM_TERMINATED => Err(self.server.why()),
            _ => Ok(false),
        }
    }

    fn start(&self) -> Result<(), Failure> {
        // SAFETY: a plain call on a stream that is ready. We do not wait for the answer.
        unsafe {
            let asked = pa_stream_cork(self.stream, 0, None, null_mut());
            if asked.is_null() {
                return Err(self.server.why());
            }
            pa_operation_unref(asked);
        }
        Ok(())
    }

    /// Waits for news, but no longer than until `end`. Returns the time after that, or nothing when
    /// the stream has to end. For `is_called`, see [`Mainloop::turn`].
    fn wait(
        &self,
        end: Time,
        life: &Life,
        is_called: impl Fn() -> bool,
    ) -> Result<Option<Time>, Failure> {
        let clock = self.server.clock;
        let time = end.saturating_sub(clock.now());
        let is_called = || life.must_stop() || is_called();
        self.server.mainloop.turn(time, is_called)?;
        if life.must_stop() {
            return Ok(None);
        }
        self.is_ready()?;
        Ok(Some(clock.now()))
    }

    /// Frames that fit in the buffer.
    fn room(&self) -> Result<usize, Failure> {
        // SAFETY: the stream lives as long as `self`.
        self.count(unsafe { pa_stream_writable_size(self.stream) })
    }

    /// Frames that can be read.
    fn ready(&self) -> Result<usize, Failure> {
        // SAFETY: the stream lives as long as `self`.
        self.count(unsafe { pa_stream_readable_size(self.stream) })
    }

    fn count(&self, bytes: usize) -> Result<usize, Failure> {
        match bytes {
            usize::MAX => Err(self.server.why()),
            bytes => Ok(bytes / self.frame_bytes),
        }
    }

    fn write(&self, bytes: &[u8]) -> Result<(), Failure> {
        if bytes.is_empty() {
            return Ok(());
        }
        // SAFETY: without a function to free the memory, libpulse copies the bytes.
        let written = unsafe {
            let data = bytes.as_ptr().cast();
            pa_stream_write(self.stream, data, bytes.len(), None, 0, PA_SEEK_RELATIVE)
        };
        match written < 0 {
            true => Err(self.server.why()),
            false => Ok(()),
        }
    }

    /// Gives the next piece to `take`, or nothing and a number of bytes for a hole.
    fn read(&self, take: impl FnOnce(Option<&[u8]>, usize)) -> Result<(), Failure> {
        let (mut data, mut bytes) = (null(), 0);
        // SAFETY: the pointers are valid during the call. The piece is ours until `pa_stream_drop`.
        unsafe {
            if pa_stream_peek(self.stream, &raw mut data, &raw mut bytes) < 0 {
                return Err(self.server.why());
            }
            let piece = (!data.is_null()).then(|| slice::from_raw_parts(data.cast::<u8>(), bytes));
            take(piece, bytes / self.frame_bytes);
            if bytes > 0 && pa_stream_drop(self.stream) < 0 {
                return Err(self.server.why());
            }
        }
        Ok(())
    }
}

impl Drop for Stream<'_> {
    fn drop(&mut self) {
        // SAFETY: the stream is ours, and this is its last use. The first call fails if the server is
        // gone.
        unsafe {
            pa_stream_set_underflow_callback(self.stream, None, null_mut());
            let _ = pa_stream_disconnect(self.stream);
            pa_stream_unref(self.stream);
        }
    }
}

/// The half of a stream that runs on the audio thread, for each direction.
trait End: Sized + 'static {
    const DIRECTION: Direction;

    /// Starts the device if `life` allows it, and runs until `life` says stop. Returns why it cannot
    /// start or go on. Puts the length of a round in `told` when it changes.
    fn run(
        self,
        stream: &Stream,
        info: &StreamInfo,
        life: &Life,
        told: &AtomicU32,
    ) -> Result<(), Failure>;
}

/// What the server gives of a recording: sound, and holes where it lost some.
struct Pieces<'a> {
    half: &'a mut CaptureIn,
    clock: Clock,
    /// Frames of holes that no sound has followed yet.
    lost: u64,
}

impl<'a> Pieces<'a> {
    fn new(half: &'a mut CaptureIn, clock: Clock) -> Self {
        Self {
            half,
            clock,
            lost: 0,
        }
    }

    fn take(&mut self, bytes: Option<&[u8]>, frames: usize) {
        match bytes {
            Some(_) => {
                let lost = std::mem::take(&mut self.lost);
                self.half.push(bytes, frames, None, self.clock.now(), lost);
            }
            None => self.lost += frames as u64,
        }
    }
}

/// However the stream ends, a hole right before that counts too.
impl Drop for Pieces<'_> {
    fn drop(&mut self) {
        if self.lost > 0 {
            let now = self.clock.now();
            self.half.push(None, 0, None, now, self.lost);
        }
    }
}

impl End for CaptureIn {
    const DIRECTION: Direction = Direction::Capture;

    fn run(
        mut self,
        stream: &Stream,
        _: &StreamInfo,
        life: &Life,
        _: &AtomicU32,
    ) -> Result<(), Failure> {
        let clock = stream.server.clock;
        if !life.may_start() {
            return Ok(());
        }
        stream.start()?;
        life.has_started();

        let mut last = clock.now();
        let mut pieces = Pieces::new(&mut self, clock);
        while let Some(now) = stream.wait(last + QUIET, life, || false)? {
            while stream.ready()? > 0 {
                last = now;
                stream.read(|bytes, frames| pieces.take(bytes, frames))?;
            }
            if now >= last + QUIET {
                return Err(Failure::Stalled);
            }
        }
        Ok(())
    }
}

impl End for PlaybackOut {
    const DIRECTION: Direction = Direction::Playback;

    fn run(
        mut self,
        stream: &Stream,
        info: &StreamInfo,
        life: &Life,
        told: &AtomicU32,
    ) -> Result<(), Failure> {
        let clock = stream.server.clock;
        let buffer = info.buffer as usize;
        let mut period = info.time(info.period as usize);
        let mut pace = Pace::new(stream, info);
        let filled = Arc::new(AtomicBool::new(false));
        self.when_filled({
            let (filled, mainloop) = (filled.clone(), stream.server.mainloop.clone());
            move || {
                filled.store(true, Ordering::Release);
                mainloop.wake();
            }
        });
        // The time of a wait is in microseconds.
        self.allow_hold();
        // Frames in the buffer when this thread last left it.
        let mut standing = self.before_start().min(buffer);
        let mut sound = vec![0; buffer * stream.frame_bytes];
        stream.write(&sound[..standing * stream.frame_bytes])?;
        if !life.may_start() {
            return Ok(());
        }
        stream.start()?;
        life.has_started();

        // When the device took something, or should have.
        let mut round = clock.now();
        let mut took = round;
        // When the playout thread has to be called.
        let mut release: Option<Time> = None;
        // There was sound of the engine.
        let mut begun = false;
        loop {
            // PulseAudio says nothing about a round for which there was no sound. Other systems do,
            // and the shared code counts on it.
            let next = match standing {
                0 => round + period,
                _ => took + QUIET,
            };
            let end = release.map_or(next, |release| release.min(next));
            let is_filled = || filled.load(Ordering::Acquire);
            let Some(now) = stream.wait(end, life, is_filled)? else {
                return Ok(());
            };
            let news = pace.news();
            if let Some((frames, latency)) = news {
                period = info.time(frames as usize);
                told.store(frames, Ordering::Relaxed);
                self.set_rounds(frames, latency);
            }
            if stream.dry.take() {
                self.ran_dry();
            }
            // Before the look at the buffer. What comes later wakes this thread again.
            let is_filled = filled.swap(false, Ordering::Acquire);
            let queued = buffer.saturating_sub(stream.room()?);
            let call = if queued < standing {
                took = now;
                round = now;
                pace.note(standing - queued, now)?;
                Call::Round
            } else if standing == 0 && now >= round + period {
                // At the pace of the device, however late this thread is. Otherwise a long silence adds
                // that up, and it counts as another one later.
                round = now - remainder(now - round, period);
                Call::Round
            } else if standing == 0 && is_filled && !begun {
                // The first sound comes at any moment between two rounds. Without a round right before
                // it, the silence until then would count as missing sound, and the shared code would
                // make the buffer longer for nothing.
                Call::Round
            } else if is_filled || news.is_some() {
                Call::Filled
            } else {
                if release.is_some_and(|release| now >= release) {
                    release = None;
                    self.release(now);
                } else if standing > 0 && now >= took + QUIET {
                    return Err(Failure::Stalled);
                }
                continue;
            };
            if standing == 0 {
                // The device had nothing to take until now.
                took = now;
            }
            let count = self.plan(call, queued, None, now).min(buffer - queued);
            begun |= count > 0;
            let out = &mut sound[..count * stream.frame_bytes];
            self.write(out, queued, None, now);
            stream.write(out)?;
            standing = queued + count;
            self.done(clock.now());
            if call == Call::Round {
                release = self.hold().map(|pause| now + pause);
            }
        }
    }
}

/// What is left of `time` after whole periods.
fn remainder(time: Duration, period: Duration) -> Duration {
    Duration::from_nanos((time.as_nanos() % period.as_nanos().max(1)) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_of_pulseaudio_get_a_meaning() {
        assert_eq!(failure(PA_ERR_NOENTITY as i32), Failure::NoDevice);
        assert_eq!(failure(PA_ERR_KILLED as i32), Failure::Changed);
        assert_eq!(failure(PA_ERR_CONNECTIONREFUSED as i32), Failure::NoService);
        assert_eq!(failure(PA_ERR_PROTOCOL as i32), Failure::Other(7));
        assert_eq!(failure(12345), Failure::Other(12345));
    }

    /// With the rule of PulseAudio for `PA_STREAM_ADJUST_LATENCY`.
    #[test]
    fn a_device_gets_half_of_what_is_asked_for() {
        for rate in [8_000, 44_100, 48_000, 192_000] {
            let asked = attributes(rate, 8);
            assert_eq!((asked.tlength - 2 * asked.minreq) / 2, asked.fragsize);
            assert_eq!(asked.fragsize / 8, rate / 100);
            assert!(asked.minreq >= 8 && asked.prebuf == 8);
        }
    }

    #[test]
    fn small_rounds_are_told_together() {
        let frames = |micros| round(micros, 48_000).0;
        assert_eq!([500, 1000, 1500, 10_000].map(frames), [48, 48, 72, 480]);
        assert_eq!(round(500, 48_000).1, Duration::from_micros(500));
        // Nonsense from a server.
        assert_eq!(frames(1), 48);
    }

    /// A device takes `rounds`, each of this many frames, and is away for that long. The server answers
    /// `delay` after the question. Returns for each round what was told when the device took it, and how
    /// often the server was asked.
    fn ask_about(rounds: &[usize], delay: Duration) -> (Vec<usize>, u32) {
        let mut asking = Asking {
            since: Time::ZERO,
            about: 0,
        };
        let mut now = Duration::from_secs(1);
        let (mut told, mut questions) = (480, 0);
        let mut answer: Option<(Time, usize)> = None;
        let mut seen = Vec::new();
        for took in rounds {
            if let Some((_, length)) = answer.take_if(|(time, _)| *time <= now) {
                told = length;
            }
            seen.push(told);
            if asking.wants(*took, told, answer.is_some(), now) {
                questions += 1;
                // A new question ends the one before.
                answer = Some((now + delay, *took));
            }
            now += Duration::from_micros(*took as u64 * 1_000_000 / 48_000);
        }
        (seen, questions)
    }

    /// Too little is ready for longer rounds until the server told them, so each of them has a hole.
    #[test]
    fn longer_rounds_are_told_at_once() {
        // The other program goes this many short rounds after the first one, so also right after the answer.
        for short in [2, 5, 10, 50, 98, 200] {
            let rounds = [&vec![48; short][..], &[480; 20]].concat();
            for delay in [300, 1_000, 4_000, 9_000].map(Duration::from_micros) {
                let (told, questions) = ask_about(&rounds, delay);
                // Only the first one, or the next if the answer about the short ones was still under way.
                let late = told[short..].iter().filter(|told| **told != 480);
                let late = late.count();
                assert!(late <= 1, "{short}, {delay:?}: {late} rounds");
                assert!(questions <= 3, "{short}, {delay:?}: {questions}");
                assert_eq!(told.last(), Some(&480), "{short}, {delay:?}");
            }
        }
    }

    /// Otherwise each round ends the question of the one before, and no answer ever comes.
    #[test]
    fn a_slow_answer_is_waited_for() {
        for delay in [3, 15, 45, 150].map(Duration::from_millis) {
            let rounds = [&[48; 300][..], &[480; 40]].concat();
            let (told, questions) = ask_about(&rounds, delay);
            assert_eq!(told[299], 48, "{delay:?}");
            assert_eq!(told[339], 480, "{delay:?}");
            assert_eq!(questions, 2, "{delay:?}");
        }
    }

    /// A late thread sees two rounds as one, and that can happen often. The server says the same each time.
    #[test]
    fn rounds_that_only_seem_longer_are_no_reason_to_ask_each_time() {
        let mut asking = Asking {
            since: Time::ZERO,
            about: 0,
        };
        let mut questions = 0;
        for round in 0..1_000 {
            let took = if round % 3 == 0 { 96 } else { 48 };
            let now = Duration::from_millis(1_000 + round);
            questions += u32::from(asking.wants(took, 48, false, now));
        }
        assert!((5..=11).contains(&questions), "{questions}");
        // A round that is longer than those is news.
        let now = Duration::from_millis(2_001);
        assert!(asking.wants(480, 48, false, now));
    }

    #[test]
    fn a_hole_counts_also_when_no_sound_follows() {
        let info = StreamInfo {
            device: DeviceId("one".into()),
            rate: 48_000,
            layout: Layout {
                format: SampleFormat::F32,
                channels: 1,
            },
            period: 480,
            longest: 480,
            default_period: 480,
            buffer: 480,
            latency: Duration::ZERO,
            raw: false,
            realtime: false,
        };
        let sound = [0; 4 * 480];
        // What the server gives, how many holes that has, and their length.
        for (given, gaps, lost) in [
            (&[Some(&sound[..]), None][..], 1, 480),
            (&[None, None], 1, 960),
            (&[None, Some(&sound[..]), None], 2, 960),
            (&[None, Some(&sound[..])], 1, 480),
            (&[Some(&sound[..])], 0, 0),
        ] {
            let (mut outbox, _inbox) = crate::link::mailbox();
            let counters = Arc::new(crate::stats::Counters::default());
            let (wake, trouble) = (Arc::default(), Arc::default());
            let half = crate::capture::connect(&info, counters.clone(), wake, trouble, &mut outbox);
            let mut half = half.unwrap();
            let mut pieces = Pieces::new(&mut half, Clock::new());
            for bytes in given {
                pieces.take(*bytes, 480);
            }
            drop(pieces);
            let count = |counter: &std::sync::atomic::AtomicU64| counter.load(Ordering::SeqCst);
            assert_eq!((count(&counters.gaps), count(&counters.lost)), (gaps, lost));
        }
    }

    #[test]
    fn a_late_round_does_not_move_the_next_one() {
        let ms = Duration::from_millis;
        let round = |last: u64, now: u64| ms(now) - remainder(ms(now - last), ms(10));
        assert_eq!(round(100, 110), ms(110));
        assert_eq!(round(100, 113), ms(110));
        assert_eq!(round(100, 137), ms(130));
        assert_eq!(remainder(ms(5), Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn a_call_from_before_the_wait_is_not_lost() {
        let mainloop = Mainloop::new().unwrap();
        let clock = Clock::new();
        let (short, long) = (Duration::from_millis(50), Duration::from_secs(20));
        mainloop.turn(short, || false).unwrap();
        assert!(clock.now() >= short);
        for _ in 0..100 {
            mainloop.wake();
            mainloop.turn(long, || true).unwrap();
        }
        // And one during the wait ends it.
        let other = mainloop.clone();
        let caller = std::thread::spawn(move || {
            std::thread::sleep(short);
            other.wake();
        });
        mainloop.turn(long, || false).unwrap();
        caller.join().unwrap();
        assert!(clock.now() < long);
    }

    #[test]
    fn a_server_that_is_not_there_is_a_plain_error() {
        let backend = Pulse::new(Some("unix:/nowhere/at/all"));
        assert_eq!(
            backend.devices(Direction::Playback).err(),
            Some(Failure::NoService)
        );
        let request = OpenRequest {
            device: DeviceId("any".into()),
            period: Default::default(),
            stretch: 1,
            processing: Default::default(),
            duck_others: false,
        };
        let connect: Connect<PlaybackOut> = Box::new(|_| panic!("there is no device"));
        let result = backend.open_playback(&request, connect, Arc::new(Wake::new()));
        assert_eq!(result.err(), Some(Failure::NoService));
    }

    #[test]
    fn the_clock_is_the_one_of_the_system() {
        let backend = Pulse::new(None);
        let (first, second) = (backend.now(), backend.now());
        assert!(first <= second);
        let passed = backend.stamp(second) - backend.stamp(first);
        assert_eq!(u128::from(passed), (second - first).as_nanos());
    }
}
