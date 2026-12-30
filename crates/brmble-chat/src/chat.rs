//! What to ask when, and what the answers mean for all rooms together.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::mem;
use std::time::Duration;

use crate::Time;
use crate::answers::{self, Attachment, Event, Login, Page, Refusal, RoomNews, Shape, Sync, What};
use crate::request::{Request, Ticket, Transaction};
use crate::room::{Entry, Room, Unread};
use crate::text::Plain;

/// Longest message that we send, in bytes.
pub const MAX_TEXT: usize = 16 * 1024;
/// Messages that are not with the server yet.
const MAX_OUTGOING: usize = 20;
/// Read positions that stay after they left.
const MAX_POSITIONS: usize = 50;
/// Text of all rooms together, in bytes. The oldest goes first.
const MAX_BYTES: usize = 16 << 20;
/// Names of users that stay.
const MAX_NAMES: usize = 10_000;
/// Rooms and channels that we remember because they are strange.
const MAX_STRANGE: usize = 4000;

/// So long the server may wait for something new.
const POLL: Duration = Duration::from_secs(30);
/// The read position goes to the server at most this often.
const TELL: Duration = Duration::from_secs(1);
/// So often we ask again who we are because of a new room.
const TOKEN: Duration = Duration::from_secs(60);
/// So often we ask again what we may read.
const ACCESS: Duration = Duration::from_secs(600);
/// Channels in one question about that.
const CHANNELS: usize = 200;
/// The wait after a failure. It doubles each time.
const AGAIN: Duration = Duration::from_secs(1);
const LONGEST_AGAIN: Duration = Duration::from_secs(60);
/// The longest wait that the server can ask for.
const LONGEST_WISH: Duration = Duration::from_secs(300);
/// A message that did not get to the server in this time stays here, until the user says what to do.
const PATIENCE: Duration = Duration::from_secs(60);
/// So often a channel without a room makes us ask again. The server needs a moment for a new one.
const ROOM_TRIES: u8 = 5;
/// The root channel has a room, but nobody uses it: the old client keeps its text to Mumble.
const ROOT: u32 = 0;

/// Where people talk with each other.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Conversation {
    /// The id of the channel in Mumble.
    Channel(u32),
    /// The id of the other user in Matrix.
    Direct(String),
}

/// Why there is no chat until the user does something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// This server has none.
    NoChat,
    /// The server does not know our certificate.
    NotKnown,
    /// Somebody else has this name.
    NameTaken,
    /// It gives a token, and does not accept it.
    TokenRefused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Not one answer yet.
    Starts,
    Works,
    /// Something went wrong, and it is tried again. What is there can be old.
    Fails,
    Stopped(Stop),
}

/// Tells our own messages apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SendId(pub u64);

/// Why a message did not leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotSent {
    Empty,
    /// Longer than [`MAX_TEXT`].
    TooLong,
    /// Too many others wait.
    TooMany,
    /// We may not read there, or there is no such room.
    NoRoom,
    /// The server said no.
    Refused,
    /// It was written for another account, or for another room of this channel. It never goes to the one of now. If it
    /// was on its way at that moment, it can have arrived in the old one.
    Moved,
    /// The server did not answer in time. **It can have the message all the same.** To send it again is safe: it
    /// stays one message.
    TooLate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sending {
    Waits,
    /// The server has it, and did not show it to us yet.
    Stored,
    Failed(NotSent),
}

/// A message of ours that is not among the others yet.
#[derive(Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub id: SendId,
    pub conversation: Conversation,
    pub text: String,
    pub sending: Sending,
    /// The account and the room for which it was written. **It goes nowhere else.**
    account: String,
    room: String,
    transaction: Transaction,
    give_up: Time,
    /// The server gave it this id.
    event: Option<String>,
    /// Answers of `/sync` since then.
    answers: u8,
}

/// Without the text and the room.
impl fmt::Debug for Outgoing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = f.debug_struct("Outgoing");
        shown
            .field("id", &self.id)
            .field("sending", &self.sending)
            .finish_non_exhaustive()
    }
}

/// The server has this message now, so the users of plain Mumble can get theirs.
#[derive(Clone, PartialEq, Eq)]
pub struct Stored {
    pub id: SendId,
    pub conversation: Conversation,
    pub text: String,
}

impl fmt::Debug for Stored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stored")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// A message to show. All text is plain, and none of it is trusted.
#[derive(Clone, PartialEq, Eq)]
pub struct Line {
    pub id: String,
    /// Milliseconds since 1970, as the server says.
    pub at: u64,
    /// The user in Matrix, if it is known who it is.
    pub user: Option<String>,
    pub name: Option<String>,
    pub is_ours: bool,
    /// `None` if it was deleted.
    pub text: Option<String>,
    /// A picture or something else. Its name is not in the text.
    pub file: Option<Attachment>,
    /// There was more, and it is left out.
    pub is_cut: bool,
    pub is_edited: bool,
    pub reply_to: Option<String>,
}

impl fmt::Debug for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Line(..)")
    }
}

/// Of each kind there is one request at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Token,
    Access,
    Sync,
    Page,
    Read,
    Send,
}

impl Request {
    fn kind(&self) -> Kind {
        match self {
            Self::Token { .. } => Kind::Token,
            Self::Access { .. } => Kind::Access,
            Self::Sync { .. } => Kind::Sync,
            Self::Page { .. } => Kind::Page,
            Self::Read { .. } => Kind::Read,
            Self::Send { .. } => Kind::Send,
        }
    }
}

/// When to try again.
#[derive(Debug, Clone, Copy, Default)]
struct Wait {
    until: Time,
    failures: u32,
}

struct Place {
    conversation: Conversation,
    room: Room,
    /// **Only a yes of the server makes it true.** Without it nothing of the room is asked for, kept, counted or
    /// shown.
    is_allowed: bool,
    /// The user wants to see older messages.
    wants_older: bool,
}

/// What we may read, as far as it is asked.
#[derive(Default)]
struct Access {
    /// Something changed, or it is a long time ago.
    is_old: bool,
    asked: Time,
    /// Still to ask.
    questions: VecDeque<Vec<u32>>,
}

pub struct Chat {
    /// Ours in Mumble.
    name: String,
    login: Option<Login>,
    needs_token: bool,
    /// A strange room came while the token was asked. The answer can be from before that room.
    needs_another: bool,
    /// The last token was refused, and nothing worked since then.
    is_doubtful: bool,
    asked_token: Option<Time>,
    stop: Option<Stop>,
    is_working: bool,
    /// The channels that Mumble shows now.
    channels: BTreeSet<u32>,
    /// By the id of the room.
    places: BTreeMap<String, Place>,
    access: Access,
    /// Where the next `/sync` goes on.
    since: Option<String>,
    /// The rooms of which that is true.
    synced: BTreeSet<String>,
    /// Rooms that the server spoke of and we do not know. **It always speaks of some**, for example the one with the
    /// pictures of the companions, so each one only counts once.
    strangers: BTreeSet<String>,
    /// Channels without a room, and how often we asked for that.
    roomless: BTreeMap<u32, u8>,
    names: BTreeMap<String, String>,
    open: Option<Conversation>,
    outgoing: Vec<Outgoing>,
    sent: u64,
    told: Option<Time>,
    /// The last read positions that left. One without an answer can still arrive, and take the server back, also after
    /// the room was gone for a while.
    positions: VecDeque<String>,
    closes: bool,
    tickets: u64,
    asked: BTreeMap<Kind, (Ticket, Request)>,
    /// Good answers that came while the rights are asked. They wait for that.
    early: Vec<(Request, Vec<u8>)>,
    waits: BTreeMap<Kind, Wait>,
    changed: BTreeSet<Conversation>,
    stored: Vec<Stored>,
}

impl fmt::Debug for Chat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = f.debug_struct("Chat");
        shown
            .field("state", &self.state())
            .field("rooms", &self.places.len())
            .finish_non_exhaustive()
    }
}

impl Chat {
    /// `name` is the one of the user in Mumble.
    pub fn new(name: String) -> Self {
        Self {
            name,
            login: None,
            needs_token: true,
            needs_another: false,
            is_doubtful: false,
            asked_token: None,
            stop: None,
            is_working: false,
            channels: BTreeSet::new(),
            places: BTreeMap::new(),
            access: Access::default(),
            since: None,
            synced: BTreeSet::new(),
            strangers: BTreeSet::new(),
            roomless: BTreeMap::new(),
            names: BTreeMap::new(),
            open: None,
            outgoing: Vec::new(),
            sent: 0,
            told: None,
            positions: VecDeque::new(),
            closes: false,
            tickets: 0,
            asked: BTreeMap::new(),
            early: Vec::new(),
            waits: BTreeMap::new(),
            changed: BTreeSet::new(),
            stored: Vec::new(),
        }
    }
}

/// What the user and his voice connection do.
impl Chat {
    /// The channels that Mumble shows. Only those are asked for: the server answers nothing at all if one of them
    /// does not exist.
    pub fn set_channels(&mut self, channels: BTreeSet<u32>) {
        if channels != self.channels {
            let mut before = mem::replace(&mut self.channels, channels);
            self.channels.remove(&ROOT);
            before.retain(|channel| !self.channels.contains(channel));
            self.forget_rooms(&before);
            let channels = &self.channels;
            self.roomless
                .retain(|channel, _| channels.contains(channel));
            self.look_for_rooms();
            self.ask_access();
        }
    }

    /// These channels are gone. If one of the numbers comes back, it can be another channel with a room of its own, so
    /// the server has to say that again.
    fn forget_rooms(&mut self, gone: &BTreeSet<u32>) {
        let is_gone =
            |place: &Place| channel(&place.conversation).is_some_and(|it| gone.contains(&it));
        let places = self.places.iter().filter(|(_, place)| is_gone(place));
        let places: Vec<_> = places.map(|(room, _)| room.clone()).collect();
        for room in places {
            self.synced.remove(&room);
            let place = self.places.remove(&room);
            self.changed.extend(place.map(|place| place.conversation));
        }
        // An answer that is on its way can still have the old rooms.
        if !gone.is_empty() && self.asked.remove(&Kind::Token).is_some() {
            (self.needs_token, self.asked_token) = (true, None);
        }
        if let Some(login) = &mut self.login {
            login.channels.retain(|channel, _| !gone.contains(channel));
        }
        self.keep_from_others();
    }

    /// The rights can be others now: the server said so, or the user went to another channel. Until the answer
    /// nothing new comes in.
    pub fn ask_access(&mut self) {
        self.check_access();
        self.stop_reading();
    }

    /// The rights can be others now, but probably they are not. Nothing new comes in until the answer here either, but
    /// what is on its way is not asked for a second time: at the start that is the whole history.
    pub fn check_access(&mut self) {
        self.access.is_old = true;
        self.access.questions.clear();
        self.asked.remove(&Kind::Access);
    }

    /// The rights are known. What came or still comes for other rooms than the ones that we may read now is not for us.
    fn end_check(&mut self, now: Time) {
        if self.asks_access() {
            return;
        }
        let rooms: Vec<String> = self.allowed().map(|(id, _)| id.clone()).collect();
        let is_other = |request: &Request| match request {
            Request::Sync { rooms: of, .. } => *of != rooms,
            Request::Page { room, .. } => !rooms.contains(room),
            _ => false,
        };
        self.asked.retain(|_, (_, request)| !is_other(request));
        let mut early = mem::take(&mut self.early);
        early.retain(|(request, _)| !is_other(request));
        for (request, body) in early {
            self.read_answer(now, &request, &body);
        }
    }

    /// What comes in while we do not know what we may read is not for us.
    fn stop_reading(&mut self) {
        self.early.clear();
        self.asked.remove(&Kind::Sync);
        self.asked.remove(&Kind::Page);
    }

    /// Nobody waits for the rights any more. If they were not here yet, they have to be asked again, and until then what
    /// waits for them is not for us.
    fn give_up_access(&mut self) {
        if self.asks_access() {
            self.ask_access();
        }
    }

    fn asks_access(&self) -> bool {
        self.access.is_old
            || !self.access.questions.is_empty()
            || self.asked.contains_key(&Kind::Access)
    }

    /// A message that came through the WebSocket of the server.
    pub fn on_push(&mut self, message: &str) {
        if answers::changes_access(message) {
            self.ask_access();
        }
    }

    /// Tries again after [`State::Stopped`], or at once.
    pub fn retry(&mut self) {
        self.waits.clear();
        if self.stop.take().is_some() {
            self.needs_token = true;
            self.asked_token = None;
            self.is_doubtful = false;
        }
    }

    /// What the user looks at.
    pub fn open(&mut self, conversation: Option<Conversation>) {
        let old = mem::replace(&mut self.open, conversation);
        if let Some(old) = old.filter(|old| self.open.as_ref() != Some(old))
            && let Some(place) = self.place_mut(&old)
        {
            place.room.trim(false);
            self.changed.insert(old);
        }
    }

    /// The user scrolled to the start of what is there.
    pub fn older(&mut self, conversation: &Conversation) {
        let Some(place) = self.place_mut(conversation) else {
            return;
        };
        let before = place.wants_older;
        place.wants_older = place.room.older().is_some();
        if place.wants_older != before {
            self.changed.insert(conversation.clone());
        }
    }

    /// The user saw this message, and with it all before it.
    pub fn read(&mut self, conversation: &Conversation, id: &str) {
        let Some(place) = self.place_mut(conversation) else {
            return;
        };
        place.room.read(id);
        self.changed.insert(conversation.clone());
    }

    /// The program ends. From now on only the read positions leave, without a pause between them.
    pub fn close(&mut self) {
        self.closes = true;
        self.give_up_access();
        self.asked.retain(|kind, _| *kind == Kind::Read);
    }

    /// `transaction` has to be another one each time.
    pub fn send(
        &mut self,
        now: Time,
        conversation: Conversation,
        text: &str,
        transaction: Transaction,
    ) -> Result<SendId, NotSent> {
        let text = text.trim();
        if text.is_empty() {
            return Err(NotSent::Empty);
        }
        if text.len() > MAX_TEXT {
            return Err(NotSent::TooLong);
        }
        if self.outgoing.len() >= MAX_OUTGOING {
            return Err(NotSent::TooMany);
        }
        let mut allowed = self.allowed();
        let place = allowed.find(|(_, place)| place.conversation == conversation);
        let (Some((room, _)), Some(login)) = (place, &self.login) else {
            return Err(NotSent::NoRoom);
        };
        let (room, account) = (room.clone(), login.user.clone());
        drop(allowed);
        self.sent += 1;
        let id = SendId(self.sent);
        self.changed.insert(conversation.clone());
        self.outgoing.push(Outgoing {
            id,
            conversation,
            text: text.to_owned(),
            sending: Sending::Waits,
            account,
            room,
            transaction,
            give_up: now + PATIENCE,
            event: None,
            answers: 0,
        });
        Ok(id)
    }

    /// Once more, after [`Sending::Failed`]. It is the same message for the server, so it never gets there twice.
    /// After [`NotSent::Moved`] it only goes if its own account and room are back.
    pub fn send_again(&mut self, now: Time, id: SendId) {
        let mut failed = self.outgoing.iter_mut();
        let failed = failed.find(|it| it.id == id && matches!(it.sending, Sending::Failed(_)));
        if let Some(message) = failed {
            message.sending = Sending::Waits;
            message.give_up = now + PATIENCE;
            self.changed.insert(message.conversation.clone());
            self.keep_from_others();
        }
    }

    /// Takes a message away that did not leave.
    pub fn take_back(&mut self, id: SendId) -> Option<Outgoing> {
        let is_it = |it: &Outgoing| it.id == id && matches!(it.sending, Sending::Failed(_));
        let place = self.outgoing.iter().position(is_it)?;
        let message = self.outgoing.remove(place);
        self.changed.insert(message.conversation.clone());
        Some(message)
    }
}

/// What there is to see.
impl Chat {
    pub fn state(&self) -> State {
        // A message of ours says for itself how it goes, and what is here is not older because of it.
        let fails = |(kind, wait): (&Kind, &Wait)| {
            wait.failures > 0 && matches!(kind, Kind::Token | Kind::Access | Kind::Sync)
        };
        match self.stop {
            Some(stop) => State::Stopped(stop),
            None if self.waits.iter().any(fails) => State::Fails,
            None if self.is_working => State::Works,
            None => State::Starts,
        }
    }

    /// For the header of a request to Matrix. Never write it down.
    pub fn token(&self) -> Option<&str> {
        self.login.as_ref().map(|login| login.token.as_str())
    }

    /// Who we are on this server. If that changes, nothing of the account before is here any more.
    pub fn account(&self) -> Option<&str> {
        self.login.as_ref().map(|login| login.user.as_str())
    }

    pub fn conversations(&self) -> impl Iterator<Item = &Conversation> {
        let allowed = self.places.values().filter(|place| place.is_allowed);
        allowed.map(|place| &place.conversation)
    }

    pub fn unread(&self, conversation: &Conversation) -> Unread {
        let place = self.place(conversation);
        place.map(|place| place.room.unread()).unwrap_or_default()
    }

    /// The oldest first.
    pub fn lines(&self, conversation: &Conversation) -> Vec<Line> {
        let Some((place, login)) = self.place(conversation).zip(self.login.as_ref()) else {
            return Vec::new();
        };
        let line = |(entry, text): (&Entry, Option<(&Plain, bool)>)| {
            let (text, file, reply_to) = match &entry.what {
                What::Deleted => (None, None, None),
                What::Message { file, reply_to, .. } => {
                    // Whoever puts words in the place of a file takes the file back.
                    let is_edited = text.is_some_and(|(_, is_edited)| is_edited);
                    let file = file.clone().filter(|_| !is_edited);
                    (text, file, reply_to.clone())
                }
                _ => return None,
            };
            let user = entry.author.user.clone();
            let name = user.as_ref().and_then(|user| self.names.get(user));
            Some(Line {
                id: entry.id.clone(),
                at: entry.at,
                name: entry.author.name.clone().or_else(|| name.cloned()),
                is_ours: user.as_deref() == Some(&login.user),
                user,
                text: text.map(|(text, _)| text.text.clone()),
                file,
                is_cut: text.is_some_and(|(text, _)| text.cut),
                is_edited: text.is_some_and(|(_, is_edited)| is_edited),
                reply_to,
            })
        };
        place.room.texts().into_iter().filter_map(line).collect()
    }

    pub fn has_older(&self, conversation: &Conversation) -> bool {
        self.place(conversation)
            .is_some_and(|place| place.room.has_older())
    }

    /// Nothing was written before the first of [`Chat::lines`]. Without older ones and without this, they are lost.
    pub fn begins_here(&self, conversation: &Conversation) -> bool {
        self.place(conversation)
            .is_some_and(|place| place.room.is_whole())
    }

    /// After [`Chat::older`], until they are here.
    pub fn waits_for_older(&self, conversation: &Conversation) -> bool {
        self.place(conversation)
            .is_some_and(|place| place.wants_older && place.room.has_older())
    }

    /// The id of the last of [`Chat::lines`], also of a conversation that nobody looks at.
    pub fn newest(&self, conversation: &Conversation) -> Option<&str> {
        let place = self.place(conversation)?;
        let is_shown = |entry: &&Entry| matches!(entry.what, What::Deleted | What::Message { .. });
        let newest = place.room.entries().filter(is_shown).last();
        newest.map(|entry| entry.id.as_str())
    }

    pub fn outgoing(&self) -> &[Outgoing] {
        &self.outgoing
    }

    /// The conversations that look different since the last time.
    pub fn take_changed(&mut self) -> BTreeSet<Conversation> {
        mem::take(&mut self.changed)
    }

    /// Each message once, when the server has it. **Take these before the next answer goes in**: that one can say that
    /// the place of a conversation is another one now, and then the text would go to whoever is there.
    pub fn take_stored(&mut self) -> Vec<Stored> {
        mem::take(&mut self.stored)
    }

    fn place(&self, conversation: &Conversation) -> Option<&Place> {
        let mut allowed = self.places.values().filter(|place| place.is_allowed);
        allowed.find(|place| place.conversation == *conversation)
    }

    fn place_mut(&mut self, conversation: &Conversation) -> Option<&mut Place> {
        let mut allowed = self.places.values_mut().filter(|place| place.is_allowed);
        allowed.find(|place| place.conversation == *conversation)
    }
}

/// The questions.
impl Chat {
    /// What to ask now. Call it until there is nothing more, after each answer, after everything that the user does,
    /// and at [`Chat::wake_at`].
    pub fn next(&mut self, now: Time) -> Option<(Ticket, Request)> {
        if self.stop.is_some() {
            return None;
        }
        self.give_up(now);
        let request = self.wanted(now)?;
        self.tickets += 1;
        let ticket = Ticket(self.tickets);
        self.asked.insert(request.kind(), (ticket, request.clone()));
        Some((ticket, request))
    }

    /// When there can be something to ask without anything else happening.
    pub fn wake_at(&self, now: Time) -> Option<Time> {
        let waits = self.waits.values().map(|wait| wait.until);
        let told = self.told.map(|told| told + TELL);
        let token = self.asked_token.map(|asked| asked + TOKEN);
        let access = (!self.places.is_empty()).then_some(self.access.asked + ACCESS);
        let messages = self
            .outgoing
            .iter()
            .filter(|it| it.sending == Sending::Waits);
        let messages = messages.map(|it| it.give_up);
        let times = waits
            .chain([told, token, access].into_iter().flatten())
            .chain(messages);
        times
            .filter(|time| *time > now && self.stop.is_none())
            .min()
    }

    fn can_ask(&self, kind: Kind, now: Time) -> bool {
        let waits = self.waits.get(&kind).is_some_and(|wait| wait.until > now);
        !waits && !self.asked.contains_key(&kind)
    }

    fn wanted(&mut self, now: Time) -> Option<Request> {
        let is_soon = self.asked_token.is_some_and(|asked| now < asked + TOKEN);
        let needs_now = self.login.is_none() || self.needs_token && self.is_doubtful;
        if self.needs_token
            && !self.closes
            && (needs_now || !is_soon)
            && self.can_ask(Kind::Token, now)
        {
            self.asked_token = Some(now);
            let name = self.name.clone();
            return Some(Request::Token { name });
        }
        if needs_now {
            return None;
        }
        if self.can_ask(Kind::Read, now)
            && (self.closes || self.told.is_none_or(|told| now >= told + TELL))
        {
            let mut places = self.allowed();
            let news = places.find_map(|(id, place)| Some((id, place.room.to_tell()?)));
            let news = news.map(|(room, event)| (room.clone(), event.to_owned()));
            drop(places);
            if let Some((room, event)) = news {
                self.told = Some(now);
                self.positions.retain(|told| *told != event);
                self.positions.push_back(event.clone());
                if self.positions.len() > MAX_POSITIONS {
                    self.positions.pop_front();
                }
                return Some(Request::Read { room, event });
            }
        }
        if self.closes {
            return None;
        }
        if let Some(request) = self.access(now) {
            return Some(request);
        }
        self.end_check(now);
        self.page(now)
            .or_else(|| self.sync(now))
            .or_else(|| self.message(now))
    }

    fn allowed(&self) -> impl Iterator<Item = (&String, &Place)> {
        self.places.iter().filter(|(_, place)| place.is_allowed)
    }

    fn access(&mut self, now: Time) -> Option<Request> {
        let is_known = !self.access.is_old && now < self.access.asked + ACCESS;
        if !is_known {
            let channels = self
                .places
                .values()
                .filter_map(|place| channel(&place.conversation));
            let (channels, hidden): (Vec<u32>, Vec<u32>) =
                channels.partition(|channel| self.channels.contains(channel));
            for channel in hidden {
                self.allow(channel, false);
            }
            self.access = Access {
                is_old: false,
                asked: now,
                questions: channels.chunks(CHANNELS).map(<[u32]>::to_vec).collect(),
            };
        }
        if !self.can_ask(Kind::Access, now) {
            return None;
        }
        let channels = self.access.questions.pop_front()?;
        Some(Request::Access { channels })
    }

    fn page(&mut self, now: Time) -> Option<Request> {
        if self.asks_access() || !self.can_ask(Kind::Page, now) {
            return None;
        }
        // First what somebody waits for.
        let wanted = self.allowed().filter(|(_, place)| place.wants_older);
        let wanted = wanted.map(|(id, place)| (id, place.room.older()));
        let lost = self.allowed().map(|(id, place)| (id, place.room.search()));
        let (room, from) = wanted
            .chain(lost)
            .find_map(|(id, from)| Some((id, from?)))?;
        Some(Request::Page {
            room: room.clone(),
            from: from.to_owned(),
        })
    }

    fn sync(&mut self, now: Time) -> Option<Request> {
        if self.asks_access() || !self.can_ask(Kind::Sync, now) {
            return None;
        }
        let rooms: Vec<String> = self.allowed().map(|(id, _)| id.clone()).collect();
        if rooms.is_empty() {
            return None;
        }
        // From a room that is new here we need more than what comes after that.
        let is_known = rooms.iter().all(|room| self.synced.contains(room));
        let since = self.since.clone().filter(|_| is_known);
        Some(Request::Sync {
            wait: if since.is_some() {
                POLL
            } else {
                Duration::ZERO
            },
            since,
            rooms,
        })
    }

    /// One after the other, so they get there in the order in which they were written.
    fn message(&mut self, now: Time) -> Option<Request> {
        if !self.can_ask(Kind::Send, now) {
            return None;
        }
        let waiting = self
            .outgoing
            .iter()
            .filter(|it| it.sending == Sending::Waits);
        let mut waiting = waiting.filter_map(|it| {
            self.places.get(&it.room).filter(|place| place.is_allowed)?;
            Some(Request::Send {
                room: it.room.clone(),
                text: it.text.clone(),
                transaction: it.transaction.clone(),
            })
        });
        waiting.next()
    }

    fn give_up(&mut self, now: Time) {
        for message in &mut self.outgoing {
            if message.sending == Sending::Waits && message.give_up <= now {
                message.sending = Sending::Failed(NotSent::TooLate);
                self.changed.insert(message.conversation.clone());
            }
        }
    }
}

/// The answers.
impl Chat {
    /// There was no answer: no connection, a time-out, or one that was too long.
    pub fn on_failure(&mut self, now: Time, ticket: Ticket) {
        if let Some(request) = self.take(ticket) {
            self.again(now, &request, None);
        }
    }

    /// `status` is the number of HTTP. A redirect is an error too: it would lead to somebody else.
    pub fn on_answer(&mut self, now: Time, ticket: Ticket, status: u16, body: &[u8]) {
        self.take_answer(now, ticket, status, body);
        // It can be the last one about the rights. This cannot wait for the next question: another answer can come first.
        self.end_check(now);
    }

    fn take_answer(&mut self, now: Time, ticket: Ticket, status: u16, body: &[u8]) {
        let Some(request) = self.take(ticket) else {
            return;
        };
        if status != 200 || body.len() > request.longest() {
            return self.on_refusal(now, request, status, body);
        }
        let is_reading = matches!(request, Request::Sync { .. } | Request::Page { .. });
        if is_reading && self.asks_access() {
            self.early.push((request, body.to_vec()));
            return;
        }
        self.read_answer(now, &request, body);
    }

    fn read_answer(&mut self, now: Time, request: &Request, body: &[u8]) {
        let read = match request {
            Request::Token { .. } => self.on_token(body),
            Request::Access { channels } => self.on_access(channels, body),
            Request::Sync { rooms, since, .. } => self.on_sync(rooms, since.is_none(), body),
            Request::Page { room, from } => self.on_page(room, from, body),
            Request::Read { room, event } => {
                if let Some(place) = self.places.get_mut(room) {
                    place.room.told(event);
                }
                Ok(())
            }
            Request::Send { transaction, .. } => self.on_stored(transaction, body),
        };
        match read {
            Ok(()) => {
                self.waits.remove(&request.kind());
                self.is_working |= matches!(request, Request::Sync { .. });
            }
            Err(Shape) => self.again(now, request, None),
        }
    }

    /// `None` if nobody waits for this answer any more.
    fn take(&mut self, ticket: Ticket) -> Option<Request> {
        let kind = self
            .asked
            .iter()
            .find(|(_, (asked, _))| *asked == ticket)
            .map(|(kind, _)| *kind)?;
        self.asked.remove(&kind).map(|(_, request)| request)
    }

    /// `wish` is how long the server wants to hear nothing.
    fn again(&mut self, now: Time, request: &Request, wish: Option<Duration>) {
        if let Request::Access { channels } = request {
            self.access.questions.push_front(channels.clone());
        }
        let wait = self.waits.entry(request.kind()).or_default();
        let usual = AGAIN * (1 << wait.failures.min(6));
        let time = wish.map_or(usual.min(LONGEST_AGAIN), |wish| {
            wish.clamp(AGAIN, LONGEST_WISH)
        });
        wait.failures += 1;
        wait.until = now + time;
    }

    fn on_refusal(&mut self, now: Time, request: Request, status: u16, body: &[u8]) {
        let refusal = Refusal::parse(body);
        if status == 429 {
            return self.again(now, &request, refusal.retry_after);
        }
        match &request {
            Request::Token { .. } => {
                self.stop = match status {
                    401 | 403 => Some(Stop::NotKnown),
                    404 => Some(Stop::NoChat),
                    409 => Some(Stop::NameTaken),
                    _ => None,
                };
                if self.stop.is_none() {
                    self.again(now, &request, None);
                }
            }
            // It says so when one of the channels does not exist.
            Request::Access { channels } if status == 500 => self.on_no_access(channels),
            Request::Access { channels } if (400..500).contains(&status) => {
                for channel in channels {
                    self.allow(*channel, false);
                }
            }
            _ if status == 401 || refusal.is_unknown_token => {
                if mem::replace(&mut self.is_doubtful, true) {
                    self.stop = Some(Stop::TokenRefused);
                }
                self.needs_token = true;
                self.give_up_access();
                self.asked.clear();
            }
            // The server will not change its mind.
            Request::Read { room, event } if (400..500).contains(&status) => {
                if let Some(place) = self.places.get_mut(room) {
                    place.room.refuse(event.clone());
                }
            }
            Request::Send { transaction, .. } if (400..500).contains(&status) => {
                let mut messages = self.outgoing.iter_mut();
                if let Some(message) = messages.find(|it| it.transaction == *transaction) {
                    message.sending = Sending::Failed(NotSent::Refused);
                    self.changed.insert(message.conversation.clone());
                }
            }
            Request::Page { room, from } if (400..500).contains(&status) => {
                if let Some(place) = self.places.get_mut(room)
                    && place.room.older() == Some(from)
                {
                    place.wants_older = false;
                    place.room.lose_older(from);
                    self.changed.insert(place.conversation.clone());
                }
            }
            _ => return self.again(now, &request, None),
        }
        // It is answered, whatever we think of that.
        if self.stop.is_some() || !matches!(request, Request::Token { .. }) {
            self.waits.remove(&request.kind());
        }
    }

    fn on_token(&mut self, body: &[u8]) -> Result<(), Shape> {
        let login = Login::parse(body)?;
        let is_same = self.account() == Some(&login.user);
        // Also those that go now.
        let before = self.places.values();
        self.changed
            .extend(before.map(|place| place.conversation.clone()));
        if !is_same {
            self.places.clear();
            self.names.clear();
            self.since = None;
            self.synced.clear();
            self.asked.clear();
            self.positions.clear();
        }
        let channels = login
            .channels
            .iter()
            .filter(|(channel, _)| **channel != ROOT);
        let channels = channels.map(|(channel, room)| (room, Conversation::Channel(*channel)));
        let direct = login.direct.iter();
        let direct = direct.map(|(user, room)| (room, Conversation::Direct(user.clone())));
        let mut places = BTreeMap::new();
        for (id, conversation) in channels.chain(direct) {
            let old = self
                .places
                .remove(id)
                .filter(|old| old.conversation == conversation);
            if old.is_none() {
                // It is empty, so the next answer has to begin at the start.
                self.synced.remove(id);
            }
            let place = old.unwrap_or_else(|| Place {
                room: Room::new(is_same),
                // Only the two of them are in there, so nobody has to ask.
                is_allowed: channel(&conversation).is_none(),
                conversation,
                wants_older: false,
            });
            places.insert(id.clone(), place);
        }
        self.places = places;
        self.changed
            .extend(self.places.values().map(|place| place.conversation.clone()));
        let places = &self.places;
        self.synced.retain(|room| places.contains_key(room));
        self.add_names(login.names.clone());
        self.login = Some(login);
        self.needs_token = mem::take(&mut self.needs_another);
        // If one of them goes, it is strange once more.
        self.strangers
            .retain(|room| !self.places.contains_key(room));
        self.keep_from_others();
        self.look_for_rooms();
        self.ask_access();
        Ok(())
    }

    /// What was written for another account or another room stays here, until the user does something with it.
    fn keep_from_others(&mut self) {
        let Some(login) = &self.login else { return };
        let places = &self.places;
        let is_moved = |it: &Outgoing| is_moved(it, login, places);
        // The server has these. Nobody waits for them in the other place.
        self.outgoing
            .retain(|it| it.sending != Sending::Stored || !is_moved(it));
        for message in self.outgoing.iter_mut().filter(|it| is_moved(it)) {
            message.sending = Sending::Failed(NotSent::Moved);
            self.changed.insert(message.conversation.clone());
            // Its answer would speak of a place that we left.
            self.asked.retain(|_, (_, request)| {
                !matches!(request, Request::Send { transaction, .. } if *transaction == message.transaction)
            });
        }
    }

    /// A channel that is new in Mumble gets its room a moment later.
    fn look_for_rooms(&mut self) {
        let Some(login) = &self.login else { return };
        for channel in &self.channels {
            if login.channels.contains_key(channel) || self.roomless.len() >= MAX_STRANGE {
                continue;
            }
            let tries = self.roomless.entry(*channel).or_default();
            if *tries < ROOM_TRIES {
                *tries += 1;
                self.needs_token = true;
            }
        }
    }

    fn on_access(&mut self, asked: &[u32], body: &[u8]) -> Result<(), Shape> {
        // An answer that nobody can read is a no.
        let readable = answers::readable(body).unwrap_or_default();
        for channel in asked {
            self.allow(*channel, readable.contains(channel));
        }
        Ok(())
    }

    /// One channel that does not exist spoils the answer for all others. So this asks for each half apart, until
    /// only that one is left.
    fn on_no_access(&mut self, asked: &[u32]) {
        if let [channel] = asked {
            return self.allow(*channel, false);
        }
        let (one, other) = asked.split_at(asked.len() / 2);
        self.access.questions.extend([one.to_vec(), other.to_vec()]);
    }

    fn allow(&mut self, wanted: u32, is_allowed: bool) {
        let places = self.places.iter_mut();
        for (id, place) in places.filter(|(_, place)| channel(&place.conversation) == Some(wanted))
        {
            if place.is_allowed && !is_allowed {
                place.room.empty();
                self.synced.remove(id);
            }
            if place.is_allowed != is_allowed {
                place.is_allowed = is_allowed;
                self.changed.insert(place.conversation.clone());
            }
        }
    }

    fn on_sync(&mut self, asked: &[String], is_first: bool, body: &[u8]) -> Result<(), Shape> {
        let Some(login) = &self.login else {
            return Ok(());
        };
        let us = login.user.clone();
        let is_wanted = |id: &str| {
            let is_allowed = self.places.get(id).is_some_and(|place| place.is_allowed);
            // News for a room that was emptied in the meantime begins after what it lost.
            let has_rest = is_first || self.synced.contains(id);
            is_allowed && has_rest && asked.iter().any(|room| room == id)
        };
        let (sync, others) = Sync::parse(body, &login.bot, is_wanted)?;
        self.is_doubtful = false;
        for place in self.places.values_mut() {
            place.room.settle();
        }
        for (id, news) in sync.rooms {
            self.on_room(&id, news, is_first, &us);
        }
        for place in self.places.values_mut() {
            place.room.compare(&self.positions);
        }
        if is_first {
            // Of the others nothing was read. If we may read one again later, it needs all of it.
            let read = self.allowed().map(|(id, _)| id);
            self.synced = read.filter(|id| asked.contains(id)).cloned().collect();
        }
        self.since = Some(sync.next);
        for id in others {
            let is_strange = !self.places.contains_key(&id) && self.strangers.len() < MAX_STRANGE;
            if is_strange && self.strangers.insert(id) {
                self.needs_another |= self.asked.contains_key(&Kind::Token);
                self.needs_token = true;
            }
        }
        self.forget();
        // What the server stored and never shows would stay here for good.
        self.outgoing.retain_mut(|message| {
            message.answers += u8::from(message.sending == Sending::Stored);
            message.answers < 3
        });
        Ok(())
    }

    fn on_room(&mut self, id: &str, mut news: RoomNews, is_first: bool, us: &str) {
        let mut names = mem::take(&mut news.names);
        names.extend(
            news.events
                .iter_mut()
                .filter_map(|event| event.renames.take()),
        );
        self.add_names(names);
        for event in &mut news.events {
            if self.arrives(id, event) && event.transaction.is_none() {
                // The server did not say it, but we know that it is one that we sent.
                event.transaction = Some(String::new());
            }
        }
        let Some(place) = self.places.get_mut(id) else {
            return;
        };
        let is_open = self.open.as_ref() == Some(&place.conversation);
        place.room.on_news(news, is_first, us, is_open);
        self.changed.insert(place.conversation.clone());
    }

    /// A message is among the others now. If it is ours, it does not wait any more. Whether it was one that waited.
    fn arrives(&mut self, room: &str, event: &Event) -> bool {
        let Some(login) = &self.login else {
            return false;
        };
        // One that was for somebody else stays, or the users of plain Mumble who are here now would get it.
        let is_it = |it: &Outgoing| {
            let is_same = it.event.as_deref() == Some(&event.id)
                || (event.transaction.as_deref()).is_some_and(|name| it.transaction.is(name));
            // Others can write any transaction into theirs.
            let is_ours = it.room == room && event.author.user.as_deref() == Some(&it.account);
            is_same && is_ours && !is_moved(it, login, &self.places)
        };
        let Some(place) = self.outgoing.iter().position(is_it) else {
            return false;
        };
        let message = self.outgoing.remove(place);
        self.waits.remove(&Kind::Send);
        // It can be here before the answer that says that the server has it.
        if message.sending != Sending::Stored {
            self.stored.push(Stored {
                id: message.id,
                conversation: message.conversation,
                text: message.text,
            });
        }
        true
    }

    fn on_stored(&mut self, transaction: &Transaction, body: &[u8]) -> Result<(), Shape> {
        let id = answers::stored(body)?;
        let is_here = self.places.values().any(|place| place.room.has(&id));
        let mut messages = self.outgoing.iter_mut();
        if let Some(message) = messages.find(|it| it.transaction == *transaction) {
            message.sending = Sending::Stored;
            message.event = Some(id);
            self.changed.insert(message.conversation.clone());
            self.stored.push(Stored {
                id: message.id,
                conversation: message.conversation.clone(),
                text: message.text.clone(),
            });
            if is_here {
                self.outgoing.retain(|it| it.transaction != *transaction);
            }
        }
        Ok(())
    }

    fn on_page(&mut self, id: &str, from: &str, body: &[u8]) -> Result<(), Shape> {
        let Some(login) = &self.login else {
            return Ok(());
        };
        let us = login.user.clone();
        let mut page = Page::parse(body, &login.bot)?;
        self.is_doubtful = false;
        let mut names = mem::take(&mut page.names);
        names.extend(
            page.events
                .iter_mut()
                .filter_map(|event| event.renames.take()),
        );
        // These are older than what we have.
        names.retain(|(user, _)| !self.names.contains_key(user));
        self.add_names(names);
        if let Some(place) = self.places.get_mut(id).filter(|place| place.is_allowed) {
            place.wants_older = false;
            place.room.on_page(page, from, &us);
            place.room.compare(&self.positions);
            place
                .room
                .trim(self.open.as_ref() == Some(&place.conversation));
            self.changed.insert(place.conversation.clone());
        }
        self.forget();
        Ok(())
    }

    fn add_names(&mut self, names: Vec<(String, String)>) {
        for (user, name) in names {
            if self.names.len() < MAX_NAMES || self.names.contains_key(&user) {
                self.names.insert(user, name);
            }
        }
    }

    /// Lets go of the oldest texts of the largest rooms, until all of it fits.
    fn forget(&mut self) {
        // What the user looks at goes last.
        let is_hidden = |place: &Place| self.open.as_ref() != Some(&place.conversation);
        let mut sizes: Vec<(bool, usize, &String)> = self
            .places
            .iter()
            .map(|(id, place)| (is_hidden(place), place.room.bytes(), id))
            .collect();
        let mut over = sizes
            .iter()
            .map(|(_, bytes, _)| bytes)
            .sum::<usize>()
            .saturating_sub(MAX_BYTES);
        if over == 0 {
            return;
        }
        sizes.sort_unstable();
        let largest: Vec<_> = sizes
            .into_iter()
            .rev()
            .map(|(_, bytes, id)| (bytes, id.clone()))
            .collect();
        for (bytes, id) in largest {
            if let Some(place) = self.places.get_mut(&id).filter(|_| over > 0) {
                place.room.forget(over);
                over = over.saturating_sub(bytes);
                self.changed.insert(place.conversation.clone());
            }
        }
    }
}

/// It was written for another account, or its room does not belong to its conversation any more.
fn is_moved(message: &Outgoing, login: &Login, places: &BTreeMap<String, Place>) -> bool {
    let place = places.get(&message.room);
    message.account != login.user
        || place.is_none_or(|place| place.conversation != message.conversation)
}

fn channel(conversation: &Conversation) -> Option<u32> {
    match conversation {
        Conversation::Channel(channel) => Some(*channel),
        Conversation::Direct(_) => None,
    }
}
