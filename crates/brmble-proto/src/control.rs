//! Control messages and their framing on the TLS connection.
//!
//! A frame is a 2-byte type, a 4-byte length, both big-endian, and that many bytes of protobuf. The
//! exception is `UDPTunnel`, which carries a UDP packet as it is.

use std::fmt;

use prost::Message;

use crate::MAX_UDP_PACKET;

/// Longest content of a frame, the limit in Mumble's `Connection.cpp`.
pub const MAX_FRAME: usize = 0x7f_ffff;

/// Longest `TextMessage` that is read. A picture of the size that the old client sends fits in.
pub const MAX_TEXT_FRAME: usize = 256 * 1024;

const HEADER: usize = 6;
const TUNNEL: u16 = 1;
const TEXT: u16 = 11;

/// The types generated from Mumble's `Mumble.proto`. `build.rs` leaves out what we do not use, and
/// makes text fields bytes.
#[allow(clippy::all)]
pub mod messages {
    include!(concat!(env!("OUT_DIR"), "/mumble_proto.rs"));
}

/// Defines [`ControlMessage`] from the types in `MumbleProtocol.h` that this client uses.
macro_rules! control_messages {
    (
        only sent { $($sent:ident = $sent_kind:literal,)* }
        received { $($name:ident = $kind:literal,)* }
    ) => {
        control_messages! { @enum $($sent = $sent_kind,)* $($name = $kind,)* }

        impl ControlMessage {
            /// Reads a message from the server. `None` means that this client does not use the type.
            pub fn decode(kind: u16, content: &[u8]) -> Option<Result<Self, prost::DecodeError>> {
                match kind {
                    $($kind => Some(messages::$name::decode(content).map(Self::$name)),)*
                    _ => None,
                }
            }

            fn is_used(kind: u16) -> bool {
                matches!(kind, $($kind)|*)
            }
        }
    };
    (@enum $($name:ident = $kind:literal,)*) => {
        /// The messages of the control channel that this client uses, except `UDPTunnel`.
        #[derive(Debug, Clone, PartialEq)]
        #[allow(clippy::large_enum_variant)]
        pub enum ControlMessage {
            $($name(messages::$name),)*
        }

        impl ControlMessage {
            /// The message as a frame, ready to send.
            pub fn to_frame(&self) -> Vec<u8> {
                match self {
                    $(Self::$name(message) => frame($kind, &message.encode_to_vec()),)*
                }
            }
        }

        $(
            impl From<messages::$name> for ControlMessage {
                fn from(message: messages::$name) -> Self {
                    Self::$name(message)
                }
            }
        )*
    };
}

control_messages! {
    only sent {
        Authenticate = 2,
    }
    received {
        Version = 0,
        Ping = 3,
        Reject = 4,
        ServerSync = 5,
        ChannelRemove = 6,
        ChannelState = 7,
        UserRemove = 8,
        UserState = 9,
        TextMessage = 11,
        PermissionDenied = 12,
        CryptSetup = 15,
        CodecVersion = 21,
        ServerConfig = 24,
    }
}

/// Puts a UDP packet in a `UDPTunnel` frame, without encryption: TLS takes care of that.
pub fn tunnel_frame(packet: &[u8]) -> Vec<u8> {
    frame(TUNNEL, packet)
}

fn frame(kind: u16, content: &[u8]) -> Vec<u8> {
    let length = u32::try_from(content.len()).expect("a message is below 4 GiB");
    let mut frame = Vec::with_capacity(HEADER + content.len());
    frame.extend_from_slice(&kind.to_be_bytes());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(content);
    frame
}

/// What arrived over TLS.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Frame {
    /// A UDP packet that came through the tunnel.
    Tunnel(Vec<u8>),
    /// A `UDPTunnel` above [`MAX_UDP_PACKET`]. Its content was thrown away.
    OversizedTunnel,
    /// A `TextMessage` above [`MAX_TEXT_FRAME`]. Its content was thrown away.
    OversizedText,
    Control(ControlMessage),
}

/// The connection cannot be trusted any more and must be closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// The announced length is above [`MAX_FRAME`].
    TooLong(u32),
    /// A message of a type we use, with content that does not parse.
    Malformed { kind: u16 },
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong(length) => write!(f, "message of {length} bytes announced"),
            Self::Malformed { kind } => write!(f, "message of type {kind} does not parse"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Finds frames in a stream of bytes that may be split anywhere.
///
/// Memory grows with the bytes that really arrived, never with the length a header announces.
#[derive(Default)]
pub struct FrameDecoder {
    header: [u8; HEADER],
    header_length: usize,
    content: Vec<u8>,
    /// Content bytes seen so far, including those of a frame that is being skipped.
    received: usize,
}

impl FrameDecoder {
    /// Takes bytes from the front of `input` until a frame is complete. `None` means that all input
    /// was used and more is needed. Frames of other types than [`ControlMessage`] are passed over. After an error the
    /// decoder must not be used again.
    pub fn next(&mut self, input: &mut &[u8]) -> Result<Option<Frame>, FrameError> {
        loop {
            if self.header_length < HEADER {
                let part = take(input, HEADER - self.header_length);
                self.header[self.header_length..][..part.len()].copy_from_slice(part);
                self.header_length += part.len();
                if self.header_length < HEADER {
                    return Ok(None);
                }
            }

            let [k0, k1, l0, l1, l2, l3] = self.header;
            let kind = u16::from_be_bytes([k0, k1]);
            let announced = u32::from_be_bytes([l0, l1, l2, l3]);
            let length = announced as usize;
            if length > MAX_FRAME {
                return Err(FrameError::TooLong(announced));
            }
            let oversized = match kind {
                TUNNEL => length > MAX_UDP_PACKET,
                TEXT => length > MAX_TEXT_FRAME,
                _ => false,
            };
            let wanted = kind == TUNNEL || ControlMessage::is_used(kind);

            let part = take(input, length - self.received);
            self.received += part.len();
            if wanted && !oversized {
                self.content.extend_from_slice(part);
            }
            if self.received < length {
                return Ok(None);
            }

            let content = std::mem::take(&mut self.content);
            self.header_length = 0;
            self.received = 0;
            if oversized {
                return Ok(Some(match kind {
                    TEXT => Frame::OversizedText,
                    _ => Frame::OversizedTunnel,
                }));
            }
            if kind == TUNNEL {
                return Ok(Some(Frame::Tunnel(content)));
            }
            match ControlMessage::decode(kind, &content) {
                Some(Ok(message)) => return Ok(Some(Frame::Control(message))),
                Some(Err(_)) => return Err(FrameError::Malformed { kind }),
                None => {}
            }
        }
    }
}

/// Splits off at most `count` bytes from the front.
fn take<'a>(input: &mut &'a [u8], count: usize) -> &'a [u8] {
    let (part, rest) = input.split_at(count.min(input.len()));
    *input = rest;
    part
}

/// Hides everything in messages that can carry passwords, tokens, keys or texts of people.
macro_rules! opaque_debug {
    ($($name:ident)*) => {$(
        impl fmt::Debug for messages::$name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }
    )*};
}

opaque_debug! { Authenticate CryptSetup TextMessage }

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn decode(chunks: &[&[u8]]) -> Result<Vec<Frame>, FrameError> {
        let mut decoder = FrameDecoder::default();
        let mut frames = Vec::new();
        for chunk in chunks {
            let mut input = *chunk;
            while let Some(frame) = decoder.next(&mut input)? {
                frames.push(frame);
            }
            assert!(input.is_empty());
        }
        Ok(frames)
    }

    fn ping() -> ControlMessage {
        messages::Ping {
            timestamp: Some(5),
            good: Some(1),
            ..Default::default()
        }
        .into()
    }

    fn user(name: &str) -> ControlMessage {
        messages::UserState {
            session: Some(7),
            name: Some(name.into()),
            ..Default::default()
        }
        .into()
    }

    #[test]
    fn frame_layout() {
        assert_eq!(tunnel_frame(b"abc"), b"\x00\x01\x00\x00\x00\x03abc");
        // Type 3, length 4, field 1 is 5, field 2 is 1.
        assert_eq!(ping().to_frame(), [0, 3, 0, 0, 0, 4, 1 << 3, 5, 2 << 3, 1]);
    }

    #[test]
    fn huge_length_is_refused_without_allocating() {
        for length in [0x80_0000u32, 0x8000_0000, u32::MAX] {
            let mut decoder = FrameDecoder::default();
            let mut header = vec![0, 9];
            header.extend(length.to_be_bytes());
            let result = decoder.next(&mut header.as_slice());
            assert_eq!(result, Err(FrameError::TooLong(length)));
            assert_eq!(decoder.content.capacity(), 0);
        }
    }

    #[test]
    fn memory_follows_the_received_bytes() {
        let mut decoder = FrameDecoder::default();
        let input = [&[0, 9, 0, 0x7f, 0xff, 0xff][..], &[0; 100]].concat();
        assert_eq!(decoder.next(&mut input.as_slice()), Ok(None));
        assert!(decoder.content.capacity() < 1000);
    }

    #[test]
    fn truncated_frame_gives_nothing() {
        let frame = user("alice").to_frame();
        for length in 0..frame.len() {
            assert_eq!(decode(&[&frame[..length]]), Ok(vec![]));
        }
    }

    #[test]
    fn oversized_tunnel_and_unused_types_are_skipped() {
        let stream = [
            tunnel_frame(&[0; MAX_UDP_PACKET]),
            tunnel_frame(&[0; MAX_UDP_PACKET + 1]),
            frame(27, &[1; 5000]),
            frame(10, &[1; 5000]), // a ban list, and not even a valid one
            frame(2, &[1; 5000]),
            frame(u16::MAX, &[]),
            ping().to_frame(),
        ]
        .concat();
        let expected = vec![
            Frame::Tunnel(vec![0; MAX_UDP_PACKET]),
            Frame::OversizedTunnel,
            Frame::Control(ping()),
        ];
        assert_eq!(decode(&[&stream]), Ok(expected));

        let mut decoder = FrameDecoder::default();
        let big = frame(27, &[1; 100_000]);
        assert_eq!(decoder.next(&mut &big[..90_000]), Ok(None));
        assert_eq!(decoder.content.capacity(), 0, "skipped bytes are not kept");
    }

    #[test]
    fn oversized_text_is_skipped() {
        let text = |length: usize| {
            let message = messages::TextMessage {
                message: vec![b'a'; length],
                ..Default::default()
            };
            ControlMessage::from(message)
        };
        // The key and a length in 3 bytes.
        let fits = text(MAX_TEXT_FRAME - 4);
        let stream = [
            fits.to_frame(),
            text(MAX_TEXT_FRAME - 3).to_frame(),
            ping().to_frame(),
        ]
        .concat();
        let expected = vec![
            Frame::Control(fits),
            Frame::OversizedText,
            Frame::Control(ping()),
        ];
        assert_eq!(decode(&[&stream]), Ok(expected));

        let mut decoder = FrameDecoder::default();
        let big = frame(TEXT, &[1; MAX_TEXT_FRAME + 1]);
        assert_eq!(decoder.next(&mut &big[..MAX_TEXT_FRAME]), Ok(None));
        assert_eq!(decoder.content.capacity(), 0, "skipped bytes are not kept");
    }

    #[test]
    fn known_message_that_does_not_parse_is_an_error() {
        // Field 1 says it has 100 bytes, but there are 2.
        let stream = frame(15, &[1 << 3 | 2, 100, 0, 0]);
        assert_eq!(decode(&[&stream]), Err(FrameError::Malformed { kind: 15 }));
    }

    /// The server passes on text from users without checking it, see `build.rs`.
    #[test]
    fn text_that_is_not_utf8_does_not_break_a_message() {
        for (kind, field) in [(4, 2), (8, 3), (9, 14), (11, 5), (12, 4)] {
            let stream = frame(kind, &[8, 1, field << 3 | 2, 2, 0xff, 0xfe]);
            assert_eq!(decode(&[&stream]).unwrap().len(), 1, "type {kind}");
        }
    }

    #[test]
    fn debug_output_hides_secrets() {
        let secret = Some(b"hunter2".to_vec());
        let messages: [ControlMessage; 2] = [
            messages::Authenticate {
                username: secret.clone(),
                password: secret.clone(),
                tokens: vec![b"hunter2".to_vec()],
                ..Default::default()
            }
            .into(),
            messages::CryptSetup {
                key: secret.clone(),
                client_nonce: secret.clone(),
                server_nonce: secret,
            }
            .into(),
        ];
        assert_eq!(
            format!("{messages:?}"),
            "[Authenticate(Authenticate { .. }), CryptSetup(CryptSetup { .. })]"
        );
    }

    proptest! {
        #[test]
        fn any_split_gives_the_same_frames(
            names in prop::collection::vec(".{0,20}", 1..5),
            packet in prop::collection::vec(any::<u8>(), 0..1100),
            cuts in prop::collection::vec(any::<prop::sample::Index>(), 0..20),
        ) {
            let mut stream = tunnel_frame(&packet);
            for name in &names {
                stream.extend(user(name).to_frame());
                stream.extend(frame(99, name.as_bytes()));
            }
            let whole = decode(&[&stream]).unwrap();
            prop_assert_eq!(whole.len(), 1 + names.len());

            let mut cuts: Vec<_> = cuts.iter().map(|cut| cut.index(stream.len())).collect();
            cuts.extend([0, stream.len()]);
            cuts.sort();
            let chunks: Vec<_> = cuts.windows(2).map(|cut| &stream[cut[0]..cut[1]]).collect();
            prop_assert_eq!(decode(&chunks).unwrap(), whole);
        }

        #[test]
        fn garbage_never_panics(
            frames in prop::collection::vec((0..30u16, prop::collection::vec(any::<u8>(), 0..200)), 0..10),
            tail in prop::collection::vec(any::<u8>(), 0..50),
        ) {
            let _ = decode(&[&tail]);
            let mut stream: Vec<u8> = frames.iter().flat_map(|(kind, content)| frame(*kind, content)).collect();
            stream.extend(tail);
            let _ = decode(&[&stream]);
        }
    }
}
