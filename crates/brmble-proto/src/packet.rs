//! Voice and ping packets, as they are inside an encrypted datagram or a `UDPTunnel` message.
//!
//! [`PacketFormat`] hides how they look on the wire. [`Protobuf`] is the format of Mumble since 1.5 and [`Legacy`] the
//! one before that.

mod legacy;
mod protobuf;

use std::fmt;

pub use legacy::Legacy;
pub use protobuf::Protobuf;

/// Target for everyone in the channel.
pub const TARGET_NORMAL: u8 = 0;

/// One Opus packet of one speaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Voice<'a> {
    /// Session id of the speaker. Only packets from the server have it.
    pub speaker: Option<u32>,
    /// To the server: whom to reach, 0 to 31. From the server: how it was sent, 0 being normal
    /// speech.
    pub target: u8,
    /// Position of the first frame, in units of 10 ms whatever the packet duration.
    pub sequence: u64,
    /// Terminator: the last packet of this utterance.
    pub last: bool,
    pub opus: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packet<'a> {
    Voice(Voice<'a>),
    /// The receiver sends the same timestamp back.
    Ping {
        timestamp: u64,
    },
}

/// One way to write [`Packet`]s, seen from one side of the connection. Voice without Opus data does not fit in every
/// format.
pub trait PacketFormat: Send + Sync {
    fn encode(&self, packet: &Packet<'_>) -> Result<Vec<u8>, PacketError>;
    fn decode<'a>(&self, bytes: &'a [u8]) -> Result<Packet<'a>, PacketError>;
}

/// Why a packet is dropped, always as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketError {
    /// It ends in the middle of a field.
    Truncated,
    /// Bytes are left over that are no positional data.
    TrailingBytes,
    /// A field has a value that is not allowed.
    InvalidValue,
    /// It is longer than Mumble allows.
    TooLong,
    /// Not a packet type we know, or a codec from before Opus.
    Unsupported,
}

impl fmt::Display for PacketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "packet is truncated",
            Self::TrailingBytes => "packet has bytes left over",
            Self::InvalidValue => "packet has an invalid value",
            Self::TooLong => "packet is too long",
            Self::Unsupported => "packet type or codec is not supported",
        })
    }
}

impl std::error::Error for PacketError {}
