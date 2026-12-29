//! Text messages in both directions, through Mumble's own `TextMessage`.
//!
//! The server counts them for the same limit as a mute and a change of channel, and drops what is above
//! it without a word. So a text only leaves when all places are free. A change that waits has none, so it
//! always goes first, and there is room for three more right after the text.

use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

use super::{Connection, Event, Roster, Session, UserHash};
use crate::Time;
use crate::control::messages::{ServerConfig, TextMessage};
use crate::text::{from_html, to_html};

/// Longest message we send, in bytes of HTML. In the tunnel our voice waits behind it.
pub const MAX_SENT_TEXT: usize = 8 * 1024;
/// Texts that may wait. About one a second leaves.
pub const MAX_WAITING_TEXTS: usize = 8;
/// A text that waited this long does not leave any more. By then the conversation is somewhere else.
pub const TEXT_PATIENCE: Duration = Duration::from_secs(15);

/// Tells the texts of one caller apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextTarget {
    Channel(u32),
    /// The hash says who was meant. The server gives a session id to somebody else later.
    User {
        session: u32,
        hash: Option<UserHash>,
    },
}

/// Why a text did not leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextError {
    Offline,
    UnknownChannel,
    /// The user left, or this is somebody else by now.
    UserGone,
    Empty,
    /// Longer than the server or [`MAX_SENT_TEXT`] allows.
    TooLong,
    /// [`MAX_WAITING_TEXTS`] others wait.
    TooMany,
    /// It waited for [`TEXT_PATIENCE`].
    TooLate,
}

/// Who wrote a text, as the server knew him at that moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    pub session: u32,
    /// Untrusted text.
    pub name: String,
    pub hash: Option<UserHash>,
}

/// Where a text comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextFrom {
    /// The server says that nobody wrote it. That is how it speaks itself.
    Server,
    User(Author),
    /// Somebody whom the server does not show us, for example because he left just before. **Not the
    /// server**, which people would believe more.
    Unknown,
}

/// Whom a text was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextPlace {
    Channel(u32),
    /// This channel and all below it.
    Tree(u32),
    /// Only us, or a few of us.
    Private,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ReceivedText {
    pub from: TextFrom,
    pub place: TextPlace,
    /// Untrusted plain text, see [`from_html`].
    pub text: String,
    /// Pictures that came along and are left out.
    pub pictures: u32,
    /// The text was longer than this.
    pub cut: bool,
}

/// Without the text, which is nobody else's business.
impl fmt::Debug for ReceivedText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReceivedText")
            .field("place", &self.place)
            .field("bytes", &self.text.len())
            .field("pictures", &self.pictures)
            .field("cut", &self.cut)
            .finish_non_exhaustive()
    }
}

/// What the server allows, see `ServerConfig`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Rules {
    html: bool,
    /// In UTF-16 units, as the server counts. 0 is no limit.
    longest: usize,
}

impl Default for Rules {
    /// Those of Mumble. The server tells its own right after the login.
    fn default() -> Self {
        Self {
            html: true,
            longest: 5000,
        }
    }
}

impl Rules {
    pub fn update(&mut self, config: &ServerConfig) {
        self.html = config.allow_html.unwrap_or(self.html);
        if let Some(longest) = config.message_length {
            self.longest = longest as usize;
        }
    }

    fn write(&self, text: &str) -> Result<String, TextError> {
        if text.trim().is_empty() {
            return Err(TextError::Empty);
        }
        if text.len() > MAX_SENT_TEXT {
            return Err(TextError::TooLong);
        }
        let html = to_html(text.trim(), self.html);
        let fits = |html: &str| {
            html.len() <= MAX_SENT_TEXT
                && (self.longest == 0 || html.encode_utf16().count() <= self.longest)
        };
        // A text without links is shorter.
        [html, to_html(text.trim(), false)]
            .into_iter()
            .find(|html| fits(html))
            .ok_or(TextError::TooLong)
    }
}

struct Waiting {
    id: TextId,
    target: TextTarget,
    html: String,
    give_up: Time,
}

#[derive(Default)]
pub(super) struct Texts {
    pub rules: Rules,
    waiting: VecDeque<Waiting>,
}

impl Texts {
    /// When the oldest one is given up.
    pub fn give_up_at(&self) -> Option<Time> {
        self.waiting.front().map(|text| text.give_up)
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }
}

fn check(target: TextTarget, roster: &Roster) -> Result<(), TextError> {
    match target {
        TextTarget::Channel(id) if roster.channels.contains_key(&id) => Ok(()),
        TextTarget::Channel(_) => Err(TextError::UnknownChannel),
        TextTarget::User { session, hash } => match roster.users.get(&session) {
            Some(user) if user.hash == hash => Ok(()),
            _ => Err(TextError::UserGone),
        },
    }
}

impl Session {
    /// Sends plain text as soon as that does not get in the way of a mute or a change of channel.
    /// [`Event::TextSent`] or [`Event::TextNotSent`] tells what came of it.
    ///
    /// This is for what a person types. Each call gives an event, also for a text that has no place, so a
    /// program that calls it without end fills the queue of events.
    pub fn send_text(&mut self, now: Time, id: TextId, target: TextTarget, text: &str) {
        if let Err(error) = self.queue_text(now, id, target, text) {
            self.event(Event::TextNotSent { id, error });
        }
        self.on_timeout(now);
    }

    fn queue_text(
        &mut self,
        now: Time,
        id: TextId,
        target: TextTarget,
        text: &str,
    ) -> Result<(), TextError> {
        if self.own_session().is_none() {
            return Err(TextError::Offline);
        }
        let connection = &mut self.connection;
        check(target, &connection.roster)?;
        if connection.texts.waiting.len() >= MAX_WAITING_TEXTS {
            return Err(TextError::TooMany);
        }
        let html = connection.texts.rules.write(text)?;
        connection.texts.waiting.push_back(Waiting {
            id,
            target,
            html,
            give_up: now + TEXT_PATIENCE,
        });
        Ok(())
    }

    /// When the next text can leave, if nothing else happens before.
    pub(super) fn text_at(&self) -> Option<Time> {
        let connection = &self.connection;
        (!connection.texts.is_empty()).then(|| connection.limiter.empty_at())
    }

    /// Comes after everything else that the limit counts.
    pub(super) fn send_waiting_text(&mut self, now: Time) {
        while self
            .connection
            .texts
            .give_up_at()
            .is_some_and(|time| time <= now)
        {
            self.drop_first_text(TextError::TooLate);
        }
        while self.connection.limiter.is_empty(now) {
            let Connection { texts, roster, .. } = &mut self.connection;
            let Some(first) = texts.waiting.front() else {
                return;
            };
            if let Err(error) = check(first.target, roster) {
                self.drop_first_text(error);
                continue;
            }
            let Some(Waiting {
                id, target, html, ..
            }) = texts.waiting.pop_front()
            else {
                return;
            };
            self.connection.limiter.take(now);
            let (session, channel_id) = match target {
                TextTarget::Channel(id) => (None, Some(id)),
                TextTarget::User { session, .. } => (Some(session), None),
            };
            self.send(TextMessage {
                session,
                channel_id,
                message: html.into_bytes(),
                ..Default::default()
            });
            self.event(Event::TextSent(id));
        }
    }

    fn drop_first_text(&mut self, error: TextError) {
        if let Some(text) = self.connection.texts.waiting.pop_front() {
            self.event(Event::TextNotSent { id: text.id, error });
        }
    }

    /// Before the connection goes.
    pub(super) fn drop_texts(&mut self) {
        while !self.connection.texts.is_empty() {
            self.drop_first_text(TextError::Offline);
        }
    }

    /// Somebody left. The server can give this session id to somebody else.
    pub(super) fn drop_texts_for_user(&mut self, left: u32) {
        let is_for = |target| matches!(target, TextTarget::User { session, .. } if session == left);
        self.drop_texts_for(is_for, TextError::UserGone);
    }

    /// A channel is gone. The server can give its id to another one.
    pub(super) fn drop_texts_for_channel(&mut self, gone: u32) {
        let is_for = |target| target == TextTarget::Channel(gone);
        self.drop_texts_for(is_for, TextError::UnknownChannel);
    }

    fn drop_texts_for(&mut self, is_for: impl Fn(TextTarget) -> bool, error: TextError) {
        for text in std::mem::take(&mut self.connection.texts.waiting) {
            if is_for(text.target) {
                self.event(Event::TextNotSent { id: text.id, error });
            } else {
                self.connection.texts.waiting.push_back(text);
            }
        }
    }

    pub(super) fn on_text(&mut self, message: &TextMessage) {
        if self.own_session().is_none() {
            return;
        }
        let place = match message {
            TextMessage {
                tree_id: Some(id), ..
            } => TextPlace::Tree(*id),
            TextMessage {
                channel_id: Some(id),
                ..
            } => TextPlace::Channel(*id),
            _ => TextPlace::Private,
        };
        let plain = from_html(&String::from_utf8_lossy(&message.message));
        if plain.text.is_empty() && plain.pictures == 0 {
            return;
        }
        let users = &self.connection.roster.users;
        let user = message
            .actor
            .and_then(|session| Some((session, users.get(&session)?)));
        let from = match user {
            Some((session, user)) => TextFrom::User(Author {
                session,
                name: user.name.clone(),
                hash: user.hash,
            }),
            None if message.actor.is_some() => TextFrom::Unknown,
            None => TextFrom::Server,
        };
        self.event(Event::Text(ReceivedText {
            from,
            place,
            text: plain.text,
            pictures: plain.pictures,
            cut: plain.cut,
        }));
    }
}
