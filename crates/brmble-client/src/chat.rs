//! The chat of a Brmble server: what `brmble-chat` decides, with a real connection.
//!
//! One thread does all of it, `brmble-chat`, at normal priority. It shares no lock with voice. The calls of [`Chat`]
//! only leave a note for that thread, so whoever makes one never waits for the network or for a long answer.
//!
//! **A [`Chat`] has one account and one certificate, its whole life.** If the server gives us another account, or if it
//! has another certificate and the user says that it is right, the next one starts with nothing.
//!
//! **Nothing goes to the disk and nothing to a log.** The token of the server never leaves this module, and `Debug`
//! shows no text.

mod http;
mod socket;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::pin::pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

pub use brmble_chat::{
    Api, Attached, Attachment, Conversation, Line, MAX_TEXT, NotSent, Sending, State, Stop, Unread,
};
use brmble_chat::{Chat as Core, Request, SendId, Ticket, Transaction};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::sleep;

use crate::{Clock, Fingerprint, Identity};
use http::{Answer, Failure, Host, SharedHost};
use socket::SocketNews;

/// How long the last read positions may take when the chat ends.
const LAST_WORDS: Duration = Duration::from_secs(2);
/// News of the WebSocket that wait. After that the server has to wait.
const SOCKET_NEWS: usize = 16;

/// What a [`Chat`] starts with.
#[derive(Clone)]
pub struct ChatConfig {
    /// From the welcome text, with [`Api::from_welcome`]. It is always the host of the Mumble server.
    pub api: Api,
    /// The same as in Mumble, or the server does not know who we are.
    pub identity: Identity,
    /// Our name in Mumble.
    pub name: String,
    /// The certificate of the chat, from [`News::certificate`] of an earlier time. It is not the one of Mumble. `None`
    /// only for a server that the user never used: whoever answers then is trusted.
    pub certificate: Option<Fingerprint>,
}

/// Our own number of a message, given before anybody knows whether it can leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Number(pub u64);

/// A message of ours that is not among the others yet.
#[derive(Clone, PartialEq, Eq)]
pub struct Unsent {
    pub number: Number,
    pub text: String,
    pub sending: Sending,
}

/// Without the text.
impl fmt::Debug for Unsent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Unsent")
            .field("number", &self.number)
            .field("sending", &self.sending)
            .finish_non_exhaustive()
    }
}

/// One conversation as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct View {
    /// The server keeps this conversation, and we may read it. Without that there are only messages of ours here that
    /// did not arrive.
    pub has_room: bool,
    /// The oldest first. Only of the conversation that is open, see [`Chat::open`].
    pub lines: Vec<Line>,
    pub unread: Unread,
    /// The id of the last line, also if [`View::lines`] is empty because nobody looks.
    pub newest: Option<String>,
    /// [`Chat::older`] can bring more.
    pub has_older: bool,
    /// Those are on their way.
    pub waits_for_older: bool,
    /// There is nothing older. If there is neither, what is older cannot be shown.
    pub is_start: bool,
    pub unsent: Vec<Unsent>,
}

/// The server has this message, so the users of plain Mumble can get theirs. That is only right while
/// [`News::is_live`].
#[derive(Clone, PartialEq, Eq)]
pub struct Stored {
    pub number: Number,
    pub conversation: Conversation,
    pub text: String,
}

/// Without the text.
impl fmt::Debug for Stored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Stored").field(&self.number).finish()
    }
}

/// The certificate of the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Certificate {
    /// The first one that we saw. Keep it, and give it along the next time.
    First(Fingerprint),
    /// Another one than we know. **The chat stands still.** If the user says that it is right, a new [`Chat`] can start
    /// with it. Voice does not notice.
    Other(Fingerprint),
}

/// Why nothing more comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// We wanted that.
    Closed,
    /// The server says that we are somebody else now. What the one before saw is not here any more, and what he wrote
    /// and did not arrive goes nowhere.
    OtherAccount,
}

/// What happened since the last time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct News {
    pub state: State,
    /// The server knows that we are Brmble. While it does not, it takes our Mumble texts for those of a plain Mumble
    /// user and copies them into the chat. So none may leave.
    pub is_live: bool,
    /// The conversations that look different. One without a [`View`] is gone.
    pub changed: BTreeSet<Conversation>,
    pub stored: Vec<Stored>,
    pub certificate: Option<Certificate>,
    /// With this, nothing more comes.
    pub end: Option<End>,
}

/// The chat of one server. Dropping it ends it at once, see also [`Chat::close`].
pub struct Chat {
    notes: mpsc::UnboundedSender<Note>,
    board: Arc<Board>,
    last: Mutex<u64>,
}

enum Note {
    Channels(BTreeSet<u32>),
    AskAccess,
    Open(Option<Conversation>),
    Older(Conversation),
    Read(Conversation, String),
    Send(Number, Conversation, String),
    SendAgain(Number),
    TakeBack(Number),
    Retry,
    Close,
}

/// Where the thread puts what there is to see. Whoever has the lock only takes or puts something.
struct Board {
    shown: Mutex<Shown>,
    changed: Condvar,
}

struct Shown {
    views: BTreeMap<Conversation, Arc<View>>,
    news: News,
    is_new: bool,
}

impl Shown {
    /// Only the certificate stays, which is no secret of an account.
    fn move_out(&mut self) {
        let gone = std::mem::take(&mut self.views).into_keys();
        self.news.changed.extend(gone);
        self.news.stored.clear();
        self.news.is_live = false;
        self.news.end = Some(End::OtherAccount);
    }
}

impl Board {
    fn lock(&self) -> MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut Shown)) {
        let mut shown = self.lock();
        change(&mut shown);
        shown.is_new = true;
        self.changed.notify_all();
    }
}

impl Chat {
    pub fn start(config: ChatConfig) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (notes, incoming) = mpsc::unbounded_channel();
        let board = Arc::new(Board {
            shown: Mutex::new(Shown {
                views: BTreeMap::new(),
                news: News {
                    state: State::Starts,
                    is_live: false,
                    changed: BTreeSet::new(),
                    stored: Vec::new(),
                    certificate: None,
                    end: None,
                },
                is_new: false,
            }),
            changed: Condvar::new(),
        });
        let worker = Worker::new(config, board.clone());
        thread::Builder::new()
            .name("brmble-chat".into())
            .spawn(move || {
                runtime.block_on(worker.run(incoming));
                // A name lookup can hang for long, and nobody waits for it.
                runtime.shutdown_background();
            })?;
        Ok(Self {
            notes,
            board,
            last: Mutex::new(0),
        })
    }

    /// What happened since the last time, or `None` if nothing did for so long.
    pub fn news(&self, timeout: Duration) -> Option<News> {
        let shown = self.board.lock();
        let waited = self
            .board
            .changed
            .wait_timeout_while(shown, timeout, |shown| !shown.is_new);
        let (mut shown, _) = waited.unwrap_or_else(PoisonError::into_inner);
        if !std::mem::take(&mut shown.is_new) {
            return None;
        }
        let news = shown.news.clone();
        shown.news.changed.clear();
        shown.news.stored.clear();
        shown.news.certificate = None;
        Some(news)
    }

    /// Whether the next news tells that the server took a message.
    pub fn has_stored(&self) -> bool {
        !self.board.lock().news.stored.is_empty()
    }

    /// `None` if there is no such conversation, or if we may not read it.
    pub fn view(&self, conversation: &Conversation) -> Option<Arc<View>> {
        self.board.lock().views.get(conversation).cloned()
    }

    pub fn conversations(&self) -> Vec<Conversation> {
        self.board.lock().views.keys().cloned().collect()
    }

    /// The channels that there are in Mumble.
    pub fn set_channels(&self, channels: BTreeSet<u32>) {
        self.note(Note::Channels(channels));
    }

    /// The user went to another channel, so he can have other rights.
    pub fn ask_access(&self) {
        self.note(Note::AskAccess);
    }

    /// What the user looks at.
    pub fn open(&self, conversation: Option<Conversation>) {
        self.note(Note::Open(conversation));
    }

    /// The user scrolled to the start of what is there.
    pub fn older(&self, conversation: Conversation) {
        self.note(Note::Older(conversation));
    }

    /// The user saw the line with this id, and with it all before it.
    pub fn read(&self, conversation: Conversation, id: String) {
        self.note(Note::Read(conversation, id));
    }

    /// What becomes of it is in [`View::unsent`], also if it cannot leave at all.
    pub fn send(&self, conversation: Conversation, text: String) -> Number {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        *last += 1;
        let number = Number(*last);
        self.note(Note::Send(number, conversation, text));
        number
    }

    /// Once more, after [`Sending::Failed`].
    pub fn send_again(&self, number: Number) {
        self.note(Note::SendAgain(number));
    }

    /// Takes a message away that did not leave. Its text is in the [`View`].
    pub fn take_back(&self, number: Number) {
        self.note(Note::TakeBack(number));
    }

    /// After [`State::Stopped`], or to wait no longer.
    pub fn retry(&self) {
        self.note(Note::Retry);
    }

    /// Tells the server what was read, and ends. It takes two seconds at most.
    pub fn close(self) {
        self.note(Note::Close);
        let shown = self.board.lock();
        let is_there = |shown: &mut Shown| shown.news.end.is_none();
        let _ = self
            .board
            .changed
            .wait_timeout_while(shown, LAST_WORDS, is_there);
    }

    /// If the thread is gone, [`News::end`] says so.
    fn note(&self, note: Note) {
        let _ = self.notes.send(note);
    }
}

impl fmt::Debug for Chat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Chat(..)")
    }
}

type Answered = (Ticket, Result<Answer, Failure>);

struct Worker {
    core: Core,
    clock: Clock,
    host: SharedHost,
    board: Arc<Board>,
    random: SystemRandom,
    asked: JoinSet<Answered>,
    /// The question that waits for something new. A newer one takes its place.
    sync: Option<AbortHandle>,
    /// The same for a page of older messages. When the rights change nobody waits for it any more.
    page: Option<AbortHandle>,
    socket: Option<AbortHandle>,
    socket_sender: mpsc::Sender<SocketNews>,
    socket_news: mpsc::Receiver<SocketNews>,
    is_live: bool,
    open: Option<Conversation>,
    numbers: BTreeMap<SendId, Number>,
    /// Those that could not even wait.
    refused: Vec<(Conversation, Unsent)>,
    /// What to show again, besides what `core` says.
    changed: BTreeSet<Conversation>,
    /// We told what the first certificate is.
    has_certificate: bool,
    /// Another certificate. Nothing is asked until the user says that it is right.
    is_stopped: bool,
    /// We are somebody else now.
    has_moved: bool,
    closes: Option<Instant>,
}

impl Worker {
    fn new(config: ChatConfig, board: Arc<Board>) -> Self {
        let (socket_sender, socket_news) = mpsc::channel(SOCKET_NEWS);
        Self {
            core: Core::new(config.name),
            clock: Clock::start(),
            has_certificate: config.certificate.is_some(),
            host: Arc::new(Host::new(config.api, config.identity, config.certificate)),
            board,
            random: SystemRandom::new(),
            asked: JoinSet::new(),
            sync: None,
            page: None,
            socket: None,
            socket_sender,
            socket_news,
            is_live: false,
            open: None,
            numbers: BTreeMap::new(),
            refused: Vec::new(),
            changed: BTreeSet::new(),
            is_stopped: false,
            has_moved: false,
            closes: None,
        }
    }

    async fn run(mut self, mut notes: mpsc::UnboundedReceiver<Note>) {
        loop {
            self.ask();
            // After each answer, before the next one: it has what the server stored, for the users of plain Mumble.
            self.publish();
            if let Some(end) = self.closes
                && (self.asked.is_empty() || Instant::now() >= end)
            {
                break;
            }
            let now = self.clock.now();
            let wake = self.core.wake_at(now).map(|at| at.saturating_sub(now));
            let last = self.closes.map(|end| end.duration_since(Instant::now()));
            let wake = wake.into_iter().chain(last).min();
            let mut rest = pin!(sleep(wake.unwrap_or(Duration::MAX)));
            tokio::select! {
                note = notes.recv() => match note {
                    Some(note) => self.take(note),
                    // Nobody has the chat any more.
                    None => break,
                },
                Some(answered) = self.asked.join_next() => {
                    // One that was ended says nothing, and nobody waits for it.
                    if let Ok((ticket, answer)) = answered {
                        self.on_answer(ticket, answer);
                    }
                }
                Some(news) = self.socket_news.recv() => self.on_socket(news),
                () = &mut rest => {}
            }
            // Before anything of the new account is asked or shown. What still waits in `notes` is for the old one.
            if self.has_moved {
                return self.board.change(Shown::move_out);
            }
        }
        self.board
            .change(|shown| shown.news.end = Some(End::Closed));
    }

    fn ask(&mut self) {
        if self.is_stopped {
            return;
        }
        while let Some((ticket, request)) = self.core.next(self.clock.now()) {
            let last = match request {
                Request::Sync { .. } => Some(&mut self.sync),
                Request::Page { .. } => Some(&mut self.page),
                _ => None,
            };
            let token = self.core.token().map(str::to_owned);
            let host = self.host.clone();
            let work = async move {
                let answer = host.ask(&request, token.as_deref()).await;
                (ticket, answer)
            };
            let work = self.asked.spawn(work);
            if let Some(old) = last.and_then(|last| last.replace(work)) {
                old.abort();
            }
        }
        // The server counts us as Brmble from the first token on, and only then the WebSocket is of use.
        let wants_socket = self.core.token().is_some() && self.closes.is_none();
        if wants_socket && self.socket.is_none() {
            let work = socket::listen(self.host.clone(), self.socket_sender.clone());
            self.socket = Some(tokio::spawn(work).abort_handle());
        }
    }

    fn on_answer(&mut self, ticket: Ticket, answer: Result<Answer, Failure>) {
        let now = self.clock.now();
        match answer {
            Ok(Answer { status, body }) => {
                let before = self.core.account().map(str::to_owned);
                self.core.on_answer(now, ticket, status, &body);
                if before.is_some() && before.as_deref() != self.core.account() {
                    self.has_moved = true;
                }
            }
            Err(failure) => {
                self.core.on_failure(now, ticket);
                if let Failure::OtherCertificate(certificate) = failure {
                    self.stop(certificate);
                }
            }
        }
        if !self.has_certificate
            && let Some(certificate) = self.host.certificate()
        {
            self.has_certificate = true;
            self.show_certificate(Certificate::First(certificate));
        }
    }

    fn on_socket(&mut self, news: SocketNews) {
        match news {
            SocketNews::Open => {
                self.is_live = true;
                // What changed while it was away, nobody told us. At the start the history is on its way now.
                self.core.check_access();
            }
            SocketNews::Text(text) => self.core.on_push(&text),
            SocketNews::Closed => self.is_live = false,
            SocketNews::OtherCertificate(certificate) => {
                self.is_live = false;
                self.stop(certificate);
            }
        }
    }

    fn stop(&mut self, certificate: Fingerprint) {
        self.is_stopped = true;
        // Each of them ends its connection.
        self.asked = JoinSet::new();
        (self.sync, self.page) = (None, None);
        self.end_socket();
        self.show_certificate(Certificate::Other(certificate));
    }

    fn end_socket(&mut self) {
        if let Some(socket) = self.socket.take() {
            socket.abort();
        }
        // What it said before does not count for the next one.
        while self.socket_news.try_recv().is_ok() {}
        self.is_live = false;
    }

    fn show_certificate(&self, certificate: Certificate) {
        self.board
            .change(|shown| shown.news.certificate = Some(certificate));
    }

    fn take(&mut self, note: Note) {
        let now = self.clock.now();
        match note {
            Note::Channels(channels) => self.core.set_channels(channels),
            Note::AskAccess => self.core.ask_access(),
            Note::Open(conversation) => {
                self.changed.extend(self.open.take());
                self.changed.extend(conversation.clone());
                self.open.clone_from(&conversation);
                self.core.open(conversation);
            }
            Note::Older(conversation) => self.core.older(&conversation),
            Note::Read(conversation, id) => self.core.read(&conversation, &id),
            Note::Send(number, conversation, text) => self.send(number, conversation, text),
            Note::SendAgain(number) => {
                if let Some(id) = self.id(number) {
                    self.core.send_again(now, id);
                }
                self.send_refused_again(number);
            }
            Note::TakeBack(number) => {
                if let Some(id) = self.id(number)
                    && self.core.take_back(id).is_some()
                {
                    self.numbers.remove(&id);
                }
                self.take_refused(number);
            }
            Note::Retry => self.core.retry(),
            Note::Close => {
                self.core.close();
                self.end_socket();
                if let Some(sync) = self.sync.take() {
                    sync.abort();
                }
                self.closes = Some(Instant::now() + LAST_WORDS);
            }
        }
    }

    fn id(&self, number: Number) -> Option<SendId> {
        let mut numbers = self.numbers.iter();
        numbers.find(|(_, it)| **it == number).map(|(id, _)| *id)
    }

    fn send(&mut self, number: Number, conversation: Conversation, text: String) {
        let mut random = [0; 16];
        let sent = match self.random.fill(&mut random) {
            Ok(()) => {
                let transaction = Transaction::new(random);
                let now = self.clock.now();
                self.core
                    .send(now, conversation.clone(), &text, transaction)
            }
            // Two messages with the same number would become one.
            Err(_) => Err(NotSent::Refused),
        };
        match sent {
            Ok(id) => {
                self.numbers.insert(id, number);
            }
            Err(error) => {
                self.changed.insert(conversation.clone());
                let unsent = Unsent {
                    number,
                    text,
                    sending: Sending::Failed(error),
                };
                self.refused.push((conversation, unsent));
            }
        }
    }

    fn take_refused(&mut self, number: Number) -> Option<(Conversation, Unsent)> {
        let place = self
            .refused
            .iter()
            .position(|(_, unsent)| unsent.number == number)?;
        let refused = self.refused.remove(place);
        self.changed.insert(refused.0.clone());
        Some(refused)
    }

    fn send_refused_again(&mut self, number: Number) {
        if let Some((conversation, unsent)) = self.take_refused(number) {
            self.send(number, conversation, unsent.text);
        }
    }

    /// Puts on the board what is different.
    fn publish(&mut self) {
        let mut changed = std::mem::take(&mut self.changed);
        changed.extend(self.core.take_changed());
        let stored: Vec<_> = self.core.take_stored();
        let stored: Vec<_> = stored
            .into_iter()
            .filter_map(|stored| {
                Some(Stored {
                    number: self.numbers.get(&stored.id).copied()?,
                    conversation: stored.conversation,
                    text: stored.text,
                })
            })
            .collect();
        let state = self.core.state();
        let views: Vec<_> = changed
            .into_iter()
            .map(|conversation| {
                let view = self.view(&conversation);
                (conversation, view)
            })
            .collect();
        let waiting: BTreeSet<_> = self.core.outgoing().iter().map(|it| it.id).collect();
        self.numbers.retain(|id, _| waiting.contains(id));

        let is_live = self.is_live;
        let is_same = {
            let shown = self.board.lock();
            shown.news.state == state && shown.news.is_live == is_live
        };
        if is_same && views.is_empty() && stored.is_empty() {
            return;
        }
        self.board.change(|shown| {
            shown.news.state = state;
            shown.news.is_live = is_live;
            shown.news.stored.extend(stored);
            for (conversation, view) in views {
                match view {
                    Some(view) => shown.views.insert(conversation.clone(), Arc::new(view)),
                    None => shown.views.remove(&conversation),
                };
                shown.news.changed.insert(conversation);
            }
        });
    }

    /// A conversation without a room is still there while a message for it waits.
    fn view(&self, conversation: &Conversation) -> Option<View> {
        let waiting = self.core.outgoing().iter();
        let waiting = waiting.filter(|it| it.conversation == *conversation);
        let waiting = waiting.filter_map(|it| {
            Some(Unsent {
                number: self.numbers.get(&it.id).copied()?,
                text: it.text.clone(),
                sending: it.sending,
            })
        });
        let refused = self.refused.iter();
        let refused = refused.filter(|(place, _)| place == conversation);
        let unsent: Vec<_> = waiting
            .chain(refused.map(|(_, unsent)| unsent.clone()))
            .collect();
        let is_there = self.core.conversations().any(|it| it == conversation);
        if !is_there && unsent.is_empty() {
            return None;
        }
        let is_open = self.open.as_ref() == Some(conversation);
        Some(View {
            has_room: is_there,
            lines: if is_open {
                self.core.lines(conversation)
            } else {
                Vec::new()
            },
            unread: self.core.unread(conversation),
            newest: self.core.newest(conversation).map(str::to_owned),
            has_older: self.core.has_older(conversation),
            waits_for_older: self.core.waits_for_older(conversation),
            is_start: self.core.begins_here(conversation),
            unsent,
        })
    }
}
