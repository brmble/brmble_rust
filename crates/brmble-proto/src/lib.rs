//! Mumble protocol without I/O: control messages, UDP packets and encryption.

pub mod bandwidth;
pub mod control;
pub mod crypt;
pub mod packet;

/// Time since a start that the caller chooses. It must not run backwards.
pub type Time = std::time::Duration;

/// Longest UDP packet and longest content of a `UDPTunnel` message (`MumbleProtocol.h`).
pub const MAX_UDP_PACKET: usize = 1024;
