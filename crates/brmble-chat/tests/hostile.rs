//! A server that sends anything at all. It gets no panic, and no more memory than we allow.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use brmble_chat::*;
use proptest::prelude::*;
use proptest::sample::Index;
use serde_json::{Value, json};

const FILES: [&str; 9] = [
    "03-token",
    "06-channel-access",
    "08-unknown-token",
    "09-sync-first",
    "19-sync-redaction",
    "21-sync-limited",
    "22-messages",
    "30-sync-first-with-marks",
    "31-sync-later-with-marks",
];

fn body(name: &str) -> Value {
    let folder =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../brmble-testkit/brmble-server/answers");
    let file = fs::read_to_string(folder.join(format!("{name}.json"))).unwrap();
    serde_json::from_str::<Value>(&file).unwrap()["body"].take()
}

/// The answer that fits, as the real server gave it.
fn fitting(request: &Request) -> Value {
    body(match request {
        Request::Token { .. } => "03-token",
        Request::Access { .. } => "06-channel-access",
        Request::Sync { since: None, .. } => "30-sync-first-with-marks",
        Request::Sync { .. } => "21-sync-limited",
        Request::Page { .. } => "22-messages",
        Request::Read { .. } => "23-read-markers",
        Request::Send { .. } => return json!({ "event_id": "$sent" }),
    })
}

fn count(value: &Value) -> usize {
    1 + match value {
        Value::Array(values) => values.iter().map(count).sum(),
        Value::Object(values) => values.values().map(count).sum(),
        _ => 0,
    }
}

/// Puts something else in the place of one part.
fn change(value: &mut Value, place: &mut usize, new: &Value) {
    if *place == 0 {
        *value = new.clone();
        *place = usize::MAX;
        return;
    }
    *place -= 1;
    let parts: Vec<&mut Value> = match value {
        Value::Array(values) => values.iter_mut().collect(),
        Value::Object(values) => values.values_mut().collect(),
        _ => return,
    };
    for part in parts {
        if *place == usize::MAX {
            return;
        }
        change(part, place, new);
    }
}

fn odd() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        Just(json!([])),
        Just(json!({})),
        Just(json!(true)),
        Just(json!(-1)),
        Just(json!(u64::MAX)),
        Just(json!(1e300)),
        Just(json!("")),
        Just(json!("$")),
        Just(json!("!a\n:b")),
        Just(json!("\u{202e}\u{0}")),
        Just(json!("a".repeat(5000))),
        Just(json!({ "event_id": "$x", "type": "m.room.message", "content": { "body": 7 } })),
        Just(json!(["m.replace", { "a": [[[]]] }])),
        ".{0,20}".prop_map(|text| json!(text)),
    ]
}

/// One answer: which one, what is changed in it, where it is cut off, and the number of HTTP.
type Answer = (Option<Index>, Vec<(Index, Value)>, Option<Index>, u16);

fn answer() -> impl Strategy<Value = Answer> {
    (
        prop::option::weighted(0.2, any::<Index>()),
        prop::collection::vec((any::<Index>(), odd()), 0..4),
        prop::option::weighted(0.1, any::<Index>()),
        prop_oneof![12 => Just(200u16), 1 => prop::sample::select(vec![0u16, 204, 302, 400, 401, 403, 404, 429, 500, 502])],
    )
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn any_answer_is_survived(answers in prop::collection::vec(answer(), 1..40)) {
        let mut chat = Chat::new("anna".into());
        chat.set_channels(BTreeSet::from([0, 1, 5]));
        let mut now = Duration::from_secs(100);
        for (name, (other, changes, cut, status)) in (0..).zip(answers) {
            now += Duration::from_secs(40);
            if matches!(chat.state(), State::Stopped(_)) {
                chat.retry();
            }
            let Some((ticket, request)) = chat.next(now) else { continue };
            let mut answer = other.map_or_else(|| fitting(&request), |other| body(other.get(&FILES)));
            for (place, new) in changes {
                let mut place = place.index(count(&answer));
                change(&mut answer, &mut place, &new);
            }
            let mut answer = answer.to_string().into_bytes();
            if let Some(cut) = cut {
                answer.truncate(cut.index(answer.len()));
            }
            chat.on_answer(now, ticket, status, &answer);
            for conversation in chat.conversations().cloned().collect::<Vec<_>>() {
                let lines = chat.lines(&conversation);
                let unread = chat.unread(&conversation);
                prop_assert!(unread.count <= lines.len().max(1));
                let control = |text: &str| text.chars().any(|letter| letter.is_control() && letter != '\n' || letter == '\u{202e}');
                let bad = lines.iter().any(|line| line.text.as_deref().is_some_and(control) || line.name.as_deref().is_some_and(control));
                prop_assert!(!bad);
                if let Some(line) = lines.first() {
                    chat.read(&conversation, &line.id);
                }
                chat.older(&conversation);
                let _ = chat.send(now, conversation, "hello", Transaction::new([name; 16]));
            }
            chat.take_stored();
        }
    }

    #[test]
    fn any_bytes_are_survived(body in prop::collection::vec(any::<u8>(), 0..300), status in any::<u16>()) {
        let mut chat = Chat::new("anna".into());
        let now = Duration::from_secs(1);
        let (ticket, _) = chat.next(now).unwrap();
        chat.on_answer(now, ticket, status, &body);
        chat.on_push(&String::from_utf8_lossy(&body));
    }
}

/// Logs in with the recorded answers.
fn logged_in() -> (Chat, Time) {
    let (mut chat, now) = (Chat::new("anna".into()), Duration::from_secs(100));
    chat.set_channels(BTreeSet::from([1]));
    for _ in 0..2 {
        let (ticket, request) = chat.next(now).unwrap();
        chat.on_answer(now, ticket, 200, fitting(&request).to_string().as_bytes());
    }
    (chat, now)
}

#[test]
fn a_hundred_thousand_rooms_are_not_kept() {
    let (mut chat, now) = logged_in();
    let rooms: serde_json::Map<_, _> = (0..100_000)
        .map(|n| (format!("!{n}:a"), json!({})))
        .collect();
    let (ticket, _) = chat.next(now).unwrap();
    let body = json!({ "next_batch": "1", "rooms": { "join": rooms } }).to_string();
    chat.on_answer(now, ticket, 200, body.as_bytes());
    assert_eq!(
        (chat.state(), chat.conversations().count()),
        (State::Works, 1)
    );
}

#[test]
fn a_very_deep_answer_overflows_nothing() {
    let (mut chat, now) = logged_in();
    let (open, close) = ("[".repeat(200_000), "]".repeat(200_000));
    // In a part that has another shape than we read, that part does not count.
    for (body, state) in [
        (format!("{open}{close}"), State::Fails),
        (
            format!(r#"{{"next_batch":"1","rooms":{open}{close}}}"#),
            State::Works,
        ),
    ] {
        let (ticket, _) = chat.next(now + Duration::from_secs(5)).unwrap();
        chat.on_answer(now, ticket, 200, body.as_bytes());
        assert_eq!(chat.state(), state);
    }
    assert!(chat.lines(&Conversation::Channel(1)).is_empty());
}

/// Each of them is as long as a message can be. The oldest texts go, and all of them still count.
#[test]
fn long_messages_do_not_fill_the_memory() {
    let (mut chat, mut now) = logged_in();
    let conversation = Conversation::Channel(1);
    let Value::Object(rooms) = body("09-sync-first")["rooms"]["join"].take() else {
        panic!()
    };
    let channel = body("03-token")["matrix"]["roomMap"]["1"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(rooms.contains_key(&channel));
    chat.open(Some(conversation.clone()));
    let mut sent = 0;
    for answer in 0..40 {
        now += Duration::from_secs(5);
        let (ticket, request) = chat.next(now).unwrap();
        let events: Vec<_> = (0..50).map(|n| json!({
            "event_id": format!("${answer}-{n}"), "type": "m.room.message", "sender": "@9:a.test",
            "content": { "body": "x".repeat(16_000) },
        })).collect();
        let answer = match request {
            Request::Sync { .. } => {
                sent += events.len();
                let join = json!({ channel.clone(): { "timeline": { "events": events, "limited": false } } });
                json!({ "next_batch": format!("{answer}"), "rooms": { "join": join } })
            }
            other => fitting(&other),
        };
        chat.on_answer(now, ticket, 200, answer.to_string().as_bytes());
    }
    let lines = chat.lines(&conversation);
    let bytes: usize = lines
        .iter()
        .filter_map(|line| line.text.as_ref())
        .map(String::len)
        .sum();
    assert!(
        sent > 1100 && lines.len() == sent,
        "{} of {sent}",
        lines.len()
    );
    assert!(bytes <= 16 << 20, "{bytes}");
    assert!(lines[0].is_cut && lines[0].text.as_deref() == Some(""));
    assert_eq!(lines[sent - 1].text.as_ref().unwrap().len(), 16_000);
}
