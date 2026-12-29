//! Texts of others, on their way from the network thread to whoever shows them.
//!
//! They have a queue of their own, so that a flood of text never holds up an event or the connection. If
//! nobody reads it, new texts are lost and counted.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use brmble_proto::ReceivedText;
use tokio::sync::mpsc;

/// Texts that may wait. Each has at most [`MAX_SHOWN`](brmble_proto::text::MAX_SHOWN) bytes.
pub const TEXTS: usize = 64;

pub(crate) fn text_queue() -> (TextSender, Texts) {
    let (sender, receiver) = mpsc::channel(TEXTS);
    let missed = Arc::new(AtomicU64::new(0));
    let texts = Texts {
        receiver,
        missed: missed.clone(),
    };
    (TextSender { sender, missed }, texts)
}

/// The side of the network thread. It never waits.
pub(crate) struct TextSender {
    sender: mpsc::Sender<ReceivedText>,
    missed: Arc<AtomicU64>,
}

impl TextSender {
    pub fn give(&self, text: ReceivedText) {
        if self.sender.try_send(text).is_err() {
            self.miss();
        }
    }

    pub fn miss(&self) {
        self.missed.fetch_add(1, Relaxed);
    }
}

/// The texts of others, in order. Those of our own do not come back.
pub struct Texts {
    receiver: mpsc::Receiver<ReceivedText>,
    missed: Arc<AtomicU64>,
}

impl Texts {
    /// Waits for the next one. `None` means that the client was dropped.
    pub async fn recv(&mut self) -> Option<ReceivedText> {
        self.receiver.recv().await
    }

    pub fn try_recv(&mut self) -> Option<ReceivedText> {
        self.receiver.try_recv().ok()
    }

    /// How many texts got lost so far, because they were too long or [`TEXTS`] others waited.
    pub fn missed(&self) -> u64 {
        self.missed.load(Relaxed)
    }
}
