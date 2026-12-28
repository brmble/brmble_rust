//! The talk key: what the window may say about it, and the words for that. The client hears the key and
//! decides, see `docs/research/05-talk-key.md`.

use std::time::{Duration, Instant};

use brmble_client::call::{KeyState, TalkKeyStatus};
use brmble_client::talk_key::{KeyKind, NotChosen, Why};

/// What happens with the keys of the user. It stands next to the choice, word for word as in section
/// 3.1 of the document.
pub const PRIVACY: &str = "To hear your talk key while another program is in front, Brmble gets every \
    key you press during a call. It only checks whether it is your talk key. Other keys are never \
    stored or sent. While you are muted or deafened it does not listen.";

/// The same if the talk key is a button of the mouse.
pub const PRIVACY_MOUSE: &str = "To hear this button while another program is in front, Brmble gets \
    every movement and click of your mouse during a call, and no keys. It only checks whether it is this \
    button. Nothing else is stored or sent. While you are muted or deafened it does not listen.";

/// That a button of the mouse can be the talk key, and what that means. It has to be there before somebody
/// chooses one.
pub const MOUSE: &str = "You can also choose the wheel button or a side button of your mouse. Brmble then \
    gets every movement and click of your mouse during a call, and no keys.";

/// What happens while Brmble waits for the choice. That is something else than during a call.
pub const CHOOSING: &str = "While you choose, for 10 seconds at most, Brmble gets every key, mouse \
    movement and click in its own window, even if you are muted or not in a call, and keeps only your \
    choice.";

/// What Windows does not give us. In the real test (section 8.3 of the document) none of 5 presses arrived.
/// Only this, the one for the mouse and the reason for [`Why::NotDown`] below say it.
pub const LIMIT: &str = "The key does not work while a program with administrator rights is in front. \
    \"While you speak\" does.";

pub const LIMIT_MOUSE: &str = "The button does not work while a program that runs as administrator is in \
    front. \"While you speak\" does.";

/// What stands next to the choice, for the key that the user has: what does not work, what happens with
/// his keys or his mouse, and what else he can choose. `waits` is while Brmble listens for the choice.
pub fn notes(kind: Option<KeyKind>, waits: bool) -> [Option<&'static str>; 3] {
    let [limit, privacy, mouse] = if kind == Some(KeyKind::Button) {
        [Some(LIMIT_MOUSE), Some(PRIVACY_MOUSE), None]
    } else {
        [Some(LIMIT), Some(PRIVACY), Some(MOUSE)]
    };
    let privacy = if waits { Some(CHOOSING) } else { privacy };
    [limit, privacy, mouse]
}

/// A state that is normal for a moment is only shown after this long. The microphone needs some time to
/// open, and the keyboard to start.
const MOMENT: Duration = Duration::from_millis(300);
/// In letters.
pub const LONGEST_REASON: usize = 65;
/// The client asks a keyboard that refused again after a second. If that did not help, the user has to
/// know. A keyboard that does not stop is told at once.
const STAYS: Duration = Duration::from_millis(1500);
/// So long after the keyboard could not be read, a key that still has to go up first is no key that
/// somebody holds. To let go does not help then.
const UNREADABLE: Duration = Duration::from_secs(5);
/// How long the window says why the microphone was closed.
const REASON: Duration = Duration::from_secs(10);

/// What a press of the key would do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KeyNow {
    /// Nothing: nobody listens to it.
    #[default]
    Off,
    /// Nothing yet: the keyboard starts. Whoever presses it now has to let go first, so nobody may call
    /// it ready.
    Starts,
    /// It opens the microphone, or did.
    Works,
    /// It is down, and still nothing is sent.
    InVain,
    /// It has to go up before it counts again.
    LetGo,
}

/// Why the key does not work, or why it is still read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyTrouble {
    Broken(String),
    /// The system goes on giving us keys that nobody wants.
    Stuck,
}

/// Where the choice of a key is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Choice {
    #[default]
    None,
    /// The next key that goes down becomes the talk key.
    Waiting,
    Taken,
    Unchanged(Unchosen),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unchosen {
    Cancelled,
    TimeOver,
    FocusLost,
    Failed(String),
}

impl From<NotChosen> for Unchosen {
    fn from(why: NotChosen) -> Self {
        match why {
            NotChosen::Cancelled => Self::Cancelled,
            NotChosen::TimeOver => Self::TimeOver,
            NotChosen::FocusLost => Self::FocusLost,
            NotChosen::Failed(error) => Self::Failed(error.to_string()),
            other => Self::Failed(format!("{other:?}")),
        }
    }
}

impl Unchosen {
    pub fn text(&self) -> String {
        match self {
            Self::Cancelled => "Nothing changed: you pressed Esc".into(),
            Self::TimeOver => "Nothing changed: no key or mouse button in 10 seconds".into(),
            Self::FocusLost => "Nothing changed: you went to another program".into(),
            Self::Failed(error) => format!("Brmble cannot listen for a key: {error}"),
        }
    }
}

impl KeyTrouble {
    pub fn text(&self) -> String {
        match self {
            Self::Broken(error) => format!("Your talk key does not work: {error}"),
            Self::Stuck => {
                "Windows still tells Brmble what you do with your keyboard or mouse, although it \
                            asked to stop. Brmble throws that away. If this message stays, close Brmble"
                    .into()
            }
        }
    }
}

/// Why Brmble closed the microphone by itself. The voice bar has one line for it, and in the smallest
/// window that has room for [`LONGEST_REASON`].
pub fn reason(why: Why) -> String {
    format!("Microphone closed: {}", cause(why))
}

fn cause(why: Why) -> &'static str {
    match why {
        Why::Session => "Windows was locked, or asked for permission",
        Why::Sleep => "the computer went to sleep",
        Why::KeyboardGone => "a keyboard was disconnected",
        Why::MouseGone => "a mouse was disconnected",
        // Windows says "up" too if it may not tell us that the key is down.
        Why::NotDown => "the key is up, or an admin program is in front",
        Why::Silence => "nobody spoke for 30 seconds",
        Why::Late => "the computer was too busy",
        Why::Interrupted => "the server, connection or channel changed",
        Why::Unreadable => "the talk key could not be read",
        Why::Failed => "the part that hears the key broke down",
        _ => "Brmble cannot say why",
    }
}

/// What else this key does. Nothing takes it away from the program in front.
pub fn remark(kind: KeyKind) -> &'static str {
    match kind {
        KeyKind::Types => "This key also types in the program in front.",
        KeyKind::Lock => "This key also still switches its lock on and off.",
        KeyKind::Shift => {
            "While you hold it, other keys do something else in the program in front. After many or \
             long presses Windows can ask about Sticky Keys or Filter Keys."
        }
        // Both Ctrl and Alt. AltGr does not count as the left Ctrl, so that one needs no other remark.
        KeyKind::Modifier => {
            "While you hold it, other keys do something else in the program in front."
        }
        KeyKind::Button => {
            "This button still does its normal work too, such as \"back\" in a browser."
        }
        _ => "The program in front gets this key too.",
    }
}

/// What the window may say about the key now.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Seen {
    pub now: KeyNow,
    /// Brmble closed the microphone, and nobody knows that yet.
    pub closed: Option<Why>,
    pub trouble: Option<KeyTrouble>,
}

/// Looks at the key of one call, again and again.
#[derive(Debug, Default)]
pub struct KeyWatch {
    /// What is true now, and since when. Nothing while the user cannot talk anyway.
    now: Option<(KeyNow, Instant)>,
    /// How many holds had ended when this looked last.
    ended: u64,
    closed: Option<(Why, Instant)>,
    /// The key is blocked since then, because the keyboard cannot be read.
    unreadable: Option<Instant>,
    /// The call did not even take the key.
    refused: Option<String>,
    trouble: Option<Instant>,
}

impl KeyWatch {
    /// What came of it when the call got its key.
    pub fn set(&mut self, refused: Option<String>) {
        self.refused = refused;
        // It gets its time again, so a message goes away until it is true once more.
        self.trouble = None;
    }

    /// `wanted` is whether the call has a key that should work with push-to-talk, and `can_talk`
    /// whether the engine would let the user speak.
    pub fn look(
        &mut self,
        status: TalkKeyStatus,
        wanted: bool,
        can_talk: bool,
        sending: bool,
        now: Instant,
    ) -> Seen {
        let passed = |since: Instant| now.saturating_duration_since(since);
        let state = status.state;
        let is_off = matches!(state, KeyState::Off | KeyState::Stuck);
        if status.ended != self.ended {
            self.ended = status.ended;
            self.closed = status.why.map(|why| (why, now));
            // Another hold, so it could be read in between.
            self.unreadable = None;
        }
        let since = self.unreadable.unwrap_or(now);
        self.unreadable = status.is_unreadable.then_some(since);
        let is_unreadable = self
            .unreadable
            .is_some_and(|since| passed(since) >= UNREADABLE);
        let trouble = if state == KeyState::Stuck {
            Some(KeyTrouble::Stuck)
        } else if is_unreadable && wanted {
            Some(KeyTrouble::Broken(cause(Why::Unreadable).into()))
        } else {
            let problem = self.refused.clone().or(status.problem);
            problem.filter(|_| wanted && is_off).map(KeyTrouble::Broken)
        };

        let real = match state {
            KeyState::Up => KeyNow::Works,
            KeyState::Held if sending => KeyNow::Works,
            KeyState::Held => KeyNow::InVain,
            KeyState::Blocked => KeyNow::LetGo,
            KeyState::Off | KeyState::Stuck => KeyNow::Off,
        };
        // Nobody listens while the user cannot talk, and the window says something else. After that the
        // keyboard gets its moment to start.
        let same = self.now.filter(|(before, _)| can_talk && *before == real);
        let since = same.map_or(now, |(_, since)| since);
        self.now = can_talk.then_some((real, since));
        let is_new = passed(since) < MOMENT;
        let shown = match real {
            // The microphone opens.
            KeyNow::InVain if is_new => KeyNow::Works,
            KeyNow::Off if is_new && trouble.is_none() => KeyNow::Starts,
            real => real,
        };

        // Whoever pressed it again knows.
        self.closed = self
            .closed
            .filter(|(_, since)| state == KeyState::Blocked || passed(*since) < REASON)
            .filter(|_| state != KeyState::Held);

        if trouble.is_none() {
            self.trouble = None;
        }
        let stays = |trouble: &KeyTrouble| {
            let since = *self.trouble.get_or_insert(now);
            *trouble == KeyTrouble::Stuck || passed(since) >= STAYS
        };
        Seen {
            now: shown,
            closed: self.closed.map(|(why, _)| why),
            trouble: trouble.filter(stays),
        }
    }
}

#[cfg(test)]
mod tests;
