//! Opus for one talker: mono, 48 kHz, `f32` samples with full scale at ±1.
//!
//! [`Encoder`] makes packets. [`Packet`] checks a received one, and only a checked packet can go into
//! a [`Decoder`]. For a missing packet the caller chooses per frame: the copy in the next packet
//! ([`Decoder::decode_fec`]) or [`Concealment`], cheap or good.
//!
//! After construction nothing here allocates, locks or logs, except on ARM with Linux or Android (see
//! the README). Every value owns its state and may move to another thread.

pub mod copies;
mod decoder;
mod encoder;
mod raw;

use std::ffi::c_int;
use std::fmt;

pub use decoder::{Concealment, Decoder};
pub use encoder::{Application, Encoder, EncoderConfig};

/// Samples per second.
pub const SAMPLE_RATE: u32 = 48_000;

/// Samples in 10 ms, the unit in which Mumble counts time.
pub const FRAME_SAMPLES: usize = 480;

/// Longest packet that the encoder makes, in bytes. It is the size of Mumble's own buffer.
pub const MAX_PACKET_BYTES: usize = 960;

/// Longest audio in one received packet, in samples: 120 ms.
pub const MAX_PACKET_SAMPLES: usize = 5760;

/// A received packet whose structure has been checked.
#[derive(Debug, Clone, Copy)]
pub struct Packet<'a> {
    data: &'a [u8],
    samples: usize,
    frame_samples: usize,
    has_fec: bool,
}

impl<'a> Packet<'a> {
    /// Checks a packet from the network.
    ///
    /// Like official Mumble, it refuses packets whose duration is no multiple of 10 ms.
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        let info = raw::inspect(data)?;
        if !info.samples.is_multiple_of(FRAME_SAMPLES) || info.samples > MAX_PACKET_SAMPLES {
            return Err(Error::InvalidPacket);
        }
        Ok(Self {
            data,
            samples: info.samples,
            frame_samples: info.frame_samples,
            has_fec: info.has_fec,
        })
    }

    /// Duration in samples: a multiple of 480, at most [`MAX_PACKET_SAMPLES`].
    pub fn samples(&self) -> usize {
        self.samples
    }

    /// Coded with the low-delay half of Opus (CELT) alone, which has no FEC.
    fn is_celt(&self) -> bool {
        // RFC 6716, section 3.1: configurations 16 to 31. `parse` refuses an empty packet.
        self.data[0] & 0x80 != 0
    }
}

/// Why a call did nothing useful.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A field of [`EncoderConfig`] is out of range.
    InvalidConfig,
    /// The number of samples is not one that the call accepts.
    InvalidLength,
    /// The packet is broken, or its duration is no multiple of 10 ms.
    InvalidPacket,
    /// The next packet has no copy of the audio before it that this decoder can use.
    NoFec,
    /// libopus returned this error code.
    Opus(c_int),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig => f.write_str("encoder setting out of range"),
            Self::InvalidLength => f.write_str("wrong number of samples"),
            Self::InvalidPacket => f.write_str("invalid Opus packet"),
            Self::NoFec => f.write_str("no usable FEC data in the packet"),
            Self::Opus(code) => write!(f, "libopus error {code}"),
        }
    }
}

impl std::error::Error for Error {}
