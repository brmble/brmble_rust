//! Voice client for a Mumble server: sockets, threads and reconnecting around `brmble-proto`.
//!
//! [`Client::start`] gives four parts, each for its own thread: the [`Client`] for calls of the user
//! interface, its [`Events`], a [`VoiceSender`] for the encoder and a [`VoiceReceiver`] for playout.
//! The last two never lock, allocate or wait.
//!
//! | Thread | Work |
//! |---|---|
//! | `brmble-net` | Owns the session: encryption, protocol, timers, and sending over UDP |
//! | `brmble-udp` | One per connection. Receives datagrams and notes when they arrived |
//! | `brmble-tls` | Name lookup, TCP and TLS |

mod client;
mod clock;
mod gate;
mod identity;
mod network;
mod tls;
mod udp;
mod voice;
#[cfg(windows)]
mod windows;

pub use brmble_proto::bandwidth::AudioFormat;
pub use brmble_proto::control::messages::{permission_denied::DenyType, reject::RejectType};
pub use brmble_proto::{
    Channel, Credentials, Fingerprint, JoinError, OfflineReason, ROOT_CHANNEL, Route, Statistics,
    Time, TransmitMode, User, VoiceBlocked, VoiceSettings,
};
pub use client::{Client, ClientConfig, Event, Events, ServerAddress, Snapshot, Started};
pub use clock::Clock;
pub use identity::{Identity, IdentityError};
pub use tls::ConnectionError;
pub use voice::{SendError, VoicePacket, VoiceReceiver, VoiceSender};
