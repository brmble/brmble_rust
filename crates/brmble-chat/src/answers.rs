//! Reads what the server answers.
//!
//! Each part is read on its own. One of another shape than expected is left out, and the rest still counts: a single
//! odd event may not stop the chat. Unknown fields are ignored.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use crate::text::{self, Plain, is_id, is_token};

/// Rooms and names from one answer. A server with more is not one that people talk on.
const MAX_ROOMS: usize = 2000;
const MAX_NAMES: usize = 10_000;
/// Events of one room in one answer. We ask for 50 at most.
const MAX_EVENTS: usize = 1000;
/// New events of a room in one answer. A room keeps more than these, so the way to the older ones stays.
const MAX_NEW: usize = 250;

/// Any value. `None` if it is missing, or of another shape than `T`.
struct Loose<T>(Option<T>);

impl<T> Default for Loose<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Loose<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <&'de RawValue>::deserialize(deserializer)?;
        Ok(Self(serde_json::from_str(raw.get()).ok()))
    }
}

type Map<'a> = BTreeMap<String, &'a RawValue>;

fn read<'a, T: Deserialize<'a>>(raw: &'a RawValue) -> Option<T> {
    serde_json::from_str(raw.get()).ok()
}

fn parse<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, Shape> {
    let body = std::str::from_utf8(body).map_err(|_| Shape)?;
    serde_json::from_str(body).map_err(|_| Shape)
}

/// An answer is not what it should be. It does not say more: that would be text of the server in a log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape;

/// What `/auth/token` says about us.
pub(crate) struct Login {
    pub token: String,
    pub user: String,
    /// Writes what comes from plain Mumble.
    pub bot: String,
    pub channels: BTreeMap<u32, String>,
    /// By the user at the other end.
    pub direct: BTreeMap<String, String>,
    /// Names by user.
    pub names: Vec<(String, String)>,
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Login(..)")
    }
}

impl Login {
    pub fn parse(body: &[u8]) -> Result<Self, Shape> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer<'a> {
            #[serde(borrow)]
            matrix: Matrix<'a>,
            /// Users by name.
            #[serde(default, borrow)]
            user_mappings: Loose<Map<'a>>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Matrix<'a> {
            access_token: String,
            user_id: String,
            #[serde(default)]
            bot_user_id: Loose<String>,
            #[serde(default, borrow)]
            room_map: Loose<Map<'a>>,
            #[serde(default, borrow)]
            dm_room_map: Loose<Map<'a>>,
        }
        let Answer {
            matrix,
            user_mappings,
        } = parse(body)?;
        if !is_token(&matrix.access_token) || !is_id(&matrix.user_id, '@') {
            return Err(Shape);
        }
        let room = |raw: &RawValue| read::<String>(raw).filter(|room| is_id(room, '!'));
        let channels = matrix.room_map.0.unwrap_or_default().into_iter();
        let channels = channels.filter_map(|(id, raw)| Some((id.parse().ok()?, room(raw)?)));
        let direct = matrix.dm_room_map.0.unwrap_or_default().into_iter();
        let direct = direct.filter(|(user, _)| is_id(user, '@'));
        let names = user_mappings.0.unwrap_or_default().into_iter();
        let names = names.filter_map(|(name, raw)| {
            let user = read::<String>(raw).filter(|user| is_id(user, '@'))?;
            Some((user, text::name(&name)?))
        });
        Ok(Self {
            token: matrix.access_token,
            user: matrix.user_id,
            // Without one nobody is the bridge.
            bot: matrix
                .bot_user_id
                .0
                .filter(|bot| is_id(bot, '@'))
                .unwrap_or_default(),
            channels: channels.take(MAX_ROOMS).collect(),
            direct: direct
                .filter_map(|(user, raw)| Some((user, room(raw)?)))
                .take(MAX_ROOMS)
                .collect(),
            names: names.take(MAX_NAMES).collect(),
        })
    }
}

/// Which of these channels the user may read. **What is missing or odd is a no.**
pub(crate) fn readable(body: &[u8]) -> Result<Vec<u32>, Shape> {
    #[derive(Deserialize)]
    struct Answer<'a> {
        #[serde(borrow)]
        channels: Map<'a>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Rights {
        can_read: bool,
    }
    let answer: Answer = parse(body)?;
    let channels = answer.channels.into_iter().filter_map(|(id, raw)| {
        let can_read = read::<Rights>(raw).is_some_and(|rights| rights.can_read);
        id.parse().ok().filter(|_| can_read)
    });
    Ok(channels.collect())
}

/// Whether this message of the WebSocket says that the rights can be others now.
pub(crate) fn changes_access(message: &str) -> bool {
    #[derive(Deserialize)]
    struct Push {
        #[serde(rename = "type")]
        kind: String,
    }
    let push: Option<Push> = serde_json::from_str(message).ok();
    push.is_some_and(|push| {
        matches!(
            push.kind.as_str(),
            "acl.changed" | "acl.passwordStateChanged"
        )
    })
}

/// Why the server said no.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Refusal {
    pub is_unknown_token: bool,
    /// So long it does not want to hear from us.
    pub retry_after: Option<Duration>,
}

impl Refusal {
    pub fn parse(body: &[u8]) -> Self {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Answer {
            errcode: Loose<String>,
            retry_after_ms: Loose<u64>,
        }
        let answer: Answer = parse(body).unwrap_or_default();
        Self {
            is_unknown_token: answer.errcode.0.as_deref() == Some("M_UNKNOWN_TOKEN"),
            retry_after: answer.retry_after_ms.0.map(Duration::from_millis),
        }
    }
}

/// The id of a message that the server took.
pub(crate) fn stored(body: &[u8]) -> Result<String, Shape> {
    #[derive(Deserialize)]
    struct Answer {
        event_id: String,
    }
    let answer: Answer = parse(body)?;
    Some(answer.event_id)
        .filter(|id| is_id(id, '$'))
        .ok_or(Shape)
}

/// Who wrote something. The user is known for sure, and the name is only for people.
#[derive(Clone, PartialEq, Eq, Hash, Default)]
pub(crate) struct Author {
    pub user: Option<String>,
    /// What the bridge says. Otherwise the names of the users have it.
    pub name: Option<String>,
}

impl fmt::Debug for Author {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Author(..)")
    }
}

/// Something that somebody sent with a message or in place of it.
#[derive(Clone, PartialEq, Eq)]
pub struct Attachment {
    pub kind: Attached,
    /// What the sender calls it, on one line. It can say anything, also something false.
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attached {
    Picture,
    Video,
    Sound,
    File,
}

impl Attached {
    fn of(kind: Option<&str>) -> Option<Self> {
        Some(match kind? {
            "m.image" => Self::Picture,
            "m.video" => Self::Video,
            "m.audio" => Self::Sound,
            "m.file" => Self::File,
            _ => return None,
        })
    }

    /// That somebody sent it, in our words.
    pub fn text(self) -> &'static str {
        match self {
            Self::Picture => "Sent a picture, which this version does not show",
            Self::Video => "Sent a video, which this version does not show",
            Self::Sound => "Sent a sound, which this version does not play",
            Self::File => "Sent a file, which this version does not open",
        }
    }
}

impl fmt::Debug for Attachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Attachment").field(&self.kind).finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum What {
    Message {
        text: Plain,
        file: Option<Attachment>,
        reply_to: Option<String>,
    },
    /// Another text for an older message.
    Edit {
        of: String,
        text: Plain,
    },
    Deletion {
        of: String,
    },
    /// There was something. It is deleted.
    Deleted,
    /// The room begins with this.
    Start,
    Other,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Event {
    pub id: String,
    pub author: Author,
    /// Milliseconds since 1970, as the server says. **Only to show**: it does not order anything.
    pub at: u64,
    pub what: What,
    /// If we sent it: how we called it.
    pub transaction: Option<String>,
    /// Somebody has another name now.
    pub renames: Option<(String, String)>,
}

impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Event").field(&self.what).finish()
    }
}

#[derive(Deserialize)]
struct RawEvent {
    event_id: String,
    #[serde(default, rename = "type")]
    kind: Loose<String>,
    #[serde(default)]
    sender: Loose<String>,
    #[serde(default)]
    origin_server_ts: Loose<u64>,
    #[serde(default)]
    content: Loose<Content>,
    #[serde(default)]
    redacts: Loose<String>,
    #[serde(default)]
    unsigned: Loose<Unsigned>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Content {
    body: Loose<String>,
    msgtype: Loose<String>,
    filename: Loose<String>,
    displayname: Loose<String>,
    membership: Loose<String>,
    redacts: Loose<String>,
    #[serde(rename = "m.new_content")]
    new: Loose<NewContent>,
    #[serde(rename = "m.relates_to")]
    relates: Loose<Relation>,
    #[serde(rename = "com.brmble.author_matrix_user_id")]
    author: Loose<String>,
}

#[derive(Deserialize)]
struct NewContent {
    body: String,
    #[serde(default)]
    msgtype: Loose<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Relation {
    rel_type: Loose<String>,
    event_id: Loose<String>,
    #[serde(rename = "m.in_reply_to")]
    reply: Loose<Target>,
}

#[derive(Deserialize)]
struct Target {
    event_id: String,
}

#[derive(Deserialize)]
struct Unsigned {
    #[serde(default)]
    transaction_id: Loose<String>,
    /// Anything. That it is there says enough.
    redacted_because: Option<serde::de::IgnoredAny>,
}

impl Event {
    /// `None` only without an id. An event that says nothing to us still has its place in the order, because the
    /// read position can be there.
    fn read(raw: &RawValue, bot: &str) -> Option<Self> {
        let raw: RawEvent = read(raw)?;
        let event_id = |id: Option<String>| id.filter(|id| is_id(id, '$'));
        let id = event_id(Some(raw.event_id))?;
        let sender = raw.sender.0.filter(|sender| is_id(sender, '@'));
        let content = raw.content.0.unwrap_or_default();
        let kind = raw.kind.0.unwrap_or_default();
        let unsigned = raw.unsigned.0;
        let is_deleted = unsigned
            .as_ref()
            .is_some_and(|it| it.redacted_because.is_some());
        let of_bridge = sender.as_deref() == Some(bot);
        let mut renames = None;
        let mut author = Author {
            user: sender.clone(),
            name: None,
        };
        let what = match kind.as_str() {
            "m.room.message" if is_deleted => What::Deleted,
            "m.room.message" => {
                let relation = content.relates.0.unwrap_or_default();
                let target = event_id(relation.event_id.0);
                let is_edit = relation.rel_type.0.as_deref() == Some("m.replace");
                let kind = Attached::of(content.msgtype.0.as_deref());
                // The text of a new file would be its name.
                let is_text = |new: &NewContent| Attached::of(new.msgtype.0.as_deref()).is_none();
                // Also without a name it was sent.
                let body = content.body.0.or(kind.map(|_| String::new()));
                match (body, content.new.0.filter(is_text), target) {
                    (_, Some(new), Some(of)) if is_edit => What::Edit {
                        of,
                        text: Plain::of(&new.body),
                    },
                    // An edit of nothing is not a new message.
                    _ if is_edit => What::Other,
                    (Some(body), ..) => {
                        let mut body = body.as_str();
                        if of_bridge && let Some((name, rest)) = bridged(body) {
                            // The bridge knows him by his certificate, or not at all. From anybody else this field
                            // is only a claim.
                            author = Author {
                                user: content.author.0.filter(|user| is_id(user, '@')),
                                name: Some(name),
                            };
                            body = rest;
                        }
                        let reply_to = event_id(relation.reply.0.map(|reply| reply.event_id));
                        if reply_to.is_some() {
                            body = without_quote(body);
                        }
                        // The body of a file is its name, or words that go with it if the name stands elsewhere.
                        let filename = content.filename.0;
                        let filename = filename.filter(|name| text::name(name).is_some());
                        let words = filename.as_ref().filter(|filename| *filename != body);
                        let text = match (kind, words) {
                            (Some(_), None) => Plain::default(),
                            _ => Plain::of(body),
                        };
                        let file = kind.map(|kind| Attachment {
                            kind,
                            name: text::name(filename.as_deref().unwrap_or(body)),
                        });
                        What::Message {
                            text,
                            file,
                            reply_to,
                        }
                    }
                    _ => What::Other,
                }
            }
            "m.room.redaction" => {
                let of = event_id(raw.redacts.0).or_else(|| event_id(content.redacts.0));
                of.map_or(What::Other, |of| What::Deletion { of })
            }
            "m.room.create" => What::Start,
            "m.room.member" if content.membership.0.as_deref() == Some("join") => {
                let name = content.displayname.0.and_then(|name| text::name(&name));
                renames = sender.zip(name);
                What::Other
            }
            _ => What::Other,
        };
        Some(Self {
            id,
            author,
            at: raw.origin_server_ts.0.unwrap_or_default(),
            what,
            transaction: unsigned
                .and_then(|it| it.transaction_id.0)
                .filter(|id| is_token(id)),
            renames,
        })
    }
}

/// `[name]: text`, as the bridge writes it.
fn bridged(body: &str) -> Option<(String, &str)> {
    let (name, text) = body.strip_prefix('[')?.split_once("]: ")?;
    Some((text::name(name)?, text))
}

/// Without the old message that a reply repeats at its start.
fn without_quote(body: &str) -> &str {
    let mut rest = body;
    while rest.starts_with("> ") {
        rest = rest.split_once('\n').map_or("", |(_, rest)| rest);
    }
    if rest.len() == body.len() {
        return body;
    }
    // A reply that only repeats says more than nothing.
    Some(rest.trim_start())
        .filter(|rest| !rest.is_empty())
        .unwrap_or(body)
}

/// As many as `most` of the newest, the oldest first, and whether there were more.
fn newest<'a>(
    newest_first: impl Iterator<Item = &'a RawValue>,
    most: usize,
    bot: &str,
) -> (Vec<Event>, bool) {
    let mut all = newest_first.filter_map(|raw| Event::read(raw, bot));
    let mut events: Vec<Event> = all.by_ref().take(most).collect();
    events.reverse();
    (events, all.next().is_some())
}

fn names(members: Option<Vec<&RawValue>>, bot: &str) -> Vec<(String, String)> {
    let members = members.unwrap_or_default().into_iter().rev();
    let (members, _) = newest(members, MAX_EVENTS, bot);
    members.into_iter().filter_map(|it| it.renames).collect()
}

/// What is new in one room.
#[derive(Default)]
pub(crate) struct RoomNews {
    /// The oldest first.
    pub events: Vec<Event>,
    /// There are messages between what came before and these.
    pub limited: bool,
    /// The place just before these.
    pub before: Option<String>,
    /// The user read up to here, says the server.
    pub fully_read: Option<String>,
    /// Names from the members that came along.
    pub names: Vec<(String, String)>,
}

pub(crate) struct Sync {
    pub next: String,
    pub rooms: BTreeMap<String, RoomNews>,
}

#[derive(Deserialize)]
struct Events<'a> {
    #[serde(borrow)]
    events: Vec<&'a RawValue>,
}

impl Sync {
    /// **The server gives more rooms than we ask for**, so the caller has to look which ones it wants. Only those
    /// that are `wanted` are read any further.
    pub fn parse(
        body: &[u8],
        bot: &str,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<(Self, Vec<String>), Shape> {
        #[derive(Deserialize)]
        struct Answer<'a> {
            next_batch: String,
            #[serde(default, borrow)]
            rooms: Loose<Rooms<'a>>,
        }
        #[derive(Deserialize)]
        struct Rooms<'a> {
            #[serde(default, borrow)]
            join: Loose<Map<'a>>,
        }
        #[derive(Deserialize)]
        struct Room<'a> {
            #[serde(default, borrow)]
            timeline: Loose<Timeline<'a>>,
            #[serde(default, borrow)]
            state: Loose<Events<'a>>,
            #[serde(default, borrow)]
            account_data: Loose<Events<'a>>,
        }
        #[derive(Deserialize)]
        struct Timeline<'a> {
            #[serde(default)]
            limited: Loose<bool>,
            #[serde(default)]
            prev_batch: Loose<String>,
            #[serde(default, borrow)]
            events: Loose<Vec<&'a RawValue>>,
        }
        let answer: Answer = parse(body)?;
        let next = Some(answer.next_batch)
            .filter(|next| is_token(next))
            .ok_or(Shape)?;
        let (mut rooms, mut others) = (BTreeMap::new(), Vec::new());
        let joined = answer.rooms.0.and_then(|rooms| rooms.join.0);
        for (id, raw) in joined.unwrap_or_default() {
            if !wanted(&id) {
                if others.len() < MAX_ROOMS && is_id(&id, '!') {
                    others.push(id);
                }
                continue;
            }
            let Some(room) = read::<Room>(raw) else {
                continue;
            };
            let mut news = RoomNews::default();
            if let Some(timeline) = room.timeline.0 {
                let events = timeline.events.0.unwrap_or_default().into_iter().rev();
                let (events, has_more) = newest(events, MAX_NEW, bot);
                news.events = events;
                news.limited = has_more || timeline.limited.0 == Some(true);
                // Nobody told the place before those that we keep. The end of the answer is one after them, and from
                // there a page finds the others.
                news.before = if has_more {
                    Some(next.clone())
                } else {
                    timeline.prev_batch.0.filter(|token| is_token(token))
                };
            }
            news.names = names(room.state.0.map(|state| state.events), bot);
            let data = room
                .account_data
                .0
                .map(|data| data.events)
                .unwrap_or_default();
            news.fully_read = data.into_iter().filter_map(fully_read).next_back();
            rooms.insert(id, news);
        }
        Ok((Self { next, rooms }, others))
    }
}

fn fully_read(raw: &RawValue) -> Option<String> {
    #[derive(Deserialize)]
    struct Mark {
        #[serde(rename = "type")]
        kind: String,
        content: Target,
    }
    let mark: Mark = read(raw)?;
    let is_mark = mark.kind == "m.fully_read" && is_id(&mark.content.event_id, '$');
    is_mark.then_some(mark.content.event_id)
}

/// A page of older messages.
pub(crate) struct Page {
    /// The oldest first, unlike in the answer.
    pub events: Vec<Event>,
    /// The place before them.
    pub before: Option<String>,
    /// The server says that there is nothing before them. An answer without events does not say that.
    pub is_start: bool,
    pub names: Vec<(String, String)>,
}

impl Page {
    pub fn parse(body: &[u8], bot: &str) -> Result<Self, Shape> {
        #[derive(Deserialize)]
        struct Answer<'a> {
            #[serde(borrow)]
            chunk: Vec<&'a RawValue>,
            /// One that nobody can read is not the same as none.
            end: Option<Loose<String>>,
            #[serde(default, borrow)]
            state: Loose<Vec<&'a RawValue>>,
        }
        let answer: Answer = parse(body)?;
        let (events, has_more) = newest(answer.chunk.into_iter(), MAX_EVENTS, bot);
        // The place in the answer is before those that did not fit, so there is no way to them.
        let end = answer.end.as_ref().filter(|_| !has_more);
        let before = end.and_then(|end| end.0.clone());
        Ok(Self {
            events,
            is_start: answer.end.is_none() && !has_more,
            before: before.filter(|end| is_token(end)),
            names: names(answer.state.0, bot),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const BOT: &str = "@brmble:a.test";

    fn message(sender: &str, content: Value) -> What {
        let event = json!({
            "event_id": "$1", "type": "m.room.message", "sender": sender, "content": content,
        });
        let raw = serde_json::value::to_raw_value(&event).unwrap();
        Event::read(&raw, BOT).unwrap().what
    }

    /// The text, what it is, and its name.
    fn parts(what: What) -> (String, Option<(Attached, Option<String>)>) {
        let What::Message { text, file, .. } = what else {
            panic!("{what:?}");
        };
        (text.text, file.map(|file| (file.kind, file.name)))
    }

    #[test]
    fn the_name_of_a_file_is_not_what_somebody_typed() {
        let sends = |sender, kind, body: &str| {
            parts(message(sender, json!({ "msgtype": kind, "body": body })))
        };
        let file = |kind, name: &str| (String::new(), Some((kind, Some(name.to_owned()))));
        let anna = "@anna:a.test";
        for (kind, wanted) in [
            ("m.image", Attached::Picture),
            ("m.video", Attached::Video),
            ("m.audio", Attached::Sound),
            ("m.file", Attached::File),
        ] {
            assert_eq!(sends(anna, kind, "a b.png"), file(wanted, "a b.png"));
        }
        // The bridge puts the name of the person before it.
        assert_eq!(
            sends(BOT, "m.image", "[Rook]: image.png"),
            file(Attached::Picture, "image.png")
        );
        // Whatever stands in it, it stays one short line.
        let (text, name) = sends(
            anna,
            "m.image",
            &format!("a\n\u{202e}b{}", "c".repeat(9000)),
        );
        let name = name.unwrap().1.unwrap();
        assert!(
            text.is_empty() && name.starts_with("a bccc") && name.len() == 100,
            "{name}"
        );
        assert_eq!(
            sends(anna, "m.image", " \n "),
            (String::new(), Some((Attached::Picture, None)))
        );
        assert_eq!(
            sends(anna, "m.text", "image.png"),
            ("image.png".into(), None)
        );
        assert_eq!(
            sends(anna, "m.notice", "image.png"),
            ("image.png".into(), None)
        );
    }

    #[test]
    fn words_with_a_file_are_shown() {
        let content = json!({ "msgtype": "m.image", "body": "look", "filename": "image.png" });
        let picture = |name: &str| Some((Attached::Picture, Some(name.to_owned())));
        assert_eq!(
            parts(message("@anna:a.test", content)),
            ("look".into(), picture("image.png"))
        );
        let content = json!({ "msgtype": "m.image", "body": "a.png", "filename": "a.png" });
        assert_eq!(
            parts(message("@anna:a.test", content)),
            (String::new(), picture("a.png"))
        );
        // A text has no file, whatever it says.
        let content = json!({ "msgtype": "m.text", "body": "look", "filename": "a.png" });
        assert_eq!(
            parts(message("@anna:a.test", content)),
            ("look".into(), None)
        );
    }

    #[test]
    fn a_file_without_a_name_is_still_there() {
        let picture = |name: Option<&str>| {
            let file = (Attached::Picture, name.map(str::to_owned));
            (String::new(), Some(file))
        };
        for content in [
            json!({ "msgtype": "m.image" }),
            json!({ "msgtype": "m.image", "body": 5 }),
            json!({ "msgtype": "m.image", "body": "" }),
        ] {
            assert_eq!(parts(message("@anna:a.test", content)), picture(None));
        }
        for filename in [json!(""), json!(" "), json!("\u{202e}"), json!(5)] {
            let content = json!({ "msgtype": "m.image", "body": "a.png", "filename": filename });
            let parts = parts(message("@anna:a.test", content));
            assert_eq!(parts, picture(Some("a.png")), "{filename}");
        }
        assert_eq!(
            message("@anna:a.test", json!({ "msgtype": "m.text" })),
            What::Other
        );
    }

    #[test]
    fn another_file_in_its_place_is_no_new_text() {
        let edit = |kind: Value| {
            let content = json!({
                "msgtype": "m.text", "body": "* a.png",
                "m.new_content": { "msgtype": kind, "body": "a.png" },
                "m.relates_to": { "rel_type": "m.replace", "event_id": "$0" },
            });
            message("@anna:a.test", content)
        };
        assert_eq!(edit(json!("m.image")), What::Other);
        for kind in [json!("m.text"), json!(5)] {
            assert!(matches!(edit(kind), What::Edit { .. }));
        }
    }

    #[test]
    fn nobody_can_read_the_name_of_a_file_in_a_debug_line() {
        let what = message(
            "@anna:a.test",
            json!({ "msgtype": "m.file", "body": "secret.txt" }),
        );
        let line = format!("{what:?}");
        assert!(line.contains("File") && !line.contains("secret"), "{line}");
    }
}
