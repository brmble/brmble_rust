//! The chat that a Brmble server has besides Mumble: older messages, and what is new in every channel. It starts
//! when the welcome text of a connection names it, and ends with that connection. **Voice does not notice it**: nothing here
//! waits, and whatever goes wrong with it is a message above the page.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use brmble_client::chat::{
    Api, Certificate, Chat, ChatConfig, Conversation, End, News, Number, State as Service, Stop,
    Stored,
};
use brmble_client::{Fingerprint, Identity, ROOT_CHANNEL, TextTarget};

use super::{Call, State, set};
use crate::chat::{Keeper, Seen};
use crate::files::Job;
use crate::model::{Model, Stage};
use crate::notice::{ChatTrouble, Notice};

/// One answer that does not come is worth no message: the next question mostly gets one.
const PATIENCE: Duration = Duration::from_secs(10);

/// The chat of the server of a call.
pub(super) struct Kept {
    identity: Identity,
    name: String,
    /// The certificate that we know, or why nobody can tell. Then there is no chat: it could be anybody.
    certificate: Result<Option<Fingerprint>, String>,
    /// Where the chat of this connection is.
    api: Option<Api>,
    chat: Option<Chat>,
    /// The server gave us another account on this connection.
    has_moved: bool,
    /// It ended with the connection, and the next one can bring it back.
    can_come_back: bool,
    state: Service,
    /// Since when there is no answer.
    fails: Option<Instant>,
    /// It has another certificate, and stands still.
    other: Option<Fingerprint>,
    has_broken: bool,
    /// The server knows that we are Brmble. Otherwise it would take a Mumble text for a new message.
    is_live: bool,
    /// What the chat knows: the channels, each with its [owner](crate::chat::Chat::owner), where we are, and what the
    /// user looks at.
    channels: BTreeMap<u32, u64>,
    here: Option<u32>,
    open: Option<u32>,
    /// The last message above the page. If the user took it away, it stays away until something changes.
    told: Option<Notice>,
}

impl Kept {
    pub fn new(
        identity: Identity,
        name: String,
        certificate: Result<Option<Fingerprint>, String>,
    ) -> Self {
        Self {
            identity,
            name,
            certificate,
            api: None,
            chat: None,
            has_moved: false,
            can_come_back: false,
            state: Service::Starts,
            fails: None,
            other: None,
            has_broken: false,
            is_live: false,
            channels: BTreeMap::new(),
            here: None,
            open: None,
            told: None,
        }
    }

    /// For the one who waits for its end.
    pub fn take(&mut self) -> Option<Chat> {
        let chat = self.chat.take();
        self.can_come_back = false;
        self.state = Service::Starts;
        (self.fails, self.other, self.is_live) = (None, None, false);
        self.channels.clear();
        (self.here, self.open) = (None, None);
        chat
    }

    fn keeper(&self) -> Keeper {
        let works = match self.state {
            _ if self.can_come_back => false,
            _ if self.chat.is_none() => return Keeper::Nobody,
            Service::Stopped(Stop::NoChat | Stop::NotKnown | Stop::NameTaken) => {
                return Keeper::Nobody;
            }
            Service::Starts | Service::Fails | Service::Stopped(Stop::TokenRefused) => false,
            Service::Works => self.other.is_none(),
        };
        Keeper::Server { works }
    }

    fn trouble(&self, now: Instant) -> Option<ChatTrouble> {
        let is_long = |since: Instant| now.saturating_duration_since(since) >= PATIENCE;
        match self.state {
            _ if self.has_broken => Some(ChatTrouble::Broken),
            _ if self.chat.is_none() => None,
            _ if self.other.is_some() => self.other.map(ChatTrouble::Certificate),
            // It is a server like any other then.
            Service::Stopped(Stop::NoChat) => None,
            Service::Stopped(Stop::NotKnown) => Some(ChatTrouble::NotKnown),
            Service::Stopped(Stop::NameTaken) => Some(ChatTrouble::NameTaken),
            Service::Stopped(Stop::TokenRefused) => Some(ChatTrouble::Refused),
            Service::Starts | Service::Works => None,
            Service::Fails => self
                .fails
                .is_some_and(is_long)
                .then_some(ChatTrouble::NoAnswer),
        }
    }
}

/// What the user does.
impl State {
    fn kept_chat(&self) -> Option<&Chat> {
        self.call.as_ref()?.kept.chat.as_ref()
    }

    /// Whether the chat of the server takes this message. Then it comes back with the history.
    pub(super) fn say_to_server(&mut self, channel: u32, words: &str) -> bool {
        if !self.model.chat.is_kept(channel) {
            return false;
        }
        // The chat may not take the number for the channel that had it before.
        self.tell_places();
        let Some(chat) = self.kept_chat() else {
            return false;
        };
        let number = chat.send(Conversation::Channel(channel), words.to_owned());
        Arc::make_mut(&mut self.model.chat).give(channel, number);
        true
    }

    fn tell_places(&mut self) {
        if self.model.stage == Stage::Online
            && let Some(call) = &mut self.call
        {
            tell_places(&mut call.kept, &self.model, self.looked);
        }
    }

    /// Whether the message with this number was one for the chat of the server.
    pub(super) fn say_to_server_again(&mut self, number: u64) -> bool {
        // If that is too much at once, he can ask again.
        let knows_all = self.model.chat.unsent(number).is_none() || self.read_all_events();
        let Some(unsent) = self.model.chat.unsent(number) else {
            return false;
        };
        if !knows_all || !self.model.chat.is_for(unsent.channel, unsent.number) {
            return true;
        }
        self.tell_places();
        let is_kept = self.model.chat.is_kept(unsent.channel);
        if let Some(chat) = self.kept_chat() {
            if is_kept {
                chat.send_again(unsent.number);
                return true;
            }
            chat.take_back(unsent.number);
        }
        // This server has no chat for us, as it turned out. So it goes the way of all Mumble texts.
        let owner = self.model.chat.owner(unsent.channel);
        self.say(unsent.channel, owner, None, unsent.text);
        true
    }

    pub(super) fn take_back_from_server(&self, number: u64) -> bool {
        let unsent = self.model.chat.unsent(number);
        if let (Some(unsent), Some(chat)) = (&unsent, self.kept_chat()) {
            chat.take_back(unsent.number);
        }
        unsent.is_some()
    }

    pub(super) fn read(&mut self, channel: u32, seen: Seen) {
        let seen = Arc::make_mut(&mut self.model.chat).read(channel, seen);
        if let (Some(id), Some(chat)) = (seen, self.kept_chat()) {
            chat.read(Conversation::Channel(channel), id);
        }
    }

    pub(super) fn older(&self, channel: u32) {
        if let Some(chat) = self.kept_chat() {
            chat.older(Conversation::Channel(channel));
        }
    }

    pub(super) fn retry_chat(&self) {
        if let Some(chat) = self.kept_chat() {
            chat.retry();
        }
    }

    /// Only for the certificate that the user looked at. The server behind it can be another one, so the chat starts anew.
    pub(super) fn trust_chat(&mut self, shown: Fingerprint, now: Instant) {
        let kept = self.call.as_ref().map(|call| &call.kept);
        let api = kept
            .filter(|kept| kept.other == Some(shown))
            .and_then(|kept| kept.api.clone());
        let Some(api) = api else { return };
        self.take_chat(now);
        let (Some(call), Some(login)) = (&mut self.call, &self.login) else {
            return;
        };
        call.kept.certificate = Ok(Some(shown));
        self.files.send(Job::TrustChat {
            server: login.server.clone(),
            certificate: shown,
        });
        self.start_chat(Some(api));
    }
}

/// What the server does.
impl State {
    /// The chat ends. What the user wrote and did not arrive stays with him.
    fn take_chat(&mut self, now: Instant) {
        // The last that it said can have a certificate in it, or what he wrote just now.
        self.hear_chat(now);
        let old = self.call.as_mut().and_then(|call| call.kept.take());
        self.end_chat(old);
        Arc::make_mut(&mut self.model.chat).lose_history();
    }

    /// Without an address there is none.
    fn start_chat(&mut self, api: Option<Api>) {
        let Some(call) = &mut self.call else { return };
        let kept = &mut call.kept;
        kept.api.clone_from(&api);
        let mut problem = None;
        if let Some(api) = api {
            match start(kept, api) {
                Ok(chat) => kept.chat = Some(chat),
                Err(error) => problem = Some(error),
            }
        }
        let keeper = kept.keeper();
        Arc::make_mut(&mut self.model.chat).set_keeper(keeper);
        self.complain(problem);
    }

    /// The connection is lost, and the chat ends with it: whoever answers the next time can be another server. Nothing
    /// that this one had goes there.
    pub(super) fn lose_chat(&mut self, now: Instant) {
        self.take_chat(now);
        let Some(call) = &mut self.call else { return };
        call.kept.can_come_back = call.kept.api.take().is_some();
        let keeper = call.kept.keeper();
        Arc::make_mut(&mut self.model.chat).set_keeper(keeper);
    }

    /// There is a connection again. Until the server says that it has a chat, it has none.
    pub(super) fn find_no_chat(&mut self) {
        let Some(call) = &mut self.call else { return };
        if std::mem::take(&mut call.kept.can_come_back) {
            Arc::make_mut(&mut self.model.chat).set_keeper(Keeper::Nobody);
        }
    }

    /// The welcome text says where the chat is. It comes with every connection.
    pub(super) fn welcome(&mut self, text: &str, now: Instant) {
        self.take_chat(now);
        let (Some(call), Some(login)) = (&mut self.call, &self.login) else {
            return;
        };
        (call.kept.has_broken, call.kept.has_moved) = (false, false);
        let api = Api::from_welcome(text, &login.server.host);
        self.start_chat(api);
    }

    /// The server gave us another account, and the chat of the one before is over.
    fn move_chat(&mut self) {
        let Some(call) = &mut self.call else { return };
        let kept = &mut call.kept;
        kept.take();
        // It could go on like that for ever.
        let api = kept.api.take().filter(|_| !kept.has_moved);
        let notice = match api {
            Some(_) => ChatTrouble::OtherAccount,
            None => ChatTrouble::ManyAccounts,
        };
        kept.has_moved = true;
        // It stays until the user takes it away.
        kept.told = None;
        set(&mut self.model, "chat", Some(Notice::Chat(notice)));
        Arc::make_mut(&mut self.model.chat).forget_history();
        self.start_chat(api);
    }

    /// It tells the server what was read, and that takes a moment.
    fn end_chat(&mut self, chat: Option<Chat>) {
        if let Some(chat) = chat {
            let thread = thread::Builder::new().name("brmble-leave".into());
            self.leaving.extend(thread.spawn(move || chat.close()));
        }
    }

    /// Another window of this program knows the chat of this server with another certificate.
    pub(super) fn doubt_chat(&mut self) {
        let chat = self.call.as_mut().and_then(|call| call.kept.take());
        self.end_chat(chat);
        Arc::make_mut(&mut self.model.chat).lose_history();
        self.complain(Some(
            "Another window of Brmble knows the chat of this server with another certificate, so the chat was stopped"
                .into(),
        ));
    }

    /// Tells the chat where we are, and takes in what it says.
    pub(super) fn follow_chat(&mut self, now: Instant) {
        // The news can have a message that goes to people with a plain Mumble now, and Mumble can have said something
        // about its channel since this round began. The news waits until all of that is known.
        let has_more = self.read_events(Instant::now());
        self.tell_places();
        if !has_more {
            self.hear_chat(now);
        }
        let Some(call) = &mut self.call else { return };
        let notice = call.kept.trouble(now).map(Notice::Chat);
        if call.kept.told != notice {
            set(&mut self.model, "chat", notice.clone());
            call.kept.told = notice;
        }
    }

    #[cfg(test)]
    pub(super) fn has_stored(&self) -> bool {
        self.kept_chat().is_some_and(Chat::has_stored)
    }

    /// Copies leave from now on.
    #[cfg(test)]
    pub(super) fn is_live(&self) -> bool {
        self.call.as_ref().is_some_and(|call| call.kept.is_live)
    }

    fn hear_chat(&mut self, now: Instant) {
        let chat = self.kept_chat();
        if let Some(news) = chat.and_then(|chat| chat.news(Duration::ZERO)) {
            self.on_chat(news, now);
        }
    }

    fn on_chat(&mut self, news: News, now: Instant) {
        let online = self.model.stage == Stage::Online;
        let (Some(call), Some(login)) = (&mut self.call, &self.login) else {
            return;
        };
        let kept = &mut call.kept;
        kept.state = news.state;
        kept.is_live = news.is_live;
        match news.state {
            Service::Fails => _ = kept.fails.get_or_insert(now),
            _ => kept.fails = None,
        }
        match news.certificate {
            Some(Certificate::First(certificate)) => {
                kept.certificate = Ok(Some(certificate));
                self.files.send(Job::PinChat {
                    attempt: self.attempt,
                    server: login.server.clone(),
                    certificate,
                });
            }
            Some(Certificate::Other(certificate)) => kept.other = Some(certificate),
            None => {}
        }
        copy(call, news.stored, |channel, number| {
            let is_there = self.model.channels.contains_key(&channel);
            online && is_there && self.model.chat.is_for(channel, number)
        });
        let kept = &mut call.kept;
        match news.end {
            Some(End::OtherAccount) => return self.move_chat(),
            Some(End::Closed) => {
                // Nobody asked for that.
                kept.take();
                kept.has_broken = true;
            }
            None => {}
        }
        let keeper = kept.keeper();
        let model = &mut self.model;
        if model.chat.keeper() != keeper {
            Arc::make_mut(&mut model.chat).set_keeper(keeper);
        }
        let Some(chat) = &kept.chat else {
            return Arc::make_mut(&mut model.chat).lose_history();
        };
        for conversation in news.changed {
            // Direct messages come later.
            let Conversation::Channel(channel) = conversation else {
                continue;
            };
            let is_here = model.channels.contains_key(&channel);
            let view = chat.view(&conversation).filter(|_| is_here);
            Arc::make_mut(&mut model.chat).set_history(channel, view.as_deref());
        }
    }
}

fn start(kept: &Kept, api: Api) -> Result<Chat, String> {
    let certificate = kept.certificate.clone()?;
    let config = ChatConfig {
        api,
        identity: kept.identity.clone(),
        name: kept.name.clone(),
        certificate,
    };
    Chat::start(config).map_err(|error| format!("The chat does not start: {error}"))
}

/// The channels, where we are, and what the user looks at.
fn tell_places(kept: &mut Kept, model: &Model, looked: Option<u32>) {
    let now = || {
        let channels = model.channels.keys();
        channels.map(|channel| (*channel, model.chat.owner(*channel)))
    };
    let Some(chat) = &kept.chat else { return };
    let own = model.own_channel();
    if !kept
        .channels
        .iter()
        .map(|(id, owner)| (*id, *owner))
        .eq(now())
    {
        let is_other = |(channel, owner): &(u32, u64)| {
            let before = kept.channels.get(channel);
            before.is_some_and(|before| before != owner)
        };
        // A number that went to another channel: the chat has to forget what it knew about it.
        let others: BTreeSet<u32> = now().filter(is_other).map(|(channel, _)| channel).collect();
        let all: BTreeSet<u32> = model.channels.keys().copied().collect();
        if !others.is_empty() {
            chat.set_channels(&all - &others);
        }
        chat.set_channels(all);
        kept.channels = now().collect();
    }
    if kept.here != own {
        if kept.here.is_some() {
            chat.ask_access();
        }
        kept.here = own;
    }
    let looked = looked.filter(|channel| model.channels.contains_key(channel));
    let open = looked.or(own).filter(|channel| *channel != ROOT_CHANNEL);
    if kept.open != open {
        chat.open(open.map(Conversation::Channel));
        kept.open = open;
    }
}

/// People with a plain Mumble get their message only now. If the server did not know us, it would take this for a new
/// one, and then everybody else would have it twice.
fn copy(call: &Call, stored: Vec<Stored>, is_here: impl Fn(u32, Number) -> bool) {
    for Stored {
        number,
        conversation,
        text,
    } in stored
    {
        if let Conversation::Channel(channel) = conversation
            && call.kept.is_live
            && is_here(channel, number)
        {
            call.voice.send_text(TextTarget::Channel(channel), text);
        }
    }
}
