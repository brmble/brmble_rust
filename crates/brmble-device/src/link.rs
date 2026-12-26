//! Handing a fresh pair of rings to the engine side each time a device is opened.
//!
//! Every opened device gets its own rings and converter, because its rate and period can differ, and
//! because old sound must not be heard after a break. The thread that opens devices makes them. The
//! engine side takes them over without waiting or allocating, and sends the old ones back so that
//! it does not have to free them either.

use rtrb::{Consumer, Producer, PushError, RingBuffer};

/// Links that wait until the engine side looks. More only pile up if it never does.
const WAITING: usize = 4;

/// The side that opens devices.
pub(crate) struct Outbox<T> {
    new: Producer<Box<T>>,
    old: Consumer<Box<T>>,
}

/// The side of the engine.
pub(crate) struct Inbox<T> {
    new: Consumer<Box<T>>,
    old: Producer<Box<T>>,
    pub(crate) current: Option<Box<T>>,
}

pub(crate) fn mailbox<T>() -> (Outbox<T>, Inbox<T>) {
    let (new_in, new_out) = RingBuffer::new(WAITING);
    // Room for every link that can exist at once, so that sending one back never fails.
    let (old_in, old_out) = RingBuffer::new(2 * WAITING + 2);
    let outbox = Outbox {
        new: new_in,
        old: old_out,
    };
    let inbox = Inbox {
        new: new_out,
        old: old_in,
        current: None,
    };
    (outbox, inbox)
}

impl<T> Outbox<T> {
    /// Frees what came back. Returns whether there is room for a new link.
    pub(crate) fn ready(&mut self) -> bool {
        while self.old.pop().is_ok() {}
        self.new.slots() > 0
    }

    /// Call [`Outbox::ready`] first.
    pub(crate) fn send(&mut self, link: T) {
        let sent = self.new.push(Box::new(link));
        debug_assert!(sent.is_ok(), "no room for a link");
    }
}

impl<T> Inbox<T> {
    /// Takes the next link if there is one, and sends the current one back.
    pub(crate) fn advance(&mut self) -> bool {
        let Ok(next) = self.new.pop() else {
            return false;
        };
        if let Some(old) = self.current.replace(next)
            && let Err(PushError::Full(old)) = self.old.push(old)
        {
            // Cannot happen. If it does, losing the memory is better than freeing it here.
            debug_assert!(false, "no room to send a link back");
            std::mem::forget(old);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn links_arrive_in_order_and_are_freed_by_the_sender() {
        let (mut outbox, mut inbox) = mailbox();
        let watched = Arc::new(());
        for round in 0..100 {
            assert!(outbox.ready());
            outbox.send((round, watched.clone()));
            assert!(inbox.advance());
            assert_eq!(inbox.current.as_ref().unwrap().0, round);
            assert!(!inbox.advance());
        }
        // The current one, and one that waits to be freed.
        assert_eq!(Arc::strong_count(&watched), 3);
        assert!(outbox.ready());
        assert_eq!(Arc::strong_count(&watched), 2);
    }

    #[test]
    fn an_engine_that_does_not_look_stops_the_sender() {
        let (mut outbox, mut inbox) = mailbox();
        for round in 0..WAITING {
            assert!(outbox.ready());
            outbox.send(round);
        }
        assert!(!outbox.ready());
        while inbox.advance() {}
        assert_eq!(inbox.current.as_deref(), Some(&(WAITING - 1)));
        assert!(outbox.ready());
    }
}
