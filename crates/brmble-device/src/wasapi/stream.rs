//! Opens a device and runs its audio thread.
//!
//! Everything about a stream happens on that one thread: opening, the loop and closing. WASAPI wants
//! `GetBuffer` and `ReleaseBuffer` on the same thread anyway.
//!
//! Exclusive mode would be one more way to start next to those in [`Fresh`], with a period of the
//! hardware and a fixed number of frames per round. Nothing outside this file would change.

use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_E_ENGINE_PERIODICITY_LOCKED,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMOPTIONS_NONE,
    AUDCLNT_STREAMOPTIONS_RAW, AUDIO_DUCKING_OPTIONS_DO_NOT_DUCK_OTHER_STREAMS,
    AUDIO_STREAM_CATEGORY, AudioCategory_Communications, AudioCategory_GameChat,
    AudioCategory_Other, AudioClientProperties, IAudioCaptureClient, IAudioClient, IAudioClient2,
    IAudioClient3, IAudioClientDuckingControl, IAudioClock, IAudioRenderClient,
    IAudioSessionControl2, IAudioSessionManager2, IMMDevice, WAVE_FORMAT_PCM, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::Storage::EnhancedStorage::PKEY_Devices_AudioDevice_RawProcessingSupported;
use windows::Win32::System::Com::{CLSCTX_ALL, CoTaskMemFree};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows::core::{Error, Interface, PCWSTR};

use super::{Boost, Clock, failure, find, property};
use crate::backend::{
    Connect, Direction, Failure, OpenRequest, Periods, Processing, Running, StreamInfo,
};
use crate::capture::CaptureIn;
use crate::playback::{PlaybackOut, Playing};
use crate::sample::{Layout, SampleFormat};
use crate::wake::Wake;

/// A running device that does nothing for this long has stopped.
const QUIET_MS: u32 = 1_000;
/// Opening a device should take less. After this the caller gets an answer anyway.
const OPENING: Duration = Duration::from_secs(10);

/// An event of Windows that starts unset and resets itself.
struct Event(HANDLE);

// SAFETY: a handle is a number for the whole process, and every thread may use it.
unsafe impl Send for Event {}
// SAFETY: as above. Setting and waiting for an event at the same time is what it is for.
unsafe impl Sync for Event {}

impl Event {
    fn new() -> Result<Self, Failure> {
        // SAFETY: a plain call without attributes or name.
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR::null()) };
        handle.map(Self).map_err(failure)
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and this is its last use.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub(super) struct Shared {
    event: Event,
    stop: AtomicBool,
    failure: OnceLock<Failure>,
}

struct Handle {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Running for Handle {
    fn failure(&self) -> Option<Failure> {
        self.shared.failure.get().copied()
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // SAFETY: the event lives as long as `shared`.
        let _ = unsafe { SetEvent(self.shared.event.0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The half of a stream that runs on the audio thread, for each direction.
pub(super) trait End: Sized + 'static {
    const DIRECTION: Direction;

    /// Starts the device, says so to `opened`, and runs until `shared.stop`. Returns why it cannot
    /// start or go on.
    fn run(
        self,
        client: &Client,
        shared: &Shared,
        clock: Clock,
        opened: &Opened,
    ) -> Result<(), Failure>;
}

type Opened = Sender<Result<(), Failure>>;

pub(super) fn open<T: End>(
    request: &OpenRequest,
    connect: Connect<T>,
    wake: Arc<Wake>,
    clock: Clock,
) -> Result<Box<dyn Running>, Failure> {
    let shared = Arc::new(Shared {
        event: Event::new()?,
        stop: AtomicBool::new(false),
        failure: OnceLock::new(),
    });
    let (opened, answer) = channel();
    let (request, theirs) = (request.clone(), shared.clone());
    let audio = move || {
        let boost = Boost::new();
        let result =
            Client::open(&request, T::DIRECTION, &theirs, boost.is_some()).and_then(|client| {
                if theirs.stop.load(Ordering::Acquire) {
                    // It took so long that `open` has given up.
                    return Ok(());
                }
                let end = connect(&client.info)?;
                end.run(&client, &theirs, clock, &opened)
            });
        if let Err(why) = result {
            // Whichever is still wanted: the answer to `open`, or the news that it ended.
            let _ = theirs.failure.set(why);
            let _ = opened.send(Err(why));
            wake.call();
        }
    };
    let thread = thread::Builder::new()
        .name("audio".into())
        .spawn(audio)
        .map_err(|error| Failure::Other(error.raw_os_error().unwrap_or(-1)))?;
    match answer.recv_timeout(OPENING) {
        Ok(Ok(())) => Ok(Box::new(Handle {
            shared,
            thread: Some(thread),
        })),
        Ok(Err(why)) => {
            let _ = thread.join();
            Err(why)
        }
        Err(_) => {
            // The thread hangs in Windows. It ends by itself once that lets go.
            shared.stop.store(true, Ordering::Release);
            Err(Failure::Stalled)
        }
    }
}

/// The format of a device as WASAPI returned it.
struct Format(*mut WAVEFORMATEX);

impl Drop for Format {
    fn drop(&mut self) {
        // SAFETY: WASAPI leaves freeing it to us.
        unsafe { CoTaskMemFree(Some(self.0.cast_const().cast())) };
    }
}

impl Format {
    /// Rate and layout, if this crate can use them.
    fn read(&self) -> Result<(u32, Layout), Failure> {
        // SAFETY: WASAPI returned a valid format. The type needs no alignment.
        let format = unsafe { *self.0 };
        let (mut tag, bits) = (u32::from(format.wFormatTag), format.wBitsPerSample);
        if tag == WAVE_FORMAT_EXTENSIBLE && format.cbSize >= 22 {
            // SAFETY: the tag and the size say that it is the longer type.
            let kind = unsafe { (*self.0.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat };
            tag = match kind {
                KSDATAFORMAT_SUBTYPE_IEEE_FLOAT => WAVE_FORMAT_IEEE_FLOAT,
                KSDATAFORMAT_SUBTYPE_PCM => WAVE_FORMAT_PCM,
                _ => return Err(Failure::Unsupported),
            };
        }
        let sample = match (tag, bits) {
            (WAVE_FORMAT_IEEE_FLOAT, 32) => SampleFormat::F32,
            (WAVE_FORMAT_PCM, 16) => SampleFormat::I16,
            (WAVE_FORMAT_PCM, 24) => SampleFormat::I24,
            (WAVE_FORMAT_PCM, 32) => SampleFormat::I32,
            _ => return Err(Failure::Unsupported),
        };
        let layout = Layout {
            format: sample,
            channels: format.nChannels,
        };
        let block = usize::from(format.nBlockAlign);
        if layout.channels == 0 || layout.frame_bytes() != block || format.nSamplesPerSec == 0 {
            return Err(Failure::Unsupported);
        }
        Ok((format.nSamplesPerSec, layout))
    }
}

/// A client that knows its device but is not initialised. After an error in one of the `start`
/// functions WASAPI wants a new one.
struct Fresh {
    client: IAudioClient,
    format: Format,
    info: StreamInfo,
}

impl Fresh {
    fn new(
        device: &IMMDevice,
        request: &OpenRequest,
        direction: Direction,
    ) -> Result<Self, Failure> {
        // SAFETY: a plain call.
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(failure)?;
        // WASAPI wants the properties before anything else, also before reading the format.
        let mut raw = request.processing == Processing::Raw && offers_raw(device);
        raw = raw && set_properties(&client, request, direction, true);
        if !raw {
            // If this fails too, the stream runs like that of any other program.
            set_properties(&client, request, direction, false);
        }
        // SAFETY: plain calls with a pointer to a local.
        let (format, default) = unsafe {
            let format = Format(client.GetMixFormat().map_err(failure)?);
            let mut default = 0;
            client
                .GetDevicePeriod(Some(&mut default), None)
                .map_err(failure)?;
            (format, units(default))
        };
        let (rate, layout) = format.read()?;
        let period = (default.as_secs_f64() * f64::from(rate)).round() as u32;
        let info = StreamInfo {
            device: request.device.clone(),
            rate,
            layout,
            period,
            default_period: period,
            buffer: 0,
            latency: Duration::ZERO,
            raw,
            realtime: false,
        };
        Ok(Self {
            client,
            format,
            info,
        })
    }

    /// Initialises the client with a period below the default, if the device has one and `request`
    /// wants it. Returns whether it did.
    fn start_short(&mut self, request: &OpenRequest) -> Result<bool, Failure> {
        let Ok(client) = self.client.cast::<IAudioClient3>() else {
            return Ok(false);
        };
        let (mut default, mut step, mut shortest, mut longest) = (0, 0, 0, 0);
        // SAFETY: a plain call with the format of this device and pointers to locals.
        unsafe {
            client.GetSharedModeEnginePeriod(
                self.format.0,
                &mut default,
                &mut step,
                &mut shortest,
                &mut longest,
            )
        }
        .map_err(failure)?;
        let periods = Periods {
            default,
            step,
            shortest,
            longest,
        };
        let period = periods.choose(request);
        if period >= default {
            return Ok(false);
        }
        self.start_with(&client, period)?;
        self.info.default_period = default;
        Ok(true)
    }

    /// Initialises the client with the period that another program has fixed for this device.
    fn start_current(&mut self) -> Result<bool, Failure> {
        let client = self.client.cast::<IAudioClient3>().map_err(failure)?;
        let (mut format, mut period) = (std::ptr::null_mut(), 0);
        // SAFETY: a plain call with pointers to locals. The format is ours to free.
        unsafe {
            client
                .GetCurrentSharedModeEnginePeriod(&mut format, &mut period)
                .map_err(failure)?;
            drop(Format(format));
        }
        self.start_with(&client, period)?;
        Ok(true)
    }

    fn start_with(&mut self, client: &IAudioClient3, period: u32) -> Result<(), Failure> {
        // SAFETY: a plain call with the format of this device.
        unsafe {
            client.InitializeSharedAudioStream(
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                period,
                self.format.0,
                None,
            )
        }
        .map_err(failure)?;
        self.info.period = period;
        Ok(())
    }

    /// Initialises the client the way that works on every device since Windows Vista.
    fn start_default(&mut self) -> Result<(), Failure> {
        // SAFETY: a plain call with the format of this device.
        unsafe {
            self.client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                0,
                0,
                self.format.0,
                None,
            )
        }
        .map_err(failure)
    }
}

/// A client that is initialised but silent. Dropping it stops the sound.
pub(super) struct Client {
    client: IAudioClient,
    info: StreamInfo,
}

impl Client {
    fn open(
        request: &OpenRequest,
        direction: Direction,
        shared: &Shared,
        realtime: bool,
    ) -> Result<Self, Failure> {
        // Always by its own id, also when it is the default. Windows turns down other programs when
        // a stream is opened on "the device for calls", which official Mumble avoids this way too.
        let device = find(&request.device, direction)?.ok_or(Failure::NoDevice)?;
        if direction == Direction::Playback {
            keep_level(&device);
        }
        let mut fresh = Fresh::new(&device, request, direction)?;
        let mut started = fresh.start_short(request);
        if started == Err(Failure::Other(AUDCLNT_E_ENGINE_PERIODICITY_LOCKED.0)) {
            fresh = Fresh::new(&device, request, direction)?;
            started = fresh.start_current();
        }
        if started != Ok(true) {
            fresh = Fresh::new(&device, request, direction)?;
            fresh.start_default()?;
        }
        let Fresh {
            client, mut info, ..
        } = fresh;
        info.realtime = realtime;
        if direction == Direction::Playback && !request.duck_others {
            keep_others(&client);
        }
        // SAFETY: plain calls on an initialised client. The thread that owns the client also holds
        // `shared`, so the event outlives it.
        unsafe {
            client.SetEventHandle(shared.event.0).map_err(failure)?;
            info.buffer = client.GetBufferSize().map_err(failure)?;
            info.latency = units(client.GetStreamLatency().unwrap_or(0));
        }
        Ok(Self { client, info })
    }

    /// Waits for the device. Returns false when the stream has to end.
    fn wait(&self, shared: &Shared) -> Result<bool, Failure> {
        // SAFETY: the event lives as long as `shared`.
        let result = unsafe { WaitForSingleObject(shared.event.0, QUIET_MS) };
        if shared.stop.load(Ordering::Acquire) {
            return Ok(false);
        }
        match result {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Err(Failure::Stalled),
            _ => Err(failure(Error::from_thread())),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // SAFETY: a plain call. It fails if the stream never started or the device is gone.
        let _ = unsafe { self.client.Stop() };
    }
}

/// WASAPI counts in units of 100 ns.
fn units(count: i64) -> Duration {
    Duration::from_nanos(u64::try_from(count).unwrap_or(0).saturating_mul(100))
}

/// What the stream is for. It decides whether Windows turns other programs down, and which effects
/// of Windows and the driver work on it.
fn category(request: &OpenRequest, direction: Direction) -> AUDIO_STREAM_CATEGORY {
    match direction {
        // "Similar to AudioCategory_Communications except that GameChat will not attenuate other
        // streams", says the documentation.
        Direction::Playback if !request.duck_others => AudioCategory_GameChat,
        Direction::Playback => AudioCategory_Communications,
        // Allowed for a microphone are Communications, Speech and Other. The first asks for the
        // echo and noise reduction that comes with the driver, which would add to our own.
        Direction::Capture if request.processing == Processing::Voice => {
            AudioCategory_Communications
        }
        Direction::Capture => AudioCategory_Other,
    }
}

fn set_properties(
    client: &IAudioClient,
    request: &OpenRequest,
    direction: Direction,
    raw: bool,
) -> bool {
    let properties = AudioClientProperties {
        cbSize: size_of::<AudioClientProperties>() as u32,
        bIsOffload: false.into(),
        eCategory: category(request, direction),
        Options: if raw {
            AUDCLNT_STREAMOPTIONS_RAW
        } else {
            AUDCLNT_STREAMOPTIONS_NONE
        },
    };
    client
        .cast::<IAudioClient2>()
        // SAFETY: a plain call with a pointer to a local, before the client is initialised.
        .and_then(|client| unsafe { client.SetClientProperties(&properties) })
        .is_ok()
}

fn offers_raw(device: &IMMDevice) -> bool {
    let offered = property(device, &PKEY_Devices_AudioDevice_RawProcessingSupported);
    offered.is_some_and(|value| bool::try_from(&value).unwrap_or(false))
}

/// Asks Windows not to turn *us* down when another program starts a call. If it refuses, the stream
/// still works.
fn keep_level(device: &IMMDevice) {
    // SAFETY: plain calls. The session is the default one of this process, which the stream joins.
    let _ = unsafe {
        device
            .Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)
            .and_then(|manager| manager.GetAudioSessionControl(None, 0))
            .and_then(|session| session.cast::<IAudioSessionControl2>())
            .and_then(|session| session.SetDuckingPreference(true))
    };
}

/// Asks Windows not to turn others down because of this stream. Only newer versions know this, so the
/// category says the same.
fn keep_others(client: &IAudioClient) {
    // SAFETY: plain calls on an initialised client.
    let _ = unsafe {
        client
            .GetService::<IAudioClientDuckingControl>()
            .and_then(|control| {
                let options = AUDIO_DUCKING_OPTIONS_DO_NOT_DUCK_OTHER_STREAMS;
                control.SetDuckingOptionsForCurrentStream(options)
            })
    };
}

impl End for CaptureIn {
    const DIRECTION: Direction = Direction::Capture;

    fn run(
        mut self,
        client: &Client,
        shared: &Shared,
        clock: Clock,
        opened: &Opened,
    ) -> Result<(), Failure> {
        let frame_bytes = client.info.layout.frame_bytes();
        // SAFETY: plain calls on an initialised client. It starts only when everything is there.
        let device: IAudioCaptureClient = unsafe {
            let device = client.client.GetService().map_err(failure)?;
            client.client.Start().map_err(failure)?;
            device
        };
        let _ = opened.send(Ok(()));

        // Where the next packet should begin, once there was one.
        let mut expected: Option<u64> = None;
        while client.wait(shared)? {
            // SAFETY: a plain call.
            while unsafe { device.GetNextPacketSize() }.map_err(failure)? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                let (mut position, mut stamp) = (0, 0);
                // SAFETY: a plain call with pointers to locals. The packet is given back below, on
                // the same thread, before the next one is asked for.
                unsafe {
                    device.GetBuffer(
                        &mut data,
                        &mut frames,
                        &mut flags,
                        Some(&mut position),
                        Some(&mut stamp),
                    )
                }
                .map_err(failure)?;
                let has = |flag: i32| flags & flag as u32 != 0;
                let count = frames as usize;
                let bytes = if has(AUDCLNT_BUFFERFLAGS_SILENT.0) || data.is_null() {
                    None
                } else {
                    // SAFETY: WASAPI promises this many frames of the format that the client was
                    // opened with, until `ReleaseBuffer`.
                    Some(unsafe { slice::from_raw_parts(data, count * frame_bytes) })
                };
                let time = if has(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0) {
                    clock.now().saturating_sub(client.info.time(count))
                } else {
                    clock.time(stamp)
                };
                let lost = match expected {
                    Some(expected) if has(AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0) => {
                        gap(expected, position, client.info.rate)
                    }
                    // The first packet has the flag as well.
                    _ => 0,
                };
                expected = Some(position.saturating_add(u64::from(frames)));
                self.push(bytes, count, time, lost);
                // SAFETY: as many frames as `GetBuffer` gave. Nobody holds `bytes` any more.
                unsafe { device.ReleaseBuffer(frames) }.map_err(failure)?;
            }
        }
        Ok(())
    }
}

/// Frames that are missing when Windows says that there is a gap. It gives no number, but the
/// position of the packet shows it.
fn gap(expected: u64, position: u64, rate: u32) -> u64 {
    match position.saturating_sub(expected) {
        // More than a second is no gap but a new count.
        lost if lost <= u64::from(rate) => lost.max(1),
        _ => 1,
    }
}

impl End for PlaybackOut {
    const DIRECTION: Direction = Direction::Playback;

    fn run(
        mut self,
        client: &Client,
        shared: &Shared,
        clock: Clock,
        opened: &Opened,
    ) -> Result<(), Failure> {
        let info = &client.info;
        let frame_bytes = info.layout.frame_bytes();
        let silence = (self.before_start() as u32).min(info.buffer);
        // SAFETY: plain calls on an initialised client. The silence is no longer than the buffer,
        // which is empty, and the flag says that its content does not matter.
        let (device, place, frequency) = unsafe {
            let device: IAudioRenderClient = client.client.GetService().map_err(failure)?;
            let place: IAudioClock = client.client.GetService().map_err(failure)?;
            let frequency = place.GetFrequency().map_err(failure)?;
            device.GetBuffer(silence).map_err(failure)?;
            device
                .ReleaseBuffer(silence, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                .map_err(failure)?;
            client.client.Start().map_err(failure)?;
            (device, place, frequency.max(1))
        };
        let _ = opened.send(Ok(()));

        while client.wait(shared)? {
            // SAFETY: plain calls with pointers to locals.
            let (queued, playing) = unsafe {
                let queued = client.client.GetCurrentPadding().map_err(failure)?;
                let (mut position, mut stamp) = (0, 0);
                let known = place.GetPosition(&mut position, Some(&mut stamp)).is_ok();
                let frame = u128::from(position) * u128::from(info.rate) / u128::from(frequency);
                let playing = Playing {
                    frame: frame as u64,
                    time: clock.time(stamp),
                };
                // Before the first sound the clock stands still and says nothing.
                (queued, (known && position > 0).then_some(playing))
            };
            let now = clock.now();
            let room = info.buffer.saturating_sub(queued) as usize;
            let count = self.plan(queued as usize, now).min(room);
            if count == 0 {
                self.write(&mut [], queued as usize, playing, now);
                continue;
            }
            // SAFETY: no more than what is free. WASAPI promises that many frames of the format
            // that the client was opened with, until `ReleaseBuffer`, and nobody else has them.
            unsafe {
                let data = device.GetBuffer(count as u32).map_err(failure)?;
                let bytes = slice::from_raw_parts_mut(data, count * frame_bytes);
                self.write(bytes, queued as usize, playing, now);
                device.ReleaseBuffer(count as u32, 0).map_err(failure)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{DeviceId, Period};

    fn request(processing: Processing, duck_others: bool) -> OpenRequest {
        OpenRequest {
            device: DeviceId("{0.0.0.00000000}.{no-such-device}".into()),
            period: Period::Shortest,
            stretch: 1,
            processing,
            duck_others,
        }
    }

    #[test]
    fn a_gap_is_as_long_as_the_position_says() {
        assert_eq!(gap(480, 480, 48_000), 1);
        assert_eq!(gap(480, 960, 48_000), 480);
        assert_eq!(gap(960, 480, 48_000), 1);
        assert_eq!(gap(0, u64::MAX, 48_000), 1);
    }

    #[test]
    fn other_programs_are_turned_down_only_on_request() {
        let playback = |duck| category(&request(Processing::System, duck), Direction::Playback);
        assert_eq!(playback(false), AudioCategory_GameChat);
        assert_eq!(playback(true), AudioCategory_Communications);
        let capture = |processing| category(&request(processing, true), Direction::Capture);
        assert_eq!(capture(Processing::System), AudioCategory_Other);
        assert_eq!(capture(Processing::Raw), AudioCategory_Other);
        assert_eq!(capture(Processing::Voice), AudioCategory_Communications);
    }

    #[test]
    fn a_format_is_read_with_care() {
        /// As WASAPI gives it, in memory that COM can free.
        fn format(tag: u32, bits: u16, channels: u16, block: u16, kind: usize) -> Format {
            use windows::Win32::System::Com::CoTaskMemAlloc;
            let format = WAVEFORMATEX {
                wFormatTag: tag as u16,
                nChannels: channels,
                nSamplesPerSec: 44_100,
                nAvgBytesPerSec: 44_100 * u32::from(block),
                nBlockAlign: block,
                wBitsPerSample: bits,
                cbSize: 22,
            };
            let kinds = [
                KSDATAFORMAT_SUBTYPE_PCM,
                KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
                windows::core::GUID::zeroed(),
            ];
            let long = WAVEFORMATEXTENSIBLE {
                Format: format,
                SubFormat: kinds[kind],
                ..Default::default()
            };
            // SAFETY: the memory is as large as what is written to it.
            unsafe {
                let memory = CoTaskMemAlloc(size_of::<WAVEFORMATEXTENSIBLE>());
                let memory = memory.cast::<WAVEFORMATEXTENSIBLE>();
                assert!(!memory.is_null());
                memory.write_unaligned(long);
                Format(memory.cast())
            }
        }
        let read = |tag, bits, channels, block, kind| {
            let result = format(tag, bits, channels, block, kind).read();
            result
                .map(|(_, layout)| (layout.format, layout.channels))
                .ok()
        };
        let extensible = WAVE_FORMAT_EXTENSIBLE;
        assert_eq!(read(extensible, 32, 2, 8, 1), Some((SampleFormat::F32, 2)));
        assert_eq!(read(extensible, 24, 6, 18, 0), Some((SampleFormat::I24, 6)));
        assert_eq!(read(extensible, 32, 1, 4, 0), Some((SampleFormat::I32, 1)));
        assert_eq!(
            read(WAVE_FORMAT_PCM, 16, 2, 4, 2),
            Some((SampleFormat::I16, 2))
        );
        let float = read(WAVE_FORMAT_IEEE_FLOAT, 32, 1, 4, 2);
        assert_eq!(float, Some((SampleFormat::F32, 1)));
        assert_eq!(read(extensible, 32, 2, 8, 2), None);
        assert_eq!(read(extensible, 64, 2, 16, 1), None);
        assert_eq!(read(WAVE_FORMAT_PCM, 16, 2, 6, 2), None);
        assert_eq!(read(WAVE_FORMAT_PCM, 16, 0, 0, 2), None);
    }

    /// Goes through the whole path of a real stream, up to the point where a device is needed.
    /// The id belongs to no device, so nothing can be opened.
    #[test]
    fn a_device_that_does_not_exist_is_a_plain_error() {
        let backend = crate::wasapi::Wasapi::new();
        let connect: Connect<PlaybackOut> = Box::new(|_| panic!("there is no device"));
        let request = request(Processing::System, false);
        let result = open(&request, connect, Arc::new(Wake::new()), backend.clock);
        // The second is for a computer without the audio service.
        let expected = [Failure::NoDevice, Failure::NoService];
        assert!(expected.contains(&result.err().unwrap()));
    }
}
