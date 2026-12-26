// Ported from Mumble v1.5.939, src/PacketDataStream.h and the legacy part of src/MumbleProtocol.cpp.
// Copyright (C) 2005-2023 The Mumble Developers. BSD-3-Clause, see LICENSE-mumble.txt.

//! The packet format of Mumble before 1.5.
//!
//! The first byte holds the type (3 bits) and the target (5 bits). Numbers after it are varints of
//! 1 to 9 bytes. Voice: speaker (from the server only), sequence, length with terminator bit, Opus
//! data, and optionally a position of three floats, which we ignore.

use super::{Packet, PacketError, PacketFormat, Voice};
use crate::MAX_UDP_PACKET;

const TYPE_PING: u8 = 1;
const TYPE_OPUS: u8 = 4;
const MAX_TARGET: u8 = 0x1f;
const LENGTH_MASK: u64 = 0x1fff;
const TERMINATOR: u64 = 0x2000;
const POSITION: usize = 3 * size_of::<f32>();
/// How often the "negative" prefix may repeat. More than once makes no sense.
const MAX_NEGATIONS: usize = 8;

/// The format from the side of the client or of the server. They differ in who names the speaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Legacy {
    Client,
    Server,
}

impl PacketFormat for Legacy {
    fn encode(&self, packet: &Packet<'_>) -> Result<Vec<u8>, PacketError> {
        let mut bytes = Vec::with_capacity(64);
        match packet {
            Packet::Ping { timestamp } => {
                bytes.push(TYPE_PING << 5);
                write_varint(&mut bytes, *timestamp);
            }
            Packet::Voice(voice) => {
                if voice.target > MAX_TARGET || voice.speaker.is_some() != (*self == Self::Server) {
                    return Err(PacketError::InvalidValue);
                }
                let length = voice.opus.len() as u64;
                if length > LENGTH_MASK {
                    return Err(PacketError::TooLong);
                }
                bytes.push(TYPE_OPUS << 5 | voice.target);
                if let Some(speaker) = voice.speaker {
                    write_varint(&mut bytes, speaker.into());
                }
                write_varint(&mut bytes, voice.sequence);
                write_varint(&mut bytes, length | if voice.last { TERMINATOR } else { 0 });
                bytes.extend_from_slice(voice.opus);
            }
        }
        if bytes.len() > MAX_UDP_PACKET {
            return Err(PacketError::TooLong);
        }
        Ok(bytes)
    }

    /// Mumble first reads any packet of 24 bytes as the server information that it sends without
    /// encryption, also when it is voice. We never ask for that information, so we do not.
    fn decode<'a>(&self, bytes: &'a [u8]) -> Result<Packet<'a>, PacketError> {
        let (header, mut rest) = bytes.split_first().ok_or(PacketError::Truncated)?;
        match header >> 5 {
            TYPE_PING => {
                let timestamp = read_varint(&mut rest)?;
                if !rest.is_empty() {
                    return Err(PacketError::TrailingBytes);
                }
                Ok(Packet::Ping { timestamp })
            }
            TYPE_OPUS => {
                let speaker = match self {
                    Self::Client => {
                        let speaker = read_varint(&mut rest)?;
                        Some(u32::try_from(speaker).map_err(|_| PacketError::InvalidValue)?)
                    }
                    Self::Server => None,
                };
                let sequence = read_varint(&mut rest)?;
                let length = read_varint(&mut rest)?;
                let (opus, rest) = rest
                    .split_at_checked((length & LENGTH_MASK) as usize)
                    .ok_or(PacketError::Truncated)?;
                if !rest.is_empty() && rest.len() != POSITION {
                    return Err(PacketError::TrailingBytes);
                }
                Ok(Packet::Voice(Voice {
                    speaker,
                    target: header & MAX_TARGET,
                    sequence,
                    last: length & TERMINATOR != 0,
                    opus,
                }))
            }
            _ => Err(PacketError::Unsupported),
        }
    }
}

/// Writes a number in Mumble's variable length. This is not the varint of protobuf.
fn write_varint(bytes: &mut Vec<u8>, value: u64) {
    let mut value = value;
    if !value <= u64::from(u32::MAX) {
        // Small negative numbers are written as their complement.
        value = !value;
        if value <= 3 {
            bytes.push(0xfc | value as u8);
            return;
        }
        bytes.push(0xf8);
    }
    let big_endian = value.to_be_bytes();
    match value {
        0..0x80 => bytes.push(value as u8),
        0x80..0x4000 => bytes.extend([0x80 | big_endian[6], big_endian[7]]),
        0x4000..0x20_0000 => bytes.extend([0xc0 | big_endian[5], big_endian[6], big_endian[7]]),
        0x20_0000..0x1000_0000 => {
            bytes.push(0xe0 | big_endian[4]);
            bytes.extend(&big_endian[5..]);
        }
        0x1000_0000..0x1_0000_0000 => {
            bytes.push(0xf0);
            bytes.extend(&big_endian[4..]);
        }
        _ => {
            bytes.push(0xf4);
            bytes.extend(big_endian);
        }
    }
}

fn read_varint(bytes: &mut &[u8]) -> Result<u64, PacketError> {
    let mut negations = 0;
    let value = loop {
        let first = read_byte(bytes)?;
        let (start, more) = match first {
            0x00..=0x7f => (first, 0),
            0x80..=0xbf => (first & 0x3f, 1),
            0xc0..=0xdf => (first & 0x1f, 2),
            0xe0..=0xef => (first & 0x0f, 3),
            0xf0..=0xf3 => (0, 4),
            0xf4..=0xf7 => (0, 8),
            0xf8..=0xfb => {
                negations += 1;
                if negations > MAX_NEGATIONS {
                    return Err(PacketError::InvalidValue);
                }
                continue;
            }
            0xfc..=0xff => {
                negations += 1;
                (first & 0x03, 0)
            }
        };
        let mut value = u64::from(start);
        for _ in 0..more {
            value = value << 8 | u64::from(read_byte(bytes)?);
        }
        break value;
    };
    Ok(if negations % 2 == 1 { !value } else { value })
}

fn read_byte(bytes: &mut &[u8]) -> Result<u8, PacketError> {
    let (first, rest) = bytes.split_first().ok_or(PacketError::Truncated)?;
    *bytes = rest;
    Ok(*first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn varint(value: u64) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_varint(&mut bytes, value);
        bytes
    }

    fn voice(opus: &[u8]) -> Voice<'_> {
        Voice {
            speaker: Some(3),
            target: 0,
            sequence: 300,
            last: false,
            opus,
        }
    }

    #[test]
    fn varint_layout() {
        for (value, bytes) in [
            (0, &[0][..]),
            (0x7f, &[0x7f]),
            (0x80, &[0x80, 0x80]),
            (0x3fff, &[0xbf, 0xff]),
            (0x4000, &[0xc0, 0x40, 0x00]),
            (0x1f_ffff, &[0xdf, 0xff, 0xff]),
            (0x20_0000, &[0xe0, 0x20, 0x00, 0x00]),
            (0xfff_ffff, &[0xef, 0xff, 0xff, 0xff]),
            (0x1000_0000, &[0xf0, 0x10, 0x00, 0x00, 0x00]),
            (0x1_0000_0000, &[0xf4, 0, 0, 0, 1, 0, 0, 0, 0]),
            (-1i64 as u64, &[0xfc]),
            (-4i64 as u64, &[0xff]),
            (-5i64 as u64, &[0xf8, 4]),
        ] {
            assert_eq!(varint(value), bytes, "{value:#x}");
        }
    }

    // TestPacketDataStream, `integer`
    #[test]
    fn mumble_varints_round_trip() {
        for shift in 0..64 {
            for value in [1u64 << shift, !(1u64 << shift)] {
                let bytes = varint(value);
                let mut rest = bytes.as_slice();
                assert_eq!(read_varint(&mut rest), Ok(value));
                assert!(rest.is_empty());
                assert_eq!(
                    read_varint(&mut &bytes[..bytes.len() - 1]),
                    Err(PacketError::Truncated)
                );
            }
        }
    }

    // TestPacketDataStream, `recursive`
    #[test]
    fn mumble_endless_varint_is_refused() {
        let mut bytes = vec![0xf8; 1 << 18];
        bytes.push(2);
        assert_eq!(
            read_varint(&mut bytes.as_slice()),
            Err(PacketError::InvalidValue)
        );
    }

    /// The bytes the existing client sends for 20 ms of speech, and what the server makes of them.
    #[test]
    fn voice_layout() {
        let sent = Voice {
            speaker: None,
            ..voice(b"opus")
        };
        let bytes = Legacy::Client.encode(&Packet::Voice(sent)).unwrap();
        assert_eq!(bytes, b"\x80\x81\x2c\x04opus");
        assert_eq!(Legacy::Server.decode(&bytes), Ok(Packet::Voice(sent)));

        let relayed = Voice {
            last: true,
            ..voice(b"opus")
        };
        let bytes = Legacy::Server.encode(&Packet::Voice(relayed)).unwrap();
        assert_eq!(bytes, b"\x80\x03\x81\x2c\xa0\x04opus");
        assert_eq!(Legacy::Client.decode(&bytes), Ok(Packet::Voice(relayed)));
    }

    #[test]
    fn ping_layout() {
        let ping = Packet::Ping { timestamp: 5 };
        let bytes = Legacy::Client.encode(&ping).unwrap();
        assert_eq!(bytes, [0x20, 5]);
        assert_eq!(Legacy::Server.decode(&bytes), Ok(ping));
        assert_eq!(
            Legacy::Client.decode(&[0x20, 5, 5]),
            Err(PacketError::TrailingBytes)
        );
    }

    #[test]
    fn position_is_accepted_and_ignored() {
        let packet = Packet::Voice(voice(b"opus"));
        let mut bytes = Legacy::Server.encode(&packet).unwrap();
        for extra in 1..=16 {
            bytes.push(0);
            let expected = if extra == 12 {
                Ok(packet)
            } else {
                Err(PacketError::TrailingBytes)
            };
            assert_eq!(Legacy::Client.decode(&bytes), expected, "{extra} bytes");
        }
    }

    #[test]
    fn truncated_and_inconsistent_voice_is_refused() {
        let bytes = Legacy::Server
            .encode(&Packet::Voice(voice(b"opus")))
            .unwrap();
        for length in 0..bytes.len() {
            assert_eq!(
                Legacy::Client.decode(&bytes[..length]),
                Err(PacketError::Truncated)
            );
        }
        // Payload longer than the packet, and a speaker above 32 bits.
        assert_eq!(
            Legacy::Client.decode(b"\x80\x03\x00\x05opus"),
            Err(PacketError::Truncated)
        );
        assert_eq!(
            Legacy::Client.decode(b"\x80\xfc\x00\x04opus"),
            Err(PacketError::InvalidValue)
        );
    }

    #[test]
    fn other_codecs_are_unsupported() {
        for kind in [0, 2, 3, 5, 6, 7] {
            let bytes = [kind << 5, 1, 1, 1, 1];
            assert_eq!(Legacy::Client.decode(&bytes), Err(PacketError::Unsupported));
        }
    }

    #[test]
    fn impossible_packets_are_not_encoded() {
        let encode = |voice| Legacy::Server.encode(&Packet::Voice(voice));
        let big = [0; 9000];
        assert_eq!(encode(voice(&big)), Err(PacketError::TooLong));
        assert_eq!(encode(voice(&big[..1020])), Err(PacketError::TooLong));
        assert!(encode(voice(&big[..1018])).is_ok());
        let target = Voice {
            target: 32,
            ..voice(b"")
        };
        assert_eq!(encode(target), Err(PacketError::InvalidValue));
        let nameless = Voice {
            speaker: None,
            ..voice(b"")
        };
        assert_eq!(encode(nameless), Err(PacketError::InvalidValue));
    }

    proptest! {
        #[test]
        fn voice_round_trips(
            speaker: Option<u32>,
            target in 0..32u8,
            sequence: u64,
            last: bool,
            opus in prop::collection::vec(any::<u8>(), 0..1000),
        ) {
            let (from, to) = match speaker {
                Some(_) => (Legacy::Server, Legacy::Client),
                None => (Legacy::Client, Legacy::Server),
            };
            let packet = Packet::Voice(Voice { speaker, target, sequence, last, opus: &opus });
            let bytes = from.encode(&packet).unwrap();
            prop_assert_eq!(to.decode(&bytes), Ok(packet));
        }

        #[test]
        fn ping_round_trips(timestamp: u64) {
            let ping = Packet::Ping { timestamp };
            let bytes = Legacy::Client.encode(&ping).unwrap();
            prop_assert_eq!(Legacy::Server.decode(&bytes), Ok(ping));
        }

        #[test]
        fn garbage_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..64), voice: bool) {
            let mut bytes = bytes;
            if let (Some(first), true) = (bytes.first_mut(), voice) {
                *first = TYPE_OPUS << 5;
            }
            for side in [Legacy::Client, Legacy::Server] {
                let _ = side.decode(&bytes);
            }
        }
    }
}
