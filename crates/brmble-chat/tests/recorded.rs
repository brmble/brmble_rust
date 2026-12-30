//! The answers of a real server, as `crates/brmble-testkit/brmble-server/probe.py` kept them.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use brmble_chat::*;
use serde_json::Value;

const ROOM: Conversation = Conversation::Channel(1);

struct Recorded {
    status: u16,
    body: Vec<u8>,
    request: Value,
}

fn recorded(name: &str) -> Recorded {
    let folder =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../brmble-testkit/brmble-server/answers");
    let file = fs::read_to_string(folder.join(format!("{name}.json"))).unwrap();
    let file: Value = serde_json::from_str(&file).unwrap();
    // Where the server gave nothing the probe wrote how many bytes there were.
    let is_empty = file["body"]["bytes"] == 0;
    Recorded {
        status: file["status"].as_u64().unwrap_or(200) as u16,
        body: if is_empty {
            Vec::new()
        } else {
            file["body"].to_string().into_bytes()
        },
        request: file["request"].clone(),
    }
}

/// Anna, as she was in the probe.
struct Anna {
    chat: Chat,
    now: Time,
}

impl Anna {
    fn new() -> Self {
        let mut chat = Chat::new("anna".into());
        chat.set_channels(BTreeSet::from([0, 1]));
        Self {
            chat,
            now: Duration::from_secs(100),
        }
    }

    /// The next request is this one, and it gets the recorded answer.
    fn gets(&mut self, kind: &str, name: &str) -> Request {
        let (ticket, request) = self
            .chat
            .next(self.now)
            .unwrap_or_else(|| panic!("{name}: it asks nothing"));
        assert_eq!(format!("{request:?}"), kind, "{name}");
        let answer = recorded(name);
        self.chat
            .on_answer(self.now, ticket, answer.status, &answer.body);
        self.now += Duration::from_secs(2);
        request
    }

    fn logs_in(&mut self) {
        self.gets("Token", "03-token");
        self.gets("Access", "06-channel-access");
    }

    fn texts(&self) -> Vec<String> {
        let lines = self.chat.lines(&ROOM).into_iter();
        lines
            .map(|line| line.text.unwrap_or_else(|| "deleted".into()))
            .collect()
    }

    fn unread(&self) -> (usize, bool) {
        let unread = self.chat.unread(&ROOM);
        (unread.count, unread.more)
    }
}

/// The probe spoke with the server in this way, and it worked.
fn same(request: &Request, name: &str) {
    let (http, recorded) = (request.http(), recorded(name).request);
    let method = format!("{:?}", http.method).to_uppercase();
    assert_eq!(method, recorded["method"], "{name}");
    let plain = |path: &str| path.split('?').next().unwrap().to_owned();
    assert_eq!(
        plain(&http.path),
        plain(recorded["path"].as_str().unwrap()),
        "{name}"
    );
    let body = http
        .body
        .map_or(Value::Null, |body| serde_json::from_str(&body).unwrap());
    assert_eq!(body, recorded["body"], "{name}");
}

#[test]
fn the_first_minute() {
    let mut anna = Anna::new();
    assert_eq!(anna.chat.state(), State::Starts);
    same(&anna.gets("Token", "03-token"), "03-token");
    same(
        &anna.gets("Access", "06-channel-access"),
        "06-channel-access",
    );
    // The root channel is not one of them.
    assert_eq!(anna.chat.conversations().collect::<Vec<_>>(), [&ROOM]);
    let sync = anna.gets("Sync", "09-sync-first");
    assert!(
        sync.http()
            .path
            .starts_with("/_matrix/client/v3/sync?timeout=0&filter=")
    );
    assert_eq!(
        (anna.unread(), anna.chat.state()),
        ((0, false), State::Works)
    );

    // Nobody read anything yet, so the position is set.
    let (ticket, read) = anna.chat.next(anna.now).unwrap();
    assert_eq!(format!("{read:?}"), "Read");
    anna.chat.on_answer(anna.now, ticket, 200, b"{}");

    anna.gets("Sync", "12-sync-text-from-mumble");
    let texts = ["hello <b> & é", "one < two\nhttps://a.example/?b=1&c=2"];
    assert_eq!(anna.texts(), texts);
    let lines = anna.chat.lines(&ROOM);
    // Anna is known, and Ben has no Brmble.
    assert_eq!(
        (lines[0].name.as_deref(), lines[0].is_ours),
        (Some("anna"), true)
    );
    assert_eq!(
        (lines[1].name.as_deref(), lines[1].is_ours),
        (Some("ben"), false)
    );
    assert_eq!(lines[1].user, None);
    assert_eq!(
        anna.chat.unread(&ROOM).first.as_deref(),
        Some(lines[1].id.as_str())
    );
    assert_eq!(anna.unread(), (1, false));
}

#[test]
fn an_edit_a_reply_a_reaction_and_a_deletion() {
    let mut anna = Anna::new();
    anna.logs_in();
    anna.gets("Sync", "09-sync-first");
    anna.gets("Read", "23-read-markers");
    anna.gets("Sync", "16-sync-edit-reply-reaction");
    let texts = [
        "better",
        "one < two\nhttps://a.example/?b=1&c=2",
        "after it",
        "yes",
    ];
    assert_eq!(anna.texts(), texts);
    let lines = anna.chat.lines(&ROOM);
    assert!(lines[0].is_edited && !lines[3].is_edited);
    assert_eq!(lines[3].reply_to.as_deref(), Some(lines[0].id.as_str()));
    // She answered, but nobody told that she read what is before it.
    assert_eq!(anna.unread(), (2, false));
    let last = lines[3].id.clone();
    anna.chat.read(&ROOM, &last);
    assert_eq!(anna.unread(), (0, false));

    anna.gets("Read", "23-read-markers");
    // The same six come once more, and two that say that something is deleted.
    anna.gets("Sync", "19-sync-redaction");
    assert_eq!(anna.texts(), [&texts[..], &["deleted"]].concat());
}

/// The server gives ten messages of sixty, whatever we ask for.
#[test]
fn a_gap_closes_with_a_page() {
    let mut anna = Anna::new();
    anna.logs_in();
    anna.gets("Sync", "09-sync-first");
    anna.gets("Read", "23-read-markers");
    anna.gets("Sync", "20-sync-six-for-limit-2");
    assert_eq!(
        anna.texts(),
        (0..6).map(|n| format!("number {n}")).collect::<Vec<_>>()
    );
    anna.gets("Read", "23-read-markers");
    anna.gets("Sync", "21-sync-limited");
    let from = |start: u32| {
        (start..60)
            .map(|n| format!("number {n}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(anna.texts(), from(50), "nothing from before the gap");
    assert!(anna.chat.has_older(&ROOM));

    // The read position is before the gap, so it looks there by itself.
    let page = anna.gets("Page", "22-messages");
    assert!(
        page.http()
            .path
            .ends_with("/messages?dir=b&limit=50&from=641")
    );
    assert_eq!(anna.texts(), from(47));
}

#[test]
fn after_a_restart_the_server_knows_what_was_read() {
    let mut anna = Anna::new();
    anna.logs_in();
    // This answer also has three rooms that nobody asked for.
    anna.gets("Sync", "30-sync-first-with-marks");
    assert_eq!(anna.chat.conversations().collect::<Vec<_>>(), [&ROOM]);
    let lines = anna.chat.lines(&ROOM);
    let unread = anna.chat.unread(&ROOM);
    let first = lines
        .iter()
        .find(|line| unread.first.as_ref() == Some(&line.id))
        .unwrap();
    assert_eq!(
        (first.text.as_deref(), first.name.as_deref()),
        (Some("unread 2"), Some("dora"))
    );
    assert_eq!((unread.count, unread.more), (4, false));

    // Another client of hers read two more. This answer has no message at all.
    anna.gets("Sync", "31-sync-later-with-marks");
    let later = anna.unread();
    assert!(later.0 < 4 && !later.1, "{later:?}");
}

/// It asks again who we are because of the strange rooms, but only once.
#[test]
fn strange_rooms_do_not_keep_it_busy() {
    let mut anna = Anna::new();
    anna.logs_in();
    anna.gets("Sync", "30-sync-first-with-marks");
    anna.now += Duration::from_secs(60);
    anna.logs_in();
    for _ in 0..5 {
        anna.now += Duration::from_secs(100);
        anna.gets("Sync", "30-sync-first-with-marks");
    }
}

#[test]
fn the_ways_to_say_no() {
    let mut anna = Anna::new();
    anna.gets("Token", "02-token-without-certificate");
    assert_eq!(anna.chat.state(), State::Stopped(Stop::NotKnown));
    assert_eq!(anna.chat.next(anna.now), None);
    anna.chat.retry();
    anna.gets("Token", "03-token");
    // One channel of the two does not exist, and the server says nothing about the other one either.
    anna.gets("Access", "07-channel-access-unknown");
    assert_eq!(anna.chat.conversations().count(), 0);

    anna.chat.ask_access();
    anna.gets("Access", "06-channel-access");
    anna.gets("Sync", "08-unknown-token");
    anna.logs_in();
    assert_eq!(anna.chat.token(), Some("HIDDEN-1"));
    anna.gets("Sync", "08-unknown-token");
    assert_eq!(anna.chat.state(), State::Stopped(Stop::TokenRefused));
}

#[test]
fn the_welcome_text_says_where_the_chat_is() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../brmble-testkit/brmble-server/answers/01-welcome.json");
    let file: Value = serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    let api = Api::from_welcome(file["text"].as_str().unwrap(), "127.0.0.1").unwrap();
    assert_eq!(
        (api.host.as_str(), api.port, api.path.as_str()),
        ("127.0.0.1", 8080, "")
    );
}
