//! Stops our voice at the moment the user asks for it, before the network thread knows.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::thread;

/// Every call that mutes or unmutes starts a new period. Voice may only leave in the period in which
/// the encoder handed it over, and only after the network thread obeyed the call that started that
/// period. What waits in a queue when the user mutes therefore never leaves, also not after unmuting.
#[derive(Default)]
pub(crate) struct Gate {
    period: AtomicU64,
    /// Threads that are handing a packet to the system right now.
    sending: AtomicU32,
}

/// Permission to send one packet, for as long as it is kept.
pub(crate) struct Pass<'a>(&'a Gate);

impl Gate {
    pub fn period(&self) -> u64 {
        self.period.load(SeqCst)
    }

    /// After this returns, nothing from an earlier period leaves any more.
    pub fn start_period(&self) {
        self.period.fetch_add(1, SeqCst);
        // Somebody may have looked at the period just before. That packet is gone in microseconds.
        while self.sending.load(SeqCst) > 0 {
            thread::yield_now();
        }
    }

    /// `None` if this period is over.
    pub fn pass(&self, period: u64) -> Option<Pass<'_>> {
        // In this order, so that either `start_period` waits for us or we see the new period.
        self.sending.fetch_add(1, SeqCst);
        let pass = Pass(self);
        (self.period() == period).then_some(pass)
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        self.0.sending.fetch_sub(1, SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;

    /// One thread sends all the time. After each new period it must not be sending in an old one.
    #[test]
    fn nobody_sends_in_a_period_that_is_over() {
        let gate = Gate::default();
        let stop = AtomicBool::new(false);
        let sending_in = AtomicU64::new(u64::MAX);
        thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(SeqCst) {
                    let period = gate.period();
                    if let Some(_pass) = gate.pass(period) {
                        sending_in.store(period, SeqCst);
                        std::hint::spin_loop();
                        sending_in.store(u64::MAX, SeqCst);
                    }
                }
            });
            let late = (1..=20_000).filter(|period| {
                gate.start_period();
                sending_in.load(SeqCst) < *period
            });
            let late = late.count();
            stop.store(true, SeqCst);
            assert_eq!(late, 0);
        });
    }
}
