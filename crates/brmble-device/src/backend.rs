//! What every platform has to provide. Nothing here knows a platform.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::capture::CaptureIn;
use crate::playback::PlaybackOut;
use crate::sample::Layout;
use crate::wake::Wake;
use crate::{Priority, Time};

/// Names a device on this computer. It stays the same after a restart, so it can be stored. The
/// text means something to the backend only.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceId(pub String);

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Capture,
    Playback,
}

/// Which default device to follow. Some systems have only one; there both mean the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// The device for calls. Official Mumble uses this one as well.
    Voice,
    /// The device for music and games.
    Media,
}

/// What a device looks like, as far as the system knows. Only for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Speakers,
    Headphones,
    Headset,
    Microphone,
    /// A plug for a cable, analogue or digital.
    Line,
    Unknown,
}

/// How a device is connected, as far as the system knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Connection {
    /// Part of the computer, also when something is plugged into it.
    BuiltIn,
    Usb,
    /// Opening the microphone of a Bluetooth headset switches the whole headset to the quality of a
    /// telephone, for every program, until it is closed. Ask the user before doing that.
    Bluetooth,
    /// Made by a program.
    Virtual,
    /// The system told something that we do not know. Can be anything, Bluetooth too.
    Unknown,
    /// The system did not answer this time. Can be Bluetooth, so ask again before opening it.
    Unread,
}

/// A device that is there now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub name: String,
    pub direction: Direction,
    pub kind: Kind,
    pub connection: Connection,
}

/// Why there is no sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Failure {
    /// The device is not there: unplugged, switched off, or there is none at all.
    NoDevice,
    /// The device was changed under the stream, for example its sample rate. Opening it again can
    /// work at once. This is also the first sign of a device that is being unplugged.
    Changed,
    /// Another program has the device for itself.
    Busy,
    /// The user or the system does not allow it. Usually about the microphone.
    Denied,
    /// The audio system itself does not answer.
    NoService,
    /// The device stopped asking for sound without an error, for example during sleep.
    Stalled,
    /// Something with a higher priority took the sound, such as a phone call.
    Interrupted,
    /// A microphone was asked to play, or a loudspeaker to record.
    WrongDirection,
    /// The device has no format that this crate can use.
    Unsupported,
    /// Anything else, with the code of the system.
    Other(i32),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Failure::NoDevice => "no such device",
            Failure::Changed => "the device was changed or removed",
            Failure::Busy => "another program has the device for itself",
            Failure::Denied => "access denied",
            Failure::NoService => "the audio service does not answer",
            Failure::Stalled => "the device stopped",
            Failure::Interrupted => "interrupted by the system",
            Failure::WrongDirection => "the device is for the other direction",
            Failure::Unsupported => "unsupported format",
            Failure::Other(code) => return write!(f, "system error {code:#010x}"),
        };
        f.write_str(text)
    }
}

impl std::error::Error for Failure {}

/// What the system may do to the sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Processing {
    /// Whatever the user has set for ordinary programs. The same as official Mumble gets.
    #[default]
    System,
    /// As little as possible, if the device offers that.
    Raw,
    /// The echo and noise reduction of the system for calls. On phones this is the best choice;
    /// the engine must then leave its own off.
    Voice,
}

/// How often the device should ask for sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Period {
    /// As often as it can, for the lowest delay.
    #[default]
    Shortest,
    /// As often as the system does by itself.
    Default,
}

/// A stream to open, on one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRequest {
    pub device: DeviceId,
    pub period: Period,
    /// Make the shortest period this many times longer, up to the default. Above 1 after dropouts.
    pub stretch: u32,
    pub processing: Processing,
    /// Let the system turn down other programs.
    pub duck_others: bool,
}

/// What the device really does. Asking for something is never a promise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    pub device: DeviceId,
    /// Frames per second. The rings and converters bring this to 48 kHz.
    pub rate: u32,
    pub layout: Layout,
    /// Frames that the device takes or gives each time now, usually. Another program can make this
    /// shorter at any moment, and then longer again. [`Event::Period`](crate::Event::Period) tells.
    pub period: u32,
    /// The longest that it can become while this stream runs. That is what the stream asked for, and
    /// what the buffers are filled for.
    pub longest: u32,
    /// The same if nobody asks for less.
    pub default_period: u32,
    /// Frames that the buffer of the device holds.
    pub buffer: u32,
    /// Delay between that buffer and the outside, as the system reports it. Often too optimistic.
    pub latency: Duration,
    /// Whether [`Processing::Raw`] is in effect.
    pub raw: bool,
    /// Whether the audio thread got its high priority.
    pub realtime: bool,
}

impl StreamInfo {
    /// A number of frames of this device as time.
    pub fn time(&self, frames: usize) -> Duration {
        frames_to_time(frames as u64, self.rate)
    }
}

pub(crate) fn frames_to_time(frames: u64, rate: u32) -> Duration {
    let nanos = u128::from(frames) * 1_000_000_000 / u128::from(rate.max(1));
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

/// Makes the half that the audio thread uses, once the format is known. It may allocate, so the
/// backend calls it before the stream starts.
pub type Connect<T> = Box<dyn FnOnce(&StreamInfo) -> Result<T, Failure> + Send>;

/// A stream that runs. Dropping it stops the sound and waits until its audio thread is done.
pub trait Running: Send {
    /// Why it ended, or nothing while it runs. The backend also calls the [`Wake`] it was given.
    fn failure(&self) -> Option<Failure>;

    /// The period that the device really uses now, in frames, if the system can tell.
    fn period(&self) -> Option<u32> {
        None
    }
}

/// The audio system of a platform.
///
/// Calls may take long, up to seconds when the system is in trouble. They are never made on an
/// audio thread.
pub trait Backend: Send + Sync {
    /// The clock of every [`Time`] in this crate. It never runs backwards.
    fn now(&self) -> Time;

    /// The same moment in nanoseconds on the clock that other programs can read too, such as a
    /// harness that records what we play. On Windows that is the performance counter, on
    /// Android and Linux the monotonic clock.
    fn stamp(&self, time: Time) -> u64;

    /// The devices that are there. Opens none of them.
    fn devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, Failure>;

    /// The default device, or nothing if there is none.
    fn default_device(&self, direction: Direction, role: Role)
    -> Result<Option<DeviceId>, Failure>;

    /// Whether the device is there now. [`Failure::WrongDirection`] if it is there or not, but can
    /// never be used this way.
    fn is_present(&self, direction: Direction, device: &DeviceId) -> Result<bool, Failure>;

    /// Calls `wake` whenever devices come or go or the default changes, until the result is
    /// dropped. A change may be reported more than once, or late.
    fn watch(&self, wake: Arc<Wake>) -> Result<Box<dyn Send>, Failure>;

    /// Opens a microphone and starts it. `wake` is called when it ends by itself. Refuses a
    /// loudspeaker with [`Failure::WrongDirection`].
    fn open_capture(
        &self,
        request: &OpenRequest,
        connect: Connect<CaptureIn>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure>;

    /// Opens a loudspeaker and starts it. `wake` is called when it ends by itself. Refuses a
    /// microphone with [`Failure::WrongDirection`].
    fn open_playback(
        &self,
        request: &OpenRequest,
        connect: Connect<PlaybackOut>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure>;

    /// Gives the current thread the priority of an audio thread, see [`crate::raise_priority`]. Only
    /// a backend with real devices does. Too many of those threads hold up each other, and with them
    /// the sound of every other program.
    fn raise_priority(&self) -> Option<Priority> {
        None
    }
}

/// The periods that a device offers, in frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Periods {
    pub default: u32,
    /// A period must be a multiple of this.
    pub step: u32,
    pub shortest: u32,
    pub longest: u32,
}

impl Periods {
    /// The allowed period that comes closest to what `request` asks for, never below it.
    pub fn choose(&self, request: &OpenRequest) -> u32 {
        if request.period == Period::Default {
            return self.default;
        }
        let wanted = self.shortest.saturating_mul(request.stretch.max(1));
        if wanted >= self.default {
            return self.default;
        }
        let step = self.step.max(1);
        let allowed = wanted.div_ceil(step).saturating_mul(step);
        allowed.min(self.longest).min(self.default)
    }
}

/// For platforms that have no backend yet: there is never a device.
#[derive(Debug)]
pub struct NoDevices {
    start: std::time::Instant,
}

impl Default for NoDevices {
    fn default() -> Self {
        Self {
            start: std::time::Instant::now(),
        }
    }
}

impl Backend for NoDevices {
    fn now(&self) -> Time {
        self.start.elapsed()
    }

    /// Nothing to compare with, because nothing plays.
    fn stamp(&self, time: Time) -> u64 {
        time.as_nanos() as u64
    }

    fn devices(&self, _: Direction) -> Result<Vec<DeviceInfo>, Failure> {
        Ok(Vec::new())
    }

    fn default_device(&self, _: Direction, _: Role) -> Result<Option<DeviceId>, Failure> {
        Ok(None)
    }

    fn is_present(&self, _: Direction, _: &DeviceId) -> Result<bool, Failure> {
        Ok(false)
    }

    fn watch(&self, _: Arc<Wake>) -> Result<Box<dyn Send>, Failure> {
        Ok(Box::new(()))
    }

    fn open_capture(
        &self,
        _: &OpenRequest,
        _: Connect<CaptureIn>,
        _: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        Err(Failure::NoDevice)
    }

    fn open_playback(
        &self,
        _: &OpenRequest,
        _: Connect<PlaybackOut>,
        _: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        Err(Failure::NoDevice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(period: Period, stretch: u32) -> OpenRequest {
        OpenRequest {
            device: DeviceId("x".into()),
            period,
            stretch,
            processing: Processing::System,
            duck_others: false,
        }
    }

    #[test]
    fn the_period_is_always_one_that_the_device_allows() {
        // The example in Microsoft's documentation of GetSharedModeEnginePeriod.
        let periods = Periods {
            default: 448,
            step: 4,
            shortest: 48,
            longest: 448,
        };
        let shortest = |stretch| periods.choose(&request(Period::Shortest, stretch));
        assert_eq!([1, 2, 8, 100].map(shortest), [48, 96, 384, 448]);
        assert_eq!(shortest(0), 48);
        assert_eq!(periods.choose(&request(Period::Default, 1)), 448);

        // Multiples of a step that does not fit the shortest period, and a longer longest one.
        let odd = Periods {
            default: 480,
            step: 32,
            shortest: 100,
            longest: 960,
        };
        let shortest = |stretch| odd.choose(&request(Period::Shortest, stretch));
        assert_eq!([1, 2, 4, 5].map(shortest), [128, 224, 416, 480]);

        // Only one period.
        let fixed = Periods {
            default: 480,
            step: 480,
            shortest: 480,
            longest: 480,
        };
        assert_eq!(fixed.choose(&request(Period::Shortest, 1)), 480);
    }

    #[test]
    fn frames_become_time_without_overflow() {
        assert_eq!(frames_to_time(480, 48_000), Duration::from_millis(10));
        assert_eq!(frames_to_time(441, 44_100), Duration::from_millis(10));
        assert!(frames_to_time(u64::MAX, 1) > Duration::from_secs(1));
        assert!(frames_to_time(1, 0) > Duration::ZERO);
    }
}
