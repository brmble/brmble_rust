//! The chat with an imagined server that does what the probe saw the real one do: it gives at most ten messages, speaks
//! of rooms that nobody asked for, and takes any read position, also an older one.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use brmble_chat::*;
use proptest::prelude::*;
use serde_json::{Value, json};

const US: &str = "@1:a.test";
const THEM: &str = "@2:a.test";
const ROOMS: usize = 3;

/// Two channels, and a room for two people.
fn conversation(room: usize) -> Conversation {
    match room {
        2 => Conversation::Direct(THEM.into()),
        _ => Conversation::Channel(room as u32 + 1),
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
    /// Number of an event, and when it became this.
    read: Option<(usize, u64)>,
}

fn id(room: usize, event: usize) -> String {
    format!("$r{room}e{event}")
}

struct Server {
    rooms: [Room; ROOMS],
    now: u64,
    allowed: [bool; ROOMS],
    /// While it makes an answer, somebody writes and the old client reads it. The answer has the position, but not
    /// the message.
    races: bool,
    /// Most messages of a room in one answer.
    limit: usize,
}

impl Server {
    fn new() -> Self {
        let mut server = Self {
            rooms: Default::default(),
            now: 1,
            allowed: [true; ROOMS],
            races: false,
            limit: 10,
        };
        for room in 0..ROOMS {
            server.add(room, "m.room.create", THEM, json!({}), None);
        }
        server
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
        self.add(
            room,
            "m.room.message",
            sender,
            json!({ "msgtype": "m.text", "body": text }),
            None,
        )
    }

    fn read(&mut self, room: usize, event: usize) {
        self.now += 1;
        self.rooms[room].read = Some((event, self.now));
    }

    /// The old client only goes forward.
    fn old_client_reads(&mut self, room: usize, event: usize) {
        if self.rooms[room].read.is_none_or(|(old, _)| old < event) {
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

    /// How many messages of others come after the position.
    fn unread(&self, room: usize) -> usize {
        let read = self.rooms[room].read.map(|(event, _)| event);
        let new =
            |event: &usize| Some(*event) > read && self.rooms[room].events[*event].sender != US;
        self.messages(room).into_iter().filter(new).count()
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
        for room in 0..ROOMS {
            let events = &self.rooms[room].events;
            let end = events.len();
            let new = events
                .iter()
                .position(|event| event.at > since)
                .unwrap_or(end);
            let start = new.max(end.saturating_sub(self.limit));
            let timeline: Vec<Value> = (start..end).map(|event| self.shown(room, event)).collect();
            if self.races && room == 0 {
                let event = self.writes(room, THEM);
                self.old_client_reads(room, event);
            }
            let mut answer = json!({});
            if !timeline.is_empty() {
                answer["timeline"] = json!({ "events": timeline, "limited": start > new, "prev_batch": format!("p{start}") });
            }
            if let Some((event, at)) = self.rooms[room].read.filter(|(_, at)| *at > since) {
                let _ = at;
                answer["account_data"] = json!({ "events": [
                    { "type": "m.fully_read", "content": { "event_id": id(room, event) } },
                ] });
            }
            if answer != json!({}) {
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

    fn answer(&mut self, request: &Request) -> (u16, Value) {
        let answer = match request {
            Request::Token { .. } => json!({
                "matrix": {
                    "homeserverUrl": "https://a.test", "accessToken": "token", "userId": US, "botUserId": "@bot:a.test",
                    "roomMap": { "0": "!root:a.test", "1": name(0), "2": name(1) }, "dmRoomMap": { THEM: name(2) },
                },
                "userMappings": { "them": THEM },
            }),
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
            Request::Sync { since, .. } => self.sync(since.as_deref()),
            Request::Page { room, from } => {
                let (room, end) = (number(room), from[1..].parse::<usize>().unwrap());
                let start = end.saturating_sub(50);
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
            Request::Read { room, event } => {
                let event = event.split('e').next_back().unwrap().parse().unwrap();
                self.read(number(room), event);
                json!({})
            }
            Request::Send { room, text, .. } => {
                let transaction = request.http().path.rsplit('/').next().unwrap().to_owned();
                let room = number(room);
                let mut events = self.rooms[room].events.iter();
                let old = events.position(|event| event.transaction.as_ref() == Some(&transaction));
                let event = old.unwrap_or_else(|| {
                    let content = json!({ "msgtype": "m.text", "body": text });
                    self.add(room, "m.room.message", US, content, Some(transaction))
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
    answer: Option<(u16, Value)>,
    /// The chat does not wait for it any more.
    is_void: bool,
}

struct World {
    server: Server,
    chat: Chat,
    now: Time,
    asked: Vec<Asked>,
    /// The newest position of each room that the chat heard of.
    heard: [Option<usize>; ROOMS],
    sent: Vec<SendId>,
    stored: Vec<SendId>,
    said: u8,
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
            heard: [None; ROOMS],
            sent: Vec::new(),
            stored: Vec::new(),
            said: 0,
        }
    }

    fn restart(&mut self) {
        self.chat = new_chat();
        self.asked.clear();
        self.heard = [None; ROOMS];
        self.sent.clear();
        self.stored.clear();
    }

    fn ask_access(&mut self) {
        self.chat.on_push(r#"{"type":"acl.changed","channelId":1}"#);
        self.void_sync();
    }

    fn void_sync(&mut self) {
        for asked in &mut self.asked {
            asked.is_void |= matches!(asked.request, Request::Sync { .. } | Request::Access { .. });
        }
    }

    fn is_shown(&self, room: usize) -> bool {
        self.chat
            .conversations()
            .any(|shown| *shown == conversation(room))
    }

    fn ask(&mut self) -> bool {
        let Some((ticket, request)) = self.chat.next(self.now) else {
            return false;
        };
        match &request {
            Request::Access { .. } => self.void_sync(),
            Request::Read { room, event } => {
                let event: usize = event.split('e').next_back().unwrap().parse().unwrap();
                let room = number(room);
                assert!(
                    self.heard[room] <= Some(event),
                    "it sends {event}, and heard of {:?}",
                    self.heard[room]
                );
            }
            Request::Sync { rooms, .. } => {
                let shown = (0..ROOMS).filter(|room| self.is_shown(*room)).map(name);
                assert_eq!(
                    rooms.iter().cloned().collect::<BTreeSet<_>>(),
                    shown.collect()
                );
            }
            _ => {}
        }
        self.asked.push(Asked {
            ticket,
            request,
            answer: None,
            is_void: false,
        });
        true
    }

    fn reaches_the_server(&mut self, which: usize) {
        if let Some(asked) = self.asked.get_mut(which) {
            asked.answer = Some(self.server.answer(&asked.request));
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
        self.hears(&asked.request, &answer, asked.is_void);
        let before: Vec<_> = (0..ROOMS).map(|room| self.seen(room)).collect();
        let body = answer.to_string();
        self.chat
            .on_answer(self.now, asked.ticket, status, body.as_bytes());
        self.after();
        for (room, (lines, count)) in before.into_iter().enumerate() {
            let now = self.seen(room);
            assert!(
                lines != now.0 || now.1 <= count,
                "{} are new without a new message, and not {count}",
                now.1
            );
        }
    }

    fn hears(&mut self, request: &Request, answer: &Value, is_void: bool) {
        match request {
            Request::Sync { rooms, .. } if !is_void => {
                for room in rooms {
                    let position = &answer["rooms"]["join"][room]["account_data"]["events"][0]["content"]
                        ["event_id"];
                    let position = position
                        .as_str()
                        .map(|id| id.split('e').next_back().unwrap().parse().unwrap());
                    let heard = &mut self.heard[number(room)];
                    *heard = position.max(*heard);
                }
            }
            // There can be other rooms, so it asks for the rights again.
            Request::Token { .. } => self.void_sync(),
            Request::Read { room, event } => {
                let heard = &mut self.heard[number(room)];
                *heard = Some(event.split('e').next_back().unwrap().parse().unwrap()).max(*heard);
            }
            _ => {}
        }
    }

    fn seen(&self, room: usize) -> (Vec<String>, usize) {
        let conversation = conversation(room);
        let lines = self.chat.lines(&conversation).into_iter();
        (
            lines.map(|line| line.id).collect(),
            self.chat.unread(&conversation).count,
        )
    }

    fn after(&mut self) {
        self.stored
            .extend(self.chat.take_stored().into_iter().map(|stored| stored.id));
        for room in 0..ROOMS {
            if !self.is_shown(room) {
                // What it knew is gone too.
                self.heard[room] = None;
                assert_eq!(self.seen(room), (Vec::new(), 0));
            }
            let all: Vec<String> = self
                .server
                .messages(room)
                .into_iter()
                .map(|event| id(room, event))
                .collect();
            let shown = self.seen(room).0;
            let is_piece = shown.is_empty() || all.windows(shown.len()).any(|piece| piece == shown);
            assert!(
                is_piece,
                "a hole, a double one, or another order: {shown:?} of {all:?}"
            );
        }
    }

    fn reads(&mut self, room: usize, back: usize) {
        let conversation = conversation(room);
        if let Some(line) = self.chat.lines(&conversation).iter().rev().nth(back) {
            self.chat.read(&conversation, &line.id);
        }
    }

    fn says(&mut self, room: usize) {
        self.said += 1;
        let transaction = Transaction::new([self.said; 16]);
        let text = format!("ours {}", self.said);
        self.sent.extend(
            self.chat
                .send(self.now, conversation(room), &text, transaction),
        );
    }

    /// Everything arrives, and some minutes go by.
    fn rests(&mut self) {
        while !self.asked.is_empty() {
            self.comes_back(0);
        }
        for _ in 0..150 {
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
                if !matches!(self.asked[0].request, Request::Sync { since: Some(_), .. })
                    || self.asked.len() > 1
                {
                    let last = self.asked.len() - 1;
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
        for room in (0..ROOMS).filter(|room| self.server.allowed[*room]) {
            let (lines, count) = self.seen(room);
            let all = self.server.messages(room);
            // The newest ten can be ten reactions. Then somebody has to ask for older ones.
            let is_older = lines.is_empty() && self.chat.has_older(&conversation(room));
            let newest = all.last().map(|event| id(room, *event));
            assert!(
                is_older || lines.last() == newest.as_ref(),
                "{newest:?} is not there"
            );
            let (unread, truth) = (
                self.chat.unread(&conversation(room)),
                self.server.unread(room),
            );
            assert!(
                !unread.more && count == truth,
                "{unread:?} in {room}, and it is {truth}"
            );
            let new = all.iter().find(|event| {
                let read = self.server.rooms[room].read.map(|(read, _)| read);
                Some(**event) > read && self.server.rooms[room].events[**event].sender != US
            });
            assert_eq!(unread.first, new.map(|event| id(room, *event)));
        }
        assert_eq!(self.chat.outgoing(), []);
        let mut stored = self.stored.clone();
        stored.sort();
        assert_eq!(stored, self.sent, "each one once");
        let texts: Vec<_> = (0..ROOMS)
            .flat_map(|room| &self.server.rooms[room].events)
            .collect();
        let ours: Vec<_> = texts
            .iter()
            .filter_map(|event| event.content["body"].as_str())
            .filter(|text| text.starts_with("ours"))
            .collect();
        assert_eq!(
            ours.len(),
            ours.iter().collect::<BTreeSet<_>>().len(),
            "one of ours came twice"
        );
    }
}

#[derive(Debug, Clone)]
enum Step {
    TheyWrite(usize, usize),
    TheyDoSomethingElse(usize),
    OldClientWrites(usize),
    OldClientReads(usize, usize),
    Race,
    Read(usize, usize),
    Say(usize),
    Open(usize),
    Older(usize),
    Ask,
    Arrive(usize),
    Answer(usize),
    Lose(usize),
    Refuse(usize, u16),
    Tick(u64),
    Allow(usize, bool),
    Restart,
}

fn step() -> impl Strategy<Value = Step> {
    let room = 0..ROOMS;
    prop_oneof![
        3 => (room.clone(), 1..15usize).prop_map(|(room, count)| Step::TheyWrite(room, count)),
        1 => room.clone().prop_map(Step::TheyDoSomethingElse),
        1 => room.clone().prop_map(Step::OldClientWrites),
        2 => (room.clone(), 0..5usize).prop_map(|(room, back)| Step::OldClientReads(room, back)),
        1 => Just(Step::Race),
        3 => (room.clone(), 0..8usize).prop_map(|(room, back)| Step::Read(room, back)),
        2 => room.clone().prop_map(Step::Say),
        1 => room.clone().prop_map(Step::Open),
        1 => room.clone().prop_map(Step::Older),
        12 => Just(Step::Ask),
        4 => (0..3usize).prop_map(Step::Arrive),
        12 => (0..3usize).prop_map(Step::Answer),
        2 => (0..3usize).prop_map(Step::Lose),
        1 => (0..3usize, prop_oneof![Just(429u16), Just(500), Just(502)]).prop_map(|(which, status)| Step::Refuse(which, status)),
        4 => (0..70u64).prop_map(Step::Tick),
        1 => (0..2usize, any::<bool>()).prop_map(|(room, allowed)| Step::Allow(room, allowed)),
        1 => Just(Step::Restart),
    ]
}

impl World {
    fn does(&mut self, step: Step) {
        match step {
            Step::TheyWrite(room, count) => {
                for _ in 0..count {
                    self.server.writes(room, THEM);
                }
            }
            Step::TheyDoSomethingElse(room) => {
                self.server.add(room, "m.reaction", THEM, json!({}), None);
                if let Some(of) = self.server.messages(room).last() {
                    let relation = json!({ "rel_type": "m.replace", "event_id": id(room, *of) });
                    let content = json!({ "body": "* new", "m.new_content": { "body": "new" }, "m.relates_to": relation });
                    self.server.add(room, "m.room.message", THEM, content, None);
                }
            }
            // Who writes has read what was there. The old client says so itself.
            Step::OldClientWrites(room) => {
                let event = self.server.writes(room, US);
                self.server.old_client_reads(room, event);
            }
            Step::OldClientReads(room, back) => {
                let last = self.server.rooms[room].events.len() - 1;
                self.server
                    .old_client_reads(room, last.saturating_sub(back));
            }
            Step::Race => self.server.races = true,
            Step::Read(room, back) => self.reads(room, back),
            Step::Say(room) => self.says(room),
            Step::Open(room) => self.chat.open(Some(conversation(room))),
            Step::Older(room) => self.chat.older(&conversation(room)),
            Step::Ask => {
                self.ask();
            }
            Step::Arrive(which) => self.reaches_the_server(which),
            Step::Answer(which) => self.comes_back(which),
            Step::Lose(which) if which < self.asked.len() => {
                let ticket = self.asked.remove(which).ticket;
                self.chat.on_failure(self.now, ticket);
            }
            Step::Refuse(which, status) if which < self.asked.len() => {
                let ticket = self.asked.remove(which).ticket;
                self.chat
                    .on_answer(self.now, ticket, status, b"{\"retry_after_ms\":3000}");
            }
            Step::Lose(_) | Step::Refuse(..) => {}
            Step::Tick(seconds) => self.now += Duration::from_secs(seconds),
            Step::Allow(room, allowed) => {
                self.server.allowed[room] = allowed;
                self.ask_access();
            }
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
        world.server.allowed = [true; ROOMS];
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
        world.server.rooms[ROOM].read.map(|(event, _)| event),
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
    for room in 0..ROOMS {
        world.server.writes(room, THEM);
    }
    world.rests();
    for room in 0..ROOMS {
        world.reads(room, 0);
    }
    world.chat.close();
    for _ in 0..ROOMS {
        assert!(world.ask());
        world.comes_back(0);
    }
    assert!(!world.ask());
    assert!((0..ROOMS).all(|room| world.server.unread(room) == 0));
}

/// The server got it and the answer was lost. That is still one message.
#[test]
fn a_message_without_an_answer_is_sent_again_as_the_same_one() {
    let mut world = quiet();
    world.says(ROOM);
    // The other question waits for something new.
    while world.ask() {}
    let send = world
        .asked
        .iter()
        .position(|asked| matches!(asked.request, Request::Send { .. }))
        .unwrap();
    world.reaches_the_server(send);
    let ticket = world.asked.remove(send).ticket;
    world.chat.on_failure(world.now, ticket);
    world.asked.clear();
    world.restart_sync();
    world.rests();
    world.is_right();
    assert_eq!(world.server.messages(ROOM).len(), 1);
}

impl World {
    /// The question of which the answer is lost.
    fn restart_sync(&mut self) {
        self.ask_access();
    }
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
