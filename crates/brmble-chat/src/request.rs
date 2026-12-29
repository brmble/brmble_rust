//! What to ask of the server, and how that looks in HTTP.

use std::fmt::{self, Write as _};
use std::time::Duration;

use serde_json::json;

/// Tells the answers apart. One that nobody waits for any more does nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticket(pub(crate) u64);

/// Tells the server that it is the same message when it comes a second time. **It has to be random**: the old client
/// uses the same account at the same time.
#[derive(Clone, PartialEq, Eq)]
pub struct Transaction(String);

impl Transaction {
    pub fn new(random: [u8; 16]) -> Self {
        let mut text = String::new();
        for byte in random {
            let _ = write!(text, "{byte:02x}");
        }
        Self(text)
    }

    pub(crate) fn is(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl fmt::Debug for Transaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Transaction(..)")
    }
}

/// One question. `Debug` shows its kind, and no room, text or token.
#[derive(Clone, PartialEq, Eq)]
pub enum Request {
    /// Who we are, and which rooms there are. With the certificate that the user has in Mumble.
    Token { name: String },
    /// What the user may read.
    Access { channels: Vec<u32> },
    /// What is new. **A newer one takes the place of the one before**: end that then.
    Sync {
        since: Option<String>,
        rooms: Vec<String>,
        /// How long the server may wait for something new.
        wait: Duration,
    },
    /// Older messages of a room, from this place back.
    Page { room: String, from: String },
    /// The user read up to this event.
    Read { room: String, event: String },
    Send {
        room: String,
        text: String,
        transaction: Transaction,
    },
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Token { .. } => "Token",
            Self::Access { .. } => "Access",
            Self::Sync { .. } => "Sync",
            Self::Page { .. } => "Page",
            Self::Read { .. } => "Read",
            Self::Send { .. } => "Send",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
}

/// A request without its token. That goes in a header of its own, because addresses end up in logs.
#[derive(Clone, PartialEq, Eq)]
pub struct Http {
    pub method: Method,
    /// Comes after [`Api::path`](crate::Api::path).
    pub path: String,
    /// JSON, if there is any.
    pub body: Option<String>,
    /// It needs [`Chat::token`](crate::Chat::token).
    pub needs_token: bool,
    /// Give up an answer that is longer, **while it comes in**.
    pub longest: usize,
}

impl fmt::Debug for Http {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Http")
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

/// Messages of one page. The server gives as many.
const PAGE: usize = 50;
const MB: usize = 1 << 20;

impl Request {
    /// Longest answer in bytes.
    pub fn longest(&self) -> usize {
        match self {
            Self::Token { .. } | Self::Page { .. } => 2 * MB,
            Self::Sync { .. } => 4 * MB,
            Self::Access { .. } => MB,
            Self::Read { .. } | Self::Send { .. } => 64 * 1024,
        }
    }

    pub fn http(&self) -> Http {
        let matrix = "/_matrix/client/v3";
        let in_room = |room: &str, rest: &str| format!("{matrix}/rooms/{}/{rest}", escaped(room));
        let (method, path, body) = match self {
            // The server finds the user by his certificate.
            Self::Token { name } => {
                let body = json!({ "mumbleUsername": name });
                (Method::Post, "/auth/token".into(), Some(body))
            }
            Self::Access { channels } => {
                let body = json!({ "channelIds": channels });
                (Method::Post, "/chat/channel-access".into(), Some(body))
            }
            Self::Sync { since, rooms, wait } => {
                let since = since
                    .as_deref()
                    .map_or(String::new(), |since| format!("&since={}", escaped(since)));
                let filter = escaped(&filter(rooms).to_string());
                let wait = wait.as_millis();
                let path = format!("{matrix}/sync?timeout={wait}&filter={filter}{since}");
                (Method::Get, path, None)
            }
            Self::Page { room, from } => {
                let rest = format!("messages?dir=b&limit={PAGE}&from={}", escaped(from));
                (Method::Get, in_room(room, &rest), None)
            }
            Self::Read { room, event } => {
                // The same two as the old client. Others do not get to know it.
                let body = json!({ "m.fully_read": event, "m.read.private": event });
                (Method::Post, in_room(room, "read_markers"), Some(body))
            }
            Self::Send {
                room,
                text,
                transaction,
            } => {
                let rest = format!("send/m.room.message/{}", escaped(&transaction.0));
                let body = json!({ "msgtype": "m.text", "body": text });
                (Method::Put, in_room(room, &rest), Some(body))
            }
        };
        Http {
            method,
            path,
            body: body.map(|body| body.to_string()),
            needs_token: !matches!(self, Self::Token { .. } | Self::Access { .. }),
            longest: self.longest(),
        }
    }
}

/// Only what we show. The server that we know ignores much of this, and that is no reason not to ask.
fn filter(rooms: &[String]) -> serde_json::Value {
    let nothing = || json!({ "types": [] });
    json!({
        "presence": nothing(),
        "account_data": nothing(),
        "room": {
            "rooms": rooms,
            "timeline": {
                "limit": 20,
                "types": ["m.room.message", "m.room.redaction", "m.reaction"],
                "lazy_load_members": true,
            },
            "state": { "types": ["m.room.member"], "lazy_load_members": true },
            "ephemeral": nothing(),
            "account_data": { "types": ["m.fully_read"] },
        },
    })
}

/// Everything that could mean something in an address becomes `%xx`.
fn escaped(text: &str) -> String {
    let mut escaped = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            escaped.push(char::from(byte));
        } else {
            let _ = write!(escaped, "%{byte:02X}");
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_of_the_server_gets_into_the_address_as_it_is() {
        let page = Request::Page {
            room: "!a/../b?c#d:é".into(),
            from: "1&dir=f".into(),
        };
        let expected = "/_matrix/client/v3/rooms/%21a%2F..%2Fb%3Fc%23d%3A%C3%A9/messages?dir=b&limit=50&from=1%26dir%3Df";
        assert_eq!(page.http().path, expected);
    }

    #[test]
    fn debug_output_hides_what_is_private() {
        let send = Request::Send {
            room: "!hidden".into(),
            text: "hidden".into(),
            transaction: Transaction::new([7; 16]),
        };
        let shown = format!("{send:?} {:?} {:?}", send.http(), Transaction::new([7; 16]));
        assert!(
            !shown.contains("hidden") && !shown.contains("0707"),
            "{shown}"
        );
    }
}
