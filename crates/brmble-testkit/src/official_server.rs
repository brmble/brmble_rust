//! How the official server writes a packet of voice for a listener, in the format of Mumble 1.5.
//!
//! [`Protobuf::Server`](brmble_proto::packet::Protobuf) means the same, but the fields are in another order: the official
//! server leaves out a number that is 0, and puts the context after the sound, because that is the only part that is not
//! the same for all listeners (`UDPAudioEncoder` in `src/MumbleProtocol.cpp` of Mumble 1.5). That matters for one thing:
//! which bit the encryption of UDP changes in a silent packet depends on what is before and after the sound.
//!
//! Written from what that code does, and not copied from it.

use brmble_proto::packet::Voice;

const CONTEXT: u8 = 2 << 3;
const SENDER_SESSION: u8 = 3 << 3;
const FRAME_NUMBER: u8 = 4 << 3;
const OPUS_DATA: u8 = 5 << 3 | 2;
/// Field 16 has a key of two bytes.
const IS_TERMINATOR: [u8; 2] = [0x80, 0x01];

/// Without positional data and without an adjustment of the volume, which only shouts and whispers have.
pub fn voice(voice: &Voice<'_>) -> Vec<u8> {
    let mut bytes = vec![0];
    bytes.push(SENDER_SESSION);
    number(&mut bytes, voice.speaker.unwrap_or(0).into());
    if voice.sequence > 0 {
        bytes.push(FRAME_NUMBER);
        number(&mut bytes, voice.sequence);
    }
    bytes.push(OPUS_DATA);
    number(&mut bytes, voice.opus.len() as u64);
    bytes.extend_from_slice(voice.opus);
    if voice.last {
        bytes.extend_from_slice(&IS_TERMINATOR);
        bytes.push(1);
    }
    bytes.push(CONTEXT);
    bytes.push(voice.target);
    bytes
}

fn number(bytes: &mut Vec<u8>, mut number: u64) {
    while number >= 0x80 {
        bytes.push(number as u8 | 0x80);
        number >>= 7;
    }
    bytes.push(number as u8);
}
