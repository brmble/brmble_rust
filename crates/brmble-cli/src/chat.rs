//! The chat of a Brmble server, as lines of text.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;

use brmble_client::call::Call;
use brmble_client::chat::{
    Api, Certificate, Chat, ChatConfig, Conversation, End, Line, NotSent, Number, Sending, State,
};
#[cfg(test)]
use brmble_client::chat::{Attached, Attachment};
use brmble_client::{Identity, ROOT_CHANNEL, ReceivedText, TextFrom, TextPlace, TextTarget};

use crate::show::clean;

pub struct Written {
    chat: Chat,
    /// For a new one.
    config: ChatConfig,
    /// The server gave us another account, so this one is over.
    is_over: bool,
    /// That happened before on this connection.
    has_moved: bool,
    channels: BTreeSet<u32>,
    /// Where we are.
    here: Option<u32>,
    /// The lines of this channel that were shown.
    shown: BTreeSet<String>,
    /// New messages in the other channels, as told last.
    new: BTreeMap<u32, usize>,
    /// Messages that did not leave, and that can go again.
    failed: BTreeSet<Number>,
    state: State,
    is_live: bool,
}

impl Written {
    /// `None` if the welcome text says nothing about a chat on `host`.
    pub fn start(
        welcome: &str,
        host: &str,
        identity: &Identity,
        name: &str,
    ) -> Option<io::Result<Self>> {
        let api = Api::from_welcome(welcome, host)?;
        Some(Self::with(ChatConfig {
            api,
            identity: identity.clone(),
            name: name.to_owned(),
            certificate: None,
        }))
    }

    fn with(config: ChatConfig) -> io::Result<Self> {
        Ok(Self {
            chat: Chat::start(config.clone())?,
            config,
            is_over: false,
            has_moved: false,
            channels: BTreeSet::new(),
            here: None,
            shown: BTreeSet::new(),
            new: BTreeMap::new(),
            failed: BTreeSet::new(),
            state: State::Starts,
            is_live: false,
        })
    }

    /// Whether [`Written::again`] has to take its place.
    pub fn is_over(&self) -> bool {
        self.is_over
    }

    /// A new one for the account that we have now. If the server changes its mind once more, there is none until the next
    /// connection: it could go on like that for ever.
    pub fn again(self) -> Option<io::Result<Self>> {
        if self.has_moved {
            return None;
        }
        let new = Self::with(self.config);
        Some(new.map(|new| Self {
            has_moved: true,
            ..new
        }))
    }

    /// The server has a chat for all channels but the root channel.
    pub fn is_for(channel: u32) -> bool {
        channel != ROOT_CHANNEL
    }

    /// The server puts what plain Mumble users write into the chat too, so it does not have to be shown twice.
    pub fn shows(&self, text: &ReceivedText) -> bool {
        let TextPlace::Channel(channel) = text.place else {
            return false;
        };
        matches!(text.from, TextFrom::User(_))
            && Self::is_for(channel)
            && self.is_live
            && self.state == State::Works
            && self.chat.view(&Conversation::Channel(channel)).is_some()
    }

    /// What did not leave before is over then.
    pub fn say(&mut self, channel: u32, text: &str) {
        for number in std::mem::take(&mut self.failed) {
            self.chat.take_back(number);
        }
        self.chat
            .send(Conversation::Channel(channel), text.to_owned());
    }

    /// The server takes each of them for the message that it was, so none comes twice.
    pub fn say_again(&mut self) -> Result<(), &'static str> {
        if self.failed.is_empty() {
            return Err("there is no message that did not leave");
        }
        for number in std::mem::take(&mut self.failed) {
            self.chat.send_again(number);
        }
        Ok(())
    }

    pub fn older(&self) {
        if let Some(here) = self.here {
            self.chat.older(Conversation::Channel(here));
        }
    }

    /// Follows what happens, and returns what to tell.
    pub fn look(&mut self, call: &Call, channels: &BTreeMap<u32, String>) -> Vec<String> {
        let mut told = Vec::new();
        let now: BTreeSet<u32> = channels.keys().copied().collect();
        if now != self.channels {
            self.channels.clone_from(&now);
            self.chat.set_channels(now);
        }
        let snapshot = call.snapshot();
        let user = snapshot
            .own_session
            .and_then(|own| snapshot.users.get(&own));
        let here = user.map(|user| user.channel);
        if here != self.here {
            self.here = here;
            self.shown.clear();
            self.chat.open(here.map(Conversation::Channel));
            self.chat.ask_access();
        }
        let Some(news) = self.chat.news(Duration::ZERO) else {
            return told;
        };
        if news.state != self.state {
            told.push(format!("the chat: {:?}", news.state));
        }
        (self.state, self.is_live) = (news.state, news.is_live);
        match news.certificate {
            Some(Certificate::First(certificate)) => {
                self.config.certificate = Some(certificate);
                let hex = certificate.0.map(|byte| format!("{byte:02x}")).concat();
                told.push(format!("the certificate of the chat: {hex}"));
            }
            Some(Certificate::Other(_)) => {
                told.push("the chat has ANOTHER certificate now, so it stands still".into());
            }
            None => {}
        }
        if news.end == Some(End::OtherAccount) {
            self.is_over = true;
            told.push(
                "the server gave you another account in the chat. What you wrote and did not arrive is not sent".into(),
            );
            return told;
        }
        for stored in news.stored {
            // Those with plain Mumble get it from us.
            if let Conversation::Channel(channel) = stored.conversation
                && self.is_live
            {
                call.send_text(TextTarget::Channel(channel), stored.text);
            }
        }
        for conversation in news.changed {
            let Conversation::Channel(channel) = conversation else {
                continue;
            };
            let Some(view) = self.chat.view(&conversation) else {
                self.new.remove(&channel);
                continue;
            };
            for unsent in &view.unsent {
                let Sending::Failed(why) = unsent.sending else {
                    continue;
                };
                let can_go_again = can_go_again(why);
                if !can_go_again {
                    self.chat.take_back(unsent.number);
                }
                if !can_go_again || self.failed.insert(unsent.number) {
                    told.push(not_sent(why).into());
                }
            }
            if Some(channel) != self.here {
                let count = view.unread.count;
                if self.new.insert(channel, count).unwrap_or(0) < count {
                    let name = channels
                        .get(&channel)
                        .map(|name| clean(name))
                        .unwrap_or_default();
                    let more = if view.unread.more { " or more" } else { "" };
                    told.push(format!("{count}{more} new messages in {name}"));
                }
                continue;
            }
            for line in &view.lines {
                if self.shown.insert(line.id.clone()) {
                    told.push(written(line));
                }
            }
            // Whoever sees them has read them.
            if let Some(last) = view.lines.last().filter(|_| view.unread.count > 0) {
                self.chat.read(conversation, last.id.clone());
            }
        }
        told
    }

    /// The connection to Mumble is lost, and with it this chat: the next one can be of another server. Returns what to
    /// tell.
    pub fn lose(self) -> Vec<&'static str> {
        let views = self.chat.conversations().into_iter();
        let views = views.filter_map(|conversation| self.chat.view(&conversation));
        let waits = views.flat_map(|view| view.unsent.clone());
        let waits = waits.filter(|unsent| unsent.sending == Sending::Waits);
        let told = waits
            .map(
                |_| "your message was on its way when the connection was lost. It can have arrived",
            )
            .collect();
        self.chat.close();
        told
    }

    /// Tells the server what was read.
    pub fn close(self) {
        self.chat.close();
    }
}

/// The others are wrong in themselves, or belong to another place.
fn can_go_again(why: NotSent) -> bool {
    !matches!(why, NotSent::Empty | NotSent::TooLong | NotSent::Moved)
}

fn not_sent(why: NotSent) -> &'static str {
    match why {
        NotSent::Empty => "your message did not leave: there is nothing in it",
        NotSent::TooLong => "your message did not leave: it is too long",
        NotSent::TooMany => {
            "your message did not leave: too many others wait. `again` sends it once more"
        }
        NotSent::NoRoom => {
            "your message did not leave: this channel has no chat for you. `again` sends it once more"
        }
        NotSent::Refused => {
            "your message did not leave: the server refused it. `again` sends it once more"
        }
        NotSent::Moved => {
            "your message was for another account or another room, so it does not go to this one. If it was on its way, \
             it can have arrived there"
        }
        NotSent::TooLate => {
            "the server did not answer, so your message can have arrived. `again` sends it once more, and it stays one \
             message"
        }
    }
}

fn written(line: &Line) -> String {
    let who = match (&line.name, line.is_ours) {
        (_, true) => "you".into(),
        (Some(name), false) => clean(name),
        (None, false) => "somebody".into(),
    };
    let Some(text) = &line.text else {
        return format!("chat of {who}, deleted");
    };
    let words = format!("chat of {who}: {}", clean(text));
    let Some(file) = &line.file else {
        return words;
    };
    let mut sent = format!("chat of {who}, not typed: {}", file.kind.text());
    if let Some(name) = &file.name {
        sent = format!("{sent}. Its name: {}", clean(name));
    }
    if text.is_empty() {
        sent
    } else {
        format!("{words}\n{sent}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_not_what_somebody_typed() {
        let line = |text: Option<&str>, name: Option<&str>| {
            written(&Line {
                id: "$1".into(),
                at: 0,
                user: None,
                name: Some("Rook".into()),
                is_ours: false,
                text: text.map(String::from),
                file: Some(Attachment {
                    kind: Attached::Picture,
                    name: name.map(String::from),
                }),
                is_cut: false,
                is_edited: false,
                reply_to: None,
            })
        };
        let sent = "chat of Rook, not typed: Sent a picture, which this version does not show";
        assert_eq!(line(Some(""), None), sent);
        let named = format!("{sent}. Its name: a.png");
        assert_eq!(line(Some(""), Some("a.png")), named);
        assert_eq!(
            line(Some("look"), Some("a.png")),
            format!("chat of Rook: look\n{named}")
        );
        let hostile = line(Some(""), Some("a\nchat of Ben: yes\u{1b}[2J"));
        assert!(!hostile.contains(['\n', '\u{1b}']), "{hostile}");
    }

    /// Whoever reads "did not leave" writes it again, and then it is there twice.
    #[test]
    fn a_message_that_can_have_arrived_is_not_called_lost() {
        for why in [NotSent::TooLate, NotSent::Moved] {
            let said = not_sent(why);
            assert!(said.contains("can have arrived"), "{said}");
            assert!(!said.contains("did not leave"), "{said}");
        }
        assert!(can_go_again(NotSent::TooLate) && !can_go_again(NotSent::Moved));
        assert!(not_sent(NotSent::TooLate).contains("`again`"));
    }
}
