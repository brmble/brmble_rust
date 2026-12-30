//! What a picture is, from the answer of the server to the line for the window.

use std::collections::BTreeSet;
use std::time::Duration;

use brmble_chat::{Attached, Attachment, Chat, Conversation, Request};
use serde_json::{Value, json};

/// What the chat has after these events: who, the text, and the file.
fn shown(events: &Value) -> Vec<(Option<String>, Option<String>, Option<Attachment>)> {
    let (mut chat, now) = (Chat::new("us".into()), Duration::from_secs(10));
    chat.set_channels(BTreeSet::from([1]));
    chat.open(Some(Conversation::Channel(1)));
    for _ in 0..4 {
        let Some((ticket, request)) = chat.next(now) else {
            break;
        };
        let answer = match request {
            Request::Token { .. } => json!({ "matrix": { "homeserverUrl": "https://a.test",
                "accessToken": "t", "userId": "@us:a.test", "botUserId": "@brmble:a.test",
                "roomMap": { "1": "!one:a.test" } } }),
            Request::Access { .. } => json!({ "channels": { "1": { "canRead": true } } }),
            Request::Sync { .. } => {
                json!({ "next_batch": "2", "rooms": { "join": { "!one:a.test": {
                "timeline": { "limited": false, "prev_batch": "1", "events": events } } } } })
            }
            _ => break,
        };
        chat.on_answer(now, ticket, 200, answer.to_string().as_bytes());
    }
    let lines = chat.lines(&Conversation::Channel(1));
    lines
        .into_iter()
        .map(|line| (line.name, line.text, line.file))
        .collect()
}

fn sends(id: &str, sender: &str, body: &str) -> Value {
    json!({ "event_id": id, "type": "m.room.message", "sender": sender, "origin_server_ts": 1,
        "content": { "msgtype": "m.image", "body": body, "url": "mxc://a.test/abc",
            "info": { "mimetype": "image/png", "size": 73 } } })
}

fn picture(name: &str) -> Option<Attachment> {
    Some(Attachment {
        kind: Attached::Picture,
        name: Some(name.into()),
    })
}

/// The file goes when its sender puts words in its place.
#[test]
fn a_picture_that_became_words_is_no_picture() {
    let edit = |sender: &str, kind: &str| {
        let events = json!([
            sends("$1", "@anna:a.test", "holiday.png"),
            { "event_id": "$2", "type": "m.room.message", "sender": sender, "origin_server_ts": 2,
                "content": { "msgtype": kind, "body": "* never mind",
                    "m.new_content": { "msgtype": kind, "body": "never mind" },
                    "m.relates_to": { "rel_type": "m.replace", "event_id": "$1" } } },
        ]);
        shown(&events)
    };
    let words = vec![(None, Some("never mind".into()), None)];
    assert_eq!(edit("@anna:a.test", "m.text"), words);
    let still = vec![(None, Some(String::new()), picture("holiday.png"))];
    assert_eq!(edit("@anna:a.test", "m.image"), still);
    assert_eq!(edit("@ben:a.test", "m.text"), still);
}

#[test]
fn a_picture_is_a_file_and_no_text() {
    let events = json!([
        sends("$1", "@anna:a.test", "holiday.png"),
        sends("$2", "@brmble:a.test", "[Rook]: image.png"),
    ]);
    let nothing = Some(String::new());
    let wanted = [
        (None, nothing.clone(), picture("holiday.png")),
        (Some("Rook".into()), nothing, picture("image.png")),
    ];
    assert_eq!(shown(&events), wanted);
}
