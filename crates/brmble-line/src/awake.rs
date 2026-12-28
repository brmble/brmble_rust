//! PLATFORM CODE. Keeps Windows awake during a measurement.
//!
//! The rule of this project is that platform code lives in `brmble-device` and `brmble-client` only. The owner allowed
//! this exception on 2026-12-28, see docs/PLAN.md, and only this: one file, one call, and it is off again as soon as the
//! measurement ends, stops or fails.
//!
//! It keeps the computer awake and not the screen. A closed lid or an empty battery still ends a measurement. Other
//! systems get nothing here.

/// While this exists, Windows does not go to sleep by itself. Keep it on the thread that made it: Windows counts it for
/// that thread, and forgets it when the thread ends, however it ends.
#[must_use]
pub struct Awake {
    /// Not to be sent to another thread.
    _here: std::marker::PhantomData<*const ()>,
}

impl Awake {
    pub fn begin() -> Self {
        keep_awake(true);
        Self {
            _here: std::marker::PhantomData,
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        keep_awake(false);
    }
}

/// Returns whether it was on before.
#[cfg(windows)]
fn keep_awake(on: bool) -> bool {
    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };
    let state = if on {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: It takes flags and no memory. If it fails, the computer may sleep, and the measurement notices that.
    let before = unsafe { SetThreadExecutionState(state) };
    before & ES_SYSTEM_REQUIRED != 0
}

#[cfg(not(windows))]
fn keep_awake(_on: bool) -> bool {
    false
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn it_is_only_on_while_it_exists() {
        assert!(!keep_awake(false));
        let awake = Awake::begin();
        assert!(keep_awake(true));
        drop(awake);
        assert!(!keep_awake(false));
        // Also if what it was for panics.
        let failed = std::panic::catch_unwind(|| {
            let _awake = Awake::begin();
            panic!("as a measurement could");
        });
        assert!(failed.is_err() && !keep_awake(false));
    }
}
