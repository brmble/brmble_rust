//! What the user wants, on its way to an audio thread.
//!
//! A ring of fixed size. Callers take turns with a lock; the audio thread only takes from the ring,
//! and says how far it is.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use brmble_device::Wake;
use rtrb::{Consumer, Producer, PushError, RingBuffer};

/// Nobody presses keys this fast. More only wait if the audio thread hangs.
const WAITING: usize = 256;
/// An audio thread that takes longer than this for an order hangs.
const PATIENCE: Duration = Duration::from_millis(20);

/// The side of the user.
pub(super) struct Orders<T> {
    /// With the number of orders so far.
    queue: Mutex<(Producer<T>, u64)>,
    done: Arc<AtomicU64>,
    wake: Arc<Wake>,
}

/// The side of the audio thread.
pub(super) struct Received<T> {
    queue: Consumer<T>,
    done: Arc<AtomicU64>,
    /// The order that was taken last is not finished yet.
    busy: bool,
}

/// `wake` ends the wait of the audio thread.
pub(super) fn orders<T>(wake: Arc<Wake>) -> (Orders<T>, Received<T>) {
    let (sender, queue) = RingBuffer::new(WAITING);
    let done = Arc::new(AtomicU64::new(0));
    let orders = Orders {
        queue: Mutex::new((sender, 0)),
        done: done.clone(),
        wake,
    };
    let received = Received {
        queue,
        done,
        busy: false,
    };
    (orders, received)
}

impl<T> Orders<T> {
    /// Hands over an order and returns its number, or nothing if the audio thread hangs or is gone.
    pub fn give(&self, order: T) -> Option<u64> {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let (queue, count) = &mut *queue;
        let start = Instant::now();
        let mut order = order;
        while let Err(PushError::Full(back)) = queue.push(order) {
            if queue.is_abandoned() || start.elapsed() > PATIENCE {
                return None;
            }
            order = back;
            self.wake.call();
            thread::sleep(Duration::from_millis(1));
        }
        *count += 1;
        self.wake.call();
        (!queue.is_abandoned()).then_some(*count)
    }

    /// The same, and waits until it was obeyed. Usually that takes less than a millisecond.
    pub fn give_and_wait(&self, order: T) -> bool {
        let Some(number) = self.give(order) else {
            return false;
        };
        let start = Instant::now();
        while self.done.load(Ordering::Acquire) < number {
            match start.elapsed() {
                time if time > PATIENCE => return false,
                time if time > Duration::from_micros(200) => {
                    thread::sleep(Duration::from_micros(200));
                }
                _ => thread::yield_now(),
            }
        }
        true
    }
}

impl<T> Received<T> {
    /// The next order. The one before counts as obeyed now, so go on until there is none.
    pub fn next(&mut self) -> Option<T> {
        if std::mem::take(&mut self.busy) {
            self.done.fetch_add(1, Ordering::Release);
        }
        let order = self.queue.pop().ok()?;
        self.busy = true;
        Some(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_waits_goes_on_when_the_order_was_obeyed() {
        let wake = Arc::new(Wake::new());
        let (orders, mut received) = orders(wake.clone());
        let audio = thread::spawn(move || {
            let mut obeyed = Vec::new();
            while obeyed.last() != Some(&99) {
                wake.wait(Duration::from_secs(10));
                while let Some(order) = received.next() {
                    obeyed.push(order);
                }
            }
            obeyed
        });
        for number in 0..99 {
            // On a busy computer the thread can be late. The order still comes.
            orders.give_and_wait(number);
        }
        orders.give(99);
        assert_eq!(audio.join().unwrap(), (0..100).collect::<Vec<_>>());
    }

    #[test]
    fn an_order_is_not_done_while_it_is_being_obeyed() {
        let (orders, mut received) = orders(Arc::new(Wake::new()));
        assert_eq!(orders.give("a"), Some(1));
        assert_eq!(received.next(), Some("a"));
        assert_eq!(received.done.load(Ordering::Acquire), 0);
        assert_eq!(received.next(), None);
        assert_eq!(received.done.load(Ordering::Acquire), 1);
    }

    #[test]
    fn a_thread_that_hangs_or_is_gone_is_noticed() {
        let (orders, received) = orders(Arc::new(Wake::new()));
        assert!(!orders.give_and_wait(0));
        for _ in 1..WAITING {
            assert!(orders.give(0).is_some());
        }
        assert_eq!(orders.give(0), None);
        drop(received);
        let start = Instant::now();
        assert_eq!(orders.give(0), None);
        assert!(start.elapsed() < PATIENCE);
    }
}
