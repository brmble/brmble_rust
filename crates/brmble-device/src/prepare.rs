//! Gets a loudspeaker to its short period before the real stream starts.
//!
//! On Windows a device works with 10 ms until a stream asks for less. A stream that starts before the
//! device has changed is heard about 8 ms later for as long as it runs. Every start on a device that
//! had changed already was without that delay (both measured on one USB device). So a stream that
//! plays nothing goes first and causes the change.

use std::time::Duration;

use crate::Time;
use crate::backend::Failure;

/// The start of a stream takes at most this much longer. After that it starts anyway, and works as it
/// would without all this.
pub(crate) const LIMIT: Duration = Duration::from_millis(90);
const STEP: Duration = Duration::from_millis(2);

/// What [`shorten`] needs from a device.
pub(crate) trait Shorten {
    /// A stream that plays nothing. It ends when this is dropped.
    type Silence;

    fn now(&self) -> Time;

    fn pause(&self, duration: Duration);

    /// The period that the device says it works with now, in frames.
    fn period(&self) -> Option<u32>;

    /// Starts a stream that plays nothing and asks for the same period as the real one. This may not
    /// wait for the system, because that can take long.
    fn play_nothing(&self) -> Result<Self::Silence, Failure>;

    /// Whether the device has begun to play it, or why it never will. Only then the change is
    /// certain: the period alone could be what the device is going to do.
    fn is_playing(&self, silence: &Self::Silence) -> Result<bool, Failure>;
}

/// Lets the device change to the period `wanted`, unless it works with that or less already. Keep the
/// result until the real stream is ready to start, so that the device does not change back.
pub(crate) fn shorten<D: Shorten>(device: &D, wanted: u32) -> Option<D::Silence> {
    let end = device.now() + LIMIT;
    let is_short = || device.period().is_some_and(|period| period <= wanted);
    if device.period().is_none() || is_short() {
        return None;
    }
    // If this fails, the real stream is going to say why.
    let silence = device.play_nothing().ok()?;
    while !(device.is_playing(&silence).ok()? && is_short()) {
        let left = end.saturating_sub(device.now());
        if left.is_zero() {
            break;
        }
        device.pause(left.min(STEP));
    }
    Some(silence)
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    /// A device that does everything at a set time after the silent stream began.
    struct Script {
        now: Cell<Time>,
        period: Option<u32>,
        fails: bool,
        /// The silent stream is there, or has failed, after this time. The two answers change after it.
        opening: Duration,
        changes: Duration,
        plays: Duration,
        begun: Cell<Option<Time>>,
        log: RefCell<Vec<&'static str>>,
    }

    struct Silent<'a>(&'a RefCell<Vec<&'static str>>);

    impl Drop for Silent<'_> {
        fn drop(&mut self) {
            self.0.borrow_mut().push("ends");
        }
    }

    impl Script {
        fn new(period: Option<u32>, times: [u64; 3]) -> Self {
            let [opening, changes, plays] = times.map(Duration::from_millis);
            Self {
                now: Cell::new(Duration::from_secs(5)),
                period,
                fails: false,
                opening,
                changes,
                plays,
                begun: Cell::new(None),
                log: RefCell::new(Vec::new()),
            }
        }

        fn since(&self, time: Duration) -> bool {
            let begun = self.begun.get().map(|begun| begun + self.opening);
            begun.is_some_and(|begun| begun + time <= self.now.get())
        }

        /// How long it took for a wanted period of 336, and what happened.
        fn run(&self) -> (Duration, Vec<&'static str>) {
            let start = self.now.get();
            drop(shorten(&self, 336));
            (self.now.get() - start, self.log.take())
        }
    }

    impl<'a> Shorten for &'a Script {
        type Silence = Silent<'a>;

        fn now(&self) -> Time {
            self.now.get()
        }

        fn pause(&self, duration: Duration) {
            assert!(!duration.is_zero());
            self.now.set(self.now.get() + duration);
        }

        fn period(&self) -> Option<u32> {
            if self.since(self.changes) {
                Some(336)
            } else {
                self.period
            }
        }

        fn play_nothing(&self) -> Result<Silent<'a>, Failure> {
            self.log.borrow_mut().push("plays");
            self.begun.set(Some(self.now.get()));
            Ok(Silent(&self.log))
        }

        fn is_playing(&self, _: &Silent<'a>) -> Result<bool, Failure> {
            if self.fails && self.since(Duration::ZERO) {
                return Err(Failure::Busy);
            }
            Ok(self.since(self.plays))
        }
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn it_waits_for_the_period_and_for_the_silence_itself() {
        let both = ["plays", "ends"].to_vec();
        assert_eq!(
            Script::new(Some(480), [20, 0, 24]).run(),
            (MS(44), both.clone())
        );
        assert_eq!(
            Script::new(Some(480), [20, 24, 0]).run(),
            (MS(44), both.clone())
        );
        assert_eq!(Script::new(Some(480), [0, 0, 0]).run(), (MS(0), both));
    }

    #[test]
    fn a_device_that_is_ready_or_has_no_period_is_left_alone() {
        for period in [Some(336), Some(144), None] {
            assert_eq!(Script::new(period, [20, 20, 20]).run(), (MS(0), vec![]));
        }
    }

    #[test]
    fn it_never_waits_longer_than_the_limit() {
        let both = ["plays", "ends"].to_vec();
        // The last one hangs while the system opens the silent stream.
        for times in [
            [0, 9_999, 0],
            [0, 0, 9_999],
            [33, 9_999, 9_999],
            [500, 1, 1],
        ] {
            assert_eq!(Script::new(Some(480), times).run(), (LIMIT, both.clone()));
        }
    }

    #[test]
    fn a_silent_stream_that_does_not_start_costs_nothing_more() {
        let mut script = Script::new(Some(480), [20, 1, 1]);
        script.fails = true;
        assert_eq!(script.run(), (MS(20), ["plays", "ends"].to_vec()));
    }
}
