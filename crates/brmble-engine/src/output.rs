//! The queue between the playout thread and the device callback.
//!
//! ```text
//! network thread ─ packets ─► playout thread ─ samples ─► device callback
//!                              Playout::fill    this queue   OutputReader::read
//! ```
//!
//! The callback copies samples and nothing else, so its time does not depend on what happened on the
//! network. The playout thread wakes after each callback, takes the packets that came, and calls
//! [`Playout::fill`](crate::playout::Playout::fill) to bring the queue back to its level. That level
//! is the time the playout thread has for a round. It is also delay, so it should be about one
//! period of the device.
//!
//! Neither side waits, locks or allocates. The device layer decides how the callback wakes the
//! playout thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rtrb::{Consumer, Producer, RingBuffer};

/// Makes a queue for at most `capacity` samples.
pub fn output_queue(capacity: usize) -> (OutputWriter, OutputReader) {
    let (producer, consumer) = RingBuffer::new(capacity);
    let missed = Arc::new(AtomicU64::new(0));
    let writer = OutputWriter {
        queue: producer,
        missed: missed.clone(),
    };
    let reader = OutputReader {
        queue: consumer,
        missed,
    };
    (writer, reader)
}

/// The side of the playout thread.
pub struct OutputWriter {
    queue: Producer<f32>,
    missed: Arc<AtomicU64>,
}

impl OutputWriter {
    pub fn capacity(&self) -> usize {
        self.queue.buffer().capacity()
    }

    /// Samples that wait for the callback.
    pub fn queued(&self) -> usize {
        self.capacity() - self.queue.slots()
    }

    /// Adds samples. What does not fit is dropped; returns how many were added.
    pub fn push(&mut self, samples: &[f32]) -> usize {
        self.queue.push_partial_slice(samples).0.len()
    }

    /// Samples that the callback wanted and did not get, since the start. Above 0 means that the
    /// playout thread was too slow, or the level of the queue too low.
    pub fn missed(&self) -> u64 {
        self.missed.load(Ordering::Relaxed)
    }
}

/// The side of the device callback.
pub struct OutputReader {
    queue: Consumer<f32>,
    missed: Arc<AtomicU64>,
}

impl OutputReader {
    /// Fills `out`, of any length, and returns how many samples were there. Silence takes the place
    /// of the rest.
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        let count = self.queue.pop_partial_slice(out).0.len();
        let missing = &mut out[count..];
        if !missing.is_empty() {
            missing.fill(0.0);
            let missing = missing.len() as u64;
            self.missed.fetch_add(missing, Ordering::Relaxed);
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_arrive_in_order_and_silence_fills_the_rest() {
        let (mut writer, mut reader) = output_queue(8);
        assert_eq!(writer.push(&[1.0, 2.0, 3.0, 4.0, 5.0]), 5);
        let mut out = [9.0; 3];
        assert_eq!(reader.read(&mut out), 3);
        assert_eq!(out, [1.0, 2.0, 3.0]);
        assert_eq!(writer.push(&[6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0]), 6);
        assert_eq!(writer.queued(), 8);
        let mut out = [9.0; 10];
        assert_eq!(reader.read(&mut out), 8);
        assert_eq!(out, [4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 0.0, 0.0]);
        assert_eq!(writer.missed(), 2);
    }
}
