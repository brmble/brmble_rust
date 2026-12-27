//! What the user wants, on its way to an audio thread.
//!
//! A ring of fixed size. Callers take turns with a lock; the audio thread only takes from the ring,
//! and says how far it is.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    stop: Arc<AtomicBool>,
    wake: Arc<Wake>,
}

/// The side of the audio thread.
pub(super) struct Received<T> {
    queue: Consumer<T>,
    done: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    /// The order that was taken last is not finished yet.
    busy: bool,
}

/// A setting as the audio thread has it: the last one that it obeyed, not the last one that was asked.
pub(super) struct InForce<S> {
    now: S,
    /// What it did not obey yet, with the numbers of the orders. Not more than the queue holds.
    given: VecDeque<(u64, S)>,
    done: Arc<AtomicU64>,
}

impl<S: Copy> InForce<S> {
    /// Remembers an order with this number. The numbers have to go up.
    pub fn give(&mut self, number: u64, setting: S) {
        self.read();
        self.given.push_back((number, setting));
    }

    pub fn read(&mut self) -> S {
        let done = self.done.load(Ordering::Acquire);
        while let Some(&(number, setting)) = self.given.front()
            && number <= done
        {
            self.now = setting;
            self.given.pop_front();
        }
        self.now
    }
}

/// `wake` ends the wait of the audio thread.
pub(super) fn orders<T>(wake: Arc<Wake>) -> (Orders<T>, Received<T>) {
    let (sender, queue) = RingBuffer::new(WAITING);
    let done = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let orders = Orders {
        queue: Mutex::new((sender, 0)),
        done: done.clone(),
        stop: stop.clone(),
        wake,
    };
    let received = Received {
        queue,
        done,
        stop,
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

    /// Follows a setting that starts like this.
    pub fn in_force<S>(&self, now: S) -> InForce<S> {
        InForce {
            now,
            given: VecDeque::new(),
            done: self.done.clone(),
        }
    }

    /// Waits until this order was obeyed. Usually that takes less than a millisecond.
    pub fn wait(&self, number: u64) -> bool {
        wait_until(|| self.done.load(Ordering::Acquire) >= number)
    }

    /// Asks the audio thread to end. It does so before everything that still waits here, so a full
    /// queue cannot be in the way.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.wake.call();
    }

    /// The same, and waits until the thread is gone. `false` if it hangs.
    pub fn stop_and_wait(&self) -> bool {
        self.stop();
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        wait_until(|| queue.0.is_abandoned())
    }
}

/// `false` if it does not come true while somebody has patience.
fn wait_until(done: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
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

    /// Whether the thread has to end now, see [`Orders::stop`].
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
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
            orders.wait(orders.give(number).unwrap());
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
    fn a_setting_is_in_force_when_its_order_was_obeyed() {
        let (orders, mut received) = orders(Arc::new(Wake::new()));
        let mut setting = orders.in_force("start");
        // Others have a number too.
        orders.give("other").unwrap();
        for order in ["first", "second"] {
            setting.give(orders.give(order).unwrap(), order);
        }
        for in_force in ["start", "start", "first"] {
            assert!(received.next().is_some());
            assert_eq!(setting.read(), in_force);
        }
        assert_eq!(received.next(), None);
        assert_eq!(setting.read(), "second");

        // Also if nobody looks for a long time.
        for _ in 0..10 * WAITING {
            setting.give(orders.give("again").unwrap(), "again");
            while received.next().is_some() {}
        }
        assert!(setting.given.len() <= 1);
    }

    #[test]
    fn a_thread_that_hangs_or_is_gone_is_noticed() {
        let (orders, received) = orders(Arc::new(Wake::new()));
        let number = orders.give(0).unwrap();
        assert!(!orders.wait(number));
        for _ in 1..WAITING {
            assert!(orders.give(0).is_some());
        }
        assert_eq!(orders.give(0), None);
        assert!(!received.stopped() && !orders.stop_and_wait());
        assert!(received.stopped());
        drop(received);
        let start = Instant::now();
        assert_eq!(orders.give(0), None);
        assert!(orders.stop_and_wait());
        assert!(start.elapsed() < PATIENCE);
    }
}
