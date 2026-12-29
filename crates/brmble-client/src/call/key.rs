//! The talk key of a call, see [`crate::talk_key`].
//!
//! The thread `brmble-key` hears the key and gives [`Order::Hold`] and [`Order::Release`] to the thread
//! of the microphone. It only listens while the call can use the key.
//!
//! **A hold has a [`Lease`].** The key thread has to renew it all the time. If it does not, the thread of
//! the microphone ends the hold by itself, so a key thread that hangs cannot keep the microphone open.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use brmble_device::Backend;

use super::orders::Orders;
use super::report::Board;
use super::sending::Order;
use super::{Transmit, lock, playing};
use crate::Time;
use crate::talk_key::{Key, KeyEvent, KeyKind, Keyboard, LEASE, Listen, Listener, Rules, Why};
use crate::voice::Standing;

/// How long to wait after the keyboard refused.
const AGAIN: Duration = Duration::from_secs(1);
/// If the system goes on giving keys although nobody wants them, it is asked this often to stop. Then the
/// thread ends, and with it all that could take a key.
const STUCK: u32 = 3;
/// The system can say that the key is up just before the event for that comes. The microphone closes at
/// once, but only after this long it counts as an "up" that was lost.
const DOUBT: Duration = Duration::from_millis(100);

/// Until when a hold is valid, in nanoseconds on the clock of the call. The key thread and the thread of
/// the microphone share it, and neither waits for the other.
#[derive(Default)]
pub(super) struct Lease {
    until: AtomicU64,
    /// When the key went down. It says which hold this is, because `until` changes all the time.
    began: AtomicU64,
}

/// There is no hold with a lease.
const NONE: u64 = 0;
/// The thread of the microphone ended the hold. The key thread finds this when it wants to renew it.
const ENDED: u64 = u64::MAX;
/// The same because nobody renewed it, and it already told the user.
const EXPIRED: u64 = u64::MAX - 1;
/// The lowest bit of a time: the key thread knows about this end.
const KNOWN: u64 = 1;

fn number(time: Time) -> u64 {
    // The first times are as good as 0, and the end of the range is centuries away.
    (time.as_nanos() as u64).clamp(NONE + 2, EXPIRED - 2) & !KNOWN
}

/// A hold that nobody renewed.
pub(super) struct Expired {
    pub since: Time,
    /// The key thread ended it, and there was no room for the order.
    pub is_known: bool,
}

impl Lease {
    /// A new hold.
    pub fn start(&self, began: Time, until: Time) {
        self.began.store(number(began), Ordering::Release);
        self.until.store(number(until), Ordering::Release);
    }

    /// For the thread of the microphone: ends the hold that began then, and no later one.
    pub fn refuse(&self, began: Time) {
        // First the time, as a later hold changes that last.
        let end = |until| {
            let is_this = self.began.load(Ordering::Acquire) == number(began);
            (!Self::is_over(until) && is_this).then_some(ENDED)
        };
        let _ = self
            .until
            .try_update(Ordering::AcqRel, Ordering::Acquire, end);
    }

    /// The key is still down. `false` if the hold is not ours any more.
    fn renew(&self, before: Time, until: Time) -> bool {
        let (before, until) = (number(before), number(until));
        let change =
            self.until
                .compare_exchange(before, until, Ordering::AcqRel, Ordering::Acquire);
        change.is_ok()
    }

    /// The key thread ends the hold, by an order or without one. `true` if it had expired before, so
    /// the user knows that it is over.
    fn stop(&self, ordered: bool, now: Time) -> bool {
        let next = if ordered { NONE } else { number(now) | KNOWN };
        self.until.swap(next, Ordering::AcqRel) == EXPIRED
    }

    fn is_over(until: u64) -> bool {
        matches!(until, NONE | ENDED | EXPIRED)
    }

    /// Whether the thread of the microphone may still open for a hold. One that is over already counts
    /// too: its end is the next order.
    pub fn is_ours(&self) -> bool {
        !matches!(self.until.load(Ordering::Acquire), ENDED | EXPIRED)
    }

    /// For the thread of the microphone: ends a hold that nobody confirmed.
    pub fn expire(&self, now: Time) -> Option<Expired> {
        let until = self.until.load(Ordering::Acquire);
        if Self::is_over(until) || until >= number(now) {
            return None;
        }
        // If it was renewed just now, it is valid.
        let change =
            self.until
                .compare_exchange(until, EXPIRED, Ordering::AcqRel, Ordering::Acquire);
        change.is_ok().then(|| Expired {
            since: Duration::from_nanos(until),
            is_known: until & KNOWN != 0,
        })
    }

    /// For the thread of the microphone: ends the hold whatever the key does. `false` if there is none.
    pub fn end(&self) -> bool {
        let end = |until| (!Self::is_over(until)).then_some(ENDED);
        self.until
            .try_update(Ordering::AcqRel, Ordering::Acquire, end)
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
    /// The key is blocked because the keyboard could not be read, whether somebody held it or not. If this
    /// stays, to let go does not help.
    pub is_unreadable: bool,
    /// Why the key does not work, if it should. Or why somebody still listens, if nobody should. If this
    /// stays, set the key again.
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
    /// Nobody needs the keyboard, but the system did not stop giving keys yet. They are thrown away
    /// without a look at them. The problem says more.
    Stuck,
}

/// What the call wants from the key thread.
#[derive(Clone, Copy)]
struct Wish {
    key: Option<Key>,
    push_to_talk: bool,
    /// The user does not want to be heard.
    silent: bool,
    stop: bool,
    /// Goes up when the key that the user can talk with is another one, or none. So the key thread also
    /// sees what was taken back before it looked.
    changes: u32,
    /// The number of the last order that said that the talk button went up.
    button_up: u64,
}

impl Hold {
    /// The talk button went up after it began, so the engine has ended it.
    fn is_over(&self, wish: &Wish) -> bool {
        wish.button_up > self.number
    }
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
    /// See [`CallConfig::writes`](super::CallConfig::writes).
    writes: Arc<AtomicBool>,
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
        writes: Arc<AtomicBool>,
        ends: Ends,
        transmit: Transmit,
        silent: bool,
    ) -> Self {
        let wish = Wish {
            key: None,
            push_to_talk: transmit == Transmit::PushToTalk,
            silent,
            stop: false,
            changes: 0,
            button_up: 0,
        };
        Self {
            keyboard,
            shared: Arc::new(Shared {
                wish: Mutex::new(wish),
                status: Mutex::default(),
                writes,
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

    /// The talk button went up, and the order with this number says so. The engine knows one key, so a hold
    /// from before that order is over too, but none from after it.
    pub fn button_up(&self, number: u64) {
        lock(&self.shared.wish).button_up = number;
        self.ends.standing.bell.ring();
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
        {
            let mut wish = lock(&self.shared.wish);
            let before = wish.key();
            change(&mut wish);
            if wish.key() != before {
                wish.changes = wish.changes.wrapping_add(1);
            }
        }
        self.ends.standing.bell.ring();
    }

    /// The thread by hand.
    #[cfg(test)]
    pub fn watch(&self, listener: Box<dyn Listener>) -> Watch {
        Watch::new(listener, self.ends.clone(), self.shared.clone())
    }
}

/// What the user and the server allow, and where. A press only counts for the terms that the key thread knew
/// before it. If they are others by now, somebody took them back in between, also if they look the same.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Terms {
    /// See [`Wish::changes`].
    changes: u32,
    turns: u32,
    channel: u32,
}

/// A hold, as it was when it began.
#[derive(Clone, Copy)]
struct Hold {
    until: Time,
    /// Of the order that began it.
    number: u64,
    terms: Terms,
}

/// The key thread.
pub(super) struct Watch {
    ends: Ends,
    shared: Arc<Shared>,
    listener: Box<dyn Listener>,
    /// After the listener, so that nobody says too early that no key is read.
    _off: Off,
    listening: Option<Key>,
    /// The rules are about this key.
    key: Option<Key>,
    rules: Rules,
    /// As the last round found them.
    terms: Terms,
    hold: Option<Hold>,
    /// The thread of the microphone ended the last hold, and the user knows that.
    is_told: bool,
    /// The system said that the key is up, and the event is not here yet. Until when that is normal.
    doubt: Option<Time>,
    /// See [`TalkKeyStatus::is_unreadable`].
    is_unreadable: bool,
    /// The keyboard refused, and is asked again then.
    again: Option<Time>,
    /// How often the system did not stop giving keys, one after the other.
    stuck: u32,
}

/// The end of the key thread, also by a panic.
struct Off(Arc<Shared>);

impl Drop for Off {
    fn drop(&mut self) {
        let mut status = lock(&self.0.status);
        status.state = KeyState::Off;
        status.is_unreadable = false;
        if thread::panicking() {
            status.problem = Some("the thread that hears the talk key broke down".into());
        }
    }
}

impl Watch {
    fn new(listener: Box<dyn Listener>, ends: Ends, shared: Arc<Shared>) -> Self {
        // A wish from before the bell was there is seen in the first round.
        ends.standing.bell.hang(listener.bell());
        // What was wrong with the thread before is over.
        lock(&shared.status).problem = None;
        Self {
            ends,
            _off: Off(shared.clone()),
            shared,
            listener,
            listening: None,
            key: None,
            rules: Rules::new(Time::ZERO, false),
            terms: Terms::default(),
            hold: None,
            is_told: false,
            doubt: None,
            is_unreadable: false,
            again: None,
            stuck: 0,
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
        if matches!(event, KeyEvent::End(_)) {
            self.is_unreadable = event == KeyEvent::End(Why::Unreadable);
        }
        if self.doubt.take_if(|until| *until <= now).is_some() {
            self.tell(now, Why::NotDown);
        }
        match event {
            // It has to go up before it counts, also if the user stops writing with the key down.
            KeyEvent::Down if self.is_letter() => self.rules.block(now),
            KeyEvent::Down if self.rules.down(now) => {
                self.open(now);
                self.look(now);
            }
            KeyEvent::Up if self.rules.up() => {
                self.close(now);
                if self.is_told {
                    self.tell(now, Why::Late);
                }
            }
            KeyEvent::End(why) if self.rules.is_held() => self.end(now, Some(why)),
            KeyEvent::End(_) => self.rules.block(now),
            KeyEvent::Look => self.look(now),
            _ => {
                if self.rules.next_look().is_some_and(|next| next <= now) {
                    self.look(now);
                }
            }
        }
        self.show();
        true
    }

    /// The key is part of a text that the user writes in our own window.
    fn is_letter(&self) -> bool {
        let types = self
            .listening
            .is_some_and(|key| key.kind() == KeyKind::Types);
        types
            && !self.rules.is_held()
            && self.shared.writes.load(Ordering::Acquire)
            && self.listener.is_in_front()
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
        let terms = Terms {
            changes: wish.changes,
            turns: self.ends.standing.turns(),
            channel: self.ends.standing.channel(),
        };
        let is_other = std::mem::replace(&mut self.terms, terms) != terms;
        let can_talk = terms.turns % 2 == 1;
        let key = wish.key().filter(|_| can_talk);
        if key != self.listening || key.is_some() != self.listener.is_open() {
            if self.again.is_none_or(|again| again <= now) {
                self.listen(key, now);
            }
        } else {
            self.again = None;
            if is_other && key.is_some() {
                self.begin_anew(key, now);
            }
        }
        !wish.stop && self.stuck < STUCK
    }

    /// The user was muted, for example, and this thread only looks now that he is not any more. What he
    /// pressed in between can still wait here, and it may not open the microphone. So this does what it
    /// would have done if it had seen both, and the key has to go up first, whatever the system says of it.
    fn begin_anew(&mut self, key: Option<Key>, now: Time) {
        // If the system does not stop, it still throws away what waits, and `listen` finds out the rest.
        let _ = self.listener.listen(None);
        self.listen(key, now);
        self.rules.block(now);
        self.show();
    }

    /// Whether the call still agrees to a hold. If not, and the user did not do that himself, it says
    /// why.
    fn check(&self, hold: Hold, wish: Wish) -> Result<(), Option<Why>> {
        let standing = &self.ends.standing;
        let Terms {
            changes,
            turns,
            channel,
        } = hold.terms;
        if changes != wish.changes || hold.is_over(&wish) {
            Err(None)
        } else if (turns, channel) != (standing.turns(), standing.channel()) {
            Err(Some(Why::Interrupted))
        } else {
            Ok(())
        }
    }

    fn listen(&mut self, key: Option<Key>, now: Time) {
        let listens = self.listener.listen(key.map(Listen::To));
        self.listening = key.filter(|_| listens.is_ok());
        self.doubt = None;
        self.is_unreadable = false;
        self.again = listens.is_err().then(|| now + AGAIN);
        let is_stuck = self.listening.is_none() && self.listener.is_open();
        self.stuck = if is_stuck { self.stuck + 1 } else { 0 };
        // A key that is down by now belongs to something else.
        let down = self.listening.is_some() && self.listener.is_down();
        match key {
            Some(new) if key != self.key => {
                self.key = key;
                self.rules = Rules::of(new, now, down);
            }
            _ => self.rules.restart(now, down),
        }
        lock(&self.shared.status).problem = listens.err().map(|error| error.to_string());
        self.show();
    }

    fn open(&mut self, now: Time) {
        let until = now + LEASE;
        // From before the press. If the server changed them by now, the thread of the microphone refuses it.
        let terms = self.terms;
        let number = {
            // It stays locked until the order is given. So a change by the user is either here already, and
            // then the press was for what he wanted before it, or its own orders come after this one.
            let wish = lock(&self.shared.wish);
            if wish.changes != terms.changes {
                // The next round begins anew.
                self.rules.block(now);
                return;
            }
            // Before the order, so that there never is a hold without a lease.
            self.ends.board.lease.start(now, until);
            self.ends.sending.give(Order::Hold {
                at: now,
                turns: terms.turns,
                channel: terms.channel,
            })
        };
        self.hold = Some(Hold {
            until,
            number: number.unwrap_or(u64::MAX),
            terms,
        });
        if number.is_none() {
            // The thread of the microphone hangs, so nothing leaves. It finds a lease that is over.
            self.end(now, Some(Why::Late));
        }
    }

    /// The key is up as of now.
    fn close(&mut self, now: Time) {
        self.is_told = false;
        if let Some(hold) = self.hold.take() {
            // Somebody can have pressed the button again since then, and that is not for the key to end.
            let is_over = hold.is_over(&lock(&self.shared.wish));
            let ordered = is_over || self.ends.sending.give(Order::Release(now)).is_some();
            self.is_told = self.ends.board.lease.stop(ordered, now);
        }
    }

    /// Closes the microphone although the key did not go up. If the user did not do that himself, he has
    /// to know `why`.
    fn end(&mut self, now: Time, why: Option<Why>) {
        self.rules.end(now);
        self.close(now);
        // Nobody did it himself if the thread of the microphone was first.
        match why.or(self.is_told.then_some(Why::Late)) {
            Some(Why::NotDown) => self.doubt = Some(now + DOUBT),
            Some(why) => self.tell(now, why),
            None => {}
        }
    }

    /// The user looks at something else, so he also hears it, once.
    fn tell(&self, now: Time, why: Why) {
        {
            let mut status = lock(&self.shared.status);
            status.ended += 1;
            status.why = Some(why);
        }
        if !self.is_told {
            self.ends.playing.give(playing::Order::Closed(now));
        }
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

    fn show(&mut self) {
        let state = match () {
            _ if self.listening.is_none() && self.listener.is_open() => KeyState::Stuck,
            _ if self.listening.is_none() => KeyState::Off,
            _ if self.rules.is_held() => KeyState::Held,
            _ if self.rules.is_blocked() => KeyState::Blocked,
            _ => KeyState::Up,
        };
        // Whatever blocks it after this has another reason.
        self.is_unreadable &= state == KeyState::Blocked;
        let mut status = lock(&self.shared.status);
        status.state = state;
        status.is_unreadable = self.is_unreadable;
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Without a panic a hold ended before this.
        if self.hold.is_some() {
            self.end(self.ends.backend.now(), Some(Why::Failed));
        }
    }
}

#[cfg(test)]
mod tests;
