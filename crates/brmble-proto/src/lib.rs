//! Mumble protocol without I/O: control messages, UDP packets, encryption and the session state
//! machine.
//!
//! Nothing here opens a socket, reads a clock or starts a thread. [`Session`] takes bytes, events and
//! the time, and gives back bytes to send, events and the time at which it wants to be called again.
//! A socket loop and a simulator drive it in the same way.

pub mod bandwidth;
pub mod control;
pub mod copies;
pub mod crypt;
pub mod packet;
mod session;
pub mod text;

pub use session::*;

/// Time since a start that the caller chooses. It must not run backwards.
pub type Time = std::time::Duration;

/// Longest UDP packet and longest content of a `UDPTunnel` message (`MumbleProtocol.h`).
pub const MAX_UDP_PACKET: usize = 1024;
