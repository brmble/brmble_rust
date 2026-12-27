//! An imagined computer on which one thread can hang.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use brmble_client::Time;
use brmble_client::call::fake::Fake;
use brmble_device::{
    Backend, CaptureIn, Connect, DeviceId, DeviceInfo, Direction, Failure, OpenRequest,
    PlaybackOut, Role, Running, Wake,
};

use super::SOON;

/// The thread of the client that sends our voice. It asks for the time in every round in which it
/// sends.
pub(super) const SENDS: &str = "brmble-send";
/// The worker of the program. It asks for the time when the talk button goes down.
pub(super) const WORKS: &str = "brmble-app";

/// All answers come from [`Fake`]. Only the time can take as long as a [`Hang`] exists.
pub(crate) struct Computer {
    fake: Arc<Fake>,
    state: Mutex<State>,
    changed: Condvar,
    /// How often the thread that sends asked for the time, and when last.
    rounds: Mutex<(u64, Option<Instant>)>,
}

#[derive(Default)]
struct State {
    /// The name of the thread that hangs when it asks for the time.
    hangs: Option<&'static str>,
    /// It is there now.
    waits: bool,
}

/// The thread goes on when this is dropped, also after a test that failed.
pub(crate) struct Hang<'a>(&'a Computer);

impl Computer {
    pub(super) fn new(fake: Arc<Fake>) -> Self {
        Self {
            fake,
            state: Mutex::default(),
            changed: Condvar::new(),
            rounds: Mutex::default(),
        }
    }

    /// What the thread that sends did since the last time that somebody asked.
    pub(super) fn take_rounds(&self) -> String {
        let (count, last) = std::mem::take(&mut *self.rounds.lock().unwrap());
        let last = last.map(|last| last.elapsed());
        format!("{SENDS} asked {count} times for the time, last {last:?} ago")
    }

    /// For a test of the window. The worker stands still after the next press of the talk button.
    #[cfg(windows)]
    pub(crate) fn hang_worker(&self) -> Hang<'_> {
        self.hang(WORKS)
    }

    pub(super) fn hang(&self, thread: &'static str) -> Hang<'_> {
        self.state().hangs = Some(thread);
        Hang(self)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Hang<'_> {
    /// Returns when the thread really stands still.
    pub(crate) fn wait(&self) {
        let runs = |state: &mut State| !state.waits;
        let state = self.0.state();
        let waited = self.0.changed.wait_timeout_while(state, SOON, runs);
        let (state, _) = waited.unwrap_or_else(PoisonError::into_inner);
        assert!(state.waits, "{:?} did not ask for the time", state.hangs);
    }
}

impl Drop for Hang<'_> {
    fn drop(&mut self) {
        self.0.state().hangs = None;
        self.0.changed.notify_all();
    }
}

impl Backend for Computer {
    fn now(&self) -> Time {
        if thread::current().name() == Some(SENDS) {
            let mut rounds = self.rounds.lock().unwrap();
            *rounds = (rounds.0 + 1, Some(Instant::now()));
        }
        let mut state = self.state();
        if state.hangs.is_some() && state.hangs == thread::current().name() {
            state.waits = true;
            self.changed.notify_all();
            let hangs = |state: &mut State| state.hangs.is_some();
            let waited = self.changed.wait_while(state, hangs);
            state = waited.unwrap_or_else(PoisonError::into_inner);
            state.waits = false;
        }
        drop(state);
        self.fake.now()
    }

    fn stamp(&self, time: Time) -> u64 {
        self.fake.stamp(time)
    }

    fn devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, Failure> {
        self.fake.devices(direction)
    }

    fn default_device(
        &self,
        direction: Direction,
        role: Role,
    ) -> Result<Option<DeviceId>, Failure> {
        self.fake.default_device(direction, role)
    }

    fn is_present(&self, direction: Direction, device: &DeviceId) -> Result<bool, Failure> {
        self.fake.is_present(direction, device)
    }

    fn watch(&self, wake: Arc<Wake>) -> Result<Box<dyn Send>, Failure> {
        self.fake.watch(wake)
    }

    fn open_capture(
        &self,
        request: &OpenRequest,
        connect: Connect<CaptureIn>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        self.fake.open_capture(request, connect, wake)
    }

    fn open_playback(
        &self,
        request: &OpenRequest,
        connect: Connect<PlaybackOut>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        self.fake.open_playback(request, connect, wake)
    }
}
