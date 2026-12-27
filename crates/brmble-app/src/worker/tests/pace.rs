//! How busy the real computer is, so that a test that failed can say whether that was the reason.

use std::hint::black_box;
use std::sync::{Mutex, Once};
use std::thread;
use std::time::{Duration, Instant};

const PAUSE: Duration = Duration::from_millis(5);
/// Shorter is nothing to remember.
const LATE: Duration = Duration::from_millis(20);

/// When a piece of work began, and how long it took.
static LATEST: Mutex<Vec<(Instant, Duration)>> = Mutex::new(Vec::new());

/// One thread for all tests of this program sleeps for 5 ms and works for a moment, again and again.
pub(super) fn watch() {
    static WATCH: Once = Once::new();
    WATCH.call_once(|| {
        thread::spawn(|| {
            loop {
                let start = Instant::now();
                thread::sleep(PAUSE);
                black_box((0..20_000_u32).map(black_box).fold(0, u32::wrapping_add));
                let took = start.elapsed();
                if took > LATE {
                    LATEST.lock().unwrap().push((start, took));
                }
            }
        });
    });
}

/// The longest that such a piece of work took since `start`. It should take some 6 ms.
pub(super) fn longest_since(start: Instant) -> Duration {
    let latest = LATEST.lock().unwrap();
    let since = latest.iter().rev().take_while(|(began, _)| *began >= start);
    since.map(|(_, took)| *took).max().unwrap_or_default()
}
