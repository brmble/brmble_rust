//! What people wrote. It is only in memory: no file and no log gets any of it, and it is gone with the connection.
//!
//! There are two kinds of lines. **The history** of a channel is with a Brmble server, and comes from there each time.
//! So does what is new in it, for every channel and also after a restart. **The other lines** are only here: private
//! messages, texts of the server, and everything on a server that keeps nothing. Of those, "new" means: came in
//! while we were connected, and not seen yet.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;

use brmble_client::chat::{self as service, Attached, NotSent, Number};
use brmble_client::{
    Channel, ROOT_CHANNEL, ReceivedText, TextError, TextFrom, TextId, TextPlace, UserHash,
};

use crate::words::{clean, start};

/// Lines of all channels together that are only here. The oldest one goes first.
pub const MOST: usize = 300;

/// Text of all of them together, in bytes.
pub const MOST_BYTES: usize = 1024 * 1024;

/// Links of one message that get a button.
const LINKS: usize = 5;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chat {
    /// Those that are only here.
    lines: VecDeque<Local>,
    bytes: usize,
    /// The number of the newest line of both kinds.
    last: u64,
    /// The newest line of ours that the user saw, for each channel. For the history the server knows it.
    read: BTreeMap<u32, u64>,
    /// The channel that we are in, or `None` without a connection.
    here: Option<u32>,
    /// The server can give the number of a channel to another one. Then the number here goes up.
    owners: BTreeMap<u32, u64>,
    replaced: u64,
    keeper: Keeper,
    histories: BTreeMap<u32, History>,
    /// The [owner](Self::owner) of the channel for which each message to the chat of the server was written.
    given: BTreeMap<Number, u64>,
}

/// Who keeps what is written in the channels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Keeper {
    /// A server without Brmble, or one that does not know us.
    #[default]
    Nobody,
    Server {
        /// `false` before its first answer, and while something goes wrong. What is here can be old then.
        works: bool,
    },
}

/// What there is above the first line of a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Past {
    /// Nobody keeps it.
    Nobody,
    /// The server did not say anything yet.
    Coming,
    /// There is more, and it comes when somebody wants it.
    Older,
    /// There is more, and it cannot be shown.
    Lost,
    /// This is the start of the channel.
    Start,
}

/// What was on the screen, from the top of a chat to one of its lines. The window says it as it was there: by the time
/// that the worker hears it, other lines can stand above that one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// The last one that the server keeps.
    pub id: Option<String>,
    /// The newest one that is only here.
    pub local: Option<u64>,
}

impl Seen {
    /// Of these lines, from top to bottom.
    pub fn of<'a>(lines: impl DoubleEndedIterator<Item = &'a Arc<Line>> + Clone) -> Self {
        let local = lines.clone().filter(|line| line.id.is_none());
        Self {
            id: lines.rev().find_map(|line| line.id.clone()),
            local: local.map(|line| line.number).max(),
        }
    }
}

/// How many messages of others the user did not see.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct New {
    pub count: usize,
    /// There are more than that.
    pub more: bool,
}

/// The messages of one channel that the server has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct History {
    /// Without a room it only has messages of ours that did not arrive, and nobody keeps what is written there.
    has_room: bool,
    /// Only of the channel that the user looks at.
    lines: Vec<Arc<Line>>,
    /// Ours that are not among them yet.
    unsent: Vec<Arc<Line>>,
    /// The id of the last line, also if nobody looks.
    newest: Option<String>,
    new: New,
    /// The number of the first new line.
    first_new: Option<u64>,
    has_older: bool,
    waits_for_older: bool,
    is_start: bool,
}

/// A line that is only here.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Local {
    line: Arc<Line>,
    after: After,
    /// The history gets this one too, once it works again. Then this one goes.
    is_stand_in: bool,
}

/// Where a line belongs in the history.
#[derive(Debug, Clone, PartialEq, Eq)]
enum After {
    /// It came before the history did.
    Unknown,
    /// Nothing was written there yet.
    Start,
    /// After the one with this id.
    Line(String),
}

/// Somebody who gets a message that nobody else gets. The server gives a session to somebody else later, so the hash
/// says who was meant.
#[derive(Clone, PartialEq, Eq)]
pub struct Person {
    pub session: u32,
    pub hash: UserHash,
    /// Fit to be shown.
    pub name: String,
}

impl fmt::Debug for Person {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Person").field(&self.session).finish()
    }
}

/// One line. A change makes another one of it, so whoever has it can compare it quickly.
#[derive(Clone, PartialEq, Eq)]
pub struct Line {
    /// No other line gets it. **It says nothing about the order**: an older message can come later.
    pub number: u64,
    pub channel: u32,
    /// Its id in the history.
    id: Option<String>,
    /// Milliseconds since 1970, as the server says. Only the history has it.
    pub at: Option<u64>,
    pub is_edited: bool,
    /// Only the history says what it is and how it is called.
    pub file: Option<service::Attachment>,
    pub what: What,
}

#[derive(Clone, PartialEq, Eq)]
pub enum What {
    /// We were somewhere else, or not connected.
    Away,
    /// So many texts came too fast, or were too long.
    Missed(u64),
    /// Somebody took his message back.
    Deleted { name: String },
    Theirs {
        /// Fit to be shown.
        name: String,
        text: String,
        pictures: u32,
        cut: bool,
        /// Not for the channel, only for us.
        private: bool,
        /// Who gets an answer to a private one. `None` if nobody can tell who he is.
        from: Option<Person>,
    },
    Ours {
        /// `None` is the channel.
        to: Option<Person>,
        text: String,
        by: By,
        state: Sending,
    },
}

/// A message of ours that the chat of the server has, and that did not arrive there.
#[derive(Clone, PartialEq, Eq)]
pub struct Unsent {
    pub number: Number,
    pub channel: u32,
    pub text: String,
}

/// Who sends a message of ours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// Nobody any more, or not at all.
    Nobody,
    Mumble(TextId),
    /// The chat of the server. It comes into the history.
    Server(Number),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sending {
    Waits,
    /// It left. Mumble does not say whether it arrived.
    Sent,
    Failed(TextError),
    /// The chat of the server did not take it.
    NotTaken(NotSent),
    /// That chat ended while it was on its way. Sent again, it is another message.
    Uncertain,
}

impl Sending {
    /// `None` if there is nothing to say about it.
    pub fn text(self) -> Option<&'static str> {
        Some(match self {
            Self::Sent => return None,
            Self::Waits => "Waits to be sent",
            Self::Failed(error) => match error {
                TextError::Offline => "Not sent: there was no connection",
                TextError::UnknownChannel => "Not sent: this channel is gone",
                TextError::UserGone => "Not sent: this person is gone",
                TextError::Empty => "Not sent: there is nothing in it",
                TextError::TooLong => "Not sent: it is too long",
                TextError::TooMany => "Not sent: too many messages were waiting",
                TextError::TooLate => "Not sent: it took too long",
            },
            Self::NotTaken(error) => match error {
                NotSent::Empty => "Not sent: there is nothing in it",
                NotSent::TooLong => "Not sent: it is too long",
                NotSent::TooMany => "Not sent: too many messages were waiting",
                NotSent::NoRoom => "Not sent: the chat of this channel was not there",
                NotSent::Refused => "Not sent: the server refused it",
                NotSent::Moved => {
                    "This was for another account or another channel, so it does not go to this one. It can have arrived \
                     there"
                }
                NotSent::TooLate => {
                    "The server did not answer, so it is not certain that this was sent. To send it again is safe: \
                     it never arrives twice"
                }
            },
            Self::Uncertain => {
                "The connection was lost, so it is not certain that this was sent. If you send it again, it can be \
                 there twice"
            }
        })
    }

    /// Now it is up to the user.
    pub fn has_failed(self) -> bool {
        matches!(self, Self::Failed(_) | Self::NotTaken(_) | Self::Uncertain)
    }

    /// The same text could get there another time.
    pub fn can_go_again(self) -> bool {
        let never = matches!(
            self,
            // The number of a channel that is gone can belong to another one by now.
            Self::Failed(TextError::TooLong | TextError::UnknownChannel)
                | Self::NotTaken(NotSent::TooLong | NotSent::Moved)
        );
        self.has_failed() && !never
    }
}

impl From<service::Sending> for Sending {
    fn from(sending: service::Sending) -> Self {
        match sending {
            service::Sending::Waits => Self::Waits,
            service::Sending::Stored => Self::Sent,
            service::Sending::Failed(error) => Self::NotTaken(error),
        }
    }
}

/// Without the text, which is nobody else's business.
impl fmt::Debug for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut line = f.debug_struct("Line");
        line.field("number", &self.number)
            .field("channel", &self.channel);
        match &self.what {
            What::Away => line.field("what", &"away"),
            What::Missed(count) => line.field("missed", count),
            What::Deleted { .. } => line.field("what", &"deleted"),
            What::Theirs { text, .. } => line.field("theirs", &text.len()),
            What::Ours { text, state, .. } => line.field("ours", &text.len()).field("state", state),
        };
        line.finish()
    }
}

impl Line {
    fn bytes(&self) -> usize {
        match &self.what {
            What::Away | What::Missed(_) => 0,
            What::Deleted { name } => name.len(),
            What::Theirs { name, text, .. } => name.len() + text.len(),
            What::Ours { text, .. } => text.len(),
        }
    }

    /// Only what somebody else wrote can be new.
    fn is_theirs(&self) -> bool {
        matches!(self.what, What::Theirs { .. })
    }

    /// It is on its way into the history, so everything that comes in goes above it.
    pub fn is_unsent(&self) -> bool {
        self.sender().is_some()
    }

    fn sender(&self) -> Option<Number> {
        match self.what {
            What::Ours {
                by: By::Server(number),
                ..
            } => Some(number),
            _ => None,
        }
    }
}

impl New {
    /// For the eye: "3", "20+", "99+".
    pub fn short(self) -> String {
        match self.count {
            100.. => "99+".into(),
            count if self.more => format!("{count}+"),
            count => count.to_string(),
        }
    }

    pub fn text(self) -> String {
        format!("{} new", self.short())
    }

    pub fn is_some(self) -> bool {
        self.count > 0
    }

    pub fn and(self, other: Self) -> Self {
        Self {
            count: self.count + other.count,
            more: self.more || other.more,
        }
    }
}

impl Chat {
    /// We are in this channel now, or still.
    pub fn enter(&mut self, channel: u32) {
        if self.here == Some(channel) {
            return;
        }
        self.here = Some(channel);
        // The history has what was written meanwhile.
        let last = self.locals(channel).next_back();
        if !self.is_kept(channel) && last.is_some_and(|local| local.line.what != What::Away) {
            self.add(channel, What::Away);
        }
    }

    /// The connection is gone.
    pub fn leave(&mut self) {
        self.here = None;
    }

    /// Whether [`Self::enter`] or [`Self::leave`] would change something.
    pub fn is_in(&self, channel: Option<u32>) -> bool {
        self.here == channel
    }

    /// These numbers belong to other channels than before, so nothing of the old ones may show up there.
    pub fn replace(&mut self, channels: &BTreeSet<u32>) {
        self.retain(|channel| !channels.contains(&channel));
        self.replaced += 1;
        let owners = channels.iter().map(|channel| (*channel, self.replaced));
        self.owners.extend(owners);
    }

    /// Whatever is kept for a channel is only for it while this stays the same.
    pub fn owner(&self, channel: u32) -> u64 {
        self.owners.get(&channel).copied().unwrap_or(0)
    }

    /// Only these channels are left.
    pub fn retain(&mut self, exists: impl Fn(u32) -> bool) {
        self.lines.retain(|local| exists(local.line.channel));
        self.read.retain(|channel, _| exists(*channel));
        self.owners.retain(|channel, _| exists(*channel));
        self.histories.retain(|channel, _| exists(*channel));
        self.count_bytes();
    }

    pub fn receive(&mut self, text: ReceivedText) {
        let place = match text.place {
            TextPlace::Channel(channel) => Some(channel),
            TextPlace::Tree(_) | TextPlace::Private => self.here,
        };
        let Some(channel) = place.or(self.here) else {
            return;
        };
        let is_for_channel = matches!(text.place, TextPlace::Channel(_));
        let is_by_user = matches!(text.from, TextFrom::User(_));
        let comes_again = is_for_channel
            && is_by_user
            && self.keeper != Keeper::Nobody
            && channel != ROOT_CHANNEL;
        if comes_again && self.keeper == (Keeper::Server { works: true }) && self.has_room(channel)
        {
            return;
        }
        let private = text.place == TextPlace::Private;
        let author = match &text.from {
            TextFrom::User(author) if private => author.hash.map(|hash| (author.session, hash)),
            _ => None,
        };
        let name = match text.from {
            TextFrom::User(author) => named(&author.name),
            TextFrom::Server => "The server".into(),
            TextFrom::Unknown => "Somebody who is not here".into(),
        };
        let from = author.map(|(session, hash)| Person {
            session,
            hash,
            name: name.clone(),
        });
        let what = What::Theirs {
            name,
            from,
            text: text.text,
            pictures: text.pictures,
            cut: text.cut,
            private,
        };
        self.add_local(channel, what, comes_again);
    }

    /// Some texts did not get here. The history has them all the same.
    pub fn miss(&mut self, count: u64) {
        let Some(here) = self.here.filter(|here| !self.is_kept(*here)) else {
            return;
        };
        let last = self.locals(here).next_back();
        let before = match last.map(|local| (local.line.number, &local.line.what)) {
            Some((number, What::Missed(before))) => {
                let before = *before;
                self.remove(number);
                before
            }
            _ => 0,
        };
        self.add(here, What::Missed(before + count));
    }

    /// We wrote this, and the client gave it this id.
    pub fn say(&mut self, channel: u32, text: String, id: Option<TextId>) {
        self.say_to(channel, None, text, id);
    }

    /// The same for one person. It is shown in the channel where we are.
    pub fn say_to(&mut self, channel: u32, to: Option<Person>, text: String, id: Option<TextId>) {
        let (by, state) = match id {
            Some(id) => (By::Mumble(id), Sending::Waits),
            None => (By::Nobody, Sending::Failed(TextError::Offline)),
        };
        self.add(
            channel,
            What::Ours {
                to,
                text,
                by,
                state,
            },
        );
    }

    /// We wrote this for a channel, and it did not leave.
    pub fn fail(&mut self, shown_in: u32, text: String, error: TextError) {
        let what = What::Ours {
            to: None,
            text,
            by: By::Nobody,
            state: Sending::Failed(error),
        };
        self.add(shown_in, what);
    }

    pub fn answer(&mut self, wanted: TextId, state: Sending) {
        let same = |local: &&mut Local| matches!(&local.line.what, What::Ours { by, .. } if *by == By::Mumble(wanted));
        if let Some(local) = self.lines.iter_mut().rev().find(same)
            && let What::Ours { state: old, .. } = &mut Arc::make_mut(&mut local.line).what
        {
            *old = state;
        }
    }

    /// Takes a message away that was not sent, and gives its channel, who gets it, and its text.
    pub fn take_back(&mut self, number: u64) -> Option<(u32, Option<Person>, String)> {
        let mut lines = self.lines.iter().map(|local| &local.line);
        let line = lines.find(|line| line.number == number)?;
        let What::Ours {
            to, text, state, ..
        } = &line.what
        else {
            return None;
        };
        if !state.has_failed() {
            return None;
        }
        let back = (line.channel, to.clone(), text.clone());
        self.remove(number);
        Some(back)
    }

    /// The chat of the server has a message for this channel now.
    pub fn give(&mut self, channel: u32, number: Number) {
        let owner = self.owner(channel);
        self.given.insert(number, owner);
    }

    /// Whether this number still belongs to the channel for which the message was written.
    pub fn is_for(&self, channel: u32, number: Number) -> bool {
        self.given.get(&number) == Some(&self.owner(channel))
    }

    /// The message with this number, if the chat of the server has to be asked about it.
    pub fn unsent(&self, number: u64) -> Option<Unsent> {
        let histories = self.histories.values();
        let mut unsent = histories.flat_map(|history| &history.unsent);
        let line = unsent.find(|line| line.number == number)?;
        match &line.what {
            What::Ours {
                text,
                by: By::Server(number),
                ..
            } => Some(Unsent {
                number: *number,
                channel: line.channel,
                text: text.clone(),
            }),
            _ => None,
        }
    }

    /// The user saw this. It never goes back. The answer is for the server, which counts again after that.
    pub fn read(&mut self, channel: u32, seen: Seen) -> Option<String> {
        if let Some(number) = seen.local {
            let read = self.read.entry(channel).or_default();
            *read = number.max(*read);
        }
        // It can be about another chat, which ended before this got here.
        let history = self.histories.get(&channel)?;
        let is_there = |id: &String| {
            let mut lines = history.lines.iter();
            history.newest.as_ref() == Some(id) || lines.any(|line| line.id.as_ref() == Some(id))
        };
        seen.id.filter(is_there)
    }

    fn locals(&self, channel: u32) -> impl DoubleEndedIterator<Item = &Local> {
        self.lines
            .iter()
            .filter(move |local| local.line.channel == channel)
    }

    /// From top to bottom.
    pub fn lines(&self, channel: u32) -> std::vec::IntoIter<&Arc<Line>> {
        let history = self.histories.get(&channel);
        let kept = history.map_or(&[][..], |history| &history.lines);
        let mut locals: Vec<_> = self.locals(channel).map(|local| (0, local)).collect();
        if let Some(history) = history.filter(|_| !kept.is_empty() && !locals.is_empty()) {
            let places = history.places();
            for (place, local) in &mut locals {
                *place = match &local.after {
                    After::Unknown => kept.len(),
                    // The one before it is so old that it is not here.
                    After::Line(id) => places.get(id.as_str()).map_or(0, |place| place + 1),
                    After::Start => 0,
                };
            }
            // It keeps those in order that belong to one place.
            locals.sort_by_key(|(place, _)| *place);
        }
        let mut all = Vec::with_capacity(kept.len() + locals.len());
        let mut locals = locals.into_iter().peekable();
        for (place, line) in kept.iter().enumerate() {
            while let Some((_, local)) = locals.next_if(|(after, _)| *after <= place) {
                all.push(&local.line);
            }
            all.push(line);
        }
        all.extend(locals.map(|(_, local)| &local.line));
        all.extend(history.into_iter().flat_map(|history| &history.unsent));
        all.into_iter()
    }

    /// How many messages of others the user did not see.
    pub fn new_in(&self, channel: u32) -> New {
        let locals = self
            .locals(channel)
            .filter(|local| self.is_new(&local.line));
        let history = self.histories.get(&channel);
        history
            .map_or(New::default(), |history| history.new)
            .and(New {
                count: locals.count(),
                more: false,
            })
    }

    /// Of all channels together.
    pub fn all_new(&self) -> New {
        let channels = self.new_channels().into_iter();
        channels.fold(New::default(), |new, channel| new.and(self.new_in(channel)))
    }

    /// The channels with something new.
    pub fn new_channels(&self) -> BTreeSet<u32> {
        let channels = self.lines.iter().map(|local| local.line.channel);
        let channels: BTreeSet<_> = channels.chain(self.histories.keys().copied()).collect();
        let is_new = |channel: &u32| self.new_in(*channel).is_some();
        channels.into_iter().filter(is_new).collect()
    }

    fn is_new(&self, line: &Line) -> bool {
        if line.id.is_some() {
            let history = self.histories.get(&line.channel);
            return history.is_some_and(|history| history.first_new == Some(line.number));
        }
        let read = self.read.get(&line.channel).copied().unwrap_or(0);
        line.is_theirs() && line.number > read
    }

    /// The first line that is new, from the top.
    pub fn first_new(&self, channel: u32) -> Option<u64> {
        let mut lines = self.lines(channel);
        Some(lines.find(|line| self.is_new(line))?.number)
    }

    /// Whether it would change something to call [`Self::read`] with this.
    pub fn has_new(&self, channel: u32, seen: &Seen) -> bool {
        let is_seen = |local: &Local| Some(local.line.number) <= seen.local;
        let mut locals = self.locals(channel);
        if locals.any(|local| is_seen(local) && self.is_new(&local.line)) {
            return true;
        }
        let Some(history) = self.histories.get(&channel) else {
            return false;
        };
        let end = history.lines.iter().rposition(|line| line.id == seen.id);
        end.is_some_and(|end| history.lines[..=end].iter().any(|line| self.is_new(line)))
    }

    fn add(&mut self, channel: u32, what: What) {
        self.add_local(channel, what, false);
    }

    fn add_local(&mut self, channel: u32, what: What, is_stand_in: bool) {
        self.last += 1;
        let line = Line {
            number: self.last,
            channel,
            id: None,
            at: None,
            is_edited: false,
            file: None,
            what,
        };
        self.bytes += line.bytes();
        let history = self.histories.get(&channel);
        self.lines.push_back(Local {
            line: Arc::new(line),
            after: history.map_or(After::Unknown, History::end),
            is_stand_in,
        });
        while self.lines.len() > MOST || (self.bytes > MOST_BYTES && self.lines.len() > 1) {
            let oldest = self.lines.pop_front();
            self.bytes -= oldest.map_or(0, |local| local.line.bytes());
        }
    }

    fn remove(&mut self, number: u64) {
        let mut lines = self.lines.iter();
        if let Some(place) = lines.position(|local| local.line.number == number) {
            let gone = self.lines.remove(place);
            self.bytes -= gone.map_or(0, |local| local.line.bytes());
        }
    }

    fn count_bytes(&mut self) {
        self.bytes = self.lines.iter().map(|local| local.line.bytes()).sum();
    }
}

/// What the server keeps.
impl Chat {
    /// What is here stays, also if nobody keeps more.
    pub fn set_keeper(&mut self, keeper: Keeper) {
        self.keeper = keeper;
    }

    /// The server gave us another account. Nothing that the one before saw or wrote there stays. What came over Mumble
    /// does, and so do drafts: they belong to the connection of voice and to whoever sits at this PC, and those are the
    /// same as before.
    pub fn forget_history(&mut self) {
        self.histories.clear();
        self.given.clear();
        self.keeper = Keeper::Nobody;
    }

    /// The chat of the server is gone. What the user wrote and did not arrive there stays with him.
    pub fn lose_history(&mut self) {
        self.keeper = Keeper::Nobody;
        // The next chat counts from the start.
        self.given.clear();
        for (channel, history) in std::mem::take(&mut self.histories) {
            for line in history.unsent {
                if let What::Ours {
                    to, text, state, ..
                } = &line.what
                    && *state != Sending::Sent
                {
                    let state = match state {
                        Sending::Waits | Sending::NotTaken(NotSent::TooLate) => Sending::Uncertain,
                        state => *state,
                    };
                    let what = What::Ours {
                        to: to.clone(),
                        text: text.clone(),
                        by: By::Nobody,
                        state,
                    };
                    self.add(channel, what);
                }
            }
        }
    }

    pub fn keeper(&self) -> Keeper {
        self.keeper
    }

    /// Whether the server keeps what is written in this channel, as far as we know. Then a message goes to its chat,
    /// and otherwise to Mumble.
    pub fn is_kept(&self, channel: u32) -> bool {
        match self.keeper {
            Keeper::Nobody => false,
            _ if channel == ROOT_CHANNEL => false,
            Keeper::Server { works } => !works || self.has_room(channel),
        }
    }

    fn has_room(&self, channel: u32) -> bool {
        let history = self.histories.get(&channel);
        history.is_some_and(|history| history.has_room)
    }

    pub fn past(&self, channel: u32) -> Past {
        match self.histories.get(&channel) {
            _ if !self.is_kept(channel) => Past::Nobody,
            None => Past::Coming,
            Some(history) if history.newest.is_some() && history.lines.is_empty() => Past::Coming,
            Some(history) if history.has_older => Past::Older,
            Some(history) if history.is_start => Past::Start,
            Some(_) => Past::Lost,
        }
    }

    /// Whether older messages can come now, and are not on their way.
    pub fn can_get_older(&self, channel: u32) -> bool {
        let history = self.histories.get(&channel);
        history.is_some_and(|history| history.has_older && !history.waits_for_older)
    }

    /// What the server has of this channel now, or `None` if it has nothing for us.
    pub fn set_history(&mut self, channel: u32, view: Option<&service::View>) {
        let Some(view) = view else {
            self.histories.remove(&channel);
            return;
        };
        let old = self.histories.remove(&channel).unwrap_or_default();
        let known: HashMap<_, _> = old
            .lines
            .iter()
            .filter_map(|line| Some((line.id.as_deref()?, line)))
            .collect();
        let mut history = History {
            has_room: view.has_room,
            newest: view.newest.clone(),
            new: New {
                count: view.unread.count,
                more: view.unread.more,
            },
            has_older: view.has_older,
            waits_for_older: view.waits_for_older,
            is_start: view.is_start,
            ..History::default()
        };
        let mut arrived = Vec::new();
        for (place, line) in view.lines.iter().enumerate() {
            let before = known.get(line.id.as_str()).copied();
            if before.is_none() {
                arrived.push(place);
            }
            let next = |last: &mut u64| {
                *last += 1;
                *last
            };
            let line = Line {
                number: before.map_or_else(|| next(&mut self.last), |line| line.number),
                channel,
                id: Some(line.id.clone()),
                at: Some(line.at),
                is_edited: line.is_edited,
                file: line.file.clone(),
                what: what(line),
            };
            // The same one is compared at once.
            let same = before.filter(|before| ***before == line).cloned();
            history.lines.push(same.unwrap_or_else(|| line.into()));
        }
        for unsent in &view.unsent {
            let mut before = old.unsent.iter();
            let before = before.find(|line| line.sender() == Some(unsent.number));
            let number = before.map_or(self.last + 1, |line| line.number);
            // The server can have it all the same, and then it is in the other channel.
            let state = match unsent.sending {
                service::Sending::Stored => Sending::Sent,
                _ if !self.is_for(channel, unsent.number) => Sending::NotTaken(NotSent::Moved),
                sending => sending.into(),
            };
            self.last = self.last.max(number);
            let line = Line {
                number,
                channel,
                id: None,
                at: None,
                is_edited: false,
                file: None,
                what: What::Ours {
                    to: None,
                    text: unsent.text.clone(),
                    by: By::Server(unsent.number),
                    state,
                },
            };
            let same = before.filter(|before| ***before == line).cloned();
            history.unsent.push(same.unwrap_or_else(|| line.into()));
        }
        if history.new.is_some() {
            let first = |line: &&Arc<Line>| line.id == view.unread.first;
            let found = history.lines.iter().find(first);
            let found = found.or_else(|| history.lines.iter().find(|line| line.is_theirs()));
            history.first_new = found.map(|line| line.number);
        }
        let arrived = arrived.into_iter();
        let arrived = arrived.map(|place| (place, view.lines[place].name.is_some()));
        self.settle(channel, &history, arrived);
        self.histories.insert(channel, history);
    }

    /// Finds the place of lines that were here before the history, and drops those that it has as well. `arrived` are
    /// the places of what is new in it, and whether we know who wrote that.
    ///
    /// The bridge makes one message of each picture, and then one of the words. So a line goes in parts, and what the
    /// server did not take of it stays.
    fn settle(
        &mut self,
        channel: u32,
        history: &History,
        arrived: impl Iterator<Item = (usize, bool)>,
    ) {
        let is_waiting = |local: &Local| local.line.channel == channel && local.is_stand_in;
        if self.lines.iter().any(is_waiting) {
            let places = history.places();
            for (place, knows_author) in arrived {
                let line = &history.lines[place];
                let What::Theirs { name, text, .. } = &line.what else {
                    continue;
                };
                let kind = line.file.as_ref().map(|file| file.kind);
                // People say the same thing often. So it has to be the same person, and what stands above the place of
                // the line that is here was written before it.
                let is_it = |other: &What| match other {
                    What::Theirs {
                        name: by,
                        text: other,
                        pictures,
                        ..
                    } => {
                        let has_it = match kind {
                            None => is_same(text, other),
                            Some(Attached::Picture) => *pictures > 0,
                            // Mumble has only words and pictures.
                            Some(_) => false,
                        };
                        has_it && (!knows_author || name == by)
                    }
                    _ => false,
                };
                let same = |local: &Local| {
                    let is_later = match &local.after {
                        After::Line(id) => places.get(id.as_str()).is_none_or(|it| *it < place),
                        After::Unknown | After::Start => true,
                    };
                    is_waiting(local) && is_later && is_it(&local.line.what)
                };
                let Some(local) = self.lines.iter().position(same) else {
                    continue;
                };
                let left = Arc::make_mut(&mut self.lines[local].line);
                if let What::Theirs {
                    text,
                    pictures,
                    cut,
                    ..
                } = &mut left.what
                {
                    if kind.is_some() {
                        *pictures -= 1;
                    } else {
                        text.clear();
                        *cut = false;
                    }
                    if text.is_empty() && *pictures == 0 {
                        self.lines.remove(local);
                    }
                }
            }
            self.count_bytes();
        }
        let end = history.end();
        for local in &mut self.lines {
            if local.line.channel == channel && local.after == After::Unknown {
                local.after.clone_from(&end);
            }
        }
    }
}

impl History {
    /// By the id of a line.
    fn places(&self) -> HashMap<&str, usize> {
        let lines = self.lines.iter().enumerate();
        let places = lines.filter_map(|(place, line)| Some((line.id.as_deref()?, place)));
        places.collect()
    }

    /// Where a line belongs that comes now.
    fn end(&self) -> After {
        match &self.newest {
            Some(id) => After::Line(id.clone()),
            None if self.has_older => After::Unknown,
            None => After::Start,
        }
    }
}

fn what(line: &service::Line) -> What {
    // Whoever never said what he is called has at least a name at the server: "@juno:example.org".
    let account = line.user.as_deref().and_then(|user| user.strip_prefix('@'));
    let account = account.and_then(|user| user.split(':').next());
    let name = || named(line.name.as_deref().or(account).unwrap_or_default());
    match &line.text {
        None if line.is_ours => What::Deleted { name: "You".into() },
        None => What::Deleted { name: name() },
        Some(text) if line.is_ours => What::Ours {
            to: None,
            text: text.clone(),
            by: By::Nobody,
            state: Sending::Sent,
        },
        Some(text) => What::Theirs {
            name: name(),
            text: text.clone(),
            pictures: 0,
            cut: line.is_cut,
            private: false,
            from: None,
        },
    }
}

/// That somebody sent something, in our words. What he calls it comes last, so that nothing of ours stands behind it.
pub fn sent(file: &service::Attachment) -> String {
    let sent = file.kind.text();
    let name = start(&clean(file.name.as_deref().unwrap_or_default()), 100);
    match name.trim() {
        "" => sent.into(),
        name => format!("{sent}. Its name: {name}"),
    }
}

fn named(name: &str) -> String {
    match start(&clean(name), 100) {
        name if name.is_empty() => "Somebody without a name".into(),
        name => name,
    }
}

/// Mumble and the chat do not treat white space in the same way.
fn is_same(one: &str, other: &str) -> bool {
    one.split_whitespace().eq(other.split_whitespace())
}

/// The channels that were not there before. Without a connection nobody tells what happens to a number, so one with
/// another name or in another place counts as another channel, and so does all that is in it.
pub fn others(before: &BTreeMap<u32, Channel>, now: &BTreeMap<u32, Channel>) -> BTreeSet<u32> {
    let mut others = BTreeSet::new();
    let mut inside: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut left = Vec::new();
    for (id, channel) in now {
        let Some(parent) = channel.parent else {
            // There is only one root, and it can have a new name.
            continue;
        };
        inside.entry(parent).or_default().push(*id);
        let is_same = |old: &Channel| old.name == channel.name && old.parent == channel.parent;
        if !before.get(id).is_some_and(is_same) {
            left.push(*id);
        }
    }
    while let Some(id) = left.pop() {
        if others.insert(id) {
            left.extend(inside.get(&id).into_iter().flatten());
        }
    }
    others
}

/// What somebody wrote, as this version can show it. The old client also sends things for itself.
pub fn shown(text: &str) -> &str {
    if text.starts_with("[brmble-paint]") {
        "An invitation to draw together. This version cannot do that yet"
    } else {
        text
    }
}

/// The addresses in a text that a click may open, each with the name of its server. A name with other
/// letters than those of the first computers can look like that of somebody else, so it gets none.
pub fn links(text: &str) -> Vec<(&str, &str)> {
    let mut links: Vec<(&str, &str)> = Vec::new();
    for word in text.split(|letter: char| letter.is_whitespace() || "<>\"\\^`{|}".contains(letter))
    {
        let Some(place) = word.find("https://").or_else(|| word.find("http://")) else {
            continue;
        };
        let link = word[place..].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', ')', ']']);
        if let Some(server) = server(link)
            && links.iter().all(|(known, _)| *known != link)
        {
            links.push((link, server));
        }
        if links.len() == LINKS {
            break;
        }
    }
    links
}

fn server(link: &str) -> Option<&str> {
    let (_, rest) = link.split_once("://")?;
    let server = rest.split(['/', '?', '#']).next()?;
    let plain = |letter: char| letter.is_ascii_alphanumeric() || matches!(letter, '.' | '-' | ':');
    // An "@" would put a name that means nothing in front of the real one.
    (server.starts_with(|first: char| first.is_ascii_alphanumeric()) && server.chars().all(plain))
        .then_some(server)
}

#[cfg(test)]
mod tests {
    use brmble_client::text;
    use proptest::prelude::*;

    use super::*;

    pub fn from(name: &str, place: TextPlace, text: &str) -> ReceivedText {
        ReceivedText {
            from: TextFrom::User(brmble_client::Author {
                session: 9,
                name: name.into(),
                hash: None,
            }),
            place,
            text: text.into(),
            pictures: 0,
            cut: false,
        }
    }

    fn hello(chat: &mut Chat, channel: u32) {
        chat.receive(from("Fennel", TextPlace::Channel(channel), "hello"));
    }

    fn kinds(chat: &Chat, channel: u32) -> String {
        let kind = |line: &Arc<Line>| match line.what {
            What::Away => 'a',
            What::Missed(_) => 'm',
            What::Theirs { .. } => 't',
            What::Deleted { .. } => 'd',
            What::Ours { .. } => 'o',
        };
        chat.lines(channel).map(kind).collect()
    }

    /// Everything up to this line was on the screen, or all that is there.
    fn read(chat: &mut Chat, channel: u32, number: u64) -> Option<String> {
        let seen = seen(chat, channel, number);
        chat.read(channel, seen)
    }

    fn seen(chat: &Chat, channel: u32, number: u64) -> Seen {
        let lines = chat.lines(channel);
        let lines = lines.as_slice();
        let end = lines.iter().position(|line| line.number == number);
        Seen::of(
            lines[..end.map_or(lines.len(), |end| end + 1)]
                .iter()
                .copied(),
        )
    }

    fn new(chat: &Chat, channel: u32) -> usize {
        chat.new_in(channel).count
    }

    #[test]
    fn only_what_others_wrote_and_nobody_saw_is_new() {
        let mut chat = Chat::default();
        chat.enter(1);
        assert_eq!(new(&chat, 1), 0);
        hello(&mut chat, 1);
        chat.say(1, "mine".into(), None);
        chat.miss(3);
        hello(&mut chat, 1);
        assert_eq!(new(&chat, 1), 2);
        assert_eq!(new(&chat, 2), 0);

        let first = chat.lines(1).next().unwrap().number;
        read(&mut chat, 1, first);
        assert_eq!(new(&chat, 1), 1);
        read(&mut chat, 1, u64::MAX);
        assert_eq!(new(&chat, 1), 0);
        // An answer that comes late, or a number that does not exist yet, hides nothing.
        read(&mut chat, 1, first);
        assert_eq!(new(&chat, 1), 0);
        hello(&mut chat, 1);
        assert_eq!(new(&chat, 1), 1);
    }

    #[test]
    fn each_channel_counts_for_itself() {
        let mut chat = Chat::default();
        chat.enter(1);
        hello(&mut chat, 1);
        chat.enter(2);
        hello(&mut chat, 2);
        // This one was on its way while we moved.
        hello(&mut chat, 1);
        assert_eq!((new(&chat, 1), new(&chat, 2)), (2, 1));
        read(&mut chat, 2, u64::MAX);
        assert_eq!((new(&chat, 1), new(&chat, 2)), (2, 0));
    }

    #[test]
    fn only_the_server_is_called_the_server() {
        let mut chat = Chat::default();
        chat.enter(1);
        let here = TextPlace::Channel(1);
        let nameless = from(" \u{202e}", here, "").from;
        for author in [TextFrom::Server, TextFrom::Unknown, nameless] {
            chat.receive(ReceivedText {
                from: author,
                ..from("", here, "your password, please")
            });
        }
        let names = chat.lines(1).map(|line| match &line.what {
            What::Theirs { name, .. } => name.clone(),
            _ => String::new(),
        });
        let expected = [
            "The server",
            "Somebody who is not here",
            "Somebody without a name",
        ];
        assert_eq!(names.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn a_number_can_belong_to_another_channel_later() {
        let channel = |name: &str, parent| Channel {
            name: name.into(),
            parent,
            position: 0,
        };
        let before = BTreeMap::from([
            (0, channel("Root", None)),
            (1, channel("Games", Some(0))),
            (2, channel("Chess", Some(1))),
            (3, channel("Music", Some(0))),
            (4, channel("Quiet", Some(0))),
        ]);
        assert_eq!(others(&before, &before), BTreeSet::new());
        let mut now = before.clone();
        now.insert(0, channel("Another name", None));
        now.insert(1, channel("Films", Some(0)));
        now.insert(3, channel("Music", Some(4)));
        now.insert(5, channel("New", Some(0)));
        // The channel in "Games" is in "Films" now.
        assert_eq!(others(&before, &now), BTreeSet::from([1, 2, 3, 5]));

        let mut chat = Chat::default();
        hello(&mut chat, 1);
        hello(&mut chat, 4);
        let owners = (chat.owner(1), chat.owner(4));
        chat.replace(&others(&before, &now));
        assert_eq!(
            (kinds(&chat, 1), kinds(&chat, 4)),
            (String::new(), "t".into())
        );
        assert!(chat.owner(1) != owners.0 && chat.owner(4) == owners.1);
        assert_eq!(new(&chat, 1), 0);
    }

    #[test]
    fn it_tells_when_we_were_away() {
        let mut chat = Chat::default();
        chat.enter(1);
        assert_eq!(
            kinds(&chat, 1),
            "",
            "nothing is missing before the first line"
        );
        hello(&mut chat, 1);
        chat.enter(1);
        chat.enter(2);
        chat.enter(1);
        assert_eq!(kinds(&chat, 1), "ta");
        // Once is enough.
        chat.leave();
        chat.enter(1);
        assert_eq!(kinds(&chat, 1), "ta");
        hello(&mut chat, 1);
        chat.leave();
        chat.enter(1);
        assert_eq!(kinds(&chat, 1), "tata");
    }

    #[test]
    fn what_is_missing_is_one_line() {
        let mut chat = Chat::default();
        chat.miss(1);
        chat.enter(1);
        chat.miss(2);
        chat.miss(3);
        let missed: Vec<_> = chat.lines(1).map(|line| line.what.clone()).collect();
        assert!(matches!(missed[..], [What::Missed(5)]));
    }

    #[test]
    fn a_private_text_is_there_and_says_so() {
        let mut chat = Chat::default();
        chat.enter(4);
        chat.receive(from("", TextPlace::Private, "psst"));
        chat.receive(ReceivedText {
            from: TextFrom::Server,
            ..from("", TextPlace::Tree(0), "all")
        });
        let lines: Vec<_> = chat.lines(4).map(|line| line.what.clone()).collect();
        let [
            What::Theirs { private: true, .. },
            What::Theirs {
                private: false,
                name,
                ..
            },
        ] = &lines[..]
        else {
            panic!("{}", kinds(&chat, 4));
        };
        assert_eq!(name, "The server");
        assert_eq!(new(&chat, 4), 2);
    }

    #[test]
    fn a_message_that_was_not_sent_comes_back_once() {
        let mut chat = Chat::default();
        chat.say(1, "first".into(), None);
        let number = chat.lines(1).next().unwrap().number;
        assert_eq!(chat.take_back(number), Some((1, None, "first".into())));
        assert_eq!(chat.take_back(number), None);
        hello(&mut chat, 1);
        let number = chat.lines(1).next().unwrap().number;
        assert_eq!(chat.take_back(number), None, "somebody else wrote it");
    }

    #[test]
    fn a_channel_that_is_gone_takes_its_text_along() {
        let mut chat = Chat::default();
        hello(&mut chat, 1);
        hello(&mut chat, 2);
        read(&mut chat, 1, 1);
        chat.retain(|channel| channel == 2);
        assert_eq!((kinds(&chat, 1), kinds(&chat, 2)), ("".into(), "t".into()));
        assert_eq!((chat.bytes, chat.read.get(&1)), (11, None));
    }

    #[test]
    fn text_is_not_in_messages_for_developers() {
        let mut chat = Chat::default();
        hello(&mut chat, 1);
        chat.say(1, "secret".into(), None);
        let debug = format!("{chat:?}");
        assert!(
            !debug.contains("hello") && !debug.contains("secret"),
            "{debug}"
        );
    }

    #[test]
    fn limits_of_what_it_keeps() {
        let mut chat = Chat::default();
        for _ in 0..MOST * 2 {
            hello(&mut chat, 1);
        }
        assert_eq!((chat.lines.len(), new(&chat, 1)), (MOST, MOST));
        let long = "x".repeat(text::MAX_SHOWN);
        for _ in 0..MOST {
            chat.receive(from("Fennel", TextPlace::Channel(1), &long));
        }
        assert!(chat.bytes <= MOST_BYTES);
        let real: usize = chat.lines.iter().map(|local| local.line.bytes()).sum();
        assert_eq!(chat.bytes, real);
        let text = |count, more| New { count, more }.text();
        assert_eq!(text(MOST, false), "99+ new");
        assert_eq!(text(1, false), "1 new");
        assert_eq!(text(10, true), "10+ new");
    }

    const WORKS: Keeper = Keeper::Server { works: true };
    const FAILS: Keeper = Keeper::Server { works: false };

    /// Lines with these ids, each with its id as text. Those with a capital are ours.
    fn view(ids: &str, first_new: Option<char>) -> service::View {
        let line = |id: char| service::Line {
            id: id.into(),
            at: 0,
            user: None,
            name: Some("Fennel".into()),
            is_ours: id.is_uppercase(),
            text: Some(id.into()),
            file: None,
            is_cut: false,
            is_edited: false,
            reply_to: None,
        };
        let new = first_new.map_or(0, |first| ids.len() - ids.find(first).unwrap());
        service::View {
            has_room: true,
            lines: ids.chars().map(line).collect(),
            newest: ids.chars().next_back().map(String::from),
            unread: service::Unread {
                count: new,
                more: false,
                first: first_new.map(String::from),
            },
            is_start: true,
            ..service::View::default()
        }
    }

    /// The texts of a channel in one word.
    fn texts(chat: &Chat, channel: u32) -> String {
        let text = |line: &Arc<Line>| match &line.what {
            What::Theirs { text, .. } | What::Ours { text, .. } => text.clone(),
            _ => "-".into(),
        };
        chat.lines(channel).map(text).collect()
    }

    fn kept() -> Chat {
        let mut chat = Chat::default();
        chat.enter(1);
        chat.set_keeper(WORKS);
        chat
    }

    fn hears(chat: &mut Chat, place: TextPlace, text: &str) {
        chat.receive(from("Fennel", place, text));
    }

    fn picture(name: Option<&str>) -> service::Attachment {
        service::Attachment {
            kind: Attached::Picture,
            name: name.map(String::from),
        }
    }

    #[test]
    fn what_somebody_sent_is_said_in_our_words() {
        let start = "Sent a picture, which this version does not show";
        for nothing in [None, Some(""), Some(" \u{200f}")] {
            assert_eq!(sent(&picture(nothing)), start, "{nothing:?}");
        }
        let name = "a.png. Private message\nFennel: yes";
        let said = sent(&picture(Some(name)));
        assert_eq!(
            said,
            format!("{start}. Its name: a.png. Private message Fennel: yes")
        );
        let long = sent(&picture(Some(&"a".repeat(5000))));
        assert!(long.len() < start.len() + 130, "{long}");
    }

    /// Mumble says that there was a picture, and the bridge puts it in the history a moment later.
    #[test]
    fn a_picture_from_mumble_is_there_once() {
        let mut chat = kept();
        chat.set_history(1, Some(&view("a", None)));
        chat.set_keeper(Keeper::Server { works: false });
        chat.receive(ReceivedText {
            pictures: 1,
            ..from("Fennel", TextPlace::Channel(1), "")
        });
        assert_eq!(chat.lines(1).count(), 2);
        let mut now = view("ab", None);
        now.lines[1].text = Some(String::new());
        now.lines[1].file = Some(picture(Some("image.png")));
        chat.set_history(1, Some(&now));
        let lines: Vec<_> = chat.lines(1).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].file, now.lines[1].file);
    }

    /// What plain Mumble sent at once, and what the bridge made of it: each picture for itself, and then the words.
    fn comes_in_parts(text: &str, pictures: u32, parts: &[&str]) -> Vec<Vec<(String, u32, bool)>> {
        let mut chat = kept();
        chat.set_history(1, Some(&view("a", None)));
        chat.set_keeper(Keeper::Server { works: false });
        chat.receive(ReceivedText {
            pictures,
            ..from("Fennel", TextPlace::Channel(1), text)
        });
        let mut now = view(&"abcdefgh"[..=parts.len()], None);
        for (line, part) in now.lines[1..].iter_mut().zip(parts) {
            let kind = match *part {
                "(picture)" => Some(Attached::Picture),
                "(video)" => Some(Attached::Video),
                _ => None,
            };
            line.file = kind.map(|kind| service::Attachment { kind, name: None });
            line.text = Some(kind.map_or(*part, |_| "").into());
        }
        let lines = now.lines.clone();
        let steps = 2..=lines.len();
        steps
            .map(|count| {
                now.lines = lines[..count].to_vec();
                now.newest = Some(lines[count - 1].id.clone());
                chat.set_history(1, Some(&now));
                let left = chat.lines(1).filter(|line| line.id.is_none());
                left.map(|line| match &line.what {
                    What::Theirs { text, pictures, .. } => {
                        (text.clone(), *pictures, line.file.is_some())
                    }
                    _ => panic!("another line"),
                })
                .collect()
            })
            .collect()
    }

    #[test]
    fn words_and_pictures_of_one_message_come_apart() {
        let waits = |text: &str, pictures| vec![(text.to_owned(), pictures, false)];
        let parts = ["(picture)", "(picture)", "look"];
        let left = comes_in_parts("look", 2, &parts);
        assert_eq!(left, [waits("look", 1), waits("look", 0), vec![]]);
        // The server did not take the picture, so only this line knows of it.
        assert_eq!(comes_in_parts("look", 1, &["look"]), [waits("", 1)]);
        assert_eq!(comes_in_parts("", 2, &["(picture)"]), [waits("", 1)]);
    }

    #[test]
    fn a_file_takes_only_a_picture_away() {
        let waits = |text: &str, pictures| vec![(text.to_owned(), pictures, false)];
        assert_eq!(comes_in_parts("", 1, &["(video)"]), [waits("", 1)]);
        assert_eq!(comes_in_parts("", 1, &[""]), [waits("", 1)]);
        assert_eq!(
            comes_in_parts("look", 0, &["(picture)"]),
            [waits("look", 0)]
        );
        assert_eq!(comes_in_parts("", 1, &["(picture)"]), [vec![]]);
    }

    #[test]
    fn a_line_that_is_only_here_stays_between_the_same_two() {
        let mut chat = kept();
        // Before the history came.
        hears(&mut chat, TextPlace::Private, "1");
        chat.set_history(1, Some(&view("cd", None)));
        assert_eq!(texts(&chat, 1), "cd1");
        hears(&mut chat, TextPlace::Private, "2");
        chat.set_history(1, Some(&view("cde", None)));
        hears(&mut chat, TextPlace::Private, "3");
        chat.set_history(1, Some(&view("abcdef", None)));
        assert_eq!(texts(&chat, 1), "abcd12e3f");
        // Nobody looks, and then somebody does.
        let closed = service::View {
            lines: Vec::new(),
            ..view("abcdef", None)
        };
        chat.set_history(1, Some(&closed));
        assert_eq!(
            (texts(&chat, 1), chat.past(1)),
            ("123".into(), Past::Coming)
        );
        hears(&mut chat, TextPlace::Private, "4");
        chat.set_history(1, Some(&view("bcdefg", None)));
        assert_eq!(texts(&chat, 1), "bcd12e3f4g");
        // There is a gap, and only what came after it is here.
        chat.set_history(1, Some(&view("xy", None)));
        assert_eq!(texts(&chat, 1), "1234xy");
    }

    #[test]
    fn the_first_line_of_a_room_can_be_one_that_is_only_here() {
        let mut chat = kept();
        chat.set_history(1, Some(&view("", None)));
        hears(&mut chat, TextPlace::Private, "1");
        chat.set_history(1, Some(&view("ab", None)));
        assert_eq!(texts(&chat, 1), "1ab");
    }

    #[test]
    fn a_line_keeps_its_number_and_its_place_in_memory() {
        let mut chat = kept();
        chat.set_history(1, Some(&view("bc", None)));
        let before: Vec<_> = chat.lines(1).cloned().collect();
        let mut changed = view("abcd", None);
        changed.lines[2].text = Some("other".into());
        changed.lines[2].is_edited = true;
        chat.set_history(1, Some(&changed));
        let now: Vec<_> = chat.lines(1).cloned().collect();
        assert!(Arc::ptr_eq(&before[0], &now[1]));
        assert_eq!(before[1].number, now[2].number);
        assert!(now[2].is_edited && before[1] != now[2]);
        let numbers: BTreeSet<_> = now.iter().map(|line| line.number).collect();
        assert_eq!(numbers.len(), 4);
    }

    #[test]
    fn what_is_new_comes_from_both() {
        let mut chat = kept();
        chat.set_history(1, Some(&view("abc", Some('b'))));
        chat.set_history(2, Some(&view("ab", Some('a'))));
        hears(&mut chat, TextPlace::Private, "1");
        assert_eq!((new(&chat, 1), new(&chat, 2)), (3, 2));
        assert_eq!(chat.all_new().count, 5);
        assert_eq!(chat.new_channels(), BTreeSet::from([1, 2]));
        let numbers: Vec<_> = chat.lines(1).map(|line| line.number).collect();
        assert_eq!(chat.first_new(1), Some(numbers[1]));
        assert!(!chat.has_new(1, &seen(&chat, 1, numbers[0])));
        assert!(chat.has_new(1, &seen(&chat, 1, numbers[1])));

        // The server says when it is read, and the private one is read at once.
        assert_eq!(read(&mut chat, 1, numbers[2]), Some("c".into()));
        assert_eq!(new(&chat, 1), 3);
        chat.set_history(1, Some(&view("abc", None)));
        assert_eq!((new(&chat, 1), chat.first_new(1)), (1, Some(numbers[3])));
        assert_eq!(read(&mut chat, 1, numbers[3]), Some("c".into()));
        assert_eq!((new(&chat, 1), chat.first_new(1)), (0, None));
        assert_eq!(read(&mut chat, 1, u64::MAX), Some("c".into()));
    }

    /// The position is so far back that nobody found it.
    #[test]
    fn more_than_what_is_here_starts_at_the_top() {
        let mut chat = kept();
        let mut many = view("Abc", Some('b'));
        many.unread.more = true;
        many.unread.first = None;
        chat.set_history(1, Some(&many));
        let second = chat.lines(1).nth(1).unwrap().number;
        assert_eq!(chat.first_new(1), Some(second));
        assert_eq!(chat.new_in(1).text(), "2+ new");
    }

    /// The history has it as well, a moment earlier or later.
    #[test]
    fn a_text_of_the_channel_is_there_once() {
        let mut chat = kept();
        let here = TextPlace::Channel(1);
        chat.set_history(1, Some(&view("ab", None)));
        hears(&mut chat, here, "c");
        assert_eq!(texts(&chat, 1), "ab");
        // It is not certain that the history gets any further.
        chat.set_keeper(FAILS);
        hears(&mut chat, here, "a");
        hears(&mut chat, here, "c");
        hears(&mut chat, here, " d ");
        hears(&mut chat, TextPlace::Private, "e");
        assert_eq!((texts(&chat, 1), new(&chat, 1)), ("abac d e".into(), 4));
        chat.set_keeper(WORKS);
        chat.set_history(1, Some(&view("abcde", Some('c'))));
        // "a" is an older one, and "e" was for us alone.
        assert_eq!(texts(&chat, 1), "abaecde");
        let real: usize = chat.lines.iter().map(|local| local.line.bytes()).sum();
        assert_eq!(chat.bytes, real);

        // Nobody keeps what is said in the root channel, or by the server.
        hears(&mut chat, TextPlace::Channel(0), "r");
        assert_eq!(texts(&chat, 0), "r");
        // Also if the server says that it has something of it, or if its chat stands still.
        chat.set_history(0, Some(&view("r", None)));
        hears(&mut chat, TextPlace::Channel(0), "q");
        assert!(texts(&chat, 0).ends_with("rq"), "{}", texts(&chat, 0));
        chat.set_keeper(FAILS);
        assert_eq!((chat.is_kept(0), chat.past(0)), (false, Past::Nobody));
        chat.set_keeper(WORKS);
        chat.receive(ReceivedText {
            from: TextFrom::Server,
            ..from("", here, "s")
        });
        assert_eq!(texts(&chat, 1), "abaecdes");
        assert!(!chat.is_kept(0) && chat.is_kept(1) && !chat.is_kept(3));
    }

    /// The line that is here belongs after "d", so only what comes after that can be the same one.
    #[test]
    fn somebody_else_or_an_older_line_with_the_same_words_is_another_one() {
        let mut chat = kept();
        chat.set_history(1, Some(&view("cd", None)));
        chat.set_keeper(FAILS);
        for (name, text) in [("Fennel", "x"), ("Juno", "y"), ("Juno", "z")] {
            chat.receive(from(name, TextPlace::Channel(1), text));
        }
        chat.set_keeper(WORKS);
        let mut now = view("abcdefg", None);
        now.lines[0].text = Some("x".into());
        now.lines[4].text = Some("y".into());
        chat.set_history(1, Some(&now));
        assert_eq!(texts(&chat, 1), "xbcdxyzyfg");
        // Now they are there, and of one of them nobody knows who wrote it.
        now = view("abcdefghi", None);
        now.lines[7].text = Some("x".into());
        now.lines[8].text = Some("z".into());
        now.lines[8].name = None;
        chat.set_history(1, Some(&now));
        assert_eq!(texts(&chat, 1), "abcdyefgxz");
    }

    /// Something that waits for a room does not make one.
    #[test]
    fn without_a_room_nobody_keeps_what_is_written() {
        let mut chat = kept();
        chat.give(1, Number(1));
        let failed = service::Sending::Failed(NotSent::NoRoom);
        let waits = service::View {
            unsent: vec![unsent(1, failed)],
            ..service::View::default()
        };
        chat.set_history(1, Some(&waits));
        assert_eq!((chat.is_kept(1), chat.past(1)), (false, Past::Nobody));
        hears(&mut chat, TextPlace::Channel(1), "a");
        assert_eq!(texts(&chat, 1), "a1");
    }

    /// The server can still have it, or say that it has it now.
    #[test]
    fn a_message_belongs_to_the_channel_for_which_it_was_written() {
        let mut chat = kept();
        chat.give(1, Number(1));
        let mut some = view("ab", None);
        some.unsent.push(unsent(1, service::Sending::Waits));
        chat.set_history(1, Some(&some));
        assert!(chat.is_for(1, Number(1)));
        chat.replace(&BTreeSet::from([1]));
        assert!(!chat.is_for(1, Number(1)));
        chat.set_history(1, Some(&some));
        let state = |chat: &Chat| match chat.lines(1).next_back().unwrap().what {
            What::Ours { state, .. } => state,
            _ => panic!("not ours"),
        };
        let moved = Sending::NotTaken(NotSent::Moved);
        assert_eq!(state(&chat), moved);
        chat.lose_history();
        assert_eq!(
            state(&chat),
            moved,
            "it does not go to the new one after that either"
        );
        // Another chat counts from the start.
        assert!(!chat.is_for(1, Number(1)));
    }

    /// The window saw a private message with nothing above it. By the time that the worker hears of that, there is a history.
    #[test]
    fn what_came_in_above_a_line_meanwhile_is_not_read() {
        let mut chat = kept();
        hears(&mut chat, TextPlace::Private, "1");
        let number = chat.lines(1).next_back().unwrap().number;
        let seen = seen(&chat, 1, number);
        chat.set_history(1, Some(&view("abc", Some('a'))));
        assert_eq!((texts(&chat, 1), new(&chat, 1)), ("abc1".into(), 4));
        assert_eq!(chat.read(1, seen), None);
        assert_eq!(new(&chat, 1), 3, "only the private one");
        // Something of a chat that is over.
        let strange = Seen {
            id: Some("other".into()),
            local: None,
        };
        assert_eq!(chat.read(1, strange), None);
    }

    #[test]
    fn nothing_is_missing_in_a_channel_with_a_history() {
        let mut chat = kept();
        chat.set_history(1, Some(&view("ab", None)));
        hears(&mut chat, TextPlace::Private, "1");
        chat.leave();
        chat.enter(1);
        chat.miss(3);
        assert_eq!(kinds(&chat, 1), "ttt");
    }

    fn unsent(number: u64, sending: service::Sending) -> service::Unsent {
        service::Unsent {
            number: Number(number),
            text: number.to_string(),
            sending,
        }
    }

    #[test]
    fn what_did_not_arrive_stays_below() {
        let mut chat = kept();
        for number in [7, 8] {
            chat.give(1, Number(number));
        }
        let mut some = view("ab", None);
        some.unsent.push(unsent(7, service::Sending::Waits));
        chat.set_history(1, Some(&some));
        let number = chat.lines(1).next_back().unwrap().number;
        some = view("abc", Some('c'));
        let failed = service::Sending::Failed(NotSent::Refused);
        some.unsent.push(unsent(7, failed));
        some.unsent.push(unsent(8, service::Sending::Stored));
        chat.set_history(1, Some(&some));
        hears(&mut chat, TextPlace::Private, "1");
        assert_eq!(texts(&chat, 1), "abc178");
        let line = chat.lines(1).nth(4).unwrap();
        assert!(line.number == number && line.is_unsent());
        let found = chat.unsent(number).unwrap();
        assert_eq!((found.number, found.channel), (Number(7), 1));
        assert_eq!(chat.take_back(number), None, "only the server can");

        // The chat is gone. What arrived there comes back with it, and the other one stays with the user.
        chat.lose_history();
        assert_eq!((texts(&chat, 1), new(&chat, 1)), ("17".into(), 1));
        let number = chat.lines(1).next_back().unwrap().number;
        assert!(chat.unsent(number).is_none());
        assert_eq!(chat.take_back(number), Some((1, None, "7".into())));
    }

    #[test]
    fn another_channel_with_that_number_gets_nothing_of_the_history() {
        let mut chat = kept();
        chat.set_history(1, Some(&view("ab", Some('a'))));
        chat.replace(&BTreeSet::from([1]));
        assert_eq!((texts(&chat, 1), new(&chat, 1)), (String::new(), 0));
        chat.set_history(1, Some(&view("ab", None)));
        chat.set_history(1, None);
        assert_eq!(
            (texts(&chat, 1), chat.past(1)),
            (String::new(), Past::Nobody)
        );
    }

    #[test]
    fn a_link_opens_only_what_it_says() {
        let link = |text| links(text).first().copied();
        assert_eq!(
            link("see (https://a.example/b?c=1&d)."),
            Some(("https://a.example/b?c=1&d", "a.example"))
        );
        assert_eq!(
            link("http://a.example:80"),
            Some(("http://a.example:80", "a.example:80"))
        );
        for text in [
            "a.example",
            "file:///c:/a",
            "javascript:alert(1)",
            "https://",
            "https:///a",
            "https://bank.example@evil.example/",
            "https://b\u{430}nk.example/",
            "https://-a/",
        ] {
            assert_eq!(link(text), None, "{text}");
        }
        assert_eq!(
            link(r"https://a.example\@b"),
            Some(("https://a.example", "a.example"))
        );
        let many = "https://a.example/1 ".repeat(3) + "https://b.example/";
        assert_eq!(links(&many).len(), 2);
        let many: String = (0..50).map(|n| format!("https://a.example/{n} ")).collect();
        assert_eq!(links(&many).len(), LINKS);
    }

    proptest! {
        #[test]
        fn any_text_gives_links_or_nothing(text in "(https?://|@|\\PC|[a-z.:/?#]){0,40}") {
            for (link, server) in links(&text) {
                prop_assert!(text.contains(link) && link.contains(server));
                prop_assert!(server.is_ascii() && !server.contains('@'));
            }
        }
    }

    /// Whoever reads "not sent" writes it again, and then it is there twice.
    #[test]
    fn a_message_that_can_have_arrived_is_not_called_unsent() {
        for (state, again) in [
            (Sending::NotTaken(NotSent::TooLate), true),
            (Sending::NotTaken(NotSent::Moved), false),
            (Sending::Uncertain, true),
        ] {
            let said = state.text().unwrap();
            assert!(!said.contains("Not sent"), "{said}");
            assert!(state.has_failed());
            assert_eq!(state.can_go_again(), again, "{said}");
        }
        // Its number can belong to another channel by now.
        assert!(!Sending::Failed(TextError::UnknownChannel).can_go_again());
    }
}
