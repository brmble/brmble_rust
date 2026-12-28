// The layout is that of src/MumbleUDP.proto and src/MumbleProtocol.cpp of Mumble v1.5.939.
// Copyright 2022-2023 The Mumble Developers. BSD-3-Clause, see LICENSE-mumble.txt.

//! The packet format of Mumble since 1.5: a byte with the type and then a protobuf message.
//!
//! Read and written by hand, so that the Opus data does not have to be copied and a packet never makes us take
//! memory. The tests compare it with what `prost` makes of the official `MumbleUDP.proto`.
//!
//! Ignored: the position of the speaker, and `volume_adjustment`, which the server only sends to somebody who listens
//! to a channel from outside.

use super::{Packet, PacketError, PacketFormat, Voice};
use crate::MAX_UDP_PACKET;

const TYPE_AUDIO: u8 = 0;
const TYPE_PING: u8 = 1;
/// To the server there are 5 bits for it, as before 1.5.
const MAX_TARGET: u8 = 0x1f;

/// How the value of a field is written.
const VARINT: u64 = 0;
const EIGHT_BYTES: u64 = 1;
const LENGTH: u64 = 2;
const FOUR_BYTES: u64 = 5;

/// Keys of the fields: the number and how the value is written.
const TARGET: u64 = 1 << 3 | VARINT;
const CONTEXT: u64 = 2 << 3 | VARINT;
const SENDER_SESSION: u64 = 3 << 3 | VARINT;
const FRAME_NUMBER: u64 = 4 << 3 | VARINT;
const OPUS_DATA: u64 = 5 << 3 | LENGTH;
const POSITION: u64 = 6 << 3 | LENGTH;
const POSITION_PART: u64 = 6 << 3 | FOUR_BYTES;
const IS_TERMINATOR: u64 = 16 << 3 | VARINT;
const TIMESTAMP: u64 = 1 << 3 | VARINT;

/// The format from the side of the client or of the server. They differ in who names the speaker, and in the field
/// for the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protobuf {
    Client,
    Server,
}

impl PacketFormat for Protobuf {
    fn encode(&self, packet: &Packet<'_>) -> Result<Vec<u8>, PacketError> {
        let mut bytes = Vec::with_capacity(64);
        match packet {
            Packet::Ping { timestamp } => {
                bytes.push(TYPE_PING);
                // Also if it is 0, which protobuf may leave out: Mumble refuses a packet of one byte.
                write_number(&mut bytes, TIMESTAMP, *timestamp);
            }
            Packet::Voice(voice) => {
                if voice.target > MAX_TARGET || voice.speaker.is_some() != (*self == Self::Server) {
                    return Err(PacketError::InvalidValue);
                }
                if voice.opus.is_empty() {
                    return Err(PacketError::Truncated);
                }
                if voice.opus.len() > MAX_UDP_PACKET {
                    return Err(PacketError::TooLong);
                }
                bytes.push(TYPE_AUDIO);
                let target = match self {
                    Self::Client => TARGET,
                    Self::Server => CONTEXT,
                };
                write_number(&mut bytes, target, voice.target.into());
                if let Some(speaker) = voice.speaker {
                    write_number(&mut bytes, SENDER_SESSION, speaker.into());
                }
                write_number(&mut bytes, FRAME_NUMBER, voice.sequence);
                write_number(&mut bytes, OPUS_DATA, voice.opus.len() as u64);
                bytes.extend_from_slice(voice.opus);
                if voice.last {
                    write_number(&mut bytes, IS_TERMINATOR, 1);
                }
            }
        }
        if bytes.len() > MAX_UDP_PACKET {
            return Err(PacketError::TooLong);
        }
        Ok(bytes)
    }

    fn decode<'a>(&self, bytes: &'a [u8]) -> Result<Packet<'a>, PacketError> {
        let (header, rest) = bytes.split_first().ok_or(PacketError::Truncated)?;
        if rest.is_empty() {
            return Err(PacketError::Truncated);
        }
        match *header {
            TYPE_AUDIO => self.decode_voice(rest).map(Packet::Voice),
            TYPE_PING => decode_ping(rest),
            _ => Err(PacketError::Unsupported),
        }
    }
}

impl Protobuf {
    fn decode_voice<'a>(&self, mut rest: &'a [u8]) -> Result<Voice<'a>, PacketError> {
        // The two share one place, so the last one counts.
        let (mut target, mut context) = (0, 0);
        let (mut speaker, mut sequence, mut last) = (0, 0, false);
        let mut opus: &[u8] = &[];
        let mut position = 0;
        while !rest.is_empty() {
            match read_varint(&mut rest)? {
                TARGET => (target, context) = (read_u32(&mut rest)?, 0),
                CONTEXT => (target, context) = (0, read_u32(&mut rest)?),
                SENDER_SESSION => speaker = read_u32(&mut rest)?,
                FRAME_NUMBER => sequence = read_varint(&mut rest)?,
                OPUS_DATA => opus = read_bytes(&mut rest)?,
                POSITION => {
                    let parts = read_bytes(&mut rest)?;
                    if !parts.len().is_multiple_of(size_of::<f32>()) {
                        return Err(PacketError::InvalidValue);
                    }
                    position += parts.len() / size_of::<f32>();
                }
                POSITION_PART => {
                    skip(&mut rest, size_of::<f32>())?;
                    position += 1;
                }
                IS_TERMINATOR => last = read_varint(&mut rest)? != 0,
                key => skip_field(&mut rest, key)?,
            }
        }
        if opus.is_empty() {
            return Err(PacketError::Truncated);
        }
        let target = match self {
            Self::Client => context,
            Self::Server => target,
        };
        if target > MAX_TARGET.into() || !matches!(position, 0 | 3) {
            return Err(PacketError::InvalidValue);
        }
        Ok(Voice {
            speaker: (*self == Self::Client).then_some(speaker),
            target: target as u8,
            sequence,
            last,
            opus,
        })
    }
}

fn decode_ping(mut rest: &[u8]) -> Result<Packet<'_>, PacketError> {
    let mut timestamp = 0;
    while !rest.is_empty() {
        match read_varint(&mut rest)? {
            TIMESTAMP => timestamp = read_varint(&mut rest)?,
            key => skip_field(&mut rest, key)?,
        }
    }
    Ok(Packet::Ping { timestamp })
}

fn write_number(bytes: &mut Vec<u8>, key: u64, value: u64) {
    for mut number in [key, value] {
        while number >= 0x80 {
            bytes.push(number as u8 | 0x80);
            number >>= 7;
        }
        bytes.push(number as u8);
    }
}

/// Protobuf's varint: 7 bits a byte, the lowest first. This is not the varint of the old format.
fn read_varint(bytes: &mut &[u8]) -> Result<u64, PacketError> {
    let mut value = 0;
    for place in 0..10 {
        let (first, rest) = bytes.split_first().ok_or(PacketError::Truncated)?;
        *bytes = rest;
        // Only one bit is left for the tenth byte.
        if place == 9 && *first > 1 {
            break;
        }
        value |= u64::from(first & 0x7f) << (7 * place);
        if *first < 0x80 {
            return Ok(value);
        }
    }
    Err(PacketError::InvalidValue)
}

fn read_u32(bytes: &mut &[u8]) -> Result<u32, PacketError> {
    u32::try_from(read_varint(bytes)?).map_err(|_| PacketError::InvalidValue)
}

fn read_bytes<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8], PacketError> {
    let length = usize::try_from(read_varint(bytes)?).map_err(|_| PacketError::Truncated)?;
    let (found, rest) = bytes
        .split_at_checked(length)
        .ok_or(PacketError::Truncated)?;
    *bytes = rest;
    Ok(found)
}

fn skip(bytes: &mut &[u8], count: usize) -> Result<(), PacketError> {
    *bytes = bytes.get(count..).ok_or(PacketError::Truncated)?;
    Ok(())
}

/// Passes over a field that we do not know, or that says nothing to us. A later version of Mumble may add some.
fn skip_field(bytes: &mut &[u8], key: u64) -> Result<(), PacketError> {
    // A field has a number of 1 to 2^29 - 1.
    if key >> 3 == 0 || key > u32::MAX.into() {
        return Err(PacketError::InvalidValue);
    }
    match key & 7 {
        VARINT => read_varint(bytes).map(|_| ()),
        EIGHT_BYTES => skip(bytes, 8),
        LENGTH => read_bytes(bytes).map(|_| ()),
        FOUR_BYTES => skip(bytes, 4),
        // Groups, which protobuf gave up long ago.
        _ => Err(PacketError::InvalidValue),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use prost::Message;

    /// What `prost` makes of the official definition.
    #[allow(missing_docs)]
    mod official {
        include!(concat!(env!("OUT_DIR"), "/mumble_udp.rs"));
    }
    use official::audio::Header;

    fn with_type(kind: u8, message: &impl Message) -> Vec<u8> {
        let mut bytes = vec![kind];
        message.encode(&mut bytes).unwrap();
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
    fn layout() {
        let bytes = Protobuf::Server.encode(&Packet::Voice(Voice {
            last: true,
            ..voice(b"opus")
        }));
        let expected = b"\x00\x10\x00\x18\x03\x20\xac\x02\x2a\x04opus\x80\x01\x01";
        assert_eq!(bytes.as_deref(), Ok(&expected[..]));
        let bytes = Protobuf::Client.encode(&Packet::Ping { timestamp: 0 });
        assert_eq!(bytes.as_deref(), Ok(&[1, 8, 0][..]), "never one byte alone");
    }

    #[test]
    fn position_is_ignored_but_has_three_parts() {
        for (parts, good) in [(0, true), (1, false), (2, false), (3, true), (4, false)] {
            let message = official::Audio {
                opus_data: b"opus".to_vec(),
                positional_data: vec![1.5; parts],
                ..Default::default()
            };
            let together = with_type(TYPE_AUDIO, &message);
            // Each part by itself is allowed as well.
            let mut apart = b"\x00\x2a\x04opus".to_vec();
            for _ in 0..parts {
                apart.extend(b"\x35\x00\x00\xc0\x3f");
            }
            for bytes in [together, apart] {
                let voice = Protobuf::Client.decode(&bytes);
                assert_eq!(voice.is_ok(), good, "{parts} parts: {voice:?}");
            }
        }
        let odd = b"\x00\x2a\x04opus\x32\x05hello";
        assert_eq!(Protobuf::Client.decode(odd), Err(PacketError::InvalidValue));
    }

    #[test]
    fn unknown_fields_are_skipped() {
        let mut bytes = b"\x00\x2a\x04opus".to_vec();
        for field in [
            &b"\x48\xff\x01"[..],
            b"\x51\x01\x02\x03\x04\x05\x06\x07\x08",
            b"\x5a\x03new",
            b"\x65\x01\x02\x03\x04",
        ] {
            bytes.extend_from_slice(field);
            let packet = Protobuf::Client.decode(&bytes);
            assert!(matches!(packet, Ok(Packet::Voice(voice)) if voice.opus == b"opus"));
            // Not if it is cut off.
            let cut = &bytes[..bytes.len() - 1];
            assert_eq!(Protobuf::Client.decode(cut), Err(PacketError::Truncated));
        }
    }

    #[test]
    fn invalid_is_refused() {
        use PacketError::{InvalidValue, Truncated, Unsupported};
        for (bytes, error) in [
            (&b""[..], Truncated),
            (b"\x00", Truncated),
            (b"\x01", Truncated),
            (b"\x02\x08\x01", Unsupported),
            (b"\x80\x03\x00\x04opus", Unsupported), // The old format.
            (b"\x00\x18\x03", Truncated),           // Without Opus data.
            (b"\x00\x2a\x00", Truncated),
            (b"\x00\x2a\x05opus", Truncated),
            (
                b"\x00\x2a\xff\xff\xff\xff\xff\xff\xff\xff\x7fopus",
                Truncated,
            ),
            (b"\x00\x10\x20\x2a\x04opus", InvalidValue), // The target.
            (b"\x00\x18\x80\x80\x80\x80\x10\x2a\x04opus", InvalidValue), // The speaker.
            (b"\x00\x2a\x04opus\x4b\x4c", InvalidValue), // A group.
            (b"\x00\x2a\x04opus\x00\x01", InvalidValue), // Field 0.
            (
                b"\x00\x20\xff\xff\xff\xff\xff\xff\xff\xff\xff\x02",
                InvalidValue,
            ),
        ] {
            assert_eq!(Protobuf::Client.decode(bytes), Err(error), "{bytes:x?}");
        }
    }

    #[test]
    fn what_cannot_be_sent() {
        let encode = |voice: Voice<'_>| Protobuf::Server.encode(&Packet::Voice(voice));
        let nobody = Voice {
            speaker: None,
            ..voice(b"opus")
        };
        assert_eq!(encode(nobody), Err(PacketError::InvalidValue));
        let far = Voice {
            target: 32,
            ..voice(b"opus")
        };
        assert_eq!(encode(far), Err(PacketError::InvalidValue));
        assert_eq!(encode(voice(b"")), Err(PacketError::Truncated));
        for (length, fits) in [(1013, true), (1014, false), (5000, false)] {
            let opus = vec![0; length];
            let packet = encode(voice(&opus));
            assert_eq!(packet.is_ok(), fits, "{length} bytes: {packet:?}");
        }
    }

    prop_compose! {
        fn any_voice()(
            server: bool,
            speaker: u32,
            target in 0..=MAX_TARGET,
            sequence: u64,
            last: bool,
            opus in proptest::collection::vec(any::<u8>(), 1..200),
        ) -> (bool, u32, u8, u64, bool, Vec<u8>) {
            (server, speaker, target, sequence, last, opus)
        }
    }

    proptest! {
        /// Ours and the official definition read each other's packets the same way.
        #[test]
        fn voice_is_what_the_official_definition_says(
            (server, speaker, target, sequence, last, opus) in any_voice(),
            position in prop_oneof![Just(vec![]), proptest::collection::vec(any::<f32>(), 3)],
            volume_adjustment: f32,
        ) {
            let (us, them) = match server {
                true => (Protobuf::Server, Protobuf::Client),
                false => (Protobuf::Client, Protobuf::Server),
            };
            let voice = Voice {
                speaker: server.then_some(speaker),
                target,
                sequence,
                last,
                opus: &opus,
            };
            let bytes = us.encode(&Packet::Voice(voice)).unwrap();
            prop_assert_eq!(them.decode(&bytes), Ok(Packet::Voice(voice)));

            let mut message = official::Audio {
                header: Some(match server {
                    true => Header::Context(target.into()),
                    false => Header::Target(target.into()),
                }),
                sender_session: if server { speaker } else { 0 },
                frame_number: sequence,
                opus_data: opus.clone(),
                is_terminator: last,
                ..Default::default()
            };
            prop_assert_eq!(official::Audio::decode(&bytes[1..]).unwrap(), message.clone());
            message.positional_data = position;
            message.volume_adjustment = volume_adjustment;
            let official = with_type(TYPE_AUDIO, &message);
            prop_assert_eq!(them.decode(&official), Ok(Packet::Voice(voice)));
        }

        #[test]
        fn ping_is_what_the_official_definition_says(timestamp: u64, users: u32) {
            let ping = Packet::Ping { timestamp };
            let bytes = Protobuf::Client.encode(&ping).unwrap();
            prop_assert_eq!(Protobuf::Server.decode(&bytes), Ok(ping));
            let mut message = official::Ping { timestamp, ..Default::default() };
            prop_assert_eq!(official::Ping::decode(&bytes[1..]).unwrap(), message);
            message.user_count = users;
            message.server_version_v2 = 1 << 48 | 5 << 32;
            let official = with_type(TYPE_PING, &message);
            prop_assert_eq!(Protobuf::Client.decode(&official), Ok(ping));
        }

        /// Whatever comes in, it does not panic, and what `prost` takes as well means the same to both. If a known
        /// field is not written as it should be, `prost` refuses the packet. We pass over the field.
        #[test]
        fn noise_is_read_as_the_official_definition_does(
            kind in 0..3u8,
            mut noise in proptest::collection::vec(any::<u8>(), 0..60),
            real in any_voice(),
            change in proptest::option::of((any::<prop::sample::Index>(), any::<u8>())),
        ) {
            // Half of them is nearly right.
            if let Some((index, byte)) = change {
                let voice = Voice {
                    speaker: Some(real.1),
                    target: real.2,
                    sequence: real.3,
                    last: real.4,
                    opus: &real.5,
                };
                noise = Protobuf::Server.encode(&Packet::Voice(voice)).unwrap().split_off(1);
                *index.get_mut(&mut noise) = byte;
            }
            let bytes = [&[kind][..], &noise].concat();
            match Protobuf::Client.decode(&bytes) {
                Ok(Packet::Voice(voice)) => {
                    if let Ok(message) = official::Audio::decode(noise.as_slice()) {
                        prop_assert_eq!(voice.opus, message.opus_data);
                        prop_assert_eq!(voice.sequence, message.frame_number);
                        prop_assert_eq!(voice.speaker, Some(message.sender_session));
                        prop_assert_eq!(voice.last, message.is_terminator);
                    }
                }
                Ok(Packet::Ping { timestamp }) => {
                    if let Ok(message) = official::Ping::decode(noise.as_slice()) {
                        prop_assert_eq!(timestamp, message.timestamp);
                    }
                }
                Err(_) => {}
            }
            let _ = Protobuf::Server.decode(&bytes);
        }
    }
}
