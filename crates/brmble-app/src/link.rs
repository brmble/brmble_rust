//! Between the window and the worker: intents go one way, the newest model comes back.
//!
//! The window never waits for the worker, and the worker never for the window. A worker that hangs
//! cannot say so, so the window keeps the time itself: see [`Front::is_known`].

use std::collections::VecDeque;
use std::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Release},
};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures::channel::mpsc as wake;

use crate::model::Model;

/// Without a sign of life for this long, nobody knows what our voice does.
pub const PATIENCE: Duration = Duration::from_millis(500);

/// What the user wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    Mute(bool),
    Deafen(bool),
    /// The talk button goes down and up.
    Press,
    Release,
    Join(u32),
    Leave,
}

struct Shared {
    model: Mutex<Arc<Model>>,
    /// Rounds that the worker made. It is the sign of life.
    rounds: AtomicU64,
    /// Number of the last intent that was handled.
    handled: AtomicU64,
}

/// Gives the side of the window, the side of the worker, and something that wakes the window.
pub fn link(model: Model) -> (Front, Back, wake::Receiver<()>) {
    let shared = Arc::new(Shared {
        model: Mutex::new(Arc::new(model)),
        rounds: AtomicU64::new(0),
        handled: AtomicU64::new(0),
    });
    let (sender, intents) = mpsc::channel();
    // Room for one: a window that is behind needs to wake up once.
    let (changed, changes) = wake::channel(0);
    let front = Front {
        shared: shared.clone(),
        intents: sender,
        number: 0,
        open: VecDeque::new(),
        rounds: None,
        sign: None,
    };
    let back = Back {
        shared,
        intents,
        changed,
    };
    (front, back, changes)
}

/// The side of the window.
pub struct Front {
    shared: Arc<Shared>,
    intents: mpsc::Sender<(u64, Intent)>,
    number: u64,
    /// Intents that the worker did not handle yet.
    open: VecDeque<(u64, Intent, Instant)>,
    rounds: Option<u64>,
    /// When the window last saw that the worker had made a round.
    sign: Option<Instant>,
}

impl Front {
    pub fn send(&mut self, intent: Intent, now: Instant) {
        self.number += 1;
        self.open.push_back((self.number, intent, now));
        // Without a worker the intent stays open, and that shows.
        let _ = self.intents.send((self.number, intent));
    }

    /// Looks for signs of life. During a call, `false` means that the model says nothing about our
    /// voice any more. Read the model after this: it is then at least as new as the answer.
    pub fn is_known(&mut self, now: Instant) -> bool {
        let handled = self.shared.handled.load(Acquire);
        self.open.retain(|(number, ..)| *number > handled);
        let rounds = Some(self.shared.rounds.load(Acquire));
        if self.rounds != rounds {
            self.rounds = rounds;
            self.sign = Some(now);
        }
        let oldest = self.open.front().map(|(.., sent)| *sent);
        [self.sign, oldest]
            .into_iter()
            .flatten()
            .all(|time| now.saturating_duration_since(time) < PATIENCE)
    }

    pub fn model(&self) -> Arc<Model> {
        self.shared
            .model
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The mute that was asked for and not handled yet, as of the last [`is_known`](Self::is_known).
    pub fn asked_to_mute(&self) -> Option<bool> {
        self.open
            .iter()
            .rev()
            .find_map(|(_, intent, _)| match intent {
                Intent::Mute(on) => Some(*on),
                _ => None,
            })
    }

    pub fn asked_to_deafen(&self) -> Option<bool> {
        self.open
            .iter()
            .rev()
            .find_map(|(_, intent, _)| match intent {
                Intent::Deafen(on) => Some(*on),
                _ => None,
            })
    }
}

/// The window is gone.
#[derive(Debug, PartialEq, Eq)]
pub struct Closed;

/// The side of the worker.
pub struct Back {
    shared: Arc<Shared>,
    intents: mpsc::Receiver<(u64, Intent)>,
    changed: wake::Sender<()>,
}

impl Back {
    /// Waits for an intent, but not longer than `limit`. It comes with its number.
    pub fn wait(&self, limit: Duration) -> Result<Option<(u64, Intent)>, Closed> {
        match self.intents.recv_timeout(limit) {
            Ok(intent) => Ok(Some(intent)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Closed),
        }
    }

    /// Ends a round of the worker. `handled` is the number of the last intent whose result is in the
    /// model.
    pub fn publish(&mut self, model: &Model, handled: u64) {
        let mut changed = false;
        {
            let mut shown = self
                .shared
                .model
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if **shown != *model {
                *shown = Arc::new(model.clone());
                changed = true;
            }
        }
        changed |= self.shared.handled.swap(handled, Release) != handled;
        self.shared.rounds.fetch_add(1, Release);
        if changed {
            // Full means that the window will look anyway.
            let _ = self.changed.try_send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Voice;

    const STEP: Duration = Duration::from_millis(100);

    fn call() -> Model {
        Model {
            voice: Some(Voice::default()),
            ..Model::default()
        }
    }

    #[test]
    fn a_worker_without_a_sign_of_life_is_noticed() {
        let (mut front, mut back, _changes) = link(call());
        let mut now = Instant::now();
        for _ in 0..20 {
            back.publish(&call(), 0);
            now += STEP;
            assert!(front.is_known(now));
        }
        assert!(front.is_known(now + PATIENCE - Duration::from_millis(1)));
        assert!(!front.is_known(now + PATIENCE));
        // It was only slow.
        back.publish(&call(), 0);
        assert!(front.is_known(now + PATIENCE));
    }

    #[test]
    fn an_intent_that_nobody_handles_is_noticed_although_the_worker_lives() {
        let (mut front, mut back, _changes) = link(call());
        let start = Instant::now();
        front.send(Intent::Mute(true), start);
        for step in 1..5 {
            back.publish(&call(), 0);
            assert!(front.is_known(start + STEP * step));
            assert_eq!(front.asked_to_mute(), Some(true));
        }
        back.publish(&call(), 0);
        assert!(!front.is_known(start + PATIENCE));
        back.publish(&call(), 1);
        assert!(front.is_known(start + PATIENCE));
        assert_eq!(front.asked_to_mute(), None);
    }

    #[test]
    fn a_worker_that_is_gone_is_noticed() {
        let (mut front, back, _changes) = link(call());
        let start = Instant::now();
        assert!(front.is_known(start));
        drop(back);
        front.send(Intent::Mute(true), start);
        assert!(!front.is_known(start + PATIENCE));
    }

    #[test]
    fn the_last_wish_counts() {
        let (mut front, _back, _changes) = link(call());
        let now = Instant::now();
        front.send(Intent::Mute(true), now);
        front.send(Intent::Deafen(true), now);
        front.send(Intent::Mute(false), now);
        assert_eq!(front.asked_to_mute(), Some(false));
        assert_eq!(front.asked_to_deafen(), Some(true));
    }

    #[test]
    fn the_window_wakes_up_for_changes_only() {
        let (front, mut back, mut changes) = link(call());
        back.publish(&call(), 0);
        assert!(changes.try_recv().is_err(), "nothing changed");
        let muted = Voice {
            silent: true,
            muted: true,
            ..Voice::default()
        };
        let muted = Model {
            voice: Some(muted),
            ..Model::default()
        };
        for _ in 0..1000 {
            back.publish(&muted, 0);
            back.publish(&call(), 0);
        }
        back.publish(&muted, 1);
        let mut woken = 0;
        while changes.try_recv().is_ok() {
            woken += 1;
        }
        assert!((1..=2).contains(&woken), "{woken}");
        assert_eq!(*front.model(), muted);
    }

    #[test]
    fn the_worker_hears_that_the_window_is_gone() {
        let (front, back, _changes) = link(call());
        assert_eq!(back.wait(Duration::ZERO), Ok(None));
        drop(front);
        assert_eq!(back.wait(Duration::from_secs(60)), Err(Closed));
    }
}
