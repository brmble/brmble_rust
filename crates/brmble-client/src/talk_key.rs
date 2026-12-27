//! A talk key that also works while another program is in front. The plan is in
//! `docs/research/05-talk-key.md`, with an explanation for users of what happens with their keys.
//!
//! - [`Key`] is what somebody chose, and [`Choosing`] is how.
//! - [`Keyboard`] is where keys come from. [`keyboard`] gives the one of this system. A program gives it
//!   to its call in [`CallConfig::keyboard`](crate::call::CallConfig::keyboard), and then
//!   [`Call::set_talk_key`](crate::call::Call::set_talk_key) does the rest.
//! - The rules say when the microphone is open. They have no clock, no thread and no keyboard.
//!
//! **Other keys get no further than the keyboard.** It compares each one with the chosen key, and
//! nothing behind it can know that there was another one.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{fmt, io};

use crate::Time;

/// While the key is down, the system is asked this often whether it really is.
const LOOK: Duration = Duration::from_millis(50);
/// A hold that nobody confirms for this long ends by itself.
pub(crate) const LEASE: Duration = Duration::from_millis(300);
/// Without speech for this long the hold ends: a keyboard whose battery is empty never says "up".
const SILENCE: Duration = Duration::from_secs(30);
/// Longest time for choosing a key.
const CHOICE: Duration = Duration::from_secs(10);

const ESCAPE: u16 = 0x01;

/// One key: its place on the keyboard, whatever the layout prints there. Left and right are different.
///
/// It is private what somebody chose, so `Debug` does not show it.
// Later a button of the mouse can be one too, so nobody outside sees that this is a number.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Key(u16);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Key {
    /// `code` is the scan code, with its prefix `E0` or `E1` in the high byte. `None` if this key
    /// cannot be a talk key.
    pub(crate) fn from_code(code: u16) -> Option<Self> {
        let (prefix, place) = (code >> 8, code & 0xFF);
        let is_key = matches!(prefix, 0 | 0xE0) && (1..0x80).contains(&place);
        // Escape ends the choice, and the Windows keys open the start menu and lock the computer.
        // Pause has another prefix: it says "down" and "up" at once. The last two are no keys: some
        // keyboards send them around the arrow keys.
        let is_refused = matches!(code, ESCAPE | 0xE05B | 0xE05C | 0xE02A | 0xE036);
        (is_key && !is_refused).then_some(Self(code))
    }

    pub(crate) fn code(self) -> u16 {
        self.0
    }

    /// For the settings. [`Key::parse`] reads it.
    pub fn to_setting(self) -> String {
        format!("key:{:04x}", self.code())
    }

    /// `None` if this is not a key, or one that cannot be a talk key.
    pub fn parse(setting: &str) -> Option<Self> {
        let code = setting.strip_prefix("key:")?;
        // `from_str_radix` also takes a sign.
        let is_hex = code.len() == 4 && code.bytes().all(|byte| byte.is_ascii_hexdigit());
        Self::from_code(is_hex.then(|| u16::from_str_radix(code, 16).ok())??)
    }

    /// What the present keyboard layout calls this key.
    pub fn name(self) -> String {
        #[cfg(windows)]
        let name = crate::windows::keys::name(self);
        #[cfg(not(windows))]
        let name: Option<String> = None;
        name.unwrap_or_else(|| format!("Key {:X}", self.code()))
    }
}

/// The keyboard of this system. `None` if there is no way to hear a key while another program is in
/// front.
pub fn keyboard() -> Option<Arc<dyn Keyboard>> {
    #[cfg(windows)]
    return Some(crate::windows::keys::keyboard());
    #[cfg(not(windows))]
    None
}

/// Where keys come from. There is one for the whole process.
pub trait Keyboard: Send + Sync + fmt::Debug {
    /// Gets ready, on the thread that will listen. **No key is read before [`Listener::listen`].**
    fn open(&self) -> io::Result<Box<dyn Listener>>;
}

/// Ends the wait of a [`Listener`], from any thread.
pub type Bell = Arc<dyn Fn() + Send + Sync>;

/// What to listen to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listen {
    /// This key, also while another program is in front.
    To(Key),
    /// Every key, to choose one. The system only gives those that are pressed in our own window.
    Any,
}

/// Something that happened. Another key is nothing that happens.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    /// The key went down. A key that is held says this again and again.
    Down,
    Up,
    /// A key with this scan code went down. Only with [`Listen::Any`].
    Pressed(u16),
    /// Another window is in front, so what [`Listener::is_down`] said before may not count any more.
    Look,
    /// A hold cannot go on.
    End(Why),
    /// The time is over, or somebody rang the bell.
    Nothing,
}

/// One thread that hears keys. Dropping it stops that.
pub trait Listener {
    fn bell(&self) -> Bell;

    /// Starts to listen, goes on with something else, or stops. After an error it does not listen.
    fn listen(&mut self, to: Option<Listen>) -> io::Result<()>;

    /// Whether the system says that the key of [`Listen::To`] is down now. It also says `false` if it
    /// cannot look.
    fn is_down(&mut self) -> bool;

    /// Waits for the next event, and for `wait` at most.
    fn next(&mut self, wait: Option<Duration>) -> KeyEvent;
}

/// Why a hold ended although the user did not let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Why {
    /// The computer was locked, somebody else uses it now, or the system asks for more rights.
    Session,
    Sleep,
    /// A keyboard was taken away.
    KeyboardGone,
    /// The system says that the key is not down any more. It also says so while a program with
    /// administrator rights is in front.
    NotDown,
    /// Nobody spoke for 30 seconds.
    Silence,
    /// The computer was too busy to look after the key.
    Late,
    /// The server or the connection did not let the user speak, or the user is in another channel.
    Interrupted,
    /// The system could not tell what happened with the keyboard.
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// The next "down" counts.
    Up,
    Held {
        /// The system once said that the key is down. Only then it is believed when it says "up".
        seen: bool,
        /// When the hold began, or when somebody spoke last.
        spoke: Time,
        /// When this was looked at last. Until [`LEASE`] after it the hold is valid.
        looked: Time,
    },
    /// Brmble ended a hold, or the key was down from the start. It has to go up first.
    Blocked { looked: Time },
}

/// When the microphone is open. **Only a "down" of the key opens it.** Everything else closes it.
///
/// Public for `examples/talk_key_check.rs`.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    state: State,
}

impl Rules {
    /// Starts to listen. A key that is `down` already does not count until it goes up.
    pub fn new(now: Time, down: bool) -> Self {
        let state = if down {
            State::Blocked { looked: now }
        } else {
            State::Up
        };
        Self { state }
    }

    pub fn is_held(&self) -> bool {
        matches!(self.state, State::Held { .. })
    }

    pub fn is_blocked(&self) -> bool {
        matches!(self.state, State::Blocked { .. })
    }

    /// The key went down. `true` if the microphone opens.
    pub fn down(&mut self, now: Time) -> bool {
        let opens = self.state == State::Up;
        if opens {
            self.state = State::Held {
                seen: false,
                spoke: now,
                looked: now,
            };
        }
        opens
    }

    /// The key went up. `true` if the microphone closes.
    pub fn up(&mut self) -> bool {
        let closes = self.is_held();
        self.state = State::Up;
        closes
    }

    /// Ends a hold. `true` if there was one.
    pub fn end(&mut self, now: Time) -> bool {
        let ends = self.is_held();
        if ends {
            self.state = State::Blocked { looked: now };
        }
        ends
    }

    /// Goes by what the system says about the key. `heard` is when somebody spoke last. Returns why the
    /// microphone closes, if it does.
    pub fn look(&mut self, now: Time, down: bool, heard: Time) -> Option<Why> {
        match &mut self.state {
            State::Up => {
                if down {
                    self.state = State::Blocked { looked: now };
                }
                None
            }
            State::Blocked { looked } => {
                *looked = now;
                if !down {
                    self.state = State::Up;
                }
                None
            }
            State::Held {
                seen,
                spoke,
                looked,
            } => {
                *seen |= down;
                *spoke = heard.clamp(*spoke, now.max(*spoke));
                let why = if now.saturating_sub(*looked) > LEASE {
                    // Whoever looks this late cannot know what happened in between.
                    Why::Late
                } else if *seen && !down {
                    self.state = State::Up;
                    return Some(Why::NotDown);
                } else if now.saturating_sub(*spoke) >= SILENCE {
                    Why::Silence
                } else {
                    *looked = now;
                    return None;
                };
                self.state = State::Blocked { looked: now };
                Some(why)
            }
        }
    }

    /// When to look next. `None` if nothing has to happen before the next event.
    pub fn next_look(&self) -> Option<Time> {
        match self.state {
            State::Up => None,
            State::Held { looked, .. } | State::Blocked { looked } => Some(looked + LOOK),
        }
    }
}

/// Why no key was chosen.
#[derive(Debug)]
#[non_exhaustive]
pub enum NotChosen {
    /// The user pressed Escape.
    Cancelled,
    /// Nobody pressed a key for 10 seconds.
    TimeOver,
    Failed(io::Error),
}

/// Waits until the user presses the key that is to be the talk key, for 10 seconds at most. Drop it to
/// stop, for example when the window loses the focus.
///
/// A call listens with the same keyboard, so take its key away first:
/// [`Call::set_talk_key`](crate::call::Call::set_talk_key) with `None`.
pub struct Choosing {
    choice: Arc<Choice>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Choice {
    stop: AtomicBool,
    bell: OnceLock<Bell>,
    chosen: Mutex<Option<Result<Key, NotChosen>>>,
}

impl Choosing {
    pub fn start(keyboard: Arc<dyn Keyboard>) -> io::Result<Self> {
        let choice = Arc::new(Choice::default());
        let ours = choice.clone();
        let thread = thread::Builder::new()
            .name("brmble-choose".into())
            .spawn(move || {
                let chosen = ours.run(&*keyboard, CHOICE);
                *ours.chosen.lock().unwrap_or_else(PoisonError::into_inner) = chosen;
            })?;
        Ok(Self {
            choice,
            thread: Some(thread),
        })
    }

    /// The result, once. Ask again and again until there is one.
    pub fn take(&self) -> Option<Result<Key, NotChosen>> {
        let mut chosen = self
            .choice
            .chosen
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        chosen.take()
    }
}

impl Drop for Choosing {
    fn drop(&mut self) {
        self.choice.stop.store(true, Ordering::SeqCst);
        if let Some(bell) = self.choice.bell.get() {
            bell();
        }
        if let Some(thread) = self.thread.take() {
            // A panic there was already reported by the thread itself.
            let _ = thread.join();
        }
    }
}

impl Choice {
    /// `None` if somebody stopped it.
    fn run(&self, keyboard: &dyn Keyboard, limit: Duration) -> Option<Result<Key, NotChosen>> {
        let start = Instant::now();
        let mut listener = match keyboard.open() {
            Ok(listener) => listener,
            Err(error) => return Some(Err(NotChosen::Failed(error))),
        };
        // Whoever stops this before the bell is here is seen in the first round.
        let _ = self.bell.set(listener.bell());
        let mut listens = false;
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return None;
            }
            let time = start.elapsed();
            let Some(left) = limit.checked_sub(time).filter(|left| !left.is_zero()) else {
                return Some(Err(NotChosen::TimeOver));
            };
            if !listens {
                match listener.listen(Some(Listen::Any)) {
                    Ok(()) => listens = true,
                    // The call has to let go of it, which takes a moment.
                    Err(error)
                        if error.kind() == io::ErrorKind::ResourceBusy
                            && time < Duration::from_secs(1) => {}
                    Err(error) => return Some(Err(NotChosen::Failed(error))),
                }
            }
            let wait = if listens {
                left
            } else {
                Duration::from_millis(20)
            };
            match listener.next(Some(wait)) {
                KeyEvent::Pressed(ESCAPE) => return Some(Err(NotChosen::Cancelled)),
                KeyEvent::Pressed(code) => {
                    if let Some(key) = Key::from_code(code) {
                        return Some(Ok(key));
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
