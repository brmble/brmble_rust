//! One room: a piece of what was written, without holes, up to the newest event, and how far the user read.
//!
//! **The order is that of the server**, never that of the times, which every sender can choose. Also events that say
//! nothing to us have their place, because the read position can be at any of them.

use std::collections::{HashMap, VecDeque};
use std::{fmt, mem};

use crate::answers::{Author, Event, Page, RoomNews, What};
use crate::text::Plain;

/// Events of a room that stay. More come back from the server when somebody wants to see them.
const MAX_KEPT: usize = 300;
/// The same while the user looks at the room, so that he can scroll back.
const MAX_OPEN: usize = 2000;
/// New ones do not push away what he looks at, until it is this many.
const MOST: usize = 2 * MAX_OPEN;
/// So many older events are fetched to find the read position.
const SEARCH: usize = 100;
/// A page counts as so many at least, or empty ones would go on without end.
const PAGE: usize = 10;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub id: String,
    pub author: Author,
    pub at: u64,
    pub what: What,
    is_ours: bool,
    /// The place in the order just before this one. Only the first of an answer knows it.
    before: Option<String>,
}

/// How much the user did not read yet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Unread {
    pub count: usize,
    /// There are more, or it is not known yet. Show it as "99+", or as "10+".
    pub more: bool,
    /// The first new message that we have. The line "new" goes above it.
    pub first: Option<String>,
}

/// What the server says that the user read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Position {
    id: String,
    /// It can be a little newer than what we have: somebody reads and writes between two parts of one answer. After
    /// the next answer it cannot, so if we do not have it then, it is older.
    is_settled: bool,
}

/// Without what somebody wrote, and who he is.
impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Entry").field(&self.what).finish()
    }
}

#[derive(Default)]
pub(crate) struct Room {
    entries: VecDeque<Entry>,
    /// The first entry is the first event of the room.
    is_whole: bool,
    /// An answer said that there is more, and had nothing that we can keep. Then this is where older messages begin,
    /// if anybody knows, until something comes after it.
    gap: Option<Option<String>>,
    /// The newest position of the server that we know.
    server: Option<Position>,
    /// The user read further than that, up to here. The server has to hear it.
    ours: Option<String>,
    /// He read up to here before the server named a position that we do not have. So a number never goes up because
    /// of a position.
    known: Option<String>,
    /// It is settled what is from before the first start.
    has_begun: bool,
    /// How many events came while we looked for the position.
    searched: usize,
    /// It was made while we were there. So nothing in it is from before the first start.
    pub is_new: bool,
    /// The server does not want to know this position. It only counts here.
    refused: Option<String>,
}

impl fmt::Debug for Room {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Room")
            .field("entries", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Room {
    pub fn new(is_new: bool) -> Self {
        Self {
            is_new,
            ..Self::default()
        }
    }

    /// Nothing that somebody wrote stays, only how far it was read. The server can lack that still, and then all that
    /// is written until we come back would count as read.
    pub fn empty(&mut self) {
        self.remember();
        self.lose_start();
        let old = mem::take(self);
        *self = Self {
            ours: old.ours,
            known: old.known,
            has_begun: old.has_begun,
            is_new: old.is_new,
            refused: old.refused,
            ..Self::default()
        };
    }

    /// What is here goes before the first position is known. Then nobody can tell any more what is from before the first
    /// start, so nothing is: rather too much that is new than too little.
    fn lose_start(&mut self) {
        let was_here = !self.entries.is_empty() || self.gap.is_some();
        self.is_new |= was_here && !self.has_begun;
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    /// Most of the time it is one of the last.
    fn place(&self, id: &str) -> Option<usize> {
        self.entries.iter().rposition(|entry| entry.id == id)
    }

    pub fn has(&self, id: &str) -> bool {
        self.place(id).is_some()
    }

    /// The newest entry that was read, as far as we have it.
    fn read_until(&self) -> Option<usize> {
        let server = self.server.as_ref().map(|position| position.id.as_str());
        let marks = [server, self.ours.as_deref(), self.known.as_deref()];
        let marks = marks.into_iter().flatten();
        marks.filter_map(|id| self.place(id)).max()
    }

    /// The user saw this, and with it all before it.
    pub fn read(&mut self, id: &str) {
        self.seen(id);
        self.pass_ours();
    }

    /// Our own messages are not new, up to the first one of somebody else that is.
    fn pass_ours(&mut self) {
        let start = match self.read_until() {
            Some(read) => read + 1,
            None if self.is_whole => 0,
            // Before what we have there can be something new.
            None => return,
        };
        let messages = self.entries.iter().skip(start);
        let messages = messages.filter(|entry| matches!(entry.what, What::Message { .. }));
        let last = messages.take_while(|entry| entry.is_ours).last();
        if let Some(id) = last.map(|entry| entry.id.clone()) {
            self.seen(&id);
        }
    }

    /// The user saw this. An older one than before changes nothing.
    fn seen(&mut self, id: &str) {
        let Some(place) = self.place(id) else { return };
        if self.read_until().is_none_or(|read| place > read) {
            self.ours = Some(id.to_owned());
        }
    }

    /// What to tell the server. **Never an older position than it has**: everything after it would be new again,
    /// also in the old client.
    pub fn to_tell(&self) -> Option<&str> {
        let ours = self.ours.as_deref()?;
        let place = self.place(ours)?;
        let is_newer = match &self.server {
            None => true,
            Some(server) => match self.place(&server.id) {
                Some(server) => place > server,
                None => server.is_settled,
            },
        };
        (is_newer && self.refused.as_deref() != Some(ours)).then_some(ours)
    }

    /// The server took this position.
    pub fn told(&mut self, id: &str) {
        // It named one that is too new for us, and nobody knows which of the two came last. The next answer tells.
        let ahead = self.server.as_ref().filter(|server| !server.is_settled);
        if ahead.is_none_or(|server| self.has(&server.id)) {
            self.went_back(id);
        }
    }

    /// The server has this position now, and perhaps we know a newer one.
    fn went_back(&mut self, id: &str) {
        self.remember();
        self.server = Some(Position {
            id: id.to_owned(),
            is_settled: true,
        });
        // While this was on its way, the user can have read more here, or in another client that the server told us
        // about. Then it has an older one now, because of us.
        let newer = self
            .read_until()
            .filter(|read| Some(*read) > self.place(id));
        self.ours = newer.map(|read| self.entries[read].id.clone());
    }

    /// If the server is behind what we know because of one of `ours`, it has to hear the newer one again.
    pub fn compare(&mut self, ours: &VecDeque<String>) {
        let Some(server) = &self.server else { return };
        let place = self.place(&server.id);
        let is_known = place.is_some() || server.is_settled;
        let read = self.read_until().filter(|read| Some(*read) > place);
        if is_known
            && ours.contains(&server.id)
            && let Some(read) = read
        {
            self.ours = Some(self.entries[read].id.clone());
        }
    }

    fn remember(&mut self) {
        if let Some(read) = self.read_until() {
            self.known = Some(self.entries[read].id.clone());
        }
    }

    /// The server refuses this one for good, so it is not asked again and again.
    pub fn refuse(&mut self, id: String) {
        self.refused = Some(id);
    }

    pub fn unread(&self) -> Unread {
        let read = self.read_until();
        let is_counted =
            |entry: &&Entry| matches!(entry.what, What::Message { .. }) && !entry.is_ours;
        let mut new = self
            .entries
            .iter()
            .skip(read.map_or(0, |read| read + 1))
            .filter(is_counted);
        let first = new.next().map(|entry| entry.id.clone());
        let count = usize::from(first.is_some()) + new.count();
        let has_some = !self.entries.is_empty() || self.gap.is_some();
        let more = read.is_none() && !self.is_whole && has_some;
        Unread {
            // Who gave up does not know that there is nothing.
            count: count.max(usize::from(more && self.gave_up())),
            more,
            first,
        }
    }

    fn gave_up(&self) -> bool {
        self.searched >= SEARCH || self.older().is_none()
    }

    /// Where older messages begin. `None` if there are none, if nobody knows, or if this is all that has a place: then
    /// what the user looks at stays, and what is older does not come.
    pub fn older(&self) -> Option<&str> {
        let has_place = !self.is_whole && self.entries.len() < MAX_OPEN;
        let before = match self.entries.front() {
            Some(first) => &first.before,
            None => self.gap.as_ref()?,
        };
        before.as_deref().filter(|_| has_place)
    }

    /// The server does not give what is older than this place. The room can begin somewhere else by now.
    pub fn lose_older(&mut self, from: &str) {
        if self.older() == Some(from) {
            self.begin_at(None);
        }
    }

    /// What is older than all that we have begins there.
    fn begin_at(&mut self, before: Option<String>) {
        match self.entries.front_mut() {
            Some(first) => first.before = before,
            None => self.gap = Some(before),
        }
    }

    pub fn is_whole(&self) -> bool {
        self.is_whole
    }

    pub fn has_older(&self) -> bool {
        self.older().is_some()
    }

    /// Where to look for the read position, if it is not here.
    pub fn search(&self) -> Option<&str> {
        let is_lost = self.read_until().is_none() && self.searched < SEARCH;
        self.older().filter(|_| is_lost)
    }

    /// Another answer came, so a position from before it is not from the future.
    pub fn settle(&mut self) {
        if let Some(server) = &mut self.server {
            server.is_settled = true;
        }
    }

    /// `is_first` is whether we asked from the start, and not for what came after something.
    pub fn on_news(&mut self, news: RoomNews, is_first: bool, us: &str, is_open: bool) {
        // The first answer has all that we know, but one without anything is only a gap if it says so.
        let may_have_gap = news.limited || (is_first && !news.events.is_empty());
        self.add(news.events, may_have_gap, news.before, is_first, us);
        if let Some(id) = news.fully_read {
            let (old, new) = (self.read_until(), self.place(&id));
            // The newest counts. A step back is one that somebody else did not mean, or an answer that is late.
            let is_back = new.is_some() && new < old;
            self.remember();
            self.server = Some(Position {
                id,
                is_settled: false,
            });
            if new.is_some() && !is_back {
                self.ours = None;
            }
        } else if is_first {
            self.begin(self.entries.back().map(|entry| entry.id.clone()));
        }
        self.pass_ours();
        self.trim(is_open);
    }

    /// The server knows no position. Then everything from before we came counts as read, and that is up to `last`.
    fn begin(&mut self, last: Option<String>) {
        if self.has_begun || self.server.is_some() {
            return;
        }
        let start = if !self.is_new {
            if last.is_none() && self.has_older() {
                // It is before the gap.
                return;
            }
            last
        } else if self.is_whole {
            // All of it is new. The position goes to the start, or the next start would count it as read.
            self.entries.front().map(|entry| entry.id.clone())
        } else {
            return;
        };
        if let Some(id) = start {
            self.seen(&id);
        }
        self.has_begun = true;
    }

    /// Puts the events where the server has them, each one once.
    fn add(
        &mut self,
        events: Vec<Event>,
        may_have_gap: bool,
        before: Option<String>,
        is_first: bool,
        us: &str,
    ) {
        let overlaps = events.iter().any(|event| self.has(&event.id));
        if may_have_gap && !overlaps {
            // Between what we have and this there are messages that we do not have. A number that ignores those
            // would be too low, so the search for the position starts anew.
            self.remember();
            self.lose_start();
            self.entries.clear();
            self.is_whole = false;
            self.searched = 0;
            self.gap = None;
            if events.is_empty() {
                self.gap = Some(before);
                return;
            }
        }
        let mut before = before;
        // Those before the first one that we have go in front of it.
        let first = events.iter().find_map(|event| self.place(&event.id));
        let mut next = first.unwrap_or(self.entries.len());
        let mut elsewhere = Vec::new();
        for event in events {
            if let Some(place) = self.place(&event.id) {
                if before.is_some() && place == 0 {
                    self.entries[0].before = before.take();
                }
                before = None;
                next = place + 1;
                continue;
            }
            if is_from_elsewhere(&event, is_first, us) {
                elsewhere.push(event.id.clone());
            }
            let entry = self.entry(event, before.take(), us);
            self.is_whole |= next == 0 && entry.what == What::Start;
            self.entries.insert(next, entry);
            next += 1;
        }
        // Who writes there has read there what was before it.
        for id in elsewhere {
            self.seen(&id);
        }
    }

    /// Applies what the event does to others, and what others did to it.
    fn entry(&mut self, event: Event, before: Option<String>, us: &str) -> Entry {
        if let What::Deletion { of } = &event.what
            && let Some(place) = self.place(of)
        {
            // The text goes at once.
            self.entries[place].what = What::Deleted;
        }
        let is_deleted = self
            .entries
            .iter()
            .any(|entry| matches!(&entry.what, What::Deletion { of } if *of == event.id));
        Entry {
            is_ours: event.author.user.as_deref() == Some(us),
            id: event.id,
            author: event.author,
            at: event.at,
            what: if is_deleted {
                What::Deleted
            } else {
                event.what
            },
            before,
        }
    }

    /// `from` is where the page was asked from. If the room begins somewhere else by now, it is too late.
    pub fn on_page(&mut self, page: Page, from: &str, us: &str) {
        if self.older() != Some(from) {
            return;
        }
        self.searched += page.events.len().max(PAGE);
        // One that gives the same place again would go on without end.
        let before = page.before.filter(|before| before != from);
        let last = page.events.last().map(|event| event.id.clone());
        let mut elsewhere = None;
        for event in page.events.into_iter().rev() {
            if self.has(&event.id) {
                continue;
            }
            if elsewhere.is_none() && is_from_elsewhere(&event, true, us) {
                elsewhere = Some(event.id.clone());
            }
            let entry = self.entry(event, None, us);
            self.is_whole |= entry.what == What::Start;
            self.entries.push_front(entry);
        }
        self.is_whole |= page.is_start;
        self.begin_at(before);
        if let Some(id) = elsewhere {
            self.seen(&id);
        }
        self.begin(last);
        self.pass_ours();
    }

    pub fn trim(&mut self, is_open: bool) {
        let most = if is_open { MOST } else { MAX_KEPT };
        let Some(over) = self
            .entries
            .len()
            .checked_sub(most)
            .filter(|over| *over > 0)
        else {
            return;
        };
        // Only where an answer began it is known how to come back to what goes.
        let edge = (over..self.entries.len()).find(|place| self.entries[*place].before.is_some());
        self.entries.drain(..edge.unwrap_or(over));
        self.is_whole = false;
    }

    /// All that is here, the oldest first, and each message with its text after its edits. The bridge can edit nothing,
    /// so the user is enough. This goes through them once: it runs for every change of an open room, and somebody who
    /// went far back has many of them.
    pub fn texts(&self) -> Vec<(&Entry, Option<(&Plain, bool)>)> {
        // From the newest to the oldest, so these are the edits that come after a message, and the last one counts.
        let mut edits: HashMap<_, &Plain> = HashMap::new();
        let mut texts = Vec::with_capacity(self.entries.len());
        for entry in self.entries.iter().rev() {
            let text = match &entry.what {
                What::Message { text, .. } => {
                    // Nobody changes what somebody else said.
                    let edit = edits.get(&(entry.id.as_str(), &entry.author)).copied();
                    Some((edit.unwrap_or(text), edit.is_some()))
                }
                What::Edit { of, text } => {
                    edits.entry((of.as_str(), &entry.author)).or_insert(text);
                    None
                }
                _ => None,
            };
            texts.push((entry, text));
        }
        texts.reverse();
        texts
    }

    pub fn bytes(&self) -> usize {
        self.entries
            .iter()
            .map(|entry| text_of(entry).map_or(0, |text| text.text.len()))
            .sum()
    }

    /// Lets go of the oldest texts until so many bytes are gone. The messages still count.
    pub fn forget(&mut self, bytes: usize) {
        let mut left = bytes;
        for entry in &mut self.entries {
            if left == 0 {
                return;
            }
            if let What::Message { text, .. } | What::Edit { text, .. } = &mut entry.what
                && !text.text.is_empty()
            {
                left = left.saturating_sub(text.text.len());
                *text = Plain {
                    text: String::new(),
                    cut: true,
                };
            }
        }
    }
}

fn text_of(entry: &Entry) -> Option<&Plain> {
    match &entry.what {
        What::Message { text, .. } | What::Edit { text, .. } => Some(text),
        _ => None,
    }
}

/// Whether it is ours and this program did not send it. **What this program sent says nothing about what is before it:**
/// somebody else can have written just then, in a channel that the user does not look at any more. In a history nobody
/// can tell the two apart, except for what the bridge brought.
fn is_from_elsewhere(event: &Event, is_history: bool, us: &str) -> bool {
    matches!(event.what, What::Message { .. })
        && event.author.user.as_deref() == Some(us)
        && event.transaction.is_none()
        && (!is_history || event.author.name.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_edit_of_the_same_person_counts() {
        let plain = |text: &str| Plain {
            text: text.into(),
            cut: false,
        };
        let event = |id: &str, user: &str, what| Event {
            id: id.into(),
            author: Author {
                user: Some(user.into()),
                name: None,
            },
            at: 1,
            what,
            transaction: None,
            renames: None,
        };
        let says = |id: &str, user: &str| {
            let what = What::Message {
                text: plain(id),
                file: None,
                reply_to: None,
            };
            event(id, user, what)
        };
        let edits = |id: &str, user: &str, of: &str| {
            let what = What::Edit {
                of: of.into(),
                text: plain(id),
            };
            event(id, user, what)
        };
        let news = RoomNews {
            events: vec![
                edits("too early", "a", "3"),
                says("1", "a"),
                says("2", "a"),
                edits("first", "a", "1"),
                says("3", "a"),
                edits("last", "a", "1"),
                edits("of somebody else", "b", "1"),
                edits("of somebody else too", "b", "2"),
            ],
            ..RoomNews::default()
        };
        let mut room = Room::default();
        room.on_news(news, true, "c", false);
        let texts = room.texts().into_iter();
        let texts = texts.filter_map(|(_, text)| text);
        let texts: Vec<_> = texts
            .map(|(text, is_edited)| (text.text.as_str(), is_edited))
            .collect();
        assert_eq!(texts, [("last", true), ("2", false), ("3", false)]);
    }

    /// A log or a panic can show any of these.
    #[test]
    fn nobody_can_read_a_message_in_a_debug_line() {
        let author = Author {
            user: Some("@juniper:a.test".into()),
            name: Some("Juniper".into()),
        };
        let text = Plain {
            text: "the secret".into(),
            cut: false,
        };
        let event = Event {
            id: "$1".into(),
            author: author.clone(),
            at: 1,
            what: What::Message {
                text: text.clone(),
                file: None,
                reply_to: None,
            },
            transaction: None,
            renames: Some(("@juniper:a.test".into(), "Juniper".into())),
        };
        let news = || RoomNews {
            events: vec![event.clone()],
            ..RoomNews::default()
        };
        let mut room = Room::default();
        room.on_news(news(), true, "@1:a.test", false);
        let entry = room.entries().next().unwrap();
        let shown = format!("{author:?} {text:?} {event:?} {entry:?} {room:?}");
        for secret in ["uniper", "secret"] {
            assert!(!shown.contains(secret), "{shown}");
        }
    }
}
