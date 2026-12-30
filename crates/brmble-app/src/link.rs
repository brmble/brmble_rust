//! Between the window and the worker: intents go one way, the newest model comes back.
//!
//! Neither side ever waits for the other one, also not if that stops in the middle of something. A
//! worker that hangs cannot say so. Each model therefore has the time at which the worker made it, and
//! the window looks how old that is: see [`Front::is_known`].

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use brmble_client::call::Level;
use brmble_client::{Fingerprint, UserHash};
use futures::channel::mpsc as wake;

use crate::chat::{Person, Seen};
use crate::model::{Login, Model, Strictness};
use crate::notice::Notice;

/// Without a sign of life for this long, nobody knows what our voice does.
pub const PATIENCE: Duration = Duration::from_millis(500);

/// The window says ten times a second that the talk button is still down. Without that for this long
/// nobody holds it: a window that stands still does not hear that it goes up either. It is a bit more
/// than half a second, because a press on the title bar can hold a window for about that long (from
/// memory, not measured).
pub const HOLD: Duration = Duration::from_millis(750);

/// A password on its way to the worker. It does not show up in messages for developers.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(pub String);

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(..)")
    }
}

/// What somebody writes, on its way to the worker. It does not show up in messages for developers either.
#[derive(Clone, PartialEq, Eq)]
pub struct Words(pub String);

impl fmt::Debug for Words {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Words(..)")
    }
}

/// What the user wants.
#[derive(Debug, Clone, PartialEq)]
pub enum Intent {
    /// A message for a channel, or for one person only. Each one has another `number`, so that none takes the
    /// place of another.
    Say {
        number: u64,
        /// Where it is shown, also if it is for a person.
        channel: u32,
        /// Whose number that was when he wrote it, see [`Chat::owner`](crate::chat::Chat::owner).
        owner: u64,
        to: Option<Person>,
        words: Words,
    },
    /// Sends a message again that was not sent, by the number of its line.
    SayAgain(u64),
    /// Takes it away.
    TakeBack(u64),
    /// The user saw this in the chat of a channel.
    Read {
        channel: u32,
        seen: Seen,
    },
    /// The user looks at the chat of this channel, or with `None` at that of the one we are in.
    LookAt(Option<u32>),
    /// He is at the start of what is there of this channel.
    Older(u32),
    /// Asks the chat of the server once more.
    RetryChat,
    /// Trusts the other certificate of the chat that the user saw.
    TrustChat(Fingerprint),
    /// Whether the account of the old client comes along.
    OldAccount(bool),
    Connect(Login, Password),
    /// To a server from the list, with the password from last time.
    Again(Login),
    /// The account for the server that asked for one, by its id.
    UseAccount(String),
    /// Ends an attempt that goes on.
    Cancel,
    /// Tries now, after an end or while the client waits.
    Retry,
    /// Back to the page for another server or name.
    Change,
    /// With the certificate that the user saw.
    TrustCertificate(Fingerprint),
    RefuseCertificate,
    Mute(bool),
    Deafen(bool),
    /// The talk button goes down and up.
    Press,
    Release,
    Join(u32),
    Leave,
    /// Device by its id.
    Microphone(String),
    Loudspeaker(String),
    /// Agrees to the microphone of the Bluetooth headset with this id.
    UseHeadset(String),
    /// How loud somebody has to be for us. The server gives a session to somebody else later, so the
    /// hash says who the user saw.
    Level {
        session: u32,
        hash: Option<UserHash>,
        level: Level,
    },
    PushToTalk(bool),
    Strictness(Strictness),
    /// Makes steady noise softer in what others hear.
    SuppressNoise(bool),
    /// Whether the next key becomes the talk key. The worker hears it, and not the window.
    ChooseKey(bool),
    /// The user went away from this window during a choice. The next key is for something else, as after
    /// `ChooseKey(false)`, and the user gets to know why nothing changed.
    LeaveChoice,
    RemoveKey,
    /// Listens to the talk key once more.
    TryKey,
    /// Whether somebody looks at the level of the microphone and at the devices.
    ShowLevel(bool),
    /// Downloads the new version, or tries it again.
    Update,
    /// Closes the program, and the new version starts.
    Restart,
    /// Whether the user wants to know about new versions.
    LookForUpdates(bool),
    /// Takes this message away, and not a newer one that the user did not see yet.
    Close(Notice),
}

/// Of each kind only the last intent counts. So there is always room for the next one, and a worker
/// that comes back finds the last wish and not the whole way to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Say(u64),
    Line(u64),
    Read(u32),
    LookAt,
    Older(u32),
    Chat,
    Mute,
    Deafen,
    Talk,
    Join,
    /// Where we want to be connected, if anywhere.
    Connection,
    Microphone,
    Loudspeaker,
    Mode,
    Strictness,
    SuppressNoise,
    ChooseKey,
    RemoveKey,
    TryKey,
    Person(u32),
    ShowLevel,
    Update,
    LookForUpdates,
    Close(&'static str),
}

impl Intent {
    fn kind(&self) -> Kind {
        match self {
            Self::Say { number, .. } => Kind::Say(*number),
            Self::SayAgain(number) | Self::TakeBack(number) => Kind::Line(*number),
            Self::Read { channel, .. } => Kind::Read(*channel),
            Self::LookAt(_) => Kind::LookAt,
            Self::Older(channel) => Kind::Older(*channel),
            Self::RetryChat | Self::TrustChat(_) => Kind::Chat,
            Self::Mute(_) => Kind::Mute,
            Self::Deafen(_) => Kind::Deafen,
            Self::Press | Self::Release => Kind::Talk,
            Self::Join(_) => Kind::Join,
            Self::OldAccount(_)
            | Self::Connect(..)
            | Self::Again(_)
            | Self::UseAccount(_)
            | Self::Cancel
            | Self::Retry
            | Self::Change
            | Self::TrustCertificate(_)
            | Self::RefuseCertificate
            | Self::Leave => Kind::Connection,
            Self::Microphone(_) | Self::UseHeadset(_) => Kind::Microphone,
            Self::Loudspeaker(_) => Kind::Loudspeaker,
            Self::PushToTalk(_) => Kind::Mode,
            Self::Strictness(_) => Kind::Strictness,
            Self::SuppressNoise(_) => Kind::SuppressNoise,
            Self::ChooseKey(_) | Self::LeaveChoice => Kind::ChooseKey,
            Self::RemoveKey => Kind::RemoveKey,
            Self::TryKey => Kind::TryKey,
            Self::Level { session, .. } => Kind::Person(*session),
            Self::ShowLevel(_) => Kind::ShowLevel,
            Self::Update | Self::Restart => Kind::Update,
            Self::LookForUpdates(_) => Kind::LookForUpdates,
            Self::Close(notice) => Kind::Close(notice.kind()),
        }
    }

    /// It changes where we want to be connected.
    pub fn is_about_connection(&self) -> bool {
        self.kind() == Kind::Connection
    }

    fn wish(&self) -> Option<bool> {
        match self {
            Self::Mute(on) | Self::Deafen(on) | Self::ChooseKey(on) => Some(*on),
            Self::LeaveChoice => Some(false),
            _ => None,
        }
    }
}

/// What the worker shows. All of it is taken together, so an old model never gets a new time.
#[derive(Clone)]
struct Round {
    model: Arc<Model>,
    /// Number of the last intent whose result is in the model.
    handled: u64,
    /// When the worker looked at the engine for this. It is the sign of life.
    at: Instant,
}

/// Intents with their numbers, the oldest first.
type Inbox = Vec<(u64, Intent)>;

fn put(inbox: &mut Inbox, number: u64, intent: Intent) {
    inbox.retain(|(_, old)| old.kind() != intent.kind());
    inbox.push((number, intent));
}

/// Both sides hold these for a few instructions only, and never while they compare or copy a model.
struct Shared {
    round: Mutex<Round>,
    inbox: Mutex<Inbox>,
    /// The window is gone, or goes with the session of Windows. This needs no lock, so it always gets through.
    closed: AtomicBool,
    /// Goes up as long as somebody holds the talk button. 0 means that nobody does. It is a number and
    /// not a time, so that both sides need only their own clock.
    held: AtomicU64,
    /// The user writes a message. The call looks at this itself, so it also counts while the worker stands
    /// still.
    writes: Arc<AtomicBool>,
    /// The number of the intent for the choice of a key that the user still wants, or 0, or [`TAKEN`].
    chooses: AtomicU64,
    /// What the call did until now, for a test that has to explain why it failed.
    #[cfg(test)]
    report: Mutex<String>,
}

/// The worker took a key for the choice.
const TAKEN: u64 = u64::MAX;

/// Does not wait, but gives the other side the time to finish its few instructions. `None` means that
/// Windows stopped it right there; then there is a next time.
fn grab<T>(place: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    for _ in 0..1000 {
        match place.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(error)) => return Some(error.into_inner()),
            Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
    None
}

/// Gives the side of the window, the side of the worker, and something that wakes the window.
pub fn link(model: Model, now: Instant) -> (Front, Back, wake::Receiver<()>) {
    let model = Arc::new(model);
    let round = Round {
        model: model.clone(),
        handled: 0,
        at: now,
    };
    let shared = Arc::new(Shared {
        round: Mutex::new(round.clone()),
        inbox: Mutex::new(Inbox::new()),
        closed: AtomicBool::new(false),
        held: AtomicU64::new(0),
        writes: Arc::default(),
        chooses: AtomicU64::new(0),
        #[cfg(test)]
        report: Mutex::default(),
    });
    // Room for one in both: whoever is behind needs to wake up once.
    let (bell, rings) = mpsc::sync_channel(1);
    let (changed, changes) = wake::channel(0);
    let front = Front {
        shared: shared.clone(),
        bell,
        number: 0,
        open: Vec::new(),
        unsent: Inbox::new(),
        seen: round,
        behind: false,
        beat: 0,
    };
    let back = Back {
        shared,
        rings,
        changed,
        model,
        handled: 0,
        news: false,
        beat: (0, now),
    };
    (front, back, changes)
}

/// An intent that the worker did not handle yet. The intent itself is not here, because it can have a
/// password in it, and the worker can take long.
#[derive(Clone, Copy)]
struct Open {
    number: u64,
    kind: Kind,
    /// Of a mute and a deafen.
    wish: Option<bool>,
    /// Of a person.
    level: Option<Level>,
    sent: Instant,
    /// The oldest one of this kind that still waits. Somebody who keeps clicking does not start the
    /// time again.
    first: (u64, Instant),
}

/// The side of the window.
pub struct Front {
    shared: Arc<Shared>,
    bell: SyncSender<()>,
    number: u64,
    /// One of each kind, the oldest first.
    open: Vec<Open>,
    /// Intents that are not in the inbox yet.
    unsent: Inbox,
    seen: Round,
    behind: bool,
    /// What it said last in [`Shared::held`].
    beat: u64,
}

impl Front {
    pub fn send(&mut self, intent: Intent, now: Instant) {
        self.number += 1;
        match intent {
            Intent::Press => {
                self.beat += 1;
                self.shared.held.store(self.beat, Ordering::Release);
            }
            Intent::Release => self.shared.held.store(0, Ordering::Release),
            Intent::ChooseKey(true) => self.shared.chooses.store(self.number, Ordering::SeqCst),
            // The next key that the user presses is for something else.
            Intent::ChooseKey(false)
            | Intent::LeaveChoice
            | Intent::RemoveKey
            | Intent::PushToTalk(false) => {
                self.shared.chooses.store(0, Ordering::SeqCst);
            }
            _ => {}
        }
        let mut first = (self.number, now);
        let kind = intent.kind();
        if let Some(index) = self.open.iter().position(|open| open.kind == kind) {
            first = self.open.remove(index).first;
        }
        self.open.push(Open {
            number: self.number,
            kind,
            wish: intent.wish(),
            level: match &intent {
                Intent::Level { level, .. } => Some(*level),
                _ => None,
            },
            sent: now,
            first,
        });
        put(&mut self.unsent, self.number, intent);
        self.deliver();
    }

    /// As [`Front::send`] while the worker has the inbox, so the message has to wait.
    #[cfg(test)]
    pub fn send_too_late(&mut self, intent: Intent, now: Instant) {
        let shared = self.shared.clone();
        let _inbox = shared.inbox.lock().unwrap();
        self.send(intent, now);
    }

    /// The number of the last message that the worker took and decided about.
    #[cfg(test)]
    pub fn handled(&self) -> u64 {
        self.shared.round.lock().unwrap().handled
    }

    /// The worker did all that it was asked.
    #[cfg(test)]
    pub fn is_handled(&self) -> bool {
        self.handled() == self.number
    }

    #[cfg(test)]
    pub fn report(&self) -> String {
        self.shared.report.lock().unwrap().clone()
    }

    fn deliver(&mut self) {
        if self.unsent.is_empty() {
            return;
        }
        if let Some(mut inbox) = grab(&self.shared.inbox) {
            for (number, intent) in self.unsent.drain(..) {
                put(&mut inbox, number, intent);
            }
        }
        // Full means that it will look anyway. Without a worker the intent stays open, and that shows.
        let _ = self.bell.try_send(());
    }

    /// Something that ends the worker while this side is still there.
    pub fn ending(&self) -> Ending {
        Ending(self.shared.clone())
    }

    /// Whether the user writes a message now, see [`CallConfig::writes`](brmble_client::call::CallConfig::writes).
    pub fn writes(&self, writes: bool) {
        self.shared.writes.store(writes, Ordering::Release);
    }

    /// The talk button is still down. `false` if it is not down for the worker any more, because it did
    /// not hear this for [`HOLD`]. Then only the next press counts.
    pub fn still_held(&mut self) -> bool {
        let (last, next) = (self.beat, self.beat + 1);
        let held = &self.shared.held;
        let still = last != 0
            && held
                .compare_exchange(last, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
        if still {
            self.beat = next;
        }
        still
    }

    /// Takes the newest model, if there is one. During a call, `false` means that the model says
    /// nothing about our voice any more.
    pub fn is_known(&mut self, now: Instant) -> bool {
        self.deliver();
        let round = grab(&self.shared.round).map(|round| round.clone());
        self.behind = round.is_none() || !self.unsent.is_empty();
        if let Some(round) = round {
            self.seen = round;
        }
        let handled = self.seen.handled;
        for open in &mut self.open {
            if open.first.0 <= handled {
                open.first = (open.number, open.sent);
            }
        }
        self.open.retain(|open| open.number > handled);
        self.is_fresh(now)
    }

    /// The same answer about the model that the window has already.
    pub fn is_fresh(&self, now: Instant) -> bool {
        let waiting = self.open.iter().map(|open| open.first.1);
        waiting
            .chain([self.seen.at])
            .all(|time| now.saturating_duration_since(time) < PATIENCE)
    }

    /// Something did not get through at the last look. Look again soon.
    pub fn is_behind(&self) -> bool {
        self.behind || !self.unsent.is_empty()
    }

    /// The model of the last [`is_known`](Self::is_known).
    pub fn model(&self) -> Arc<Model> {
        self.seen.model.clone()
    }

    /// The mute that was asked for and not handled yet, as of the last [`is_known`](Self::is_known).
    pub fn asked_to_mute(&self) -> Option<bool> {
        self.wish(Kind::Mute)
    }

    pub fn asked_to_deafen(&self) -> Option<bool> {
        self.wish(Kind::Deafen)
    }

    pub fn asked_to_choose_key(&self) -> Option<bool> {
        self.wish(Kind::ChooseKey)
    }

    /// From now on no key is for the choice, whatever the worker does. `false` if it took one just before:
    /// the key that the window gets now is that one. The worker still has to hear that the choice is over.
    pub fn withdraw_choice(&mut self) -> bool {
        let end = |chooses| (chooses != TAKEN).then_some(0);
        let chooses = &self.shared.chooses;
        chooses
            .try_update(Ordering::SeqCst, Ordering::SeqCst, end)
            .is_ok()
    }

    /// The level that was asked for this person and not handled yet. The next click goes on from there.
    pub fn asked_level(&self, session: u32) -> Option<Level> {
        self.waiting(Kind::Person(session))?.level
    }

    fn wish(&self, kind: Kind) -> Option<bool> {
        self.waiting(kind)?.wish
    }

    fn waiting(&self, kind: Kind) -> Option<&Open> {
        self.open.iter().find(|open| open.kind == kind)
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
    }
}

/// Says that the window is gone before it is: at the end of a session, nothing waits for the worker after that.
/// It rings no bell, so the worker sees it in its next round.
pub struct Ending(Arc<Shared>);

impl Ending {
    pub fn end(&self) {
        self.0.closed.store(true, Ordering::Release);
    }
}

/// The window is gone, and with it everybody who could mute or let go of the talk button.
///
/// **This means silence.** Whatever the worker was asked before, it first makes the engine silent and
/// then ends the call. The last intents can be missing: the window may have closed before "release"
/// got through. So those that still wait are void, and [`Back::wait`] gives none of them any more.
#[derive(Debug, PartialEq, Eq)]
pub struct Closed;

/// The choice of a key that one intent asked for.
#[derive(Clone)]
pub struct Asked {
    shared: Arc<Shared>,
    number: u64,
}

impl Asked {
    /// The worker has a key for it. `false` if the user does not want it any more, and then the key was
    /// for something else. A key goes to the choice or to the window, see [`Front::withdraw_choice`].
    pub fn take(&self) -> bool {
        let (old, new) = (self.number, TAKEN);
        let chooses = &self.shared.chooses;
        let taken = chooses.compare_exchange(old, new, Ordering::SeqCst, Ordering::SeqCst);
        taken.is_ok() && !self.shared.closed.load(Ordering::Acquire)
    }

    /// Whether the user still wants it. This says so at once, also while the message about it waits for
    /// the worker.
    pub fn is_wanted(&self) -> bool {
        // An old "no" is about another number, so it cannot stop a new choice.
        let same = self.shared.chooses.load(Ordering::SeqCst) == self.number;
        same && !self.shared.closed.load(Ordering::Acquire)
    }
}

/// The side of the worker.
pub struct Back {
    shared: Arc<Shared>,
    rings: mpsc::Receiver<()>,
    changed: wake::Sender<()>,
    /// What it published last, to compare with. It needs no lock for that.
    model: Arc<Model>,
    handled: u64,
    /// The window was not woken for something new yet.
    news: bool,
    /// What was in [`Shared::held`], and since when.
    beat: (u64, Instant),
}

impl Back {
    #[cfg(test)]
    pub fn report(&self, report: String) {
        *self.shared.report.lock().unwrap() = report;
    }

    /// Belongs to an [`Intent::ChooseKey`] with this number.
    pub fn asked(&self, number: u64) -> Asked {
        Asked {
            shared: self.shared.clone(),
            number,
        }
    }

    /// For the call: see [`Front::writes`].
    pub fn writes(&self) -> Arc<AtomicBool> {
        self.shared.writes.clone()
    }

    /// Whether somebody holds the talk button, as far as the window says. Ask this in every round.
    pub fn is_held(&mut self, now: Instant) -> bool {
        let held = &self.shared.held;
        let beat = held.load(Ordering::Acquire);
        if beat == 0 {
            return false;
        }
        let (last, since) = self.beat;
        if beat != last {
            self.beat = (beat, now);
            return true;
        }
        if now.saturating_duration_since(since) < HOLD {
            return true;
        }
        // From here on the window cannot say it any more. If it said it just now, that was in time.
        let over = held.compare_exchange(beat, 0, Ordering::AcqRel, Ordering::Acquire);
        over.is_err_and(|newer| newer != 0)
    }

    /// Waits for an intent, but not longer than `limit`. It comes with its number. Now and then there
    /// is none before that time. [`Closed`] goes before every intent.
    pub fn wait(&self, limit: Duration) -> Result<Option<(u64, Intent)>, Closed> {
        if let Some(next) = self.next()? {
            return Ok(Some(next));
        }
        match self.rings.recv_timeout(limit) {
            Ok(()) => self.next(),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Closed),
        }
    }

    fn next(&self) -> Result<Option<(u64, Intent)>, Closed> {
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(Closed);
        }
        // If the window is busy with it: it rings after that.
        let inbox = grab(&self.shared.inbox);
        Ok(inbox.and_then(|mut inbox| (!inbox.is_empty()).then(|| inbox.remove(0))))
    }

    /// Ends a round of the worker. `handled` is the number of the last intent whose result is in the
    /// model. `at` is the time from before the worker asked the engine for its state.
    pub fn publish(&mut self, model: &Model, handled: u64, at: Instant) {
        if *self.model != *model {
            self.model = Arc::new(model.clone());
            self.news = true;
        }
        self.news |= self.handled != handled;
        self.handled = handled;
        let round = Round {
            model: self.model.clone(),
            handled,
            at,
        };
        let Some(mut shown) = grab(&self.shared.round) else {
            return;
        };
        let old = std::mem::replace(&mut *shown, round);
        drop(shown);
        // This can free a large model, so it comes after the lock.
        drop(old);
        if std::mem::take(&mut self.news) {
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

    fn muted() -> Model {
        let voice = Voice {
            silent: true,
            muted: true,
            ..Voice::default()
        };
        Model {
            voice: Some(voice),
            ..Model::default()
        }
    }

    #[test]
    fn a_worker_without_a_sign_of_life_is_noticed() {
        let mut now = Instant::now();
        let (mut front, mut back, _changes) = link(call(), now);
        for _ in 0..20 {
            now += STEP;
            back.publish(&call(), 0, now);
            assert!(front.is_known(now));
        }
        assert!(front.is_known(now + PATIENCE - Duration::from_millis(1)));
        assert!(!front.is_known(now + PATIENCE));
        // It was only slow.
        back.publish(&call(), 0, now + PATIENCE);
        assert!(front.is_known(now + PATIENCE));
    }

    #[test]
    fn the_age_is_that_of_the_worker_and_not_that_of_the_look() {
        let start = Instant::now();
        let (mut front, mut back, _changes) = link(call(), start);
        assert!(front.is_known(start));
        back.publish(&muted(), 0, start + STEP);
        // Then both stood still, and the window comes back first.
        assert!(!front.is_known(start + PATIENCE * 10));
        // An engine that took long to answer makes its answer old.
        back.publish(&muted(), 0, start + PATIENCE * 9);
        assert!(!front.is_known(start + PATIENCE * 10));
    }

    #[test]
    fn nobody_waits_for_the_other_side_that_stopped_in_the_middle() {
        let start = Instant::now();
        let (mut front, mut back, mut changes) = link(call(), start);
        let shared = front.shared.clone();
        let round = shared.round.lock().unwrap();
        let inbox = shared.inbox.lock().unwrap();
        let (done, answer) = mpsc::channel();
        std::thread::spawn(move || {
            front.send(Intent::Mute(true), start);
            let known = [front.is_known(start), front.is_known(start + PATIENCE)];
            back.publish(&muted(), 0, start + PATIENCE);
            let intent = back.wait(Duration::ZERO);
            done.send((front, back, known, intent)).unwrap();
        });
        let limit = Duration::from_secs(10);
        let (mut front, mut back, known, intent) = answer.recv_timeout(limit).unwrap();
        assert_eq!(known, [true, false], "the age decides");
        assert_eq!(intent, Ok(None));
        assert!(front.is_behind());
        assert!(changes.try_recv().is_err());

        // It goes on, and nothing was lost.
        drop((round, inbox));
        front.is_known(start + PATIENCE);
        assert!(!front.is_behind());
        assert_eq!(*front.model(), call());
        assert_eq!(back.wait(limit), Ok(Some((1, Intent::Mute(true)))));
        back.publish(&muted(), 1, start + PATIENCE);
        assert!(changes.try_recv().is_ok());
        assert!(front.is_known(start + PATIENCE));
        assert_eq!(*front.model(), muted());
    }

    #[test]
    fn an_intent_that_nobody_handles_is_noticed_although_the_worker_lives() {
        let start = Instant::now();
        let (mut front, mut back, _changes) = link(call(), start);
        front.send(Intent::Mute(true), start);
        for step in 1..5 {
            let now = start + STEP * step;
            // To keep clicking does not start the time again.
            front.send(Intent::Mute(true), now);
            back.publish(&call(), 0, now);
            assert!(front.is_known(now));
            assert_eq!(front.asked_to_mute(), Some(true));
        }
        let now = start + PATIENCE;
        back.publish(&call(), 0, now);
        assert!(!front.is_known(now));
        // The first one is handled, and the last one is only 100 ms old.
        back.publish(&call(), 1, now);
        assert!(front.is_known(now));
        assert_eq!(front.asked_to_mute(), Some(true));
        back.publish(&call(), 5, now);
        assert!(front.is_known(now));
        assert_eq!(front.asked_to_mute(), None);
    }

    #[test]
    fn a_worker_that_is_gone_is_noticed() {
        let start = Instant::now();
        let (mut front, back, _changes) = link(call(), start);
        assert!(front.is_known(start));
        drop(back);
        front.send(Intent::Mute(true), start);
        assert!(!front.is_known(start + PATIENCE));
    }

    #[test]
    fn the_last_wish_counts() {
        let now = Instant::now();
        let (mut front, _back, _changes) = link(call(), now);
        front.send(Intent::Mute(true), now);
        front.send(Intent::Deafen(true), now);
        front.send(Intent::Mute(false), now);
        assert_eq!(front.asked_to_mute(), Some(false));
        assert_eq!(front.asked_to_deafen(), Some(true));
    }

    #[test]
    fn a_worker_that_hangs_does_not_fill_the_memory() {
        let now = Instant::now();
        let (mut front, back, _changes) = link(call(), now);
        for channel in 0..10_000 {
            front.send(Intent::Mute(false), now);
            front.send(Intent::Press, now);
            front.send(Intent::Join(channel), now);
            front.send(Intent::Release, now);
            front.send(Intent::Mute(true), now);
        }
        assert_eq!((front.open.len(), front.unsent.len()), (3, 0));
        let mut found = Vec::new();
        while let Ok(Some((_, intent))) = back.wait(Duration::ZERO) {
            found.push(intent);
        }
        // It never hears of the times that we wanted to be heard.
        let last = [Intent::Join(9_999), Intent::Release, Intent::Mute(true)];
        assert_eq!(found, last);
    }

    #[test]
    fn the_window_wakes_up_for_changes_only() {
        let now = Instant::now();
        let (mut front, mut back, mut changes) = link(call(), now);
        back.publish(&call(), 0, now);
        assert!(changes.try_recv().is_err(), "nothing changed");
        for _ in 0..1000 {
            back.publish(&muted(), 0, now);
            back.publish(&call(), 0, now);
        }
        back.publish(&muted(), 1, now);
        let mut woken = 0;
        while changes.try_recv().is_ok() {
            woken += 1;
        }
        assert!((1..=2).contains(&woken), "{woken}");
        front.is_known(now);
        assert_eq!(*front.model(), muted());
    }

    #[test]
    fn a_password_does_not_show_up_in_a_message() {
        let server = crate::words::address("localhost").unwrap();
        let name = "Rook".into();
        let login = Login { server, name };
        let intent = Intent::Connect(login, Password("swordfish".into()));
        assert!(!format!("{intent:?}").contains("swordfish"));

        // The window hands it over and keeps nothing: a copy cannot have a text in it.
        fn no_text<T: Copy>(_: &[T]) {}
        let now = Instant::now();
        let (mut front, back, _changes) = link(call(), now);
        front.send(intent.clone(), now);
        no_text(&front.open);
        assert!(front.unsent.is_empty());
        assert_eq!(back.wait(Duration::ZERO), Ok(Some((1, intent))));
        assert!(front.shared.inbox.lock().unwrap().is_empty());
    }

    #[test]
    fn a_cancelled_attempt_never_starts() {
        let now = Instant::now();
        let (mut front, back, _changes) = link(call(), now);
        front.send(Intent::Retry, now);
        let close = |notice: fn(String) -> Notice| Intent::Close(notice("Too late".into()));
        front.send(close(Notice::Channel), now);
        front.send(close(Notice::Storage), now);
        front.send(Intent::Cancel, now);
        let mut found = Vec::new();
        while let Ok(Some((_, intent))) = back.wait(Duration::ZERO) {
            found.push(intent);
        }
        let last = [
            close(Notice::Channel),
            close(Notice::Storage),
            Intent::Cancel,
        ];
        assert_eq!(found, last);
    }

    #[test]
    fn a_hold_needs_a_sign_of_life() {
        let mut now = Instant::now();
        let just = Duration::from_millis(1);
        let (mut front, mut back, _changes) = link(call(), now);
        assert!(!back.is_held(now));
        assert!(!front.still_held(), "nobody pressed");
        assert!(!back.is_held(now));

        front.send(Intent::Press, now);
        for _ in 0..20 {
            assert!(back.is_held(now));
            now += HOLD - just;
            assert!(back.is_held(now));
            assert!(front.still_held());
        }
        // A worker that stood still itself does not blame the window.
        now += HOLD * 10;
        assert!(back.is_held(now));
        now += HOLD;
        assert!(!back.is_held(now));
        // Too late. Only the next press counts.
        assert!(!front.still_held());
        assert!(!back.is_held(now));
        front.send(Intent::Release, now);
        assert!(!back.is_held(now));
        front.send(Intent::Press, now);
        assert!(back.is_held(now));

        // The button goes up. That counts also while the message itself has to wait.
        let shared = front.shared.clone();
        let inbox = shared.inbox.lock().unwrap();
        front.send(Intent::Release, now);
        assert!(front.is_behind());
        assert!(!back.is_held(now));
        assert!(!front.still_held());
        drop(inbox);
    }

    #[test]
    fn a_choice_is_taken_back_at_once_and_only_that_one() {
        let now = Instant::now();
        let (mut front, back, _changes) = link(call(), now);
        let shared = front.shared.clone();
        let _inbox = shared.inbox.lock().unwrap();
        let choose = |front: &mut Front| {
            front.send(Intent::ChooseKey(true), now);
            let asked = back.asked(front.number);
            assert!(asked.is_wanted());
            asked
        };
        for end in [
            Intent::ChooseKey(false),
            Intent::LeaveChoice,
            Intent::RemoveKey,
            Intent::PushToTalk(false),
        ] {
            let old = choose(&mut front);
            for other in [Intent::Mute(true), Intent::PushToTalk(true), Intent::TryKey] {
                front.send(other, now);
                assert!(old.is_wanted());
            }
            front.send(end, now);
            assert!(front.is_behind(), "the message itself has to wait");
            assert!(!old.is_wanted() && !old.take());
            let new = choose(&mut front);
            assert!(!old.is_wanted() && !old.take() && new.is_wanted());
        }
        let last = choose(&mut front);
        drop(front);
        assert!(!last.is_wanted() && !last.take(), "nobody is there");
    }

    /// Whoever is first has the key, and the other one knows that.
    #[test]
    fn a_key_goes_to_the_choice_or_to_the_window() {
        let now = Instant::now();
        let (mut front, back, _changes) = link(call(), now);
        front.send(Intent::ChooseKey(true), now);
        let asked = back.asked(front.number);
        assert!(asked.take());
        assert!(!asked.take() && !asked.is_wanted(), "one key");
        for _ in 0..2 {
            assert!(!front.withdraw_choice(), "the worker has it");
        }
        front.send(Intent::ChooseKey(false), now);
        assert!(front.withdraw_choice(), "the next one is another key");

        front.send(Intent::ChooseKey(true), now);
        let asked = back.asked(front.number);
        assert!(front.withdraw_choice());
        assert!(!asked.take() && !asked.is_wanted());
    }

    #[test]
    fn a_window_that_is_gone_means_silence_whatever_it_said_before() {
        let now = Instant::now();
        let limit = Duration::from_secs(60);
        let (mut front, back, _changes) = link(call(), now);
        front.send(Intent::Press, now);
        let shared = front.shared.clone();
        let inbox = shared.inbox.lock().unwrap();
        // This one does not get into the inbox, and nobody is there to try again.
        front.send(Intent::Release, now);
        assert!(front.is_behind());
        drop(front);
        assert_eq!(
            back.wait(limit),
            Err(Closed),
            "also while the inbox is busy"
        );
        drop(inbox);
        // What is still in there does not open the microphone again.
        assert_eq!(back.wait(limit), Err(Closed));
    }

    #[test]
    fn a_worker_that_waits_hears_at_once_that_the_window_is_gone() {
        let (front, back, _changes) = link(call(), Instant::now());
        let (done, answer) = mpsc::channel();
        std::thread::spawn(move || done.send(back.wait(Duration::from_secs(60))));
        std::thread::sleep(Duration::from_millis(20));
        drop(front);
        let answer = answer.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(answer, Err(Closed));
    }
}
