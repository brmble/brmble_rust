//! The chat with an imagined server that does what the probe saw the real one do: it gives at most ten messages, speaks
//! of rooms that nobody asked for. A read position that goes back really goes back here, so a test sees each one.
//!
//! Rooms are numbers here, and conversations are too. At first conversation 0 is in room 0, and so on, but a
//! conversation can get another room.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use brmble_chat::*;
use proptest::prelude::*;
use serde_json::{Value, json};

/// The first one is ours at the start.
const ACCOUNTS: [&str; 2] = ["@1:a.test", "@3:a.test"];
const US: &str = ACCOUNTS[0];
const THEM: &str = "@2:a.test";
const TALKS: usize = 3;

/// Two channels, and a room for two people.
fn conversation(talk: usize) -> Conversation {
    match talk {
        2 => Conversation::Direct(THEM.into()),
        _ => Conversation::Channel(talk as u32 + 1),
    }
}

fn name(room: usize) -> String {
    format!("!room{room}:a.test")
}

fn number(name: &str) -> usize {
    name["!room".len()..]
        .split(':')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn id(room: usize, event: usize) -> String {
    format!("$r{room}e{event}")
}

/// The numbers of the room and of the event.
fn numbers(id: &str) -> (usize, usize) {
    let (room, event) = id[2..].split_once('e').unwrap();
    (room.parse().unwrap(), event.parse().unwrap())
}

#[derive(Debug, Clone, PartialEq)]
struct Event {
    kind: &'static str,
    sender: &'static str,
    content: Value,
    transaction: Option<String>,
    /// In the order of everything that happens on the server.
    at: u64,
}

#[derive(Default)]
struct Room {
    events: Vec<Event>,
    /// For each account the number of an event, and when it became this.
    read: [Option<(usize, u64)>; 2],
}

#[derive(Debug, Clone, Copy)]
enum Odd {
    /// Nothing in it, but there is more.
    Empty,
    /// It goes on where it began.
    Again,
}

struct Server {
    rooms: Vec<Room>,
    /// The room of each conversation.
    room_of: [usize; TALKS],
    /// Whose token each one is. Only the last one is good.
    tokens: Vec<usize>,
    now: u64,
    allowed: [bool; TALKS],
    /// While it makes an answer, somebody writes and the old client reads it. The answer has the position, but not
    /// the message.
    races: bool,
    odd: VecDeque<Odd>,
    /// The next answers say that there is more, and give no event.
    blanks: usize,
    /// How many pages without anything it gave since the last start.
    empty_pages: usize,
    /// As many events of a room as an answer has, and a page.
    most: (usize, usize),
    /// It gave a page after which nobody can go on.
    is_stuck: bool,
    /// By account and room, up to where the user really read, here or in the old client. The positions of the server
    /// come from the chat too, so they can be wrong.
    really_read: BTreeMap<(usize, usize), usize>,
}

impl Server {
    fn new() -> Self {
        let mut server = Self {
            rooms: Vec::new(),
            room_of: [0, 1, 2],
            tokens: vec![0],
            now: 1,
            allowed: [true; TALKS],
            races: false,
            odd: VecDeque::new(),
            blanks: 0,
            empty_pages: 0,
            most: (10, 50),
            is_stuck: false,
            really_read: BTreeMap::new(),
        };
        for _ in 0..TALKS {
            server.new_room();
        }
        server
    }

    fn new_room(&mut self) -> usize {
        self.rooms.push(Room::default());
        let room = self.rooms.len() - 1;
        self.add(room, "m.room.create", THEM, json!({}), None);
        room
    }

    fn account(&self) -> usize {
        *self.tokens.last().unwrap()
    }

    fn add(
        &mut self,
        room: usize,
        kind: &'static str,
        sender: &'static str,
        content: Value,
        transaction: Option<String>,
    ) -> usize {
        self.now += 1;
        self.rooms[room].events.push(Event {
            kind,
            sender,
            content,
            transaction,
            at: self.now,
        });
        self.rooms[room].events.len() - 1
    }

    fn writes(&mut self, room: usize, sender: &'static str) -> usize {
        let text = format!("text {}", self.now);
        let content = json!({ "msgtype": "m.text", "body": text });
        self.add(room, "m.room.message", sender, content, None)
    }

    fn position(&self, room: usize) -> Option<usize> {
        self.rooms[room].read[self.account()].map(|(event, _)| event)
    }

    fn read(&mut self, room: usize, event: usize) {
        self.now += 1;
        let account = self.account();
        self.rooms[room].read[account] = Some((event, self.now));
    }

    fn really_reads(&mut self, account: usize, room: usize, event: usize) {
        let read = self.really_read.entry((account, room)).or_default();
        *read = event.max(*read);
    }

    /// The old client only goes forward.
    fn old_client_reads(&mut self, room: usize, event: usize) {
        self.really_reads(self.account(), room, event);
        if self.position(room) < Some(event) {
            self.read(room, event);
        }
    }

    /// The messages of a room, as numbers of events.
    fn messages(&self, room: usize) -> Vec<usize> {
        let events = self.rooms[room].events.iter().enumerate();
        let is_message = |event: &Event| {
            event.kind == "m.room.message" && event.content.get("m.relates_to").is_none()
        };
        events
            .filter(|(_, event)| is_message(event))
            .map(|(number, _)| number)
            .collect()
    }

    /// The messages of others after the position.
    fn new_in(&self, room: usize) -> Vec<usize> {
        let (read, us) = (self.position(room), ACCOUNTS[self.account()]);
        let new =
            |event: &usize| Some(*event) > read && self.rooms[room].events[*event].sender != us;
        self.messages(room).into_iter().filter(new).collect()
    }

    fn unread(&self, room: usize) -> usize {
        self.new_in(room).len()
    }

    fn shown(&self, room: usize, number: usize) -> Value {
        let event = &self.rooms[room].events[number];
        let mut shown = json!({
            "event_id": id(room, number), "type": event.kind, "sender": event.sender, "content": event.content,
            // Nobody may trust it, so it is wrong.
            "origin_server_ts": 1000 - (event.at % 1000),
        });
        if let Some(transaction) = &event.transaction {
            shown["unsigned"] = json!({ "transaction_id": transaction });
        }
        shown
    }

    fn sync(&mut self, since: Option<&str>) -> Value {
        let since: u64 = since.map_or(0, |since| since[1..].parse().unwrap());
        let next = format!("s{}", self.now);
        let mut join = serde_json::Map::new();
        let is_blank = self.blanks > 0;
        self.blanks = self.blanks.saturating_sub(1);
        for room in 0..self.rooms.len() {
            let events = &self.rooms[room].events;
            let end = events.len();
            let new = events
                .iter()
                .position(|event| event.at > since)
                .unwrap_or(end);
            let most = if is_blank { 0 } else { self.most.0 };
            let start = new.max(end.saturating_sub(most));
            let timeline: Vec<Value> = (start..end).map(|event| self.shown(room, event)).collect();
            if self.races && room == 0 {
                let event = self.writes(room, THEM);
                self.old_client_reads(room, event);
            }
            let mut answer = json!({});
            // For the test: what was there. The chat does not know this field.
            let border = end - 1;
            if new < end {
                answer["timeline"] = json!({ "events": timeline, "limited": start > new, "prev_batch": format!("p{start}") });
            }
            if let Some((event, _)) =
                self.rooms[room].read[self.account()].filter(|(_, at)| *at > since)
            {
                answer["account_data"] = json!({ "events": [
                    { "type": "m.fully_read", "content": { "event_id": id(room, event) } },
                ] });
            }
            if answer != json!({}) {
                answer["border"] = json!(border);
                join.insert(name(room), answer);
            }
        }
        self.races = false;
        if since == 0 {
            join.insert(
                "!gallery:a.test".into(),
                json!({ "timeline": { "events": [], "limited": false } }),
            );
        }
        json!({ "next_batch": next, "rooms": { "join": join } })
    }

    /// What is before this place can be too far away to look for: the program stops after a hundred events, and a page
    /// without anything counts as ten.
    fn far(&self, room: usize) -> usize {
        let looks_at = 100_usize.saturating_sub(10 * self.empty_pages);
        self.rooms[room].events.len().saturating_sub(looks_at)
    }

    fn page(&mut self, room: usize, from: &str) -> Value {
        match self.odd.pop_front() {
            Some(Odd::Empty) => {
                self.empty_pages += 1;
                return json!({ "start": from, "chunk": [], "end": format!("{from}.") });
            }
            Some(Odd::Again) => {
                self.is_stuck = true;
                return json!({ "start": from, "chunk": [], "end": from });
            }
            None => {}
        }
        let mut end = from[1..].trim_end_matches('.').parse::<usize>().unwrap();
        // It is the end of an answer of `/sync`, and not a place in the room.
        if from.starts_with('s') {
            let is_before = |event: &&Event| event.at <= end as u64;
            end = self.rooms[room].events.iter().filter(is_before).count();
        }
        let start = end.saturating_sub(self.most.1);
        let chunk: Vec<Value> = (start..end)
            .rev()
            .map(|event| self.shown(room, event))
            .collect();
        let mut answer = json!({ "start": from, "chunk": chunk });
        if start > 0 {
            answer["end"] = json!(format!("p{start}"));
        }
        answer
    }

    /// `token` is the one that the chat had when it asked.
    fn answer(&mut self, request: &Request, token: Option<usize>) -> (u16, Value) {
        let last = self.tokens.len() - 1;
        let answer = match request {
            Request::Token { .. } => {
                let [one, two, direct] = self.room_of.map(name);
                json!({
                    "matrix": {
                        "homeserverUrl": "https://a.test", "accessToken": format!("token{last}"),
                        "userId": ACCOUNTS[self.account()], "botUserId": "@bot:a.test",
                        "roomMap": { "0": "!root:a.test", "1": one, "2": two }, "dmRoomMap": { THEM: direct },
                    },
                    "userMappings": { "them": THEM },
                })
            }
            Request::Access { channels } => {
                if channels.iter().any(|channel| !(1..=2).contains(channel)) {
                    return (500, Value::Null);
                }
                let rights = |channel: &u32| {
                    (
                        channel.to_string(),
                        json!({ "canRead": self.allowed[*channel as usize - 1] }),
                    )
                };
                json!({ "channels": channels.iter().map(rights).collect::<BTreeMap<_, _>>() })
            }
            _ if token != Some(last) => return (401, json!({ "errcode": "M_UNKNOWN_TOKEN" })),
            Request::Sync { since, .. } => self.sync(since.as_deref()),
            Request::Page { room, from } => self.page(number(room), from),
            Request::Read { event, .. } => {
                let (room, event) = numbers(event);
                self.read(room, event);
                json!({})
            }
            Request::Send { room, text, .. } => {
                let transaction = request.http().path.rsplit('/').next().unwrap().to_owned();
                let (room, us) = (number(room), ACCOUNTS[self.account()]);
                let is_old = |event: &Event| {
                    event.sender == us && event.transaction.as_ref() == Some(&transaction)
                };
                let old = self.rooms[room].events.iter().position(is_old);
                let event = old.unwrap_or_else(|| {
                    let content = json!({ "msgtype": "m.text", "body": text });
                    self.add(room, "m.room.message", us, content, Some(transaction))
                });
                json!({ "event_id": id(room, event) })
            }
        };
        (200, answer)
    }
}

/// On its way there or back.
struct Asked {
    ticket: Ticket,
    request: Request,
    token: Option<usize>,
    answer: Option<(u16, Value)>,
    /// The chat does not wait for it any more.
    is_void: bool,
}

/// Where somebody wrote something, as the chat knew it then.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Origin {
    account: usize,
    room: usize,
    talk: usize,
}

struct World {
    server: Server,
    chat: Chat,
    now: Time,
    asked: Vec<Asked>,
    /// The chat gave up on them, and they get to the server later.
    late: Vec<Asked>,
    /// The account and the rooms, as the chat heard them the last time.
    known: Option<(usize, [usize; TALKS])>,
    /// The conversations for which the chat heard a yes.
    yes: [bool; TALKS],
    /// The newest position of each room that the chat heard of.
    heard: BTreeMap<usize, usize>,
    /// The rooms of which a history came since the chat began.
    looked_at: BTreeSet<usize>,
    /// Every room that a conversation ever had.
    rooms_of: [BTreeSet<usize>; TALKS],
    /// By the text of each of our messages.
    written: BTreeMap<String, Origin>,
    sent: BTreeMap<SendId, Origin>,
    stored: Vec<SendId>,
    said: u8,
    /// The channels of which the chat still waits for the rights. `None` if it has to ask for all of them.
    open_rights: Option<BTreeSet<u32>>,
    /// News that came meanwhile. The chat reads them when it has the rights.
    early: Vec<(Request, Value)>,
    /// What a window shows that only looks again when it is told that something changed.
    window: Vec<(Vec<String>, usize)>,
}

fn new_chat() -> Chat {
    let mut chat = Chat::new("us".into());
    chat.set_channels(BTreeSet::from([0, 1, 2]));
    chat
}

impl World {
    fn new() -> Self {
        Self {
            server: Server::new(),
            chat: new_chat(),
            now: Duration::from_secs(1000),
            asked: Vec::new(),
            late: Vec::new(),
            known: None,
            yes: [false; TALKS],
            heard: BTreeMap::new(),
            looked_at: BTreeSet::new(),
            rooms_of: [0, 1, 2].map(|room| BTreeSet::from([room])),
            written: BTreeMap::new(),
            sent: BTreeMap::new(),
            stored: Vec::new(),
            said: 0,
            open_rights: None,
            early: Vec::new(),
            window: vec![(Vec::new(), 0); TALKS],
        }
    }

    /// What was on its way gets there before the new start has a token, or never.
    /// The chat keeps nothing on the PC. **If it ends before the server has the first position of a channel, the next
    /// start begins anew, and what came in between counts as read.** So the border is forgotten here too (`looked_at`),
    /// and no test says anything about those messages.
    fn restart(&mut self) {
        self.late_ones_arrive();
        self.chat = new_chat();
        self.asked.clear();
        self.known = None;
        self.yes = [false; TALKS];
        self.heard.clear();
        self.looked_at.clear();
        self.sent.clear();
        self.stored.clear();
        self.early.clear();
        self.open_rights = None;
        self.window = vec![(Vec::new(), 0); TALKS];
        self.server.is_stuck = false;
        self.server.empty_pages = 0;
    }

    fn new_room(&mut self, talk: usize) {
        let room = self.server.new_room();
        self.server.room_of[talk] = room;
        self.rooms_of[talk].insert(room);
    }

    fn ask_access(&mut self) {
        self.chat.on_push(r#"{"type":"acl.changed","channelId":1}"#);
        self.void_reading();
    }

    /// The WebSocket is there, for the first time or again.
    fn check_access(&mut self) {
        self.chat.check_access();
        for asked in &mut self.asked {
            asked.is_void |= matches!(asked.request, Request::Access { .. });
        }
        self.open_rights = None;
    }

    /// It knows the rights and this was asked for other rooms, so it does not wait for it any more.
    fn is_for_others(&self, request: &Request) -> bool {
        let shown = (0..TALKS).filter(|talk| self.is_shown(*talk));
        let rooms = self.known.map(|(_, rooms)| rooms);
        let shown: BTreeSet<_> = shown.map(|talk| name(rooms.unwrap()[talk])).collect();
        let is_known = self.open_rights.as_ref().is_some_and(BTreeSet::is_empty);
        is_known
            && match request {
                Request::Sync { rooms, .. } => {
                    rooms.iter().cloned().collect::<BTreeSet<_>>() != shown
                }
                Request::Page { room, .. } => !shown.contains(room),
                _ => false,
            }
    }

    fn waits_for_rights(&self) -> bool {
        self.open_rights
            .as_ref()
            .is_none_or(|open| !open.is_empty())
    }

    /// The chat has an answer about these.
    fn hears_rights(&mut self, channels: &[u32]) {
        if let Some(open) = &mut self.open_rights {
            open.retain(|channel| !channels.contains(channel));
        }
    }

    fn void_reading(&mut self) {
        self.open_rights = None;
        self.early.clear();
        for asked in &mut self.asked {
            asked.is_void |= matches!(
                asked.request,
                Request::Sync { .. } | Request::Access { .. } | Request::Page { .. }
            );
        }
    }

    fn is_shown(&self, talk: usize) -> bool {
        self.chat
            .conversations()
            .any(|shown| *shown == conversation(talk))
    }

    fn ask(&mut self) -> bool {
        let Some((ticket, request)) = self.chat.next(self.now) else {
            return false;
        };
        let rooms = self.known.map(|(_, rooms)| rooms);
        match &request {
            Request::Access { .. } => {
                if self.open_rights.as_ref().is_none_or(BTreeSet::is_empty) {
                    self.open_rights = Some(BTreeSet::from([1, 2]));
                }
            }
            Request::Read { event, .. } => {
                let (room, event) = numbers(event);
                let heard = self.heard.get(&room);
                assert!(
                    heard <= Some(&event),
                    "it sends {event}, and heard of {heard:?}"
                );
            }
            Request::Sync { rooms: asked, .. } => {
                let shown = (0..TALKS)
                    .filter(|talk| self.is_shown(*talk))
                    .map(|talk| name(rooms.unwrap()[talk]));
                assert_eq!(
                    asked.iter().cloned().collect::<BTreeSet<_>>(),
                    shown.collect()
                );
                for asked in &mut self.asked {
                    asked.is_void |= matches!(asked.request, Request::Sync { .. });
                }
            }
            Request::Page { .. } => {
                let asks = |asked: &Asked| {
                    matches!(asked.request, Request::Access { .. }) && !asked.is_void
                };
                assert!(
                    !self.asked.iter().any(asks),
                    "a page while the rights are asked"
                );
            }
            Request::Send { room, text, .. } => {
                let origin = self.written[text];
                let (account, rooms) = self.known.unwrap();
                let here = Origin {
                    account,
                    room: number(room),
                    talk: origin.talk,
                };
                assert_eq!(origin, here, "{text} goes to another place");
                assert_eq!(rooms[origin.talk], here.room, "{text} goes to others");
            }
            Request::Token { .. } => {}
        }
        let token = self
            .chat
            .token()
            .map(|token| token["token".len()..].parse().unwrap());
        self.asked.push(Asked {
            ticket,
            request,
            token,
            answer: None,
            is_void: false,
        });
        true
    }

    fn reaches_the_server(&mut self, which: usize) {
        if let Some(asked) = self.asked.get_mut(which) {
            asked.answer = Some(self.server.answer(&asked.request, asked.token));
        }
    }

    fn comes_back(&mut self, which: usize) {
        if which >= self.asked.len() {
            return;
        }
        if self.asked[which].answer.is_none() {
            self.reaches_the_server(which);
        }
        let asked = self.asked.remove(which);
        let (status, answer) = asked.answer.unwrap();
        if asked.is_void {
        } else if self.waits_for_rights()
            && status == 200
            && matches!(asked.request, Request::Sync { .. })
        {
            self.early.push((asked.request, answer.clone()));
        } else {
            self.hears(&asked.request, status, &answer);
        }
        let before: Vec<_> = (0..TALKS).map(|talk| self.seen(talk)).collect();
        let waits = self.waits_for_rights();
        let body = answer.to_string();
        self.chat
            .on_answer(self.now, asked.ticket, status, body.as_bytes());
        self.after();
        for (talk, (lines, count)) in before.into_iter().enumerate() {
            let now = self.seen(talk);
            assert!(
                !waits || now.0.is_empty() || now.0 == lines,
                "it came with the old rights"
            );
            // It gave up, and does not know that there is nothing.
            let can_give_up =
                self.server.is_stuck || self.server.far(self.server.room_of[talk]) > 0;
            let gave_up = can_give_up && (count, now.1) == (0, 1);
            assert!(
                lines != now.0 || now.1 <= count || gave_up,
                "{} are new without a new message, and not {count}",
                now.1
            );
        }
    }

    fn hears(&mut self, request: &Request, status: u16, answer: &Value) {
        if status == 401 {
            for asked in &mut self.asked {
                asked.is_void = true;
            }
            if self.waits_for_rights() {
                self.void_reading();
            }
            return;
        }
        let shown: Vec<bool> = (0..TALKS).map(|talk| self.is_shown(talk)).collect();
        let mut hear = |event: &str| {
            let (room, event) = numbers(event);
            let heard = self.heard.entry(room).or_default();
            *heard = event.max(*heard);
        };
        match request {
            // There can be other rooms, so it asks for the rights again.
            Request::Token { .. } => {
                let user = answer["matrix"]["userId"].as_str().unwrap();
                let account = ACCOUNTS
                    .iter()
                    .position(|account| *account == user)
                    .unwrap();
                let room = |place: &Value| number(place.as_str().unwrap());
                let (channels, direct) =
                    (&answer["matrix"]["roomMap"], &answer["matrix"]["dmRoomMap"]);
                let rooms = [
                    room(&channels["1"]),
                    room(&channels["2"]),
                    room(&direct[THEM]),
                ];
                if self.known.is_some_and(|(old, _)| old != account) {
                    self.heard.clear();
                    self.looked_at.clear();
                    for asked in &mut self.asked {
                        asked.is_void = true;
                    }
                }
                // A room of another conversation begins anew.
                let old = self.known.map(|(_, rooms)| rooms);
                self.heard.retain(|room, _| {
                    let talk = rooms.iter().position(|new| new == room);
                    talk.is_some_and(|talk| old.is_none_or(|old| old[talk] == *room))
                });
                for (talk, yes) in self.yes.iter_mut().enumerate() {
                    let is_same = self
                        .known
                        .is_some_and(|(old, its)| old == account && its[talk] == rooms[talk]);
                    // The room for two people needs none.
                    *yes = talk == 2 || *yes && is_same;
                }
                self.known = Some((account, rooms));
                self.void_reading();
                // Nobody waits any more for what was written for another place.
                for asked in &mut self.asked {
                    if let Request::Send { text, .. } = &asked.request {
                        let origin = self.written[text];
                        asked.is_void |=
                            (origin.account, origin.room) != (account, rooms[origin.talk]);
                    }
                }
            }
            Request::Sync { rooms, since, .. } => {
                let (account, places) = self.known.unwrap();
                for (talk, place) in places.into_iter().enumerate() {
                    let news = &answer["rooms"]["join"][name(place)];
                    let border = news["border"].as_u64().filter(|_| since.is_none());
                    let Some(border) = border.filter(|_| shown[talk]) else {
                        continue;
                    };
                    // Without a position all that was there at the first start counts as read. That is what the server
                    // had, whatever the chat makes of it.
                    if self.looked_at.insert(place) && news["account_data"].is_null() {
                        self.server.really_reads(account, place, border as usize);
                    }
                }
                for room in rooms {
                    let data =
                        &answer["rooms"]["join"][room]["account_data"]["events"][0]["content"];
                    if let Some(event) = data["event_id"].as_str() {
                        hear(event);
                    }
                }
            }
            Request::Read { event, .. }
                if self
                    .known
                    .is_some_and(|(_, rooms)| rooms.contains(&numbers(event).0)) =>
            {
                hear(event);
            }
            Request::Access { channels } if status == 200 => {
                self.hears_rights(channels);
                for channel in channels {
                    let can = &answer["channels"][channel.to_string()]["canRead"];
                    self.yes[*channel as usize - 1] = *can == json!(true);
                }
            }
            _ => {}
        }
    }

    fn seen(&self, talk: usize) -> (Vec<String>, usize) {
        let conversation = conversation(talk);
        let lines = self.chat.lines(&conversation).into_iter();
        (
            lines.map(|line| line.id).collect(),
            self.chat.unread(&conversation).count,
        )
    }

    fn after(&mut self) {
        for which in 0..self.asked.len() {
            if self.is_for_others(&self.asked[which].request) {
                self.asked[which].is_void = true;
            }
        }
        // What waited for the rights is read when they are there, or thrown away for the same reason.
        if !self.waits_for_rights() {
            for (request, answer) in std::mem::take(&mut self.early) {
                if !self.is_for_others(&request) {
                    self.hears(&request, 200, &answer);
                }
            }
        }
        let changed = self.chat.take_changed();
        for talk in 0..TALKS {
            if changed.contains(&conversation(talk)) {
                self.window[talk] = self.seen(talk);
            }
            assert_eq!(self.window[talk], self.seen(talk), "nobody told");
        }
        for stored in self.chat.take_stored() {
            let (account, rooms) = self.known.unwrap();
            let talk = (0..TALKS)
                .find(|talk| conversation(*talk) == stored.conversation)
                .unwrap();
            let here = Origin {
                account,
                room: rooms[talk],
                talk,
            };
            assert_eq!(
                self.sent[&stored.id], here,
                "others would get it in another place"
            );
            self.stored.push(stored.id);
        }
        for talk in 0..TALKS {
            assert!(self.yes[talk] || !self.is_shown(talk), "nobody said yes");
            if !self.is_shown(talk) {
                // What it knew is gone too.
                if let Some((_, rooms)) = self.known {
                    self.heard.remove(&rooms[talk]);
                }
                assert_eq!(self.seen(talk), (Vec::new(), 0));
            }
            let shown = self.seen(talk).0;
            let Some(first) = shown.first() else { continue };
            let room = numbers(first).0;
            assert!(self.rooms_of[talk].contains(&room));
            let all: Vec<String> = self
                .server
                .messages(room)
                .into_iter()
                .map(|event| id(room, event))
                .collect();
            let is_piece = all.windows(shown.len()).any(|piece| piece == shown);
            assert!(
                is_piece,
                "a hole, a double one, or another order: {shown:?} of {all:?}"
            );
        }
    }

    fn reads(&mut self, talk: usize, back: usize) {
        let conversation = conversation(talk);
        if let Some(line) = self.chat.lines(&conversation).iter().rev().nth(back) {
            self.chat.read(&conversation, &line.id);
            let (room, event) = numbers(&line.id);
            let account = self.known.unwrap().0;
            self.server.really_reads(account, room, event);
        }
    }

    fn says(&mut self, talk: usize) {
        self.said += 1;
        let transaction = Transaction::new([self.said; 16]);
        let text = format!("ours {}", self.said);
        if let Ok(id) = self
            .chat
            .send(self.now, conversation(talk), &text, transaction)
        {
            let (account, rooms) = self.known.unwrap();
            let origin = Origin {
                account,
                room: rooms[talk],
                talk,
            };
            self.written.insert(text, origin);
            self.sent.insert(id, origin);
        }
    }

    fn moved(&self) -> Vec<SendId> {
        let moved = self.chat.outgoing().iter();
        moved
            .filter(|it| it.sending == Sending::Failed(NotSent::Moved))
            .map(|it| it.id)
            .collect()
    }

    fn loses(&mut self, which: usize, is_late: bool) {
        if which < self.asked.len() {
            let asked = self.asked.remove(which);
            self.chat.on_failure(self.now, asked.ticket);
            if is_late && asked.answer.is_none() {
                self.late.push(asked);
            }
        }
    }

    fn late_ones_arrive(&mut self) {
        for asked in std::mem::take(&mut self.late) {
            self.server.answer(&asked.request, asked.token);
        }
    }

    /// Everything arrives, and some minutes go by.
    fn rests(&mut self) {
        while !self.asked.is_empty() {
            self.comes_back(0);
        }
        for round in 0..150 {
            if matches!(self.chat.state(), State::Stopped(_)) {
                self.chat.retry();
            }
            if round == 5 {
                self.late_ones_arrive();
            }
            let failed = self
                .chat
                .outgoing()
                .iter()
                .filter(|it| matches!(it.sending, Sending::Failed(_)));
            for id in failed.map(|it| it.id).collect::<Vec<_>>() {
                self.chat.send_again(self.now, id);
            }
            let mut asks = 0;
            while self.ask() {
                asks += 1;
                assert!(asks < 60, "it asks without end");
                // The server waits with this one.
                let last = self.asked.len() - 1;
                if !matches!(
                    self.asked[last].request,
                    Request::Sync { since: Some(_), .. }
                ) {
                    self.comes_back(last);
                }
            }
            self.now += Duration::from_secs(2);
            while !self.asked.is_empty() {
                self.comes_back(0);
            }
        }
    }

    /// What is true when all is quiet.
    fn is_right(&self) {
        assert_eq!(self.chat.state(), State::Works);
        assert_eq!(
            self.known,
            Some((self.server.account(), self.server.room_of))
        );
        for talk in (0..TALKS).filter(|talk| self.server.allowed[*talk]) {
            let room = self.server.room_of[talk];
            let (lines, count) = self.seen(talk);
            let all = self.server.messages(room);
            // The newest ten can be ten reactions. Then somebody has to ask for older ones.
            let is_older = lines.is_empty() && self.chat.has_older(&conversation(talk));
            let newest = all.last().map(|event| id(room, *event));
            assert!(
                is_older || self.server.is_stuck || lines.last() == newest.as_ref(),
                "{newest:?} is not there"
            );
            let (unread, new) = (
                self.chat.unread(&conversation(talk)),
                self.server.new_in(room),
            );
            // Not from the position of the server: that one comes from the chat.
            let read = (self.server.account(), room);
            if let Some(read) = self.server.really_read.get(&read) {
                let us = ACCOUNTS[self.server.account()];
                let is_new = |event: &&usize| {
                    **event > *read && self.server.rooms[room].events[**event].sender != us
                };
                let later = all.iter().filter(is_new).count();
                assert!(
                    unread.more || count >= later,
                    "nobody saw {later}, and it says {count}"
                );
            }
            if unread.more {
                // Without a way back nobody can know more. And after a hundred events it stops to look, so it has all
                // that is new in the last hundred. That shows as "99+".
                let far = self.server.far(room);
                let is_far = self.server.position(room).is_none_or(|read| read < far);
                let least = new.iter().filter(|event| **event >= far).count();
                assert!(
                    (self.server.is_stuck || is_far && count >= least) && count <= new.len().max(1),
                    "{unread:?}, and it is {}",
                    new.len()
                );
                continue;
            }
            assert_eq!(count, new.len(), "{unread:?} in {talk}");
            assert_eq!(unread.first, new.first().map(|event| id(room, *event)));
        }
        let mut stays = self.moved();
        // For a channel that we may not read now it waits, or the user does something with it.
        let waits = self.chat.outgoing().iter().filter(|it| {
            let talk = (0..TALKS).find(|talk| conversation(*talk) == it.conversation);
            !self.server.allowed[talk.unwrap()] && !stays.contains(&it.id)
        });
        stays.extend(waits.map(|it| it.id).collect::<Vec<_>>());
        assert_eq!(self.chat.outgoing().len(), stays.len());
        let mut ended = [self.stored.clone(), stays].concat();
        ended.sort();
        assert_eq!(
            ended,
            self.sent.keys().copied().collect::<Vec<_>>(),
            "each one once"
        );
        let mut ours = BTreeSet::new();
        for (room, event) in self
            .server
            .rooms
            .iter()
            .enumerate()
            .flat_map(|(room, it)| it.events.iter().map(move |event| (room, event)))
        {
            let Some(text) = event.content["body"]
                .as_str()
                .filter(|text| text.starts_with("ours"))
            else {
                continue;
            };
            let origin = self.written[text];
            assert_eq!(
                (room, event.sender),
                (origin.room, ACCOUNTS[origin.account]),
                "{text} is in another place"
            );
            assert!(ours.insert(text), "{text} came twice");
        }
    }
}

#[derive(Debug, Clone)]
enum Step {
    TheyWrite(usize, usize),
    TheyDoSomethingElse(usize),
    OldClientWrites(usize),
    OldClientReads(usize, usize),
    /// Our user writes on another device and leaves. Just before that somebody else wrote, and nobody saw it. That
    /// device can tell what it did see.
    OtherDevice(usize, bool),
    Race,
    Read(usize, usize),
    Say(usize),
    Open(usize),
    Older(usize),
    Ask,
    Arrive(usize),
    Answer(usize),
    Lose(usize, bool),
    LateOnesArrive,
    Refuse(usize, u16),
    Tick(u64),
    Allow(usize, bool),
    /// The rights change and nobody says so, and then the chat looks by itself, or it only looks.
    Check(Option<(usize, bool)>),
    /// The rights of a channel go, and mostly come back, while answers are on their way.
    Flicker {
        talk: usize,
        no: No,
        /// What happens one after the other, before and after the no.
        before: Vec<Move>,
        after: Vec<Move>,
        is_back: bool,
        /// From a new start, so the whole history is on its way.
        is_start: bool,
        /// The user was never in this channel, and the first position does not get to the server.
        is_unknown: bool,
        /// And its first answer says only that there is more. This many messages come with each answer after it. With
        /// one, the rights of the other channel go then. With many, the oldest of them do not stay in memory.
        gap: Option<usize>,
        /// Another answer says so while the rights are asked, and mostly after a history, a page or news came.
        token_ends: bool,
        /// Later answers can hide what went wrong here, so mostly it looks at once.
        looks: bool,
    },
    /// The old token is worth nothing from now on, and the new one can be of the other account.
    NewToken(usize),
    NewRoom(usize),
    /// The two channels change places. No strange room tells the chat, so the next token has to.
    SwapRooms,
    OddPage(Odd),
    BlankSync,
    Restart,
}

/// How the server says that we may not read a channel.
#[derive(Debug, Clone, Copy)]
enum No {
    Says,
    Refuses,
    /// Nobody can read the answer. This one and the one before are for all channels.
    Garbles,
}

#[derive(Debug, Clone, Copy)]
enum Move {
    TheyWrite,
    Ask,
    /// A history, a page or news. It gets to the server, or it is here.
    ReadingArrives,
    ReadingComes,
    RightsCome,
    /// An answer to anything else.
    OtherComes,
    Say,
    TokenEnds,
    /// The WebSocket opens again.
    Check,
    Changed,
    Older,
}

/// Two answers with so many are more than a closed channel keeps.
const MANY: usize = 200;

fn moves(most: usize) -> impl Strategy<Value = Vec<Move>> {
    let one = prop_oneof![
        1 => Just(Move::TheyWrite),
        3 => Just(Move::Ask),
        2 => Just(Move::ReadingArrives),
        3 => Just(Move::ReadingComes),
        2 => Just(Move::RightsCome),
        2 => Just(Move::OtherComes),
        1 => Just(Move::Say),
        1 => Just(Move::TokenEnds),
        2 => Just(Move::Check),
        1 => Just(Move::Changed),
        1 => Just(Move::Older),
    ];
    prop::collection::vec(one, 0..most)
}

fn flicker() -> impl Strategy<Value = Step> {
    let no = prop_oneof![4 => Just(No::Says), 1 => Just(No::Refuses), 1 => Just(No::Garbles)];
    let is_back = prop::bool::weighted(0.8);
    let [start, unknown, end, looks] = [0.4, 0.2, 0.3, 0.7].map(prop::bool::weighted);
    let gap = prop_oneof![5 => Just(None), 4 => Just(Some(1)), 1 => Just(Some(MANY))];
    let all = (
        0..2usize,
        no,
        moves(4),
        moves(6),
        is_back,
        (start, unknown, gap, end, looks),
    );
    all.prop_map(
        |(talk, no, before, after, is_back, (is_start, is_unknown, gap, token_ends, looks))| {
            Step::Flicker {
                talk,
                no,
                before,
                after,
                is_back,
                is_start,
                is_unknown,
                gap,
                token_ends,
                looks,
            }
        },
    )
}

fn step() -> impl Strategy<Value = Step> {
    let talk = 0..TALKS;
    prop_oneof![
        3 => (talk.clone(), 1..15usize).prop_map(|(talk, count)| Step::TheyWrite(talk, count)),
        1 => talk.clone().prop_map(Step::TheyDoSomethingElse),
        1 => talk.clone().prop_map(Step::OldClientWrites),
        2 => (talk.clone(), 0..5usize).prop_map(|(talk, back)| Step::OldClientReads(talk, back)),
        1 => (talk.clone(), any::<bool>()).prop_map(|(talk, tells)| Step::OtherDevice(talk, tells)),
        1 => Just(Step::Race),
        3 => (talk.clone(), 0..8usize).prop_map(|(talk, back)| Step::Read(talk, back)),
        2 => talk.clone().prop_map(Step::Say),
        1 => talk.clone().prop_map(Step::Open),
        1 => talk.clone().prop_map(Step::Older),
        12 => Just(Step::Ask),
        4 => (0..3usize).prop_map(Step::Arrive),
        12 => (0..3usize).prop_map(Step::Answer),
        3 => (0..3usize, any::<bool>()).prop_map(|(which, late)| Step::Lose(which, late)),
        2 => Just(Step::LateOnesArrive),
        1 => (0..3usize, prop_oneof![Just(429u16), Just(500), Just(502)]).prop_map(|(which, status)| Step::Refuse(which, status)),
        4 => (0..70u64).prop_map(Step::Tick),
        1 => (0..2usize, any::<bool>()).prop_map(|(talk, allowed)| Step::Allow(talk, allowed)),
        2 => prop::option::of((0..2usize, any::<bool>())).prop_map(Step::Check),
        4 => flicker(),
        1 => (0..2usize).prop_map(Step::NewToken),
        1 => talk.prop_map(Step::NewRoom),
        1 => Just(Step::SwapRooms),
        1 => prop_oneof![3 => Just(Odd::Empty), 1 => Just(Odd::Again)].prop_map(Step::OddPage),
        1 => Just(Step::BlankSync),
        1 => Just(Step::Restart),
    ]
}

impl World {
    fn moves(&mut self, talk: usize, step: Move) {
        let reading =
            |request: &Request| matches!(request, Request::Sync { .. } | Request::Page { .. });
        let rights = |request: &Request| matches!(request, Request::Access { .. });
        match step {
            Move::TheyWrite => {
                self.server.writes(self.server.room_of[talk], THEM);
            }
            Move::Ask => {
                self.ask();
            }
            Move::ReadingArrives => {
                if let Some(which) = find(self, reading) {
                    self.reaches_the_server(which);
                }
            }
            Move::ReadingComes => {
                if let Some(which) = find(self, reading) {
                    self.comes_back(which);
                }
            }
            Move::RightsCome => {
                if let Some(which) = find(self, rights) {
                    self.comes_back(which);
                }
            }
            Move::OtherComes => {
                if let Some(which) = find(self, |request| !reading(request) && !rights(request)) {
                    self.comes_back(which);
                }
            }
            // The room for two people needs no rights.
            Move::Say => self.says(2),
            Move::TokenEnds => self.server.tokens.push(self.server.account()),
            Move::Check => self.check_access(),
            Move::Changed => self.ask_access(),
            Move::Older => self.chat.older(&conversation(talk)),
        }
        self.after();
    }

    fn flickers(
        &mut self,
        talk: usize,
        no: No,
        before: Vec<Move>,
        after: Vec<Move>,
        is_back: bool,
        token_ends: bool,
    ) {
        // A question for the history, a page or news is on its way, if there is one.
        for _ in 0..4 {
            self.ask();
        }
        self.server.writes(self.server.room_of[talk], THEM);
        self.check_access();
        let was = std::mem::replace(&mut self.server.allowed[talk], false);
        for step in before {
            self.moves(talk, step);
        }
        for _ in 0..3 {
            self.ask();
        }
        if token_ends {
            for step in [Move::ReadingComes, Move::TokenEnds, Move::OtherComes] {
                self.moves(talk, step);
            }
        }
        let rights = |request: &Request| matches!(request, Request::Access { .. });
        if let Some(which) = find(self, rights) {
            let body = match no {
                No::Says => None,
                No::Refuses => Some((403, "{}")),
                No::Garbles => Some((200, "[")),
            };
            match body {
                None => self.comes_back(which),
                Some((status, body)) => {
                    let asked = self.asked.remove(which);
                    if let (Request::Access { channels }, false) = (&asked.request, asked.is_void) {
                        self.hears_rights(channels);
                        for channel in channels {
                            self.yes[*channel as usize - 1] = false;
                        }
                    }
                    let ticket = asked.ticket;
                    self.chat
                        .on_answer(self.now, ticket, status, body.as_bytes());
                }
            }
            self.after();
        }
        self.server.allowed[talk] = is_back || was;
        for step in after {
            self.moves(talk, step);
        }
        self.server.allowed[talk] = is_back;
    }

    fn does(&mut self, step: Step) {
        let room_of = self.server.room_of;
        match step {
            Step::TheyWrite(talk, count) => {
                for _ in 0..count {
                    self.server.writes(room_of[talk], THEM);
                }
            }
            Step::TheyDoSomethingElse(talk) => {
                let room = room_of[talk];
                self.server.add(room, "m.reaction", THEM, json!({}), None);
                if let Some(of) = self.server.messages(room).last() {
                    let relation = json!({ "rel_type": "m.replace", "event_id": id(room, *of) });
                    let content = json!({ "body": "* new", "m.new_content": { "body": "new" }, "m.relates_to": relation });
                    self.server.add(room, "m.room.message", THEM, content, None);
                }
            }
            // Who writes has read what was there. The old client says so itself.
            Step::OldClientWrites(talk) => {
                let us = ACCOUNTS[self.server.account()];
                let event = self.server.writes(room_of[talk], us);
                self.server.old_client_reads(room_of[talk], event);
            }
            Step::OldClientReads(talk, back) => {
                let last = self.server.rooms[room_of[talk]].events.len() - 1;
                self.server
                    .old_client_reads(room_of[talk], last.saturating_sub(back));
            }
            Step::OtherDevice(talk, tells) => {
                let room = room_of[talk];
                let saw = self.server.rooms[room].events.len() - 1;
                self.server.writes(room, THEM);
                self.server.writes(room, ACCOUNTS[self.server.account()]);
                if tells {
                    self.server.old_client_reads(room, saw);
                }
            }
            Step::Race => self.server.races = true,
            Step::Read(talk, back) => self.reads(talk, back),
            Step::Say(talk) => self.says(talk),
            Step::Open(talk) => self.chat.open(Some(conversation(talk))),
            Step::Older(talk) => self.chat.older(&conversation(talk)),
            Step::Ask => {
                if matches!(self.chat.state(), State::Stopped(_)) {
                    self.chat.retry();
                }
                self.ask();
            }
            Step::Arrive(which) => self.reaches_the_server(which),
            Step::Answer(which) => self.comes_back(which),
            Step::Lose(which, is_late) => self.loses(which, is_late),
            Step::LateOnesArrive => self.late_ones_arrive(),
            Step::Refuse(which, status) if which < self.asked.len() => {
                let ticket = self.asked.remove(which).ticket;
                self.chat
                    .on_answer(self.now, ticket, status, b"{\"retry_after_ms\":3000}");
            }
            Step::Refuse(..) => {}
            Step::Tick(seconds) => self.now += Duration::from_secs(seconds),
            Step::Allow(talk, allowed) => {
                self.server.allowed[talk] = allowed;
                self.ask_access();
            }
            Step::Check(change) => {
                if let Some((talk, allowed)) = change {
                    self.server.allowed[talk] = allowed;
                }
                self.check_access();
            }
            Step::Flicker {
                talk,
                no,
                before,
                after,
                is_back,
                is_start,
                is_unknown,
                gap,
                token_ends,
                looks,
            } => {
                let gap = gap.filter(|_| is_unknown);
                if is_unknown {
                    self.new_room(talk);
                    self.server.writes(self.server.room_of[talk], THEM);
                    self.server.allowed[talk] = true;
                }
                if is_start || is_unknown {
                    self.restart();
                    // The token and the rights.
                    for _ in 0..2 {
                        self.ask();
                        self.comes_back(0);
                    }
                }
                if is_unknown {
                    self.server.blanks = usize::from(gap.is_some());
                    self.moves(talk, Move::Ask);
                    self.moves(talk, Move::ReadingComes);
                    self.ask();
                    let is_page = |request: &Request| matches!(request, Request::Page { .. });
                    if let Some(which) = find(self, is_page) {
                        self.loses(which, false);
                    }
                    let usual = self.server.most.0;
                    let answers = if gap == Some(MANY) { 2 } else { 1 };
                    for count in gap.into_iter().cycle().take(answers) {
                        self.server.most.0 = usual.max(count);
                        for _ in 0..count {
                            self.moves(talk, Move::TheyWrite);
                        }
                        self.moves(talk, Move::Ask);
                        self.moves(talk, Move::ReadingComes);
                    }
                    self.server.most.0 = usual;
                    let is_read = |request: &Request| matches!(request, Request::Read { .. });
                    if let Some(which) = find(self, is_read) {
                        self.loses(which, false);
                    }
                }
                if token_ends {
                    // The room for two people needs no rights.
                    self.says(2);
                }
                // After many the page has to come first: another history would give up the start as well.
                if gap != Some(MANY) {
                    let talk = if gap.is_some() { 1 - talk } else { talk };
                    self.flickers(talk, no, before, after, is_back, token_ends);
                }
                if looks {
                    self.ask_access();
                    self.rests();
                    self.is_right();
                }
            }
            Step::NewToken(account) => self.server.tokens.push(account),
            Step::NewRoom(talk) => self.new_room(talk),
            Step::SwapRooms => {
                self.server.room_of.swap(0, 1);
                self.server.tokens.push(self.server.account());
                for talk in 0..2 {
                    self.rooms_of[talk].insert(self.server.room_of[talk]);
                }
            }
            Step::OddPage(odd) => self.server.odd.push_back(odd),
            Step::BlankSync => self.server.blanks += 1,
            Step::Restart => self.restart(),
        }
        self.after();
    }
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn it_ends_right_whatever_happens(steps in prop::collection::vec(step(), 1..120)) {
        let mut world = World::new();
        for step in steps {
            world.does(step);
        }
        world.server.allowed = [true; TALKS];
        world.ask_access();
        world.rests();
        world.is_right();
        // Without a yes nothing of the channel is left.
        world.server.allowed[0] = false;
        world.ask_access();
        world.rests();
        prop_assert_eq!(world.seen(0), (Vec::new(), 0));
        world.is_right();
    }
}

fn quiet() -> World {
    let mut world = World::new();
    world.rests();
    world.is_right();
    world
}

const ROOM: usize = 0;

/// Everything that can be asked now is on its way.
fn all_asked(world: &mut World) {
    while world.ask() {}
}

fn find(world: &World, is_it: impl Fn(&Request) -> bool) -> Option<usize> {
    world.asked.iter().position(|asked| is_it(&asked.request))
}

/// Somebody else has the PC now, or he took another account along.
#[test]
fn a_waiting_message_goes_to_no_other_account() {
    let mut world = quiet();
    world.says(ROOM);
    world.server.tokens.push(1);
    world.rests();
    world.is_right();
    assert_eq!(
        (world.moved().len(), world.server.messages(ROOM).len()),
        (1, 0)
    );
    // Only the user can do something with it.
    let id = world.moved()[0];
    world.chat.send_again(world.now, id);
    world.rests();
    assert_eq!(world.server.messages(ROOM).len(), 0);
    assert_eq!(world.chat.take_back(id).unwrap().text, "ours 1");
}

/// The other account does not have this conversation at all.
#[test]
fn a_conversation_of_another_account_is_gone_and_that_is_told() {
    let mut chat = new_chat();
    let mut now = Duration::from_secs(1000);
    let mut log_in = |chat: &mut Chat, user: &str, direct: Value| {
        now += Duration::from_secs(60);
        let (ticket, request) = chat.next(now).unwrap();
        assert!(matches!(request, Request::Token { .. }), "{request:?}");
        let answer = json!({ "matrix": {
            "homeserverUrl": "https://a.test", "accessToken": user, "userId": user, "botUserId": "@bot:a.test",
            "roomMap": {}, "dmRoomMap": direct,
        } });
        chat.on_answer(now, ticket, 200, answer.to_string().as_bytes());
        now
    };
    let now = log_in(&mut chat, ACCOUNTS[0], json!({ THEM: name(2) }));
    let private = conversation(2);
    assert!(chat.take_changed().contains(&private));
    let (ticket, _) = chat.next(now).unwrap();
    // The token is worth nothing any more.
    chat.on_answer(now, ticket, 401, b"{\"errcode\":\"M_UNKNOWN_TOKEN\"}");
    log_in(&mut chat, ACCOUNTS[1], json!({}));
    assert!(chat.take_changed().contains(&private));
    assert_eq!(chat.conversations().count(), 0);
}

#[test]
fn a_waiting_message_goes_to_no_other_room() {
    let mut world = quiet();
    all_asked(&mut world);
    world.says(ROOM);
    all_asked(&mut world);
    // It never gets there, and meanwhile the channel gets another room.
    let send = find(&world, |request| matches!(request, Request::Send { .. })).unwrap();
    world.loses(send, false);
    world.new_room(ROOM);
    let sync = find(&world, |request| matches!(request, Request::Sync { .. })).unwrap();
    world.comes_back(sync);
    all_asked(&mut world);
    let token = find(&world, |request| matches!(request, Request::Token { .. })).unwrap();
    world.comes_back(token);
    world.rests();
    world.is_right();
    let new = world.server.room_of[ROOM];
    assert_eq!(
        (world.moved().len(), world.server.messages(new).len()),
        (1, 0)
    );
}

/// Mumble gives the number of a channel that is gone to the next new one, and that has a room of its own.
#[test]
fn a_number_that_comes_back_does_not_bring_its_old_room() {
    let mut chat = Chat::new("us".into());
    let mut now = Duration::from_secs(10);
    // What it asks for, with an answer to the first two kinds. The room of channel 2 is this one.
    let ask = |chat: &mut Chat, now, room: &str| {
        let mut asked = Vec::new();
        while let Some((ticket, request)) = chat.next(now) {
            let answer = match &request {
                Request::Token { .. } => json!({ "matrix": {
                    "homeserverUrl": "https://a.test", "accessToken": "t", "userId": US,
                    "roomMap": { "1": "!one:a.test", "2": room },
                } }),
                Request::Access { channels } => {
                    let rights = channels.iter();
                    let rights: BTreeMap<_, _> = rights
                        .map(|channel| (channel.to_string(), json!({ "canRead": true })))
                        .collect();
                    json!({ "channels": rights })
                }
                _ => {
                    asked.push(request);
                    continue;
                }
            };
            chat.on_answer(now, ticket, 200, answer.to_string().as_bytes());
        }
        asked
    };
    let two = || Conversation::Channel(2);
    let is_for = |room: &str, asked: &[Request]| {
        asked.iter().any(|request| match request {
            Request::Send { room: it, .. } => it == room,
            Request::Sync { rooms, .. } => rooms.iter().any(|it| it == room),
            _ => false,
        })
    };
    chat.set_channels(BTreeSet::from([1, 2]));
    let asked = ask(&mut chat, now, "!old:a.test");
    assert!(is_for("!old:a.test", &asked));
    chat.send(now, two(), "for the old one", Transaction::new([1; 16]))
        .unwrap();

    chat.set_channels(BTreeSet::from([1]));
    assert_eq!(
        chat.outgoing()[0].sending,
        Sending::Failed(NotSent::Moved),
        "it is over"
    );
    chat.set_channels(BTreeSet::from([1, 2]));
    // The server can still name the old room, and nobody asked it yet.
    let asked = ask(&mut chat, now, "!old:a.test");
    assert!(!is_for("!old:a.test", &asked), "{asked:?}");
    let sent = chat.send(now, two(), "too early", Transaction::new([2; 16]));
    assert_eq!(sent, Err(NotSent::NoRoom));

    now += Duration::from_secs(60);
    ask(&mut chat, now, "!new:a.test");
    chat.send(now, two(), "for the new one", Transaction::new([3; 16]))
        .unwrap();
    let asked = ask(&mut chat, now, "!new:a.test");
    assert!(is_for("!new:a.test", &asked) && !is_for("!old:a.test", &asked));
}

/// The answer to the question for rooms is from before the channel went, and comes after that.
#[test]
fn an_answer_that_is_too_old_brings_no_old_room() {
    let mut chat = Chat::new("us".into());
    let now = Duration::from_secs(10);
    let token = |room: &str| {
        let token = json!({ "matrix": {
            "homeserverUrl": "https://a.test", "accessToken": "t", "userId": US,
            "roomMap": { "1": "!one:a.test", "2": room },
        } });
        token.to_string()
    };
    chat.set_channels(BTreeSet::from([1, 2]));
    let (old, request) = chat.next(now).unwrap();
    assert!(matches!(request, Request::Token { .. }));
    chat.set_channels(BTreeSet::from([1]));
    chat.set_channels(BTreeSet::from([1, 2]));
    chat.on_answer(now, old, 200, token("!old:a.test").as_bytes());
    assert_eq!(chat.account(), None, "it is thrown away");

    let (new, request) = chat.next(now).unwrap();
    assert!(matches!(request, Request::Token { .. }));
    chat.on_answer(now, new, 200, token("!new:a.test").as_bytes());
    let (ticket, request) = chat.next(now).unwrap();
    assert!(matches!(request, Request::Access { .. }));
    let yes = json!({ "channels": { "1": { "canRead": true }, "2": { "canRead": true } } });
    chat.on_answer(now, ticket, 200, yes.to_string().as_bytes());
    let two = Conversation::Channel(2);
    chat.send(now, two, "hello", Transaction::new([1; 16]))
        .unwrap();
    let mut sent = None;
    while let Some((_, request)) = chat.next(now) {
        if let Request::Send { room, .. } = request {
            sent = Some(room);
        }
    }
    assert_eq!(sent.as_deref(), Some("!new:a.test"));
}

/// Others can write anything into an event, also the transaction of somebody else.
#[test]
fn only_our_own_message_ends_the_wait() {
    let mut world = quiet();
    world.says(ROOM);
    all_asked(&mut world);
    let send = find(&world, |request| matches!(request, Request::Send { .. })).unwrap();
    let path = world.asked[send].request.http().path;
    let transaction = path.rsplit('/').next().unwrap().to_owned();
    world.loses(send, false);
    for (room, sender) in [(ROOM, THEM), (1, ACCOUNTS[0])] {
        let content = json!({ "msgtype": "m.text", "body": "not that one" });
        let transaction = Some(transaction.clone());
        world
            .server
            .add(room, "m.room.message", sender, content, transaction);
        let sync = find(&world, |request| matches!(request, Request::Sync { .. })).unwrap();
        world.comes_back(sync);
        all_asked(&mut world);
        assert_eq!(world.chat.outgoing().len(), 1, "that is from {sender}");
    }
    world.rests();
    world.is_right();
    assert_eq!(world.server.messages(ROOM).len(), 2, "it got there");
}

/// More than we keep, although we asked for a few.
#[test]
fn a_large_answer_loses_nothing_without_saying_so() {
    let here = conversation(ROOM);
    let mut world = quiet();
    all_asked(&mut world);
    world.server.most.0 = 5000;
    for _ in 0..1200 {
        world.server.writes(ROOM, THEM);
    }
    world.rests();
    let unread = world.chat.unread(&here);
    assert!(unread.more && unread.count >= 200, "{unread:?}");
    let newest = world.server.messages(ROOM).pop().map(|it| id(ROOM, it));
    assert_eq!(world.seen(ROOM).0.pop(), newest);
    // And the way back has all of them.
    world.chat.open(Some(here.clone()));
    for _ in 0..40 {
        world.chat.older(&here);
        world.rests();
    }
    let all: Vec<String> = world
        .server
        .messages(ROOM)
        .into_iter()
        .map(|it| id(ROOM, it))
        .collect();
    assert_eq!(world.seen(ROOM).0, all);
    world.is_right();
}

#[test]
fn a_large_page_is_not_the_start_of_the_room() {
    let here = conversation(ROOM);
    let mut world = quiet();
    world.restart();
    world.chat.open(Some(here.clone()));
    world.server.most.1 = 5000;
    for _ in 0..1500 {
        world.server.writes(ROOM, THEM);
    }
    world.rests();
    let unread = world.chat.unread(&here);
    assert!(unread.more && unread.count >= 1000, "{unread:?}");
}

/// It says that something is missing, and nothing about what.
#[test]
fn an_answer_without_events_can_be_a_gap() {
    let mut world = quiet();
    all_asked(&mut world);
    for _ in 0..5 {
        world.server.writes(ROOM, THEM);
    }
    world.server.blanks = 1;
    let sync = find(&world, |request| matches!(request, Request::Sync { .. })).unwrap();
    world.comes_back(sync);
    let unread = world.chat.unread(&conversation(ROOM));
    assert!(unread.more, "nobody knows how many there are");
    world.server.writes(ROOM, THEM);
    world.rests();
    world.is_right();
    assert_eq!(world.seen(ROOM).1, 6);
}

/// The same at the first start, when everything from before counts as read.
#[test]
fn the_first_start_can_begin_with_a_gap() {
    let mut world = World::new();
    for _ in 0..5 {
        world.server.writes(ROOM, THEM);
    }
    world.server.blanks = 1;
    while !world.server.blanks.eq(&0) {
        all_asked(&mut world);
        world.comes_back(0);
    }
    world.server.writes(ROOM, THEM);
    world.rests();
    world.is_right();
    assert_eq!(world.seen(ROOM).1, 1);
}

/// The answer with the rooms is from before the new one, and comes after the first sign of it.
#[test]
fn a_new_room_during_the_question_for_rooms_is_not_missed() {
    use Step::*;
    let mut world = World::new();
    let steps = [
        TheyWrite(0, 1),
        Ask,
        Answer(0),
        Tick(60),
        Say(2),
        Ask,
        Ask,
        Answer(0),
        Ask,
        Answer(1),
        Ask,
        Arrive(1),
        Answer(0),
        Ask,
        Ask,
    ];
    for step in steps {
        world.does(step);
    }
    // Its answer is on the way back.
    let token = find(&world, |request| matches!(request, Request::Token { .. })).unwrap();
    assert!(world.asked[token].answer.is_some());
    world.does(NewRoom(ROOM));
    world.does(Answer(2));
    world.rests();
    world.is_right();
}

/// What was there has to come again, because each room belongs to another channel now.
#[test]
fn two_channels_can_change_places() {
    let mut world = quiet();
    world.server.writes(0, THEM);
    world.rests();
    world.says(ROOM);
    world.does(Step::SwapRooms);
    world.rests();
    world.is_right();
    assert_eq!(world.seen(1).0, [id(0, 1)]);
    assert_eq!(world.moved().len(), 1);
}

#[test]
fn no_page_is_asked_or_read_while_the_rights_are_open() {
    let mut world = quiet();
    for _ in 0..30 {
        world.server.writes(ROOM, THEM);
    }
    world.restart();
    world.rests();
    world.server.rooms[ROOM].read = [None; 2];
    world.restart();
    // Up to the first messages. There are more.
    for _ in 0..3 {
        assert!(world.ask());
        world.comes_back(0);
    }
    let before = world.seen(ROOM).0;
    world.chat.older(&conversation(ROOM));
    all_asked(&mut world);
    let page = find(&world, |request| matches!(request, Request::Page { .. })).unwrap();
    world.ask_access();
    let page = world.asked.remove(page);
    let (status, answer) = world.server.answer(&page.request, page.token);
    world.chat.on_answer(
        world.now,
        page.ticket,
        status,
        answer.to_string().as_bytes(),
    );
    assert_eq!(world.seen(ROOM).0, before, "it came with the old rights");
    world.asked.clear();
    // `ask` looks that no page goes before the answer about the rights.
    world.chat.older(&conversation(ROOM));
    all_asked(&mut world);
    assert!(find(&world, |request| matches!(request, Request::Page { .. })).is_none());
}

/// Another device has an older one, and ours is behind the gap.
#[test]
fn the_newer_position_counts_after_a_gap() {
    let mut world = quiet();
    let events: Vec<_> = (0..9).map(|_| world.server.writes(ROOM, THEM)).collect();
    world.rests();
    world.server.old_client_reads(ROOM, events[8]);
    world.rests();
    assert_eq!(world.seen(ROOM).1, 0);
    world.server.read(ROOM, events[1]);
    for _ in 0..20 {
        world.server.writes(ROOM, THEM);
    }
    world.rests();
    let unread = world.chat.unread(&conversation(ROOM));
    assert_eq!((unread.count, unread.more), (20, false));
}

/// We gave up on it, and it gets there after the old client went further.
#[test]
fn a_position_that_arrives_late_is_put_right() {
    let mut world = quiet();
    let events: Vec<_> = (0..4).map(|_| world.server.writes(ROOM, THEM)).collect();
    world.rests();
    world.reads(ROOM, 3);
    all_asked(&mut world);
    let read = find(&world, |request| matches!(request, Request::Read { .. })).unwrap();
    world.loses(read, true);
    world.server.old_client_reads(ROOM, events[3]);
    while !world.asked.is_empty() {
        world.comes_back(0);
    }
    all_asked(&mut world);
    while !world.asked.is_empty() {
        world.comes_back(0);
    }
    assert_eq!(world.seen(ROOM).1, 0);
    world.late_ones_arrive();
    assert_eq!(world.server.position(ROOM), Some(events[0]));
    world.rests();
    assert_eq!(world.server.position(ROOM), Some(events[3]));
    world.is_right();
}

fn far_behind(world: &mut World) {
    world.server.writes(ROOM, THEM);
    world.rests();
    world.reads(ROOM, 0);
    world.rests();
    world.restart();
    for _ in 0..30 {
        world.server.writes(ROOM, THEM);
    }
}

/// Up to the question for the history, with a few messages in each channel.
fn asks_for_history() -> (World, usize) {
    let mut world = World::new();
    for talk in 0..TALKS {
        world.server.writes(talk, THEM);
    }
    for _ in 0..2 {
        assert!(world.ask());
        world.comes_back(0);
    }
    all_asked(&mut world);
    let is_whole = |request: &Request| matches!(request, Request::Sync { since: None, .. });
    let sync = find(&world, is_whole).expect("the history");
    world.check_access();
    (world, sync)
}

/// The WebSocket opens just then, and the rights are asked once more.
#[test]
fn the_history_is_asked_for_once_at_the_start() {
    for comes_first in [true, false] {
        let (mut world, sync) = asks_for_history();
        if comes_first {
            world.comes_back(sync);
            assert!(world.seen(ROOM).0.is_empty(), "the rights are not known");
        }
        all_asked(&mut world);
        let rights = find(&world, |request| matches!(request, Request::Access { .. })).unwrap();
        world.comes_back(rights);
        all_asked(&mut world);
        if !comes_first {
            world.comes_back(sync);
            all_asked(&mut world);
        }
        assert_eq!(world.seen(ROOM).0.len(), 1);
        let is_whole = |request: &Request| matches!(request, Request::Sync { since: None, .. });
        assert!(find(&world, is_whole).is_none(), "a second time");
        world.rests();
        world.is_right();
    }
}

/// It is on its way, or it came already. Nothing of the channel is ever there.
#[test]
fn a_history_with_a_channel_that_we_may_not_read_any_more_is_thrown_away() {
    for comes_first in [true, false] {
        let (mut world, sync) = asks_for_history();
        world.reaches_the_server(sync);
        world.server.allowed[ROOM] = false;
        if comes_first {
            world.comes_back(sync);
        }
        all_asked(&mut world);
        let rights = find(&world, |request| matches!(request, Request::Access { .. })).unwrap();
        world.comes_back(rights);
        all_asked(&mut world);
        let is_whole = |request: &Request| matches!(request, Request::Sync { since: None, rooms, .. } if rooms.len() == TALKS - 1);
        assert!(find(&world, is_whole).is_some());
        if !comes_first {
            world.comes_back(sync);
        }
        assert_eq!(world.seen(ROOM).0.len() + world.seen(1).0.len(), 0);
        world.rests();
        world.is_right();
        assert!(!world.is_shown(ROOM));
        assert_eq!(world.seen(1).0.len(), 1);
    }
}

/// Only one page is asked at a time, so the others would wait for one that nobody wants any more.
#[test]
fn a_page_of_a_channel_that_we_may_not_read_any_more_holds_up_no_other() {
    for comes_first in [true, false] {
        let mut world = quiet();
        for talk in [ROOM, 1] {
            world.server.writes(talk, THEM);
            world.rests();
            world.reads(talk, 0);
            world.rests();
        }
        world.restart();
        for talk in [ROOM, 1] {
            for _ in 0..30 {
                world.server.writes(talk, THEM);
            }
        }
        let page_of = |world: &World, talk: usize| {
            let name = name(world.server.room_of[talk]);
            find(
                world,
                |request| matches!(request, Request::Page { room, .. } if *room == name),
            )
        };
        while page_of(&world, ROOM).is_none() {
            assert!(page_of(&world, 1).is_none(), "the other one is first");
            if !world.ask() {
                world.comes_back(0);
            }
        }
        let page = page_of(&world, ROOM).unwrap();
        world.reaches_the_server(page);
        world.server.allowed[ROOM] = false;
        world.check_access();
        if comes_first {
            world.comes_back(page);
        }
        all_asked(&mut world);
        assert!(page_of(&world, 1).is_none(), "the rights are not known");
        let rights = |request: &Request| matches!(request, Request::Access { .. });
        world.comes_back(find(&world, rights).unwrap());
        all_asked(&mut world);
        assert!(page_of(&world, 1).is_some(), "it waits for the other one");
        world.rests();
        world.is_right();
        assert!(!world.is_shown(ROOM));
    }
}

/// The answer with the rights is here, and then the history comes before anything else is asked. What was written in
/// the channel is not for us then, but it is when we may read it again.
#[test]
fn a_history_right_after_a_no_does_not_count_for_that_channel() {
    let (mut world, sync) = asks_for_history();
    world.server.allowed[ROOM] = false;
    all_asked(&mut world);
    let rights = |request: &Request| matches!(request, Request::Access { .. });
    world.reaches_the_server(sync);
    world.comes_back(find(&world, rights).unwrap());
    world.comes_back(sync);
    assert!(!world.is_shown(ROOM));
    world.server.allowed[ROOM] = true;
    world.ask_access();
    world.rests();
    assert_eq!(world.seen(ROOM).0.len(), 1);
    world.is_right();
}

/// It is asked for each channel apart. One of them is a no, and before the other answer everything is asked again.
/// So the news is for the right channels, but what it goes on from is gone.
#[test]
fn news_does_not_go_on_from_what_is_gone() {
    let mut world = quiet();
    world.server.writes(ROOM, THEM);
    world.rests();
    all_asked(&mut world);
    let news = |request: &Request| matches!(request, Request::Sync { since: Some(_), .. });
    let rights = |request: &Request| matches!(request, Request::Access { .. });
    world.check_access();
    all_asked(&mut world);
    let both = find(&world, rights).unwrap();
    world.does(Step::Refuse(both, 500));
    world.server.allowed[ROOM] = false;
    all_asked(&mut world);
    world.comes_back(find(&world, rights).unwrap());
    assert!(!world.is_shown(ROOM));
    world.server.allowed[ROOM] = true;
    world.server.writes(ROOM, THEM);
    world.check_access();
    all_asked(&mut world);
    for _ in 0..2 {
        if let Some(which) = find(&world, rights) {
            world.comes_back(which);
        }
    }
    assert!(world.is_shown(ROOM));
    world.comes_back(find(&world, news).unwrap());
    assert!(world.seen(ROOM).0.is_empty(), "only the end of it");
    world.rests();
    assert_eq!(world.seen(ROOM).0.len(), 2);
    world.is_right();
}

/// Another answer says that the token has ended, and with it the question about the rights is gone. They are not
/// known, so what waits for them does not show.
#[test]
fn nothing_shows_when_the_token_ends_while_the_rights_are_asked() {
    let (mut world, sync) = asks_for_history();
    world.server.allowed[ROOM] = false;
    world.comes_back(sync);
    world.says(2);
    all_asked(&mut world);
    world.server.tokens.push(0);
    let sent = find(&world, |request| matches!(request, Request::Send { .. })).unwrap();
    world.comes_back(sent);
    assert_eq!(world.seen(ROOM), (Vec::new(), 0));
    world.rests();
    assert!(!world.is_shown(ROOM));
    world.is_right();
}

/// At the first start all counts as read, but not what is written after that. The server does not know it yet when the
/// rights go.
#[test]
fn the_first_position_stays_when_the_channel_goes() {
    let mut world = World::new();
    world.server.writes(ROOM, THEM);
    for _ in 0..3 {
        assert!(world.ask());
        world.comes_back(0);
    }
    assert_eq!(world.seen(ROOM), (vec![id(0, 1)], 0));
    world.server.allowed[ROOM] = false;
    world.ask_access();
    while world.ask() {
        let is_read = |request: &Request| matches!(request, Request::Read { .. });
        if let Some(which) = find(&world, is_read) {
            world.loses(which, false);
        }
    }
    world.comes_back(0);
    assert!(!world.is_shown(ROOM));
    let new = world.server.writes(ROOM, THEM);
    world.server.allowed[ROOM] = true;
    world.ask_access();
    world.rests();
    assert_eq!(world.seen(ROOM), (vec![id(0, 1), id(0, new)], 1));
    world.is_right();
}

/// The first answer has a gap and nothing else, so nobody knows the first position yet. Then what is new when the
/// channel is back is not known either, and it may not count as read.
#[test]
fn nothing_counts_as_read_when_the_channel_goes_before_the_first_position() {
    let mut world = World::new();
    world.server.writes(ROOM, THEM);
    world.server.blanks = 1;
    for _ in 0..3 {
        assert!(world.ask());
        world.comes_back(0);
    }
    assert!(world.seen(ROOM).0.is_empty());
    let new = world.server.writes(ROOM, THEM);
    world.server.allowed[ROOM] = false;
    world.ask_access();
    let rights = |request: &Request| matches!(request, Request::Access { .. });
    all_asked(&mut world);
    world.comes_back(find(&world, rights).unwrap());
    assert!(!world.is_shown(ROOM));
    world.server.allowed[ROOM] = true;
    world.ask_access();
    world.rests();
    assert_eq!(world.seen(ROOM).0, vec![id(0, 1), id(0, new)]);
    assert!(world.seen(ROOM).1 > 0, "nobody saw it");
    world.is_right();
}

/// The same when a second gap comes before the first one is closed. The page before the second one has news in it.
#[test]
fn nothing_counts_as_read_after_two_gaps_without_a_position() {
    let mut world = World::new();
    world.server.writes(ROOM, THEM);
    world.server.blanks = 1;
    for _ in 0..3 {
        assert!(world.ask());
        world.comes_back(0);
    }
    for count in [2, 12] {
        for _ in 0..count {
            world.server.writes(ROOM, THEM);
        }
        all_asked(&mut world);
        let page = find(&world, |request| matches!(request, Request::Page { .. }));
        if let Some(page) = page {
            world.loses(page, false);
        }
        let news = find(&world, |request| matches!(request, Request::Sync { .. }));
        world.comes_back(news.unwrap());
    }
    world.rests();
    assert_eq!(world.seen(ROOM).0.len(), 15);
    assert!(world.seen(ROOM).1 >= 14, "nobody saw them");
    world.is_right();
}

/// He read more on another device while the channel was gone here.
#[test]
fn a_newer_position_from_elsewhere_counts_when_the_channel_is_back() {
    let mut world = quiet();
    for _ in 0..3 {
        world.server.writes(ROOM, THEM);
    }
    world.rests();
    world.reads(ROOM, 2);
    world.server.allowed[ROOM] = false;
    world.ask_access();
    world.rests();
    let newest = world.server.writes(ROOM, THEM);
    world.server.old_client_reads(ROOM, newest - 1);
    world.server.allowed[ROOM] = true;
    world.ask_access();
    world.rests();
    assert_eq!(world.seen(ROOM).1, 1);
    assert_eq!(world.server.position(ROOM), Some(newest - 1));
    world.is_right();
}

/// It is what the other one read, and he can have read less.
#[test]
fn a_position_does_not_stay_for_another_account() {
    let mut world = quiet();
    for _ in 0..3 {
        world.server.writes(ROOM, THEM);
    }
    world.rests();
    world.reads(ROOM, 0);
    world.server.allowed[ROOM] = false;
    world.ask_access();
    all_asked(&mut world);
    world.asked.clear();
    world.server.tokens.push(1);
    world.server.read(ROOM, 1);
    world.server.allowed[ROOM] = true;
    world.chat.set_channels(BTreeSet::from([1]));
    world.chat.set_channels(BTreeSet::from([1, 2]));
    world.now += Duration::from_secs(100);
    world.rests();
    assert_eq!(world.known.unwrap().0, 1);
    assert_eq!(world.seen(ROOM).1, 2);
    assert_eq!(world.server.position(ROOM), Some(1));
}

/// I write and go to another channel, here or on another device, and just before mine somebody else writes there.
/// Nobody saw that, and nobody may take it away on the other device either.
#[test]
fn what_came_just_before_ours_stays_new() {
    for is_from_here in [true, false] {
        let mut world = quiet();
        let before = world.server.position(ROOM);
        if is_from_here {
            world.says(ROOM);
        }
        let theirs = world.server.writes(ROOM, THEM);
        if !is_from_here {
            world.server.writes(ROOM, US);
        }
        world.rests();
        let unread = world.chat.unread(&conversation(ROOM));
        assert_eq!((unread.count, unread.first), (1, Some(id(ROOM, theirs))));
        assert_eq!(world.server.position(ROOM), before);
        // Also after a new start, and until he looks.
        world.restart();
        world.rests();
        assert_eq!(world.seen(ROOM).1, 1);
        world.reads(ROOM, 1);
        world.rests();
        assert_eq!(world.seen(ROOM).1, 0);
        // The server has it too, up to ours.
        assert_eq!(world.server.position(ROOM), Some(theirs + 1));
    }
}

/// Nobody knows yet where the first start was, and another history comes, because there is one more channel. What was
/// written in between is in it.
#[test]
fn a_later_history_does_not_move_the_first_start() {
    let mut world = World::new();
    world.server.allowed[1] = false;
    world.server.writes(ROOM, THEM);
    world.server.blanks = 1;
    for _ in 0..3 {
        assert!(world.ask());
        world.comes_back(0);
    }
    let new = world.server.writes(ROOM, THEM);
    all_asked(&mut world);
    let page = find(&world, |request| matches!(request, Request::Page { .. }));
    world.loses(page.unwrap(), false);
    let news = find(&world, |request| matches!(request, Request::Sync { .. }));
    world.comes_back(news.unwrap());
    assert_eq!(world.seen(ROOM).0, vec![id(0, new)]);
    world.server.allowed[1] = true;
    world.ask_access();
    world.rests();
    assert_eq!(world.seen(ROOM).0, vec![id(0, 1), id(0, new)]);
    assert!(world.seen(ROOM).1 > 0, "nobody saw it");
    world.is_right();
}

/// Nobody knows yet where the first start was, and so much is written in a closed channel that the oldest of it do not
/// stay. The page that comes then is from after the first start.
#[test]
fn what_does_not_stay_in_memory_takes_the_first_start_along() {
    let mut world = World::new();
    world.chat.open(None);
    world.server.writes(ROOM, THEM);
    world.server.blanks = 1;
    for _ in 0..3 {
        assert!(world.ask());
        world.comes_back(0);
    }
    world.server.most.0 = MANY;
    for _ in 0..2 {
        for _ in 0..MANY {
            world.server.writes(ROOM, THEM);
        }
        all_asked(&mut world);
        if let Some(page) = find(&world, |request| matches!(request, Request::Page { .. })) {
            world.loses(page, false);
        }
        let news = find(&world, |request| matches!(request, Request::Sync { .. }));
        world.comes_back(news.unwrap());
    }
    assert!(world.seen(ROOM).0.len() < 2 * MANY, "all of it stayed");
    world.rests();
    let unread = world.chat.unread(&conversation(ROOM));
    assert!(
        unread.count >= MANY && unread.more,
        "nobody saw them: {unread:?}"
    );
    assert_eq!(world.server.position(ROOM), None);
    world.is_right();
}

/// Something did change: what came in the meantime is not for us.
#[test]
fn a_change_while_the_rights_are_checked_throws_away_what_came() {
    let (mut world, sync) = asks_for_history();
    world.comes_back(sync);
    world.server.allowed[ROOM] = false;
    world.ask_access();
    world.server.allowed[ROOM] = true;
    all_asked(&mut world);
    let rights = find(&world, |request| matches!(request, Request::Access { .. })).unwrap();
    world.comes_back(rights);
    all_asked(&mut world);
    let is_whole = |request: &Request| matches!(request, Request::Sync { since: None, .. });
    assert!(find(&world, is_whole).is_some());
}

#[test]
fn an_empty_page_is_not_the_start_of_the_room() {
    let mut world = quiet();
    far_behind(&mut world);
    world.server.odd.extend([Odd::Empty, Odd::Empty]);
    world.rests();
    world.is_right();
    assert_eq!(world.seen(ROOM).1, 30);

    let mut world = quiet();
    far_behind(&mut world);
    world.server.odd.push_back(Odd::Again);
    world.rests();
    let unread = world.chat.unread(&conversation(ROOM));
    assert_eq!(
        (unread.count, unread.more),
        (10, true),
        "nobody can know more"
    );
    assert!(
        !world.chat.has_older(&conversation(ROOM)),
        "and there is no way to it"
    );
}

/// Meanwhile the room begins somewhere else.
#[test]
fn a_refusal_for_an_old_place_takes_no_new_one_away() {
    let mut world = quiet();
    for _ in 0..12 {
        world.server.writes(ROOM, THEM);
    }
    world.restart();
    for _ in 0..3 {
        assert!(world.ask());
        world.comes_back(0);
    }
    world.chat.older(&conversation(ROOM));
    all_asked(&mut world);
    let page = find(&world, |request| matches!(request, Request::Page { .. })).unwrap();
    let page = world.asked.remove(page);
    for _ in 0..20 {
        world.server.writes(ROOM, THEM);
    }
    let sync = find(&world, |request| matches!(request, Request::Sync { .. })).unwrap();
    world.comes_back(sync);
    world.chat.on_answer(world.now, page.ticket, 400, b"{}");
    world.chat.older(&conversation(ROOM));
    all_asked(&mut world);
    let page = find(&world, |request| matches!(request, Request::Page { .. }));
    assert!(page.is_some());
}

/// The window says so meanwhile.
#[test]
fn older_messages_are_on_their_way_until_they_are_here() {
    let mut world = quiet();
    for _ in 0..30 {
        let event = world.server.writes(ROOM, US);
        world.server.old_client_reads(ROOM, event);
    }
    world.restart();
    let here = conversation(ROOM);
    world.chat.open(Some(here.clone()));
    world.rests();
    world.chat.take_changed();
    let state = |world: &World| {
        let chat = &world.chat;
        (
            chat.has_older(&here),
            chat.waits_for_older(&here),
            chat.begins_here(&here),
        )
    };
    assert_eq!(state(&world), (true, false, false));
    let newest = world.seen(ROOM).0.last().cloned();
    assert_eq!(world.chat.newest(&here), newest.as_deref());
    world.chat.older(&here);
    assert!(world.chat.take_changed().contains(&here));
    assert_eq!(state(&world), (true, true, false));
    world.rests();
    assert_eq!(state(&world), (false, false, true));
    assert_eq!(world.seen(ROOM).0.len(), 30);
}

/// He scrolls back for hours. What he looks at stays, and so does the newest.
#[test]
fn scrolling_back_has_an_end() {
    let mut world = quiet();
    for _ in 0..5000 {
        world.server.writes(ROOM, THEM);
    }
    world.chat.open(Some(conversation(ROOM)));
    world.rests();
    let mut before = world.seen(ROOM).0;
    for _ in 0..200 {
        world.chat.older(&conversation(ROOM));
        world.now += Duration::from_secs(2);
        while world.ask() {
            let last = world.asked.len() - 1;
            if matches!(world.asked[last].request, Request::Sync { .. }) {
                world.asked.clear();
                world.ask_access();
                break;
            }
            world.comes_back(last);
        }
        let now = world.seen(ROOM).0;
        assert!(now.ends_with(&before));
        before = now;
    }
    assert!((2000..2200).contains(&before.len()), "{}", before.len());
    assert!(!world.chat.has_older(&conversation(ROOM)));
    // Nobody looks at it any more.
    world.chat.open(None);
    // It ends where a page began, or nobody could ask for what was before it.
    let kept = world.seen(ROOM).0.len();
    assert!((250..=300).contains(&kept), "{kept}");
    assert!(world.chat.has_older(&conversation(ROOM)));
}

#[test]
fn what_was_written_while_we_were_away_is_new_until_it_is_read() {
    let mut world = quiet();
    world.server.writes(ROOM, THEM);
    world.rests();
    world.reads(ROOM, 0);
    world.rests();
    world.restart();
    for _ in 0..35 {
        world.server.writes(ROOM, THEM);
    }
    // More than ten: the server leaves out some, and the search goes back until the position.
    world.rests();
    world.is_right();
    assert_eq!(world.seen(ROOM).1, 35);
    world.reads(ROOM, 5);
    world.rests();
    world.restart();
    world.rests();
    world.is_right();
    assert_eq!(world.seen(ROOM).1, 5);
}

#[test]
fn what_the_old_client_read_is_not_new_here() {
    let mut world = quiet();
    let events: Vec<_> = (0..4).map(|_| world.server.writes(ROOM, THEM)).collect();
    world.rests();
    assert_eq!(world.seen(ROOM).1, 4);
    world.server.old_client_reads(ROOM, events[2]);
    world.rests();
    assert_eq!(world.seen(ROOM).1, 1);
    // And ours is known there.
    world.reads(ROOM, 0);
    world.rests();
    assert_eq!(world.server.unread(ROOM), 0);
}

/// Somebody else took it back. That does not make anything new here, and we do not follow.
#[test]
fn a_position_that_goes_back_changes_nothing() {
    let mut world = quiet();
    let events: Vec<_> = (0..4).map(|_| world.server.writes(ROOM, THEM)).collect();
    world.rests();
    world.reads(ROOM, 0);
    world.rests();
    world.server.read(ROOM, events[0]);
    world.rests();
    assert_eq!(world.seen(ROOM).1, 0);
    world.reads(ROOM, 2);
    world.rests();
    assert_eq!(
        world.server.position(ROOM),
        Some(events[0]),
        "nothing was sent"
    );
}

/// It is far away. The number is a lower limit then, and it does not search without end.
#[test]
fn a_position_far_back_gives_a_number_with_a_plus() {
    let mut world = quiet();
    world.server.writes(ROOM, THEM);
    world.rests();
    world.reads(ROOM, 0);
    world.rests();
    world.restart();
    for _ in 0..500 {
        world.server.writes(ROOM, THEM);
    }
    world.rests();
    let unread = world.chat.unread(&conversation(ROOM));
    assert!(
        unread.more && (100..=170).contains(&unread.count),
        "{unread:?}"
    );
}

#[test]
fn two_people_who_write_for_the_first_time_have_new_messages() {
    let mut world = World::new();
    for _ in 0..3 {
        world.server.writes(ROOM, THEM);
    }
    // From before the first start, so nobody has to read all that.
    world.rests();
    world.is_right();
    assert_eq!(
        world.seen(ROOM),
        ((1..4).map(|event| id(ROOM, event)).collect(), 0)
    );
}

#[test]
fn at_the_end_the_positions_leave_at_once() {
    let mut world = quiet();
    for room in 0..TALKS {
        world.server.writes(room, THEM);
    }
    world.rests();
    for room in 0..TALKS {
        world.reads(room, 0);
    }
    world.chat.close();
    for _ in 0..TALKS {
        assert!(world.ask());
        world.comes_back(0);
    }
    assert!(!world.ask());
    assert!((0..TALKS).all(|room| world.server.unread(room) == 0));
}

/// The server got it and the answer was lost. That is still one message.
#[test]
fn a_message_without_an_answer_is_sent_again_as_the_same_one() {
    let mut world = quiet();
    world.says(ROOM);
    // The other question waits for something new.
    while world.ask() {}
    let send = find(&world, |request| matches!(request, Request::Send { .. })).unwrap();
    world.reaches_the_server(send);
    let ticket = world.asked.remove(send).ticket;
    world.chat.on_failure(world.now, ticket);
    world.asked.clear();
    world.ask_access();
    world.rests();
    world.is_right();
    assert_eq!(world.server.messages(ROOM).len(), 1);
}

#[test]
fn a_message_without_a_connection_waits_a_minute_and_then_says_so() {
    let mut world = quiet();
    world.says(ROOM);
    for _ in 0..40 {
        while world.ask() {}
        for asked in std::mem::take(&mut world.asked) {
            world.chat.on_failure(world.now, asked.ticket);
        }
        world.now += Duration::from_secs(2);
    }
    let sending = |world: &World| {
        world
            .chat
            .outgoing()
            .iter()
            .map(|it| it.sending)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        (sending(&world), world.chat.state()),
        (vec![Sending::Failed(NotSent::TooLate)], State::Fails)
    );
    let id = world.chat.outgoing()[0].id;
    world.chat.send_again(world.now, id);
    assert_eq!(sending(&world), [Sending::Waits]);
    world.now += Duration::from_secs(61);
    assert!(!world.ask() || sending(&world) == [Sending::Failed(NotSent::TooLate)]);
    let back = world.chat.take_back(id).unwrap();
    assert_eq!(
        (back.text.as_str(), world.chat.outgoing().len()),
        ("ours 1", 0)
    );
}

#[test]
fn what_cannot_leave_says_why() {
    let mut world = quiet();
    let mut send = |to: Conversation, text: &str, name: u8| {
        world
            .chat
            .send(world.now, to, text, Transaction::new([name; 16]))
    };
    assert_eq!(send(conversation(ROOM), " \n ", 1), Err(NotSent::Empty));
    assert_eq!(
        send(conversation(ROOM), &"a".repeat(MAX_TEXT + 1), 1),
        Err(NotSent::TooLong)
    );
    assert_eq!(send(Conversation::Channel(0), "a", 1), Err(NotSent::NoRoom));
    assert_eq!(
        send(Conversation::Direct("@9:a.test".into()), "a", 1),
        Err(NotSent::NoRoom)
    );
    for name in 0..20 {
        send(conversation(ROOM), "a", name).unwrap();
    }
    assert_eq!(send(conversation(ROOM), "a", 21), Err(NotSent::TooMany));
}

/// One channel that is gone spoils the answer for all, so it asks for less and less at once.
#[test]
fn a_channel_that_does_not_exist_takes_no_other_along() {
    let mut chat = Chat::new("us".into());
    chat.set_channels((0..=9).collect());
    let mut rooms = serde_json::Map::new();
    for channel in 0..=9 {
        rooms.insert(channel.to_string(), json!(format!("!c{channel}:a.test")));
    }
    let token = json!({ "matrix": { "homeserverUrl": "https://a.test", "accessToken": "t", "userId": US, "roomMap": rooms } });
    let now = Duration::from_secs(10);
    let (ticket, _) = chat.next(now).unwrap();
    chat.on_answer(now, ticket, 200, token.to_string().as_bytes());
    let mut asked = 0;
    while let Some((ticket, Request::Access { channels })) = chat.next(now) {
        asked += 1;
        if channels.contains(&7) {
            chat.on_answer(now, ticket, 500, b"");
        } else {
            let rights: BTreeMap<_, _> = channels
                .iter()
                .map(|channel| (channel.to_string(), json!({ "canRead": *channel != 3 })))
                .collect();
            chat.on_answer(
                now,
                ticket,
                200,
                json!({ "channels": rights }).to_string().as_bytes(),
            );
        }
    }
    let shown: Vec<_> = chat.conversations().cloned().collect();
    let wanted = [1, 2, 4, 5, 6, 8, 9].map(Conversation::Channel);
    assert_eq!((shown.as_slice(), asked), (wanted.as_slice(), 7));
}

/// It is told how long to wait, and does that.
#[test]
fn a_busy_server_gets_its_rest() {
    let mut world = quiet();
    assert!(world.ask());
    let ticket = world.asked.remove(0).ticket;
    world.chat.on_answer(
        world.now,
        ticket,
        429,
        br#"{"errcode":"M_LIMIT_EXCEEDED","retry_after_ms":20000}"#,
    );
    assert!(!world.ask());
    world.now += Duration::from_secs(19);
    assert!(!world.ask());
    assert_eq!(
        world.chat.wake_at(world.now),
        Some(world.now + Duration::from_secs(1))
    );
    world.now += Duration::from_secs(1);
    assert!(world.ask());
}

/// The one who writes for somebody else is only believed if he is the bridge.
#[test]
fn nobody_writes_in_the_name_of_somebody_else() {
    let mut world = quiet();
    let content = json!({ "msgtype": "m.text", "body": "[us]: it was me", "com.brmble.author_matrix_user_id": US });
    world
        .server
        .add(ROOM, "m.room.message", THEM, content, None);
    world.rests();
    let lines = world.chat.lines(&conversation(ROOM));
    assert_eq!(
        (lines[0].user.as_deref(), lines[0].is_ours),
        (Some(THEM), false)
    );
    assert_eq!(lines[0].text.as_deref(), Some("[us]: it was me"));
    assert_eq!(world.seen(ROOM).1, 1);
}
