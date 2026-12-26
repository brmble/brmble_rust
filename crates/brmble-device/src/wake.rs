//! How an audio thread tells another thread that there is work.

use std::sync::atomic::{AtomicBool, Ordering, fence};
use std::sync::{Arc, OnceLock};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

/// A signal for one thread. Calling it never waits, locks or allocates, so audio threads may.
///
/// Several calls before the thread looks count as one.
#[derive(Debug, Default)]
pub struct Wake {
    called: AtomicBool,
    sleeper: OnceLock<Thread>,
    /// Also called with every call.
    next: Option<Arc<Wake>>,
}

impl Wake {
    pub fn new() -> Self {
        Self::default()
    }

    /// One that also calls `next`. So a thread that waits for `next` can tell why it was called.
    pub(crate) fn passing_on(next: Arc<Wake>) -> Self {
        Self {
            next: Some(next),
            ..Self::default()
        }
    }

    pub fn call(&self) {
        self.called.store(true, Ordering::Release);
        // Pairs with the fence in `wait`: either this sees the sleeper, or that sees the call.
        fence(Ordering::SeqCst);
        if let Some(sleeper) = self.sleeper.get() {
            sleeper.unpark();
        }
        if let Some(next) = &self.next {
            next.call();
        }
    }

    /// Whether there was a call since the last time. Does not wait.
    pub fn take(&self) -> bool {
        self.called.swap(false, Ordering::AcqRel)
    }

    /// Waits for a call, or until `timeout`. Returns whether there was one.
    ///
    /// # Panics
    ///
    /// If more than one thread waits, now or at different times.
    pub fn wait(&self, timeout: Duration) -> bool {
        let sleeper = self.sleeper.get_or_init(thread::current);
        assert_eq!(
            sleeper.id(),
            thread::current().id(),
            "only one thread may wait"
        );
        fence(Ordering::SeqCst);
        let start = Instant::now();
        loop {
            if self.take() {
                return true;
            }
            let Some(left) = timeout.checked_sub(start.elapsed()) else {
                return false;
            };
            thread::park_timeout(left);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_before_the_wait_is_not_lost() {
        let wake = Wake::new();
        wake.call();
        wake.call();
        assert!(wake.wait(Duration::from_secs(10)));
        assert!(!wake.wait(Duration::ZERO));
        assert!(!wake.take());
    }

    #[test]
    fn a_call_from_another_thread_ends_the_wait() {
        let there = Arc::new(Wake::new());
        let back = Arc::new(Wake::new());
        let thread = {
            let (there, back) = (there.clone(), back.clone());
            thread::spawn(move || {
                for _ in 0..10_000 {
                    assert!(there.wait(Duration::from_secs(10)));
                    back.call();
                }
            })
        };
        for _ in 0..10_000 {
            there.call();
            assert!(back.wait(Duration::from_secs(10)));
        }
        thread.join().unwrap();
    }

    #[test]
    fn a_call_is_passed_on() {
        let next = Arc::new(Wake::new());
        let wake = Wake::passing_on(next.clone());
        wake.call();
        assert!(next.take() && wake.take());
        next.call();
        assert!(!wake.take());
    }

    #[test]
    fn a_second_waiting_thread_is_refused() {
        let wake = Arc::new(Wake::new());
        wake.wait(Duration::ZERO);
        let other = thread::spawn(move || wake.wait(Duration::ZERO));
        assert!(other.join().is_err());
    }
}
