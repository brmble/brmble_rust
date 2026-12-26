//! The stream that plays nothing, which goes first to change the period. See [`crate::prepare`].
//!
//! It has a thread of its own. Opening the real stream can hang in the driver for as long as it
//! likes, and so can opening this one. Neither may keep the short period for all programs on the
//! device, or keep the caller waiting.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, IAudioClient, IAudioClient3, IAudioClock, IAudioRenderClient,
};

use super::stream::{Event, Fresh, current_period, keep_others};
use super::{Boost, Clock, failure, find};
use crate::Time;
use crate::backend::{Direction, Failure, OpenRequest};
use crate::prepare::Shorten;
use crate::wake::Wake;

/// It ends by itself after this time. Usually it is not needed any more after a tenth of that.
const LONGEST: Duration = Duration::from_secs(1);
const STEP: Duration = Duration::from_millis(2);

/// Something that a thread of its own makes, looks at and drops. It is dropped when this is dropped,
/// but at the latest after a fixed time. Dropping this never waits.
pub(super) struct Kept(Arc<State>);

#[derive(Default)]
struct State {
    end: Wake,
    ready: AtomicBool,
    failure: OnceLock<Failure>,
}

impl Kept {
    fn start<T>(
        longest: Duration,
        make: impl FnOnce() -> Result<T, Failure> + Send + 'static,
        is_ready: impl Fn(&T) -> bool + Send + 'static,
    ) -> Result<Self, Failure> {
        let end = Instant::now() + longest;
        let state = Arc::new(State::default());
        let theirs = state.clone();
        let body = move || {
            let thing = match make() {
                Ok(thing) => thing,
                Err(why) => {
                    let _ = theirs.failure.set(why);
                    return;
                }
            };
            loop {
                let left = end.saturating_duration_since(Instant::now());
                let ready = theirs.ready.load(Ordering::Acquire) || is_ready(&thing);
                theirs.ready.store(ready, Ordering::Release);
                let pause = if ready { left } else { left.min(STEP) };
                if theirs.end.wait(pause) || Instant::now() >= end {
                    return;
                }
            }
        };
        thread::Builder::new()
            .name("silence".into())
            .spawn(body)
            .map_err(|error| Failure::Other(error.raw_os_error().unwrap_or(-1)))?;
        Ok(Self(state))
    }

    /// Whether it was ready at some moment, or why it could not be made.
    fn is_ready(&self) -> Result<bool, Failure> {
        match self.0.failure.get() {
            Some(why) => Err(*why),
            None => Ok(self.0.ready.load(Ordering::Acquire)),
        }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.0.end.call();
    }
}

/// A stream that runs without a sound.
struct Silence {
    client: IAudioClient,
    place: IAudioClock,
    /// Windows wants one. Nobody waits for it.
    _event: Event,
}

impl Silence {
    fn start(request: &OpenRequest) -> Result<Self, Failure> {
        let device = find(&request.device, Direction::Playback)?.ok_or(Failure::NoDevice)?;
        let mut fresh = Fresh::new(&device, request, Direction::Playback)?;
        let short = fresh.short(request)?;
        if !fresh.start_short(&short)? {
            return Err(Failure::Unsupported);
        }
        let client = fresh.client;
        if !request.duck_others {
            keep_others(&client);
        }
        let event = Event::new()?;
        // SAFETY: plain calls on an initialised client. The buffer is empty and holds more than one
        // period, and the flag says that its content does not matter. The result keeps the event for
        // as long as the client.
        unsafe {
            client.SetEventHandle(event.0).map_err(failure)?;
            let place: IAudioClock = client.GetService().map_err(failure)?;
            let device: IAudioRenderClient = client.GetService().map_err(failure)?;
            device.GetBuffer(fresh.info.period).map_err(failure)?;
            device
                .ReleaseBuffer(fresh.info.period, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                .map_err(failure)?;
            client.Start().map_err(failure)?;
            Ok(Self {
                client,
                place,
                _event: event,
            })
        }
    }

    fn is_playing(&self) -> bool {
        let mut position = 0;
        // SAFETY: a plain call with a pointer to a local.
        let known = unsafe { self.place.GetPosition(&mut position, None) };
        known.is_ok() && position > 0
    }
}

impl Drop for Silence {
    fn drop(&mut self) {
        // SAFETY: a plain call.
        let _ = unsafe { self.client.Stop() };
    }
}

/// A loudspeaker that is about to be opened. `client` is not initialised yet, so it can only ask.
pub(super) struct Prepared<'a> {
    pub(super) request: &'a OpenRequest,
    pub(super) client: &'a IAudioClient3,
    pub(super) clock: Clock,
}

impl Shorten for Prepared<'_> {
    type Silence = Kept;

    fn now(&self) -> Time {
        self.clock.now()
    }

    fn pause(&self, duration: Duration) {
        thread::sleep(duration);
    }

    fn period(&self) -> Option<u32> {
        current_period(self.client).ok()
    }

    fn play_nothing(&self) -> Result<Kept, Failure> {
        let request = self.request.clone();
        let make = move || {
            // The caller waits for this. It ends with this closure, because the rest has no hurry.
            let _boost = Boost::new();
            Silence::start(&request)
        };
        Kept::start(LONGEST, make, Silence::is_playing)
    }

    fn is_playing(&self, silence: &Kept) -> Result<bool, Failure> {
        silence.is_ready()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};

    use super::*;

    const LONG: Duration = Duration::from_secs(20);

    /// Tells when it is dropped.
    struct Thing(Sender<Instant>);

    impl Drop for Thing {
        fn drop(&mut self) {
            let _ = self.0.send(Instant::now());
        }
    }

    fn keep(longest: Duration) -> (Kept, Receiver<Instant>) {
        let (told, tells) = channel();
        let kept = Kept::start(longest, move || Ok(Thing(told)), |_| true).unwrap();
        (kept, tells)
    }

    /// As when the opening of the real stream hangs: its thread never gets as far as dropping it.
    #[test]
    fn it_ends_in_time_while_its_owner_hangs() {
        let start = Instant::now();
        let (kept, tells) = keep(Duration::from_millis(50));
        let ended = tells.recv_timeout(Duration::from_secs(5));
        let ended = ended.expect("it never ended");
        assert!(ended - start >= Duration::from_millis(50));
        assert_eq!(kept.is_ready(), Ok(true));
    }

    #[test]
    fn it_ends_when_its_owner_is_done() {
        let (kept, tells) = keep(LONG);
        while kept.is_ready() == Ok(false) {
            thread::yield_now();
        }
        let start = Instant::now();
        drop(kept);
        assert!(tells.recv_timeout(LONG).unwrap() - start < LONG / 2);
    }

    /// Making it hangs. The owner does not wait for that, and it does not stay when it is there.
    #[test]
    fn it_may_hang_itself() {
        let (told, tells) = channel();
        let (go, wait) = channel::<()>();
        let make = move || {
            wait.recv().unwrap();
            Ok(Thing(told))
        };
        let kept = Kept::start(LONG, make, |_| true).unwrap();
        assert_eq!(kept.is_ready(), Ok(false));
        drop(kept);
        assert!(tells.try_recv().is_err());
        go.send(()).unwrap();
        assert!(tells.recv_timeout(LONG).is_ok());
    }

    #[test]
    fn a_failure_is_told() {
        let make = || Err::<(), _>(Failure::Busy);
        let kept = Kept::start(LONG, make, |_| true).unwrap();
        let start = Instant::now();
        while kept.is_ready() == Ok(false) && start.elapsed() < LONG {
            thread::yield_now();
        }
        assert_eq!(kept.is_ready(), Err(Failure::Busy));
    }
}
