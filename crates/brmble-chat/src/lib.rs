//! The chat of a Brmble server, without I/O.
//!
//! [`Chat`] says what to ask of the server, reads the answers, and keeps the messages and how many of them are new.
//! It opens no socket, reads no clock and starts no thread. The time and all random numbers come in as arguments.
//! A thread with a connection and a test with an imagined server drive it in the same way.
//!
//! **Nothing that the server says is trusted.** It can be too large, of another shape, twice, too late, or about
//! rooms that nobody asked for. What of that was seen on a real server is in `tests/recorded.rs`.

mod answers;
mod chat;
mod request;
mod room;
mod text;
mod welcome;

pub use answers::{Attached, Attachment, Shape};
pub use chat::{
    Chat, Conversation, Line, MAX_TEXT, NotSent, Outgoing, SendId, Sending, State, Stop, Stored,
};
pub use request::{Http, Method, Request, Ticket, Transaction};
pub use room::Unread;
pub use welcome::Api;

/// Time since a start that the caller chooses. It must not run backwards.
pub type Time = std::time::Duration;
