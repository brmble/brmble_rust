//! A talk key that also works while another program is in front. The plan is in
//! `docs/research/05-talk-key.md`, with an explanation for users of what happens with their keys.
//!
//! - [`Key`] is what somebody chose, and [`Choosing`] is how. It can also be a [`Button`] of the mouse.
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
/// Until a keyboard is tried again that somebody else still has.
const BUSY: Duration = Duration::from_millis(20);

const ESCAPE: u16 = 0x01;

/// One key: its place on the keyboard, whatever the layout prints there. Left and right are different.
/// Or one [`Button`] of the mouse.
///
/// It is private what somebody chose, so `Debug` does not show it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Key(Place);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The scan code, with its prefix in the high byte.
    Keyboard(u16),
    Mouse(Button),
}

/// A button of the mouse that can be the talk key. The left and the right one cannot.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Wheel,
    /// The side button that goes back in a browser.
    Back,
    Forward,
}

impl Button {
    pub const ALL: [Self; 3] = [Self::Wheel, Self::Back, Self::Forward];
}

impl fmt::Debug for Button {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Button(..)")
    }
}

impl From<Button> for Key {
    fn from(button: Button) -> Self {
        Self(Place::Mouse(button))
    }
}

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
        (is_key && !is_refused).then_some(Self(Place::Keyboard(code)))
    }

    /// `None` if it is a button of the mouse.
    pub(crate) fn code(self) -> Option<u16> {
        match self.0 {
            Place::Keyboard(code) => Some(code),
            Place::Mouse(_) => None,
        }
    }

    /// `None` if it is a key.
    pub fn button(self) -> Option<Button> {
        match self.0 {
            Place::Keyboard(_) => None,
            Place::Mouse(button) => Some(button),
        }
    }

    /// For the settings. [`Key::parse`] reads it.
    pub fn to_setting(self) -> String {
        match self.0 {
            Place::Keyboard(code) => format!("key:{code:04x}"),
            Place::Mouse(Button::Wheel) => "mouse:3".into(),
            Place::Mouse(Button::Back) => "mouse:4".into(),
            Place::Mouse(Button::Forward) => "mouse:5".into(),
        }
    }

    /// `None` if this is not a key, or one that cannot be a talk key.
    pub fn parse(setting: &str) -> Option<Self> {
        if setting.starts_with("mouse:") {
            let mut buttons = Button::ALL.map(Self::from).into_iter();
            return buttons.find(|button| button.to_setting() == setting);
        }
        let code = setting.strip_prefix("key:")?;
        // `from_str_radix` also takes a sign.
        let is_hex = code.len() == 4 && code.bytes().all(|byte| byte.is_ascii_hexdigit());
        Self::from_code(is_hex.then(|| u16::from_str_radix(code, 16).ok())??)
    }

    /// What the present keyboard layout calls this key, or which button of the mouse it is.
    pub fn name(self) -> String {
        let code = match self.0 {
            Place::Keyboard(code) => code,
            Place::Mouse(Button::Wheel) => return "Mouse: wheel button".into(),
            Place::Mouse(Button::Back) => return "Mouse: back button".into(),
            Place::Mouse(Button::Forward) => return "Mouse: forward button".into(),
        };
        #[cfg(windows)]
        if let Some(name) = crate::windows::keys::name(code) {
            return name;
        }
        format!("Key {code:X}")
    }

    /// What the key does in the program in front while somebody talks with it.
    pub fn kind(self) -> KeyKind {
        let Some(code) = self.code() else {
            return KeyKind::Button;
        };
        match code {
            0x3A | 0x45 | 0xE045 | 0x46 => KeyKind::Lock,
            0x2A | 0x36 => KeyKind::Shift,
            0x1D | 0xE01D | 0x38 | 0xE038 => KeyKind::Modifier,
            // The row of digits, the letters with all that is between and next to them, Enter, Space,
            // the number block, and the keys that only some keyboards have: next to the left Shift,
            // and three on Japanese and Brazilian ones.
            0x02..=0x0D
            | 0x10..=0x1C
            | 0x1E..=0x29
            | 0x2B..=0x35
            | 0x37
            | 0x39
            | 0x47..=0x53
            | 0x56
            | 0x59
            | 0x73
            | 0x7D
            | 0x7E
            | 0xE01C
            | 0xE035 => KeyKind::Types,
            _ => KeyKind::Other,
        }
    }
}

/// What a key does besides opening the microphone. Nothing takes it away from the program in front, so
/// the user has to know this when he chooses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyKind {
    /// It writes something.
    Types,
    /// Caps Lock, Num Lock or Scroll Lock. It still switches.
    Lock,
    /// It changes what other keys do, and Windows can ask about it after many or long presses.
    Shift,
    /// Ctrl or Alt. They change what other keys do.
    Modifier,
    /// A button of the mouse. It still does what it did before, such as "back" in a browser.
    Button,
    /// Whatever the program in front does with it.
    Other,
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
    /// Every key and every button of the mouse, to choose one. The system only gives those that are pressed
    /// in our own window.
    Any,
}

/// Something that happened. Another key is nothing that happens, and neither is a mouse that moves.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    /// The key went down. A key that is held says this again and again, but a button of the mouse does not.
    Down,
    Up,
    /// A key with this scan code went down. Only with [`Listen::Any`].
    Pressed(u16),
    /// This button of the mouse went down. Only with [`Listen::Any`].
    Clicked(Button),
    /// Another window came in front, so what [`Listener::is_down`] said before may not count any more.
    Look,
    /// A hold cannot go on.
    End(Why),
    /// The time is over, or somebody rang the bell.
    Nothing,
}

/// One thread that hears keys. Dropping it stops that.
pub trait Listener {
    fn bell(&self) -> Bell;

    /// Starts to listen, goes on with something else, or stops. After an error it does not listen. The
    /// system can still give it keys then, if it did not want to stop, and all of them are thrown away.
    /// See [`Listener::is_open`].
    ///
    /// When it starts, what was pressed before and still waits is thrown away too.
    fn listen(&mut self, to: Option<Listen>) -> io::Result<()>;

    /// Whether the system gives keys. While this is `true` and nobody wants them, call
    /// [`Listener::listen`] with `None` again. If that does not help, drop this.
    fn is_open(&self) -> bool;

    /// Whether a window of this program has the focus.
    fn is_in_front(&self) -> bool;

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
    /// A mouse was taken away, and the talk key is a button of the mouse.
    MouseGone,
    /// The system says that the key is not down any more. It also says so while a program with
    /// administrator rights is in front.
    NotDown,
    /// Nobody spoke for 30 seconds.
    Silence,
    /// The computer was too busy to look after the key.
    Late,
    /// The server or the connection did not let the user speak, or the user is in another channel.
    Interrupted,
    /// The system could not tell what happened with the keyboard or the mouse.
    Unreadable,
    /// The part of Brmble that hears the key broke down.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// The next "down" counts.
    Up,
    Held {
        /// When the hold began.
        began: Time,
        /// The system said since then that the key is down.
        seen: bool,
        /// When the hold began, or when somebody spoke last.
        spoke: Time,
        /// When this was looked at last. Until [`LEASE`] after it the hold is valid.
        looked: Time,
    },
    /// Brmble ended a hold, or the key was down from the start, or something happened to the computer.
    /// It has to go up first.
    Blocked { looked: Time },
}

/// When the microphone is open. **Only a "down" of the key opens it.** Everything else closes it.
///
/// Public for `examples/talk_key_check.rs`.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    state: State,
    /// The system once said that this key is down. Only then it is believed when it says "up".
    ///
    /// That is about the key and not about one hold: after a lost "up" a "down" can still come that waited
    /// somewhere. The system never confirms that hold, and no "up" ends it.
    ///
    /// Of a button of the mouse it is always believed, see [`Rules::of`].
    known: bool,
}

impl Rules {
    /// Starts to listen. A key that is `down` already does not count until it goes up.
    pub fn new(now: Time, down: bool) -> Self {
        let state = if down {
            State::Blocked { looked: now }
        } else {
            State::Up
        };
        Self { state, known: down }
    }

    /// The same for this key. There are keys that the system does not know, and their users have to be able
    /// to talk. A button of the mouse it has to know: a hold that it does not confirm ends, also the first
    /// one. Nobody could find the lost "up" of such a hold.
    pub fn of(key: Key, now: Time, down: bool) -> Self {
        Self {
            known: down || key.button().is_some(),
            ..Self::new(now, down)
        }
    }

    /// Starts to listen again to the same key.
    pub fn restart(&mut self, now: Time, down: bool) {
        let known = self.known || down;
        *self = Self {
            known,
            ..Self::new(now, down)
        };
    }

    pub fn is_held(&self) -> bool {
        matches!(self.state, State::Held { .. })
    }

    pub fn is_blocked(&self) -> bool {
        matches!(self.state, State::Blocked { .. })
    }

    /// The key went down. `true` if the microphone opens.
    pub fn down(&mut self, now: Time) -> bool {
        match &mut self.state {
            State::Up => {
                self.state = State::Held {
                    began: now,
                    seen: false,
                    spoke: now,
                    looked: now,
                };
                true
            }
            State::Held { .. } => false,
            State::Blocked { looked } => {
                // It is held, whatever the system says about it. So that is only asked when no repeats
                // come any more.
                *looked = now;
                false
            }
        }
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

    /// Something happened that ends every hold: the session was unlocked, for example. Also without a hold
    /// the key has to go up first now, and the system is only believed about that after [`LOOK`].
    ///
    /// On the lock screen it says "up" for a key that is held. It is not known whether it says "down" at
    /// once after that. But the key repeats itself, and each repeat makes this longer, see [`Rules::down`].
    pub fn block(&mut self, now: Time) {
        self.state = State::Blocked { looked: now };
    }

    /// Goes by what the system says about the key. `heard` is when somebody spoke last. Returns why the
    /// microphone closes, if it does.
    pub fn look(&mut self, now: Time, down: bool, heard: Time) -> Option<Why> {
        self.known |= down;
        match &mut self.state {
            State::Up => {
                if down {
                    self.state = State::Blocked { looked: now };
                }
                None
            }
            State::Blocked { looked } => {
                if down {
                    *looked = now;
                } else if now >= *looked + LOOK {
                    self.state = State::Up;
                }
                None
            }
            State::Held {
                began,
                seen,
                spoke,
                looked,
            } => {
                *seen |= down;
                // Just after the press the system may not know it yet.
                let has_to_know = *seen || self.known && now.saturating_sub(*began) >= LOOK;
                *spoke = heard.clamp(*spoke, now.max(*spoke));
                let why = if now.saturating_sub(*looked) > LEASE {
                    // Whoever looks this late cannot know what happened in between.
                    Why::Late
                } else if has_to_know && !down {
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
            // The first look that has to find the key, also if there was one in between.
            State::Held {
                began,
                seen: false,
                looked,
                ..
            } if looked < began + LOOK => Some(began + LOOK),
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
    /// The user went to another program.
    FocusLost,
    Failed(io::Error),
}

/// Waits until the user presses the key that is to be the talk key, for 10 seconds at most, and only
/// while a window of this program has the focus. Drop it to stop earlier.
///
/// A call listens with the same keyboard, so take its key away first:
/// [`Call::set_talk_key`](crate::call::Call::set_talk_key) with `None`.
pub struct Choosing {
    choice: Arc<Choice>,
    thread: Option<JoinHandle<()>>,
}

struct Choice {
    /// Whether somebody still wants a key.
    wanted: Box<dyn Fn() -> bool + Send + Sync>,
    stop: AtomicBool,
    bell: OnceLock<Bell>,
    chosen: Mutex<Option<Result<Key, NotChosen>>>,
}

impl Choosing {
    /// The thread that listens asks `wanted` again and again, and with each key. So whoever says "no" there
    /// stops it within a moment, also if the owner of this cannot drop it now.
    pub fn start(
        keyboard: Arc<dyn Keyboard>,
        wanted: impl Fn() -> bool + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let choice = Arc::new(Choice::new(wanted));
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
    fn new(wanted: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self {
            wanted: Box::new(wanted),
            stop: AtomicBool::default(),
            bell: OnceLock::default(),
            chosen: Mutex::default(),
        }
    }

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
        let mut event = KeyEvent::Nothing;
        loop {
            // Before the event: a key that came too late does not count.
            if self.stop.load(Ordering::SeqCst) || !(self.wanted)() {
                return None;
            }
            let time = start.elapsed();
            let Some(left) = limit.checked_sub(time).filter(|left| !left.is_zero()) else {
                return Some(Err(NotChosen::TimeOver));
            };
            if !listener.is_in_front() {
                return Some(Err(NotChosen::FocusLost));
            }
            match event {
                KeyEvent::Pressed(ESCAPE) => return Some(Err(NotChosen::Cancelled)),
                KeyEvent::Pressed(code) => {
                    if let Some(key) = Key::from_code(code) {
                        return Some(Ok(key));
                    }
                }
                KeyEvent::Clicked(button) => return Some(Ok(button.into())),
                _ => {}
            }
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
            // Nobody tells when the focus goes or the wish, so this looks again and again.
            event = listener.next(Some(if listens { left.min(LOOK) } else { BUSY }));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
