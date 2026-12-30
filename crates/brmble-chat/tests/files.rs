//! What a picture is, from the answer of the server to the line for the window.

use std::collections::BTreeSet;
use std::time::Duration;

use brmble_chat::{Attached, Attachment, Chat, Conversation, Request};
use serde_json::json;

#[test]
fn a_picture_is_a_file_and_no_text() {
    let (mut chat, now) = (Chat::new("us".into()), Duration::from_secs(10));
    chat.set_channels(BTreeSet::from([1]));
    chat.open(Some(Conversation::Channel(1)));
    let event = |id: &str, sender: &str, body: &str| {
        json!({ "event_id": id, "type": "m.room.message", "sender": sender, "origin_server_ts": 1,
            "content": { "msgtype": "m.image", "body": body, "url": "mxc://a.test/abc",
                "info": { "mimetype": "image/png", "size": 73 } } })
    };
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
                "timeline": { "limited": false, "prev_batch": "1", "events": [
                    event("$1", "@anna:a.test", "holiday.png"),
                    event("$2", "@brmble:a.test", "[Rook]: image.png"),
                ] } } } } })
            }
            _ => break,
        };
        chat.on_answer(now, ticket, 200, answer.to_string().as_bytes());
    }
    let lines = chat.lines(&Conversation::Channel(1));
    let shown: Vec<_> = lines
        .into_iter()
        .map(|line| (line.name, line.text, line.file))
        .collect();
    let picture = |name: &str| {
        Some(Attachment {
            kind: Attached::Picture,
            name: Some(name.into()),
        })
    };
    let nothing = Some(String::new());
    let wanted = [
        (None, nothing.clone(), picture("holiday.png")),
        (Some("Rook".into()), nothing, picture("image.png")),
    ];
    assert_eq!(shown, wanted);
}
