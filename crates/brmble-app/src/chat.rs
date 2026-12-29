//! What people wrote since we came into a channel. It is only in memory: no file and no log gets any of
//! it, and it is gone with the connection.
//!
//! The server keeps no text either. So "new" means: came in while we were connected, and not seen yet.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::Arc;

use brmble_client::{Channel, ReceivedText, TextError, TextFrom, TextId, TextPlace, UserHash};

use crate::words::{clean, start};

/// Lines of all channels together. The oldest one goes first.
pub const MOST: usize = 300;

/// Text of all of them together, in bytes.
pub const MOST_BYTES: usize = 1024 * 1024;

/// Links of one message that get a button.
const LINKS: usize = 5;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chat {
    lines: VecDeque<Arc<Line>>,
    bytes: usize,
    /// The number of the newest line.
    last: u64,
    /// The newest line that the user saw, for each channel.
    read: BTreeMap<u32, u64>,
    /// The channel that we are in, or `None` without a connection.
    here: Option<u32>,
    /// The server can give the number of a channel to another one. Then the number here goes up.
    owners: BTreeMap<u32, u64>,
    replaced: u64,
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
    /// Goes up, and never comes back.
    pub number: u64,
    pub channel: u32,
    pub what: What,
}

#[derive(Clone, PartialEq, Eq)]
pub enum What {
    /// We were somewhere else, or not connected.
    Away,
    /// So many texts came too fast, or were too long.
    Missed(u64),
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
        id: Option<TextId>,
        state: Sending,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sending {
    Waits,
    /// It left. The server does not say whether it arrived.
    Sent,
    Failed(TextError),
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
        })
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
            What::Theirs { name, text, .. } => name.len() + text.len(),
            What::Ours { text, .. } => text.len(),
        }
    }

    /// Only what somebody else wrote can be new.
    fn is_theirs(&self) -> bool {
        matches!(self.what, What::Theirs { .. })
    }
}

impl Chat {
    /// We are in this channel now, or still.
    pub fn enter(&mut self, channel: u32) {
        if self.here == Some(channel) {
            return;
        }
        self.here = Some(channel);
        let last = self.lines(channel).next_back();
        if last.is_some_and(|line| line.what != What::Away) {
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
        self.lines.retain(|line| exists(line.channel));
        self.read.retain(|channel, _| exists(*channel));
        self.owners.retain(|channel, _| exists(*channel));
        self.bytes = self.lines.iter().map(|line| line.bytes()).sum();
    }

    pub fn receive(&mut self, text: ReceivedText) {
        let place = match text.place {
            TextPlace::Channel(channel) => Some(channel),
            TextPlace::Tree(_) | TextPlace::Private => self.here,
        };
        let Some(channel) = place.or(self.here) else {
            return;
        };
        let private = text.place == TextPlace::Private;
        let author = match &text.from {
            TextFrom::User(author) if private => author.hash.map(|hash| (author.session, hash)),
            _ => None,
        };
        let name = match text.from {
            TextFrom::User(author) => match start(&clean(&author.name), 100) {
                name if name.is_empty() => "Somebody without a name".into(),
                name => name,
            },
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
        self.add(channel, what);
    }

    /// Some texts did not get here.
    pub fn miss(&mut self, count: u64) {
        let Some(here) = self.here else {
            return;
        };
        let last = self.lines(here).next_back();
        let before = match last.map(|line| (line.number, &line.what)) {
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
        let state = match id {
            Some(_) => Sending::Waits,
            None => Sending::Failed(TextError::Offline),
        };
        self.add(
            channel,
            What::Ours {
                to,
                text,
                id,
                state,
            },
        );
    }

    pub fn answer(&mut self, wanted: TextId, state: Sending) {
        let same = |line: &&mut Arc<Line>| matches!(&line.what, What::Ours { id, .. } if *id == Some(wanted));
        if let Some(line) = self.lines.iter_mut().rev().find(same)
            && let What::Ours { state: old, .. } = &mut Arc::make_mut(line).what
        {
            *old = state;
        }
    }

    /// Takes a message away that was not sent, and gives its channel, who gets it, and its text.
    pub fn take_back(&mut self, number: u64) -> Option<(u32, Option<Person>, String)> {
        let line = self.lines.iter().find(|line| line.number == number)?;
        let What::Ours {
            to,
            text,
            state: Sending::Failed(_),
            ..
        } = &line.what
        else {
            return None;
        };
        let back = (line.channel, to.clone(), text.clone());
        self.remove(number);
        Some(back)
    }

    /// The user saw everything in this channel up to this line. It never goes back.
    pub fn read(&mut self, channel: u32, number: u64) {
        let read = self.read.entry(channel).or_default();
        *read = number.min(self.last).max(*read);
    }

    pub fn lines(&self, channel: u32) -> impl DoubleEndedIterator<Item = &Arc<Line>> {
        self.lines
            .iter()
            .filter(move |line| line.channel == channel)
    }

    pub fn read_until(&self, channel: u32) -> u64 {
        self.read.get(&channel).copied().unwrap_or(0)
    }

    /// How many messages of others the user did not see.
    pub fn new_in(&self, channel: u32) -> usize {
        self.new_after(channel, self.read_until(channel)).count()
    }

    /// The messages of others after this line.
    pub fn new_after(&self, channel: u32, number: u64) -> impl Iterator<Item = &Arc<Line>> {
        self.lines(channel)
            .filter(move |line| line.number > number && line.is_theirs())
    }

    fn add(&mut self, channel: u32, what: What) {
        self.last += 1;
        let line = Line {
            number: self.last,
            channel,
            what,
        };
        self.bytes += line.bytes();
        self.lines.push_back(Arc::new(line));
        while self.lines.len() > MOST || (self.bytes > MOST_BYTES && self.lines.len() > 1) {
            self.bytes -= self.lines.pop_front().map_or(0, |line| line.bytes());
        }
    }

    fn remove(&mut self, number: u64) {
        if let Some(place) = self.lines.iter().position(|line| line.number == number) {
            self.bytes -= self.lines.remove(place).map_or(0, |line| line.bytes());
        }
    }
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

/// How many are new, for people.
pub fn count(new: usize) -> String {
    if new > 99 {
        "99+ new".into()
    } else {
        format!("{new} new")
    }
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
            What::Ours { .. } => 'o',
        };
        chat.lines(channel).map(kind).collect()
    }

    #[test]
    fn only_what_others_wrote_and_nobody_saw_is_new() {
        let mut chat = Chat::default();
        chat.enter(1);
        assert_eq!(chat.new_in(1), 0);
        hello(&mut chat, 1);
        chat.say(1, "mine".into(), None);
        chat.miss(3);
        hello(&mut chat, 1);
        assert_eq!(chat.new_in(1), 2);
        assert_eq!(chat.new_in(2), 0);

        let first = chat.lines(1).next().unwrap().number;
        chat.read(1, first);
        assert_eq!(chat.new_in(1), 1);
        chat.read(1, u64::MAX);
        assert_eq!(chat.new_in(1), 0);
        // An answer that comes late, or a number that does not exist yet, hides nothing.
        chat.read(1, first);
        assert_eq!(chat.new_in(1), 0);
        hello(&mut chat, 1);
        assert_eq!(chat.new_in(1), 1);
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
        assert_eq!((chat.new_in(1), chat.new_in(2)), (2, 1));
        chat.read(2, u64::MAX);
        assert_eq!((chat.new_in(1), chat.new_in(2)), (2, 0));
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
        assert_eq!(chat.new_in(1), 0);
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
        assert_eq!(chat.new_in(4), 2);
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
        chat.read(1, 1);
        chat.retain(|channel| channel == 2);
        assert_eq!((kinds(&chat, 1), kinds(&chat, 2)), ("".into(), "t".into()));
        assert_eq!((chat.bytes, chat.read_until(1)), (11, 0));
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
        assert_eq!((chat.lines.len(), chat.new_in(1)), (MOST, MOST));
        let long = "x".repeat(text::MAX_SHOWN);
        for _ in 0..MOST {
            chat.receive(from("Fennel", TextPlace::Channel(1), &long));
        }
        assert!(chat.bytes <= MOST_BYTES);
        let real: usize = chat.lines.iter().map(|line| line.bytes()).sum();
        assert_eq!(chat.bytes, real);
        assert_eq!(count(MOST), "99+ new");
        assert_eq!(count(1), "1 new");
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
}
