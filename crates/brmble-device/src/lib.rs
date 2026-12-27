//! Audio devices: one interface, a backend for each platform, and an imagined computer for tests.
//!
//! A stream has three parts:
//!
//! - [`CaptureReader`] or [`PlaybackWriter`] for the thread of the engine. It never allocates or
//!   locks, and works with mono samples at 48 kHz.
//! - [`Driver`], which opens the device and keeps the stream alive on a thread of its own.
//! - [`Stream`], with which the rest of the program chooses a device and reads the state.
//!
//! ```no_run
//! use brmble_device::{StreamConfig, playback, system};
//! use std::time::Duration;
//!
//! let backend = system();
//! let config = StreamConfig::default();
//! let (driver, mut writer) = playback(backend.clone(), config, |event| println!("{event:?}"));
//! let stream = driver.spawn()?;
//! std::thread::spawn(move || {
//!     let _priority = backend.raise_priority();
//!     loop {
//!         writer.wait(Duration::from_millis(100));
//!         writer.fill(|samples| samples.fill(0.0));
//!     }
//! });
//! println!("{:?}", stream.status());
//! # Ok::<(), std::io::Error>(())
//! ```

use std::marker::PhantomData;
use std::sync::Arc;

mod audio_thread;
mod backend;
mod capture;
mod caution;
mod clock;
mod convert;
pub mod fake;
mod link;
mod playback;
mod prepare;
#[cfg(all(target_os = "linux", feature = "pulse"))]
mod pulse;
mod sample;
mod stats;
mod stream;
mod wake;
#[cfg(windows)]
mod wasapi;

pub use audio_thread::{AudioThread, Life};
pub use backend::{
    Backend, Connect, Connection, DeviceId, DeviceInfo, Direction, Failure, Kind, NoDevices,
    OpenRequest, Period, Periods, Processing, Role, Running, StreamInfo,
};
pub use capture::{CaptureIn, CaptureReader, Captured};
pub use clock::ClockRate;
pub use playback::{Call, PlaybackOut, PlaybackWriter, Playing};
#[cfg(all(target_os = "linux", feature = "pulse"))]
pub use pulse::Pulse;
pub use sample::{Layout, SampleFormat};
pub use stats::Stats;
pub use stream::{
    Driver, Event, Next, Selection, Status, Stream, StreamConfig, WhenLost, capture, playback,
};
pub use wake::Wake;
#[cfg(windows)]
pub use wasapi::Wasapi;

/// A moment on the clock of a [`Backend`]: the time since a start that it chooses. The engine uses
/// the same type, so give it these.
pub type Time = std::time::Duration;

/// Samples per second on the side of the engine.
pub const RATE: u32 = 48_000;

/// The audio system of this computer. Opens nothing yet.
pub fn system() -> Arc<dyn Backend> {
    #[cfg(windows)]
    return Arc::new(Wasapi::new());
    #[cfg(not(windows))]
    return Arc::new(NoDevices::default());
}

/// Gives the current thread the priority of an audio thread, until the result is dropped. For the
/// threads that encode and decode. Nothing if the system refuses or has no such thing.
///
/// Use [`Backend::raise_priority`] instead: with an imagined computer that does nothing.
pub fn raise_priority() -> Option<Priority> {
    #[cfg(windows)]
    let boost = wasapi::Boost::new()?;
    #[cfg(not(windows))]
    let boost = None::<()>?;
    Some(Priority {
        _boost: boost,
        _thread: PhantomData,
    })
}

/// The result of [`raise_priority`]. It has to stay on its thread.
pub struct Priority {
    #[cfg(windows)]
    _boost: wasapi::Boost,
    #[cfg(not(windows))]
    _boost: (),
    _thread: PhantomData<*const ()>,
}
