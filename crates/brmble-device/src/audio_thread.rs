//! The thread of one stream, for a backend that has to make its own.
//!
//! Opening a device can hang in the system for as long as it likes. After a while the caller gets
//! an answer anyway. From then on nobody owns the stream, so it must never start: a microphone that
//! runs without an owner cannot be switched off. Whether a stream may start and whether it was given
//! up is therefore one decision, and only one of the two threads can make it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::backend::{Failure, Running};
use crate::wake::Wake;

/// The device is not running, and it is not decided yet whether it will.
const OPENING: u8 = 0;
/// The audio thread may start the device. The stream has an owner.
const ALLOWED: u8 = 1;
/// The owner is gone, or there never will be one.
const STOPPED: u8 = 2;

/// Nobody has the stream yet, and its thread runs.
const FREE: u8 = 0;
/// The caller has the stream, so it hears about its end through `Running`.
const OWNED: u8 = 1;
/// The thread ended before the caller got the stream. The caller gets the reason as the answer.
const ENDED: u8 = 2;

/// The state of a stream, as its audio thread sees it.
pub struct Life {
    state: AtomicU8,
    /// Who is told about the end. One decision as well, so it is told exactly once.
    handover: AtomicU8,
    failure: OnceLock<Failure>,
    /// Calls the thread that opens. Unlike a channel this uses no memory.
    answer: Wake,
}

impl Life {
    /// Asks for permission, just before the device starts. If this is false, nobody wants the stream
    /// any more: do not start it. If it is true, the stream has an owner who can stop it.
    #[must_use]
    pub fn may_start(&self) -> bool {
        self.state
            .compare_exchange(OPENING, ALLOWED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// Tells the caller that the device runs.
    pub fn has_started(&self) {
        self.answer.call();
    }

    /// Whether the audio thread has to stop the device and end.
    pub fn must_stop(&self) -> bool {
        self.state.load(Ordering::SeqCst) == STOPPED
    }
}

/// A stream with its own thread. Dropping it stops the sound and waits until that is done.
pub struct AudioThread {
    life: Arc<Life>,
    interrupt: Box<dyn Fn() + Send>,
    thread: Option<JoinHandle<()>>,
}

impl AudioThread {
    /// Runs `body` on a thread of its own and waits until it says [`Life::has_started`] or fails,
    /// but no longer than `limit`.
    ///
    /// `body` opens the device, asks [`Life::may_start`], starts, and goes on until
    /// [`Life::must_stop`]. `interrupt` ends its waiting. `wake` is called when a stream that was
    /// handed over ends by itself.
    pub fn start(
        limit: Duration,
        interrupt: impl Fn() + Send + 'static,
        wake: Arc<Wake>,
        body: impl FnOnce(&Life) -> Result<(), Failure> + Send + 'static,
    ) -> Result<Self, Failure> {
        let life = Arc::new(Life {
            state: AtomicU8::new(OPENING),
            handover: AtomicU8::new(FREE),
            failure: OnceLock::new(),
            answer: Wake::new(),
        });
        let theirs = life.clone();
        let thread = thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                // A panic was already reported by the thread. It must not look like silence.
                let result = catch_unwind(AssertUnwindSafe(|| body(&theirs)));
                let why = match result {
                    Ok(Ok(())) if theirs.must_stop() => return,
                    Ok(Err(why)) => why,
                    _ => Failure::Stalled,
                };
                let _ = theirs.failure.set(why);
                match theirs.handover.swap(ENDED, Ordering::SeqCst) {
                    OWNED => wake.call(),
                    _ => theirs.answer.call(),
                }
            })
            .map_err(|error| Failure::Other(error.raw_os_error().unwrap_or(-1)))?;
        let stream = Self {
            life,
            interrupt: Box::new(interrupt),
            thread: Some(thread),
        };

        if !stream.life.answer.wait(limit) {
            let state = &stream.life.state;
            let given_up =
                state.compare_exchange(OPENING, STOPPED, Ordering::SeqCst, Ordering::SeqCst);
            if given_up.is_ok() {
                // It can never start now. The thread ends once the system lets go of it.
                let mut stream = stream;
                stream.thread = None;
                return Err(Failure::Stalled);
            }
            // The device is starting at this moment, so this stream needs its owner.
        }
        let handover = &stream.life.handover;
        let taken = handover.compare_exchange(FREE, OWNED, Ordering::SeqCst, Ordering::SeqCst);
        match taken {
            Ok(_) => Ok(stream),
            Err(_) => Err(stream.failure().unwrap_or(Failure::Stalled)),
        }
    }
}

impl Running for AudioThread {
    fn failure(&self) -> Option<Failure> {
        self.life.failure.get().copied()
    }
}

impl Drop for AudioThread {
    fn drop(&mut self) {
        self.life.state.store(STOPPED, Ordering::SeqCst);
        (self.interrupt)();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc::channel;
    use std::time::Instant;

    use super::*;

    const LONG: Duration = Duration::from_secs(20);
    const SHORT: Duration = Duration::from_micros(200);

    fn spin(duration: Duration) {
        let start = Instant::now();
        while start.elapsed() < duration {
            std::hint::spin_loop();
        }
    }

    fn until_stopped(life: &Life) {
        while !life.must_stop() {
            thread::yield_now();
        }
    }

    #[test]
    fn a_stream_that_was_given_up_never_starts() {
        let (go, wait) = channel::<()>();
        let (told, tells) = channel();
        let body = move |life: &Life| {
            // The system hangs.
            wait.recv().unwrap();
            told.send((life.may_start(), life.must_stop())).unwrap();
            Ok(())
        };
        let wake = Arc::new(Wake::new());
        let result = AudioThread::start(Duration::from_millis(20), || (), wake.clone(), body);
        assert_eq!(result.err(), Some(Failure::Stalled));
        go.send(()).unwrap();
        assert_eq!(tells.recv_timeout(LONG), Ok((false, true)));
        assert!(!wake.take());
    }

    /// The device gets ready at about the moment that the caller gives up. Whoever wins, there is
    /// never a device that runs without an owner.
    #[test]
    fn a_running_stream_always_has_an_owner() {
        let (mut owners, mut given_up) = (0, 0);
        // Moves with the outcome, so that it stays near the critical moment on a busy computer too.
        let mut ready = Duration::from_micros(200);
        for round in 0..600u64 {
            let running = Arc::new(AtomicU64::new(0));
            let (told, tells) = channel();
            let body = {
                let running = running.clone();
                move |life: &Life| {
                    spin(ready);
                    let started = life.may_start();
                    if started {
                        running.fetch_add(1, Ordering::SeqCst);
                        spin(Duration::from_micros(round * 13 % 50));
                        life.has_started();
                        until_stopped(life);
                        running.fetch_sub(1, Ordering::SeqCst);
                    }
                    told.send(started).unwrap();
                    Ok(())
                }
            };
            match AudioThread::start(SHORT, || (), Arc::new(Wake::new()), body) {
                Ok(stream) => {
                    owners += 1;
                    ready += Duration::from_micros(20) + ready / 10;
                    drop(stream);
                    assert_eq!(running.load(Ordering::SeqCst), 0);
                    assert_eq!(tells.recv_timeout(LONG), Ok(true));
                }
                Err(why) => {
                    given_up += 1;
                    ready = ready.mul_f64(0.85);
                    assert_eq!(why, Failure::Stalled);
                    assert_eq!(tells.recv_timeout(LONG), Ok(false));
                }
            }
        }
        println!("{owners} owners, {given_up} given up");
        assert!(owners > 100 && given_up > 100);
    }

    #[test]
    fn a_failure_reaches_the_caller_once() {
        // Before the start it is the answer, and nobody else is called. Also when the device refuses
        // to start.
        for round in 0..500 {
            let wake = Arc::new(Wake::new());
            let body = move |life: &Life| {
                assert!(round % 2 == 0 || life.may_start());
                Err(Failure::Denied)
            };
            let result = AudioThread::start(LONG, || (), wake.clone(), body);
            assert_eq!(result.err(), Some(Failure::Denied));
            assert!(!wake.take(), "round {round}");
        }

        // When it ends right after the start, it is one or the other.
        for round in 0..500 {
            let wake = Arc::new(Wake::new());
            let body = |life: &Life| {
                assert!(life.may_start());
                life.has_started();
                Err(Failure::Changed)
            };
            match AudioThread::start(LONG, || (), wake.clone(), body) {
                Ok(stream) => {
                    assert!(wake.wait(LONG), "round {round}");
                    assert_eq!(stream.failure(), Some(Failure::Changed));
                }
                Err(why) => {
                    assert_eq!(why, Failure::Changed);
                    assert!(!wake.take(), "round {round}");
                }
            }
        }

        // Afterwards the owner hears it.
        let wake = Arc::new(Wake::new());
        let (go, wait) = channel::<()>();
        let body = move |life: &Life| {
            assert!(life.may_start());
            life.has_started();
            wait.recv().unwrap();
            Err(Failure::Changed)
        };
        let stream = AudioThread::start(LONG, || (), wake.clone(), body).unwrap();
        assert_eq!(stream.failure(), None);
        go.send(()).unwrap();
        assert!(wake.wait(LONG));
        assert_eq!(stream.failure(), Some(Failure::Changed));
    }

    /// The start itself hangs. The stream is handed over, because it may run any moment.
    #[test]
    fn a_start_that_hangs_has_an_owner_too() {
        let wake = Arc::new(Wake::new());
        // A busy computer may need more time to get as far as the start.
        for limit in [50, 500, 5_000].map(Duration::from_millis) {
            let (go, wait) = channel::<()>();
            let body = move |life: &Life| {
                if !life.may_start() {
                    return Ok(());
                }
                let _ = wait.recv();
                Err(Failure::Changed)
            };
            if let Ok(stream) = AudioThread::start(limit, || (), wake.clone(), body) {
                go.send(()).unwrap();
                assert!(wake.wait(LONG));
                assert_eq!(stream.failure(), Some(Failure::Changed));
                return;
            }
        }
        panic!("never started");
    }

    #[test]
    fn a_thread_that_ends_for_no_reason_is_a_failure() {
        let wake = Arc::new(Wake::new());
        let result = AudioThread::start(LONG, || (), wake.clone(), |_| Ok(()));
        assert_eq!(result.err(), Some(Failure::Stalled));
        let result = AudioThread::start(LONG, || (), wake, |_| panic!("on purpose"));
        assert_eq!(result.err(), Some(Failure::Stalled));
    }
}
