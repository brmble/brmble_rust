use std::time::Instant;

use brmble_proto::Time;

/// The clock of one client. Arrival times of voice and all times in events are on it.
///
/// Copy it to the audio threads, so that the engine compares arrival times with the same clock.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    start: Instant,
}

impl Clock {
    pub(crate) fn start() -> Self {
        Self {
            start: Instant::now(),
        }
    }

    /// Time since the client was started. Never runs backwards.
    pub fn now(self) -> Time {
        self.start.elapsed()
    }

    /// What this clock shows, or showed, at `instant`. Zero for a moment before the start.
    pub fn at(self, instant: Instant) -> Time {
        instant.saturating_duration_since(self.start)
    }
}
