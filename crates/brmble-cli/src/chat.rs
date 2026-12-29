//! The chat of a Brmble server, as lines of text.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;

use brmble_client::call::Call;
use brmble_client::chat::{Api, Certificate, Chat, ChatConfig, Conversation, Line, Sending, State};
use brmble_client::{Identity, TextTarget};

use crate::show::clean;

pub struct Written {
    chat: Chat,
    channels: BTreeSet<u32>,
    /// Where we are.
    here: Option<u32>,
    /// The lines of this channel that were shown.
    shown: BTreeSet<String>,
    /// New messages in the other channels, as told last.
    new: BTreeMap<u32, usize>,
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
        let chat = Chat::start(ChatConfig {
            api,
            identity: identity.clone(),
            name: name.to_owned(),
            certificate: None,
        });
        Some(chat.map(|chat| Self {
            chat,
            channels: BTreeSet::new(),
            here: None,
            shown: BTreeSet::new(),
            new: BTreeMap::new(),
            state: State::Starts,
            is_live: false,
        }))
    }

    /// The server puts what plain Mumble users write into the chat too, so it does not have to be shown twice.
    pub fn has_channel_texts(&self) -> bool {
        self.is_live && self.state == State::Works
    }

    pub fn say(&self, text: &str) -> Result<(), &'static str> {
        let here = self.here.ok_or("not connected")?;
        self.chat.send(Conversation::Channel(here), text.to_owned());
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
                let hex = certificate.0.map(|byte| format!("{byte:02x}")).concat();
                told.push(format!("the certificate of the chat: {hex}"));
            }
            Some(Certificate::Other(_)) => {
                told.push("the chat has ANOTHER certificate now, so it stands still".into());
            }
            None => {}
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
            for unsent in &view.unsent {
                if let Sending::Failed(why) = unsent.sending {
                    told.push(format!("your message did not leave: {why:?}"));
                    self.chat.take_back(unsent.number);
                }
            }
        }
        told
    }

    /// Tells the server what was read.
    pub fn close(self) {
        self.chat.close();
    }
}

fn written(line: &Line) -> String {
    let who = match (&line.name, line.is_ours) {
        (_, true) => "you".into(),
        (Some(name), false) => clean(name),
        (None, false) => "somebody".into(),
    };
    match &line.text {
        Some(text) => format!("chat of {who}: {}", clean(text)),
        None => format!("chat of {who}, deleted"),
    }
}
