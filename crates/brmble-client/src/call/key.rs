//! The talk key of a call, see [`crate::talk_key`].
//!
//! The thread `brmble-key` hears the key and gives [`Order::Hold`] and [`Order::Release`] to the thread
//! of the microphone. It only listens while the call can use the key.
//!
//! **A hold has a [`Lease`].** The key thread has to renew it all the time. If it does not, the thread of
//! the microphone ends the hold by itself, so a key thread that hangs cannot keep the microphone open.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use brmble_device::Backend;

use super::orders::Orders;
use super::report::Board;
use super::sending::Order;
use super::{Transmit, lock, playing};
use crate::Time;
use crate::talk_key::{Key, KeyEvent, Keyboard, LEASE, Listen, Listener, Rules, Why};
use crate::voice::Standing;

/// How long to wait after the keyboard refused.
const AGAIN: Duration = Duration::from_secs(1);
/// The system can say that the key is up just before the event for that comes. The microphone closes at
/// once, but only after this long it counts as an "up" that was lost.
const DOUBT: Duration = Duration::from_millis(100);

/// Until when a hold is valid, in nanoseconds on the clock of the call. The key thread and the thread of
/// the microphone share it, and neither waits for the other.
#[derive(Default)]
pub(super) struct Lease(AtomicU64);

/// There is no hold with a lease.
const NONE: u64 = 0;
/// The thread of the microphone ended the hold. The key thread finds this when it wants to renew it.
const ENDED: u64 = u64::MAX;

fn number(time: Time) -> u64 {
    // 1 is as good as 0, and the end of the range is centuries away.
    (time.as_nanos() as u64).clamp(NONE + 1, ENDED - 1)
}

impl Lease {
    /// A new hold.
    pub fn start(&self, until: Time) {
        self.0.store(number(until), Ordering::Release);
    }

    /// The key is still down. `false` if the hold is not ours any more.
    fn renew(&self, before: Time, until: Time) -> bool {
        let (before, until) = (number(before), number(until));
        let change = self
            .0
            .compare_exchange(before, until, Ordering::AcqRel, Ordering::Acquire);
        change.is_ok()
    }

    /// The key thread ends the hold by an order.
    fn stop(&self) {
        self.0.store(NONE, Ordering::Release);
    }

    /// Whether the thread of the microphone may still open for a hold. One that is over already counts
    /// too: its end is the next order.
    pub fn is_ours(&self) -> bool {
        self.0.load(Ordering::Acquire) != ENDED
    }

    /// For the thread of the microphone: ends a hold that nobody confirmed. Returns since when.
    pub fn expire(&self, now: Time) -> Option<Time> {
        let until = self.0.load(Ordering::Acquire);
        if until == NONE || until == ENDED || until >= number(now) {
            return None;
        }
        // If it was renewed just now, it is valid.
        let change = self
            .0
            .compare_exchange(until, ENDED, Ordering::AcqRel, Ordering::Acquire);
        change.is_ok().then_some(Duration::from_nanos(until))
    }

    /// For the thread of the microphone: ends the hold whatever the key does. `false` if there is none.
    pub fn end(&self) -> bool {
        let end = |until| (until != NONE && until != ENDED).then_some(ENDED);
        self.0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, end)
            .is_ok()
    }
}

/// What happens with the talk key, for the user interface.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TalkKeyStatus {
    pub state: KeyState,
    /// How many holds ended although the user did not let go, and why the last one did. If the number
    /// goes up, tell the user that nobody hears him.
    pub ended: u64,
    pub why: Option<Why>,
    /// Why the key does not work, if it should.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KeyState {
    /// Nobody listens to the keyboard: there is no key, the call has another mode, or the user cannot be
    /// heard anyway.
    #[default]
    Off,
    Up,
    Held,
    /// The key has to go up before it counts again.
    Blocked,
}

/// What the call wants from the key thread.
#[derive(Clone, Copy)]
struct Wish {
    key: Option<Key>,
    push_to_talk: bool,
    /// The user does not want to be heard.
    silent: bool,
    stop: bool,
}

impl Wish {
    /// The key that the user can talk with, if the server agrees.
    fn key(self) -> Option<Key> {
        let wants = self.push_to_talk && !self.silent && !self.stop;
        self.key.filter(|_| wants)
    }
}

struct Shared {
    wish: Mutex<Wish>,
    status: Mutex<TalkKeyStatus>,
}

/// The side of the call.
pub(super) struct TalkKey {
    keyboard: Option<Arc<dyn Keyboard>>,
    shared: Arc<Shared>,
    /// Starts with the first key.
    thread: Mutex<Option<JoinHandle<()>>>,
    ends: Ends,
}

/// What a hold needs of a call.
#[derive(Clone)]
pub(super) struct Ends {
    pub backend: Arc<dyn Backend>,
    pub board: Arc<Board>,
    pub standing: Arc<Standing>,
    pub sending: Arc<Orders<Order>>,
    pub playing: Arc<Orders<playing::Order>>,
}

impl TalkKey {
    pub fn new(
        keyboard: Option<Arc<dyn Keyboard>>,
        ends: Ends,
        transmit: Transmit,
        silent: bool,
    ) -> Self {
        let wish = Wish {
            key: None,
            push_to_talk: transmit == Transmit::PushToTalk,
            silent,
            stop: false,
        };
        Self {
            keyboard,
            shared: Arc::new(Shared {
                wish: Mutex::new(wish),
                status: Mutex::default(),
            }),
            thread: Mutex::new(None),
            ends,
        }
    }

    pub fn status(&self) -> TalkKeyStatus {
        lock(&self.shared.status).clone()
    }

    pub fn set_key(&self, key: Option<Key>) -> io::Result<()> {
        let mut thread = lock(&self.thread);
        // It has also ended if the keyboard could not be opened.
        let runs = thread.as_ref().is_some_and(|thread| !thread.is_finished());
        if key.is_some() && !runs {
            let keyboard = self.keyboard.clone();
            let keyboard = keyboard.ok_or(io::ErrorKind::Unsupported)?;
            let (ends, shared) = (self.ends.clone(), self.shared.clone());
            let run = move || match keyboard.open() {
                Ok(listener) => {
                    #[cfg(windows)]
                    crate::windows::raise_thread_priority();
                    Watch::new(listener, ends, shared).run();
                }
                Err(error) => lock(&shared.status).problem = Some(error.to_string()),
            };
            let started = thread::Builder::new()
                .name("brmble-key".into())
                .spawn(run)?;
            *thread = Some(started);
        }
        self.wish(|wish| wish.key = key);
        Ok(())
    }

    pub fn set_push_to_talk(&self, push_to_talk: bool) {
        self.wish(|wish| wish.push_to_talk = push_to_talk);
    }

    pub fn set_silent(&self, silent: bool) {
        self.wish(|wish| wish.silent = silent);
    }

    /// Ends a hold and the thread, and waits for that.
    pub fn stop(&self) {
        self.wish(|wish| wish.stop = true);
        if let Some(thread) = lock(&self.thread).take() {
            // A panic there was already reported by the thread itself.
            let _ = thread.join();
        }
    }

    fn wish(&self, change: impl FnOnce(&mut Wish)) {
        change(&mut lock(&self.shared.wish));
        self.ends.standing.bell.ring();
    }

    /// The thread by hand.
    #[cfg(test)]
    pub fn watch(&self, listener: Box<dyn Listener>) -> Watch {
        Watch::new(listener, self.ends.clone(), self.shared.clone())
    }
}

/// A hold, as it was when it began.
#[derive(Clone, Copy)]
struct Hold {
    until: Time,
    turns: u32,
    channel: u32,
}

/// The key thread.
pub(super) struct Watch {
    ends: Ends,
    shared: Arc<Shared>,
    listener: Box<dyn Listener>,
    listening: Option<Key>,
    rules: Rules,
    hold: Option<Hold>,
    /// The system said that the key is up, and the event is not here yet. Until when that is normal.
    doubt: Option<Time>,
    /// The keyboard refused, and is asked again then.
    again: Option<Time>,
}

impl Watch {
    fn new(listener: Box<dyn Listener>, ends: Ends, shared: Arc<Shared>) -> Self {
        // A wish from before the bell was there is seen in the first round.
        ends.standing.bell.hang(listener.bell());
        Self {
            ends,
            shared,
            listener,
            listening: None,
            rules: Rules::new(Time::ZERO, false),
            hold: None,
            doubt: None,
            again: None,
        }
    }

    fn run(mut self) {
        while self.round() {}
    }

    /// Waits for one thing and does it. `false` when the call ends.
    pub fn round(&mut self) -> bool {
        if !self.settle() {
            return false;
        }
        let now = self.ends.backend.now();
        let next = [self.rules.next_look(), self.doubt, self.again];
        let next = next.into_iter().flatten().min();
        let wait = next.map(|time| time.saturating_sub(now));
        let event = self.listener.next(wait);
        // The first thing after the event: this is the moment of the key.
        let now = self.ends.backend.now();
        if self.listening.is_none() {
            return true;
        }
        if event == KeyEvent::Up {
            self.doubt = None;
        }
        if self.doubt.take_if(|until| *until <= now).is_some() {
            self.tell(now, Why::NotDown);
        }
        match event {
            KeyEvent::Down if self.rules.down(now) => {
                self.open(now);
                self.look(now);
            }
            KeyEvent::Up if self.rules.up() => self.close(now),
            KeyEvent::End(why) if self.rules.is_held() => self.end(now, Some(why)),
            KeyEvent::End(_) | KeyEvent::Look => self.look(now),
            _ => {
                if self.rules.next_look().is_some_and(|next| next <= now) {
                    self.look(now);
                }
            }
        }
        self.show();
        true
    }

    /// Does what the call wants now. `false` if it wants to end.
    fn settle(&mut self) -> bool {
        let wish = *lock(&self.shared.wish);
        let now = self.ends.backend.now();
        if let Some(hold) = self.hold
            && let Err(why) = self.check(hold, wish)
        {
            self.end(now, why);
        }
        let can_talk = self.ends.standing.turns() % 2 == 1;
        let key = wish.key().filter(|_| can_talk);
        if key == self.listening {
            self.again = None;
        } else if self.again.is_none_or(|again| again <= now) {
            self.listen(key, now);
        }
        !wish.stop
    }

    /// Whether the call still agrees to a hold. If not, and the user did not do that himself, it says
    /// why.
    fn check(&self, hold: Hold, wish: Wish) -> Result<(), Option<Why>> {
        let standing = &self.ends.standing;
        if wish.key() != self.listening {
            Err(None)
        } else if (hold.turns, hold.channel) != (standing.turns(), standing.channel()) {
            Err(Some(Why::Interrupted))
        } else {
            Ok(())
        }
    }

    fn listen(&mut self, key: Option<Key>, now: Time) {
        let listens = self.listener.listen(key.map(Listen::To));
        self.listening = key.filter(|_| listens.is_ok());
        self.doubt = None;
        self.again = listens.is_err().then(|| now + AGAIN);
        // A key that is down by now belongs to something else.
        let down = self.listening.is_some() && self.listener.is_down();
        self.rules = Rules::new(now, down);
        lock(&self.shared.status).problem = listens.err().map(|error| error.to_string());
        self.show();
    }

    fn open(&mut self, now: Time) {
        let until = now + LEASE;
        // Before the order, so that there never is a hold without a lease.
        self.ends.board.lease.start(until);
        self.hold = Some(Hold {
            until,
            turns: self.ends.standing.turns(),
            channel: self.ends.standing.channel(),
        });
        if self.ends.sending.give(Order::Hold(now)).is_none() {
            // The thread of the microphone hangs, so nothing leaves. It finds a lease that is over.
            self.end(now, Some(Why::Late));
        }
    }

    /// The key is up as of now.
    fn close(&mut self, now: Time) {
        if self.hold.take().is_none() {
            return;
        }
        if self.ends.sending.give(Order::Release(now)).is_some() {
            self.ends.board.lease.stop();
        } else {
            self.ends.board.lease.start(now);
        }
    }

    /// Closes the microphone although the key did not go up. If the user did not do that himself, he has
    /// to know `why`.
    fn end(&mut self, now: Time, why: Option<Why>) {
        self.rules.end(now);
        self.close(now);
        match why {
            Some(Why::NotDown) => self.doubt = Some(now + DOUBT),
            Some(why) => self.tell(now, why),
            None => {}
        }
    }

    /// The user looks at something else, so he also hears it.
    fn tell(&self, now: Time, why: Why) {
        {
            let mut status = lock(&self.shared.status);
            status.ended += 1;
            status.why = Some(why);
        }
        self.ends.playing.give(playing::Order::Closed(now));
    }

    /// Asks the system about the key, and renews the lease if all is well.
    fn look(&mut self, now: Time) {
        let down = self.listener.is_down();
        let heard = self.ends.board.heard();
        let why = self.rules.look(now, down, heard);
        let Some(hold) = self.hold else { return };
        let until = now + LEASE;
        if why.is_some() {
            self.end(now, why);
        } else if self.ends.board.lease.renew(hold.until, until) {
            self.hold = Some(Hold { until, ..hold });
        } else {
            // The thread of the microphone ended it: for a reason that the call has, or it was not
            // renewed in time.
            let wish = *lock(&self.shared.wish);
            let why = self.check(hold, wish).err();
            self.end(now, why.unwrap_or(Some(Why::Late)));
        }
    }

    fn show(&self) {
        let state = match () {
            _ if self.listening.is_none() => KeyState::Off,
            _ if self.rules.is_held() => KeyState::Held,
            _ if self.rules.is_blocked() => KeyState::Blocked,
            _ => KeyState::Up,
        };
        lock(&self.shared.status).state = state;
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let now = self.ends.backend.now();
        self.close(now);
        lock(&self.shared.status).state = KeyState::Off;
    }
}

#[cfg(test)]
mod tests;
