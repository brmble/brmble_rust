//! What the audio threads count.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Totals of one stream since it was made, over all devices it has used. Frames are those of the
/// device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Times that the device gave or asked for sound.
    pub rounds: u64,
    pub frames: u64,
    /// Times that the audio thread was so late that the device ran out of sound, and how many frames
    /// of silence the device played there. Also if the system passed our sound on too late. Playback only.
    pub late: u64,
    pub starved: u64,
    /// Times that the device itself lost sound, and how much. Capture only.
    pub gaps: u64,
    pub lost: u64,
    /// Times that the engine had not delivered in time, and how many frames of silence took the
    /// place. Playback only.
    pub underruns: u64,
    pub missed: u64,
    /// Rounds in which more than half of the time was gone before the device had the sound of the
    /// engine, and the longest time that this ever took. It counts from the moment that the engine
    /// was called until the buffer was given back to the device. No fault, but the way to see how close it is. Only for a device with a buffer.
    pub tight: u64,
    pub slowest: Duration,
    /// Frames that did not fit in the ring because the engine did not read. Capture only.
    pub dropped: u64,
    /// Times that a device was opened.
    pub opened: u64,
}

impl Stats {
    /// Whether anybody could have heard something wrong.
    pub fn is_clean(&self) -> bool {
        self.late
            + self.starved
            + self.gaps
            + self.lost
            + self.underruns
            + self.missed
            + self.dropped
            == 0
    }
}

#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub(crate) rounds: AtomicU64,
    pub(crate) frames: AtomicU64,
    pub(crate) late: AtomicU64,
    pub(crate) starved: AtomicU64,
    pub(crate) gaps: AtomicU64,
    pub(crate) lost: AtomicU64,
    pub(crate) underruns: AtomicU64,
    pub(crate) missed: AtomicU64,
    pub(crate) tight: AtomicU64,
    /// In nanoseconds.
    pub(crate) slowest: AtomicU64,
    pub(crate) dropped: AtomicU64,
    pub(crate) opened: AtomicU64,
}

pub(crate) fn add(counter: &AtomicU64, count: u64) {
    if count > 0 {
        counter.fetch_add(count, Ordering::Relaxed);
    }
}

pub(crate) fn most(counter: &AtomicU64, value: u64) {
    counter.fetch_max(value, Ordering::Relaxed);
}

pub(crate) fn get(counter: &AtomicU64) -> u64 {
    counter.load(Ordering::Relaxed)
}

impl Counters {
    pub(crate) fn read(&self) -> Stats {
        Stats {
            rounds: get(&self.rounds),
            frames: get(&self.frames),
            late: get(&self.late),
            starved: get(&self.starved),
            gaps: get(&self.gaps),
            lost: get(&self.lost),
            underruns: get(&self.underruns),
            missed: get(&self.missed),
            tight: get(&self.tight),
            slowest: Duration::from_nanos(get(&self.slowest)),
            dropped: get(&self.dropped),
            opened: get(&self.opened),
        }
    }

    /// Faults that a longer period of the device can cure.
    pub(crate) fn too_slow(&self) -> u64 {
        get(&self.late) + get(&self.gaps)
    }
}
