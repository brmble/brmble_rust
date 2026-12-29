//! Stops our voice at the moment the user asks for it, before the network thread knows.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::thread;

use brmble_engine::codec::copies::DISTANCE;

/// Every call that mutes or unmutes starts a new period. Voice may only leave in the period in which
/// the encoder handed it over, and only after the network thread obeyed the call that started that
/// period. What waits in a queue when the user mutes therefore never leaves, also not after unmuting.
///
/// The thread of the microphone can hear late of a new period, and still make packets of older sound. So a call also
/// has permissions with a number, see [`Gate::new_permission`]. Its packets carry the one that the thread knows, and
/// only leave while that is the newest.
///
/// Who mutes with a clean end does not start a new period, but calls [`Gate::keep_last`]. Then only the
/// last packet that the encoder made can still leave, however many are waiting. A copy of one of the others in that
/// packet stays here too, see [`Pass::allows_copy`].
#[derive(Default)]
pub(crate) struct Gate {
    period: AtomicU64,
    /// Number of the newest permission.
    permission: AtomicU64,
    /// Packets that the encoder has made so far.
    made: AtomicU64,
    /// Number of the first packet that may still leave. It only goes up.
    first: AtomicU64,
    /// Threads that are handing a packet to the system right now.
    sending: AtomicU32,
    /// Number of the last packet that the system took.
    left: AtomicU64,
    /// A deliberate fault: a packet that has to stay here counts as one that left.
    #[cfg(test)]
    pub lies: std::sync::atomic::AtomicBool,
}

/// What a packet needs to leave. The encoder takes one for each packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Ticket {
    pub period: u64,
    /// `None` for a client without a call: then only the period counts.
    permission: Option<u64>,
    /// Counts from 1.
    number: u64,
}

/// Permission to send one packet, for as long as it is kept.
pub(crate) struct Pass<'a> {
    gate: &'a Gate,
    allows_copy: bool,
}

impl Pass<'_> {
    /// Whether a [copy](brmble_engine::codec::copies) in it may leave too: only if the packet that it was made from
    /// still could.
    pub fn allows_copy(&self) -> bool {
        self.allows_copy
    }
}

impl Gate {
    /// For a packet of nobody's call.
    #[cfg(test)]
    pub fn ticket(&self) -> Ticket {
        self.ticket_with(None)
    }

    /// For the next packet of the encoder, also if it gets lost on the way to the network thread. The thread of a call
    /// names the permission that it heard of last.
    pub fn ticket_with(&self, permission: Option<u64>) -> Ticket {
        Ticket {
            period: self.period.load(SeqCst),
            permission,
            number: self.made.fetch_add(1, SeqCst) + 1,
        }
    }

    /// The system took this packet. Those before it left too, or were thrown away for a reason that the audio thread
    /// hears of before this. But one that is lost because a queue or the line is full counts as lost on the way.
    pub fn has_left(&self, ticket: Ticket) {
        self.left.fetch_max(ticket.number, SeqCst);
    }

    /// Number of the last packet that left for certain, and of the last one that the encoder made.
    pub fn left_and_made(&self) -> (u64, u64) {
        (self.left.load(SeqCst), self.made.load(SeqCst))
    }

    /// What names an older permission does not leave any more. Only for a [`Call`](crate::call::Call), before it starts a
    /// period: the thread has to get the new number with its next order to speak, or the user stays silent.
    pub fn new_permission(&self) {
        self.permission.fetch_add(1, SeqCst);
    }

    /// Number of the newest one.
    pub fn permission(&self) -> u64 {
        self.permission.load(SeqCst)
    }

    /// After this returns, nothing from an earlier period leaves any more.
    pub fn start_period(&self) {
        self.period.fetch_add(1, SeqCst);
        self.wait();
    }

    /// After this returns, only the last packet of the encoder leaves, if it did not yet. The encoder
    /// must have ended its utterance.
    pub fn keep_last(&self) {
        self.first.fetch_max(self.made.load(SeqCst), SeqCst);
        self.wait();
    }

    /// Somebody may have got a pass just before. That packet is gone in microseconds.
    fn wait(&self) {
        while self.sending.load(SeqCst) > 0 {
            thread::yield_now();
        }
    }

    /// `None` if this packet may not leave any more.
    pub fn pass(&self, ticket: Ticket) -> Option<Pass<'_>> {
        // In this order, so that either `wait` waits for us or we see what changed.
        self.sending.fetch_add(1, SeqCst);
        let mut pass = Pass {
            gate: self,
            allows_copy: false,
        };
        let in_time = self.period.load(SeqCst) == ticket.period;
        let newest = self.permission();
        let open = in_time && ticket.permission.is_none_or(|number| number == newest);
        let first = self.first.load(SeqCst);
        pass.allows_copy = ticket.number.saturating_sub(DISTANCE) >= first;
        #[cfg(test)]
        if self.lies.load(SeqCst) {
            self.has_left(ticket);
        }
        (open && ticket.number >= first).then_some(pass)
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        self.gate.sending.fetch_sub(1, SeqCst);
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
                    let ticket = gate.ticket();
                    if let Some(_pass) = gate.pass(ticket) {
                        sending_in.store(ticket.period, SeqCst);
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

    #[test]
    fn only_the_last_packet_leaves_after_a_clean_end() {
        let gate = Gate::default();
        gate.keep_last();
        let [first, second, last] = [(); 3].map(|()| gate.ticket());
        let passes = |ticket| gate.pass(ticket).is_some();
        assert!(passes(first));
        gate.keep_last();
        assert_eq!([first, second, last].map(passes), [false, false, true]);
        gate.keep_last();
        assert!(passes(last));
        assert!(passes(gate.ticket()));
        gate.start_period();
        assert!(!passes(last));
        assert!(passes(gate.ticket()));
    }
}
