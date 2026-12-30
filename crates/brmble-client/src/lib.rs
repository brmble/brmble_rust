//! Voice client for a Mumble server: sockets, threads and reconnecting around `brmble-proto`.
//!
//! [`Client::start`] gives four parts, each for its own thread: the [`Client`] for calls of the user
//! interface, its [`Events`], a [`VoiceSender`] for the encoder and a [`VoiceReceiver`] for playout.
//! The last two never lock, allocate or wait. What others write comes apart from that, as [`Texts`].
//!
//! [`call`] is one level higher: it also has the audio devices and the engine, so a program for people
//! only needs [`Call`](call::Call).
//!
//! | Thread | Work |
//! |---|---|
//! | `brmble-net` | Owns the session: encryption, protocol, timers, and sending over UDP |
//! | `brmble-udp` | One per connection. Receives datagrams and notes when they arrived |
//! | `brmble-tls` | Name lookup, TCP and TLS |
//!
//! [`chat`] stands apart from all of that. It is the chat of a Brmble server, on a thread and connections of its own.
//!
//! The client itself keeps nothing between two starts. [`storage`] does that, and [`old_client`] reads
//! what the existing client had stored. Both read and write files, so do not call them from audio
//! threads.

pub mod call;
pub mod chat;
mod client;
mod clock;
mod gate;
mod identity;
pub mod input;
mod network;
pub mod old_client;
pub mod process;
pub mod storage;
pub mod talk_key;
mod texts;
mod tls;
mod udp;
mod voice;
#[cfg(windows)]
mod windows;

pub use brmble_proto::bandwidth::AudioFormat;
pub use brmble_proto::control::messages::{permission_denied::DenyType, reject::RejectType};
pub use brmble_proto::copies::CopyNews;
pub use brmble_proto::{
    Author, Channel, Credentials, Fingerprint, JoinError, MAX_SENT_TEXT, NoUserHash, OfflineReason,
    ROOT_CHANNEL, ReceivedText, Route, Statistics, TextError, TextFrom, TextId, TextPlace,
    TextTarget, Time, TransmitMode, User, UserHash, VoiceBlocked, VoiceSettings, text,
};
pub use client::{Client, ClientConfig, Event, Events, ServerAddress, Snapshot, Started};
pub use clock::Clock;
pub use identity::{Identity, IdentityError};
pub use texts::Texts;
pub use tls::ConnectionError;
pub use voice::{Incoming, SendError, VoicePacket, VoiceReceiver, VoiceSender};
