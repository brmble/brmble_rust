//! `sent BASE...`: runs the sending side of Brmble over BASE.f32 (48 kHz mono) with the commands in BASE.plan
//! (`SECONDS WHAT`), on a virtual clock, and writes what left to BASE.sent: a line per packet with the sample of the
//! microphone at which it left, its number, whether it is the last, the sample of the microphone that comes first in
//! it, and the packet itself in hex. Opens no device and no network. For harness/src/brmble_harness/mute_starts.py.
//!
//! The first line of BASE.plan says how the packets travel: `new 15000 200` or `old 0 1` by UDP, in the format of Mumble
//! 1.5 or in the one of before, and `tunnel 0 1` without. Then the number that the first packet would have at the start of
//! the scene, and the session of the talker. By UDP every packet is written as it comes out of the encryption, once from the
//! talker to the server and once from there to the listener. That can change a bit of a silent packet. Which one depends on
//! what is before and after the sound in a packet, so that is written as the program and the official server do it.

use std::fmt::Write;
use std::time::Duration;

use brmble_engine::capture::{Capture, CaptureConfig, Input, KeyConfig, Outgoing, Transmit};
use brmble_proto::crypt::CryptState;
use brmble_proto::packet::{Legacy, Packet, PacketFormat, Protobuf, TARGET_NORMAL, Voice};
use brmble_testkit::official_server;

type Error = Box<dyn std::error::Error>;

const WARM: usize = 300; // blocks of silence before the sound, as the talker waits for it

/// The way of a packet by UDP.
struct Udp {
    talker: CryptState,
    server: CryptState,
    is_new: bool,
    session: u32,
}

impl Udp {
    fn new(is_new: bool, session: u32) -> Self {
        let state = || CryptState::new(&[7; 16], [1; 16], [1; 16]);
        Self {
            talker: state(),
            server: state(),
            is_new,
            session,
        }
    }

    fn carry(&mut self, number: u64, packet: &Outgoing<'_>) -> Result<Vec<u8>, Error> {
        let voice = Voice {
            speaker: None,
            target: TARGET_NORMAL,
            sequence: number,
            last: packet.last,
            opus: packet.opus,
        };
        // What the talker writes and the server reads, and what the listener reads.
        let (client, server): (&dyn PacketFormat, &dyn PacketFormat) = if self.is_new {
            (&Protobuf::Client, &Protobuf::Server)
        } else {
            (&Legacy::Client, &Legacy::Server)
        };
        // Both ends have the same key and nonce here, so that one state can do both.
        let sent = self.talker.encrypt(&client.encode(&Packet::Voice(voice))?);
        let came = self.talker.decrypt(&sent).map_err(|_| "not decrypted")?;
        let Packet::Voice(at_server) = server.decode(&came)? else {
            return Err("no voice".into());
        };
        let voice = Voice {
            speaker: Some(self.session),
            ..at_server
        };
        let written = if self.is_new {
            official_server::voice(&voice)
        } else {
            server.encode(&Packet::Voice(voice))?
        };
        let sent = self.server.encrypt(&written);
        let came = self.server.decrypt(&sent).map_err(|_| "not decrypted")?;
        let Packet::Voice(at_listener) = client.decode(&came)? else {
            return Err("no voice".into());
        };
        Ok(at_listener.opus.to_vec())
    }
}

fn main() -> Result<(), Error> {
    for base in std::env::args().skip(1) {
        let bytes = std::fs::read(format!("{base}.f32"))?;
        let mut speech: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        speech.resize(speech.len().next_multiple_of(480), 0.0);
        let plan = std::fs::read_to_string(format!("{base}.plan"))?;
        let (way, plan) = plan.split_once('\n').ok_or("an empty plan")?;
        let way: Vec<_> = way.split(' ').collect();
        let [route, first, session] = way[..] else {
            return Err("the plan does not say how the packets travel".into());
        };
        let first: u64 = first.parse()?;
        let mut udp = match route {
            "new" | "old" => Some(Udp::new(route == "new", session.parse()?)),
            "tunnel" => None,
            _ => return Err(format!("unknown route {route}").into()),
        };
        let mut plan = plan
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(at, what)| Ok((at.parse::<f64>()?, what)))
            .collect::<Result<Vec<_>, std::num::ParseFloatError>>()?
            .into_iter()
            .peekable();
        let mut capture =
            Capture::new(CaptureConfig::default()).map_err(|error| format!("{error:?}"))?;
        let mut lines = String::new();
        let silence = [0.0; 480];
        let blocks = (0..WARM).map(|_| &silence[..]).chain(speech.chunks(480));
        for (number, samples) in blocks.enumerate() {
            let time = Duration::from_millis(10 * number as u64);
            let arrived = time + Duration::from_millis(10);
            let start = (WARM * 480) as i64;
            let left = (number as i64 + 1) * 480 - start;
            let mut send = |packet: Outgoing<'_>| {
                let recorded =
                    (packet.recorded.as_nanos() as f64 * 48e3 / 1e9).round() as i64 - start;
                let number = (first + packet.sequence).saturating_sub(WARM as u64);
                let last = u8::from(packet.last);
                let _ = write!(lines, "{left} {number} {last} {recorded} ");
                let opus = match &mut udp {
                    Some(udp) => udp
                        .carry(number, &packet)
                        .expect("every packet is a good one"),
                    None => packet.opus.to_vec(),
                };
                for byte in opus {
                    let _ = write!(lines, "{byte:02x}");
                }
                lines.push('\n');
            };
            // A command counts in the block in which it is given, before the sound of that block comes in.
            while let Some((at, what)) =
                plan.next_if(|(at, _)| *at + (WARM as f64) / 100.0 < arrived.as_secs_f64())
            {
                let at = Duration::from_secs_f64(at + WARM as f64 / 100.0);
                match what {
                    "mute" => capture.mute(&mut send),
                    "unmute" => capture.unmute(at),
                    "press" => capture.press(at),
                    "release" => capture.release(at, &mut send),
                    "cut" => capture.cut(at, &mut send),
                    "key" => capture.set_transmit(Transmit::PushToTalk, at, &mut send),
                    "voice" => capture.set_transmit(Transmit::VoiceActivation, at, &mut send),
                    "no lead" => capture.set_key(KeyConfig {
                        lead: Duration::ZERO,
                        ..KeyConfig::default()
                    }),
                    "no lead and no tail" => capture.set_key(KeyConfig {
                        lead: Duration::ZERO,
                        tail: Duration::ZERO,
                    }),
                    _ => return Err(format!("unknown command {what}").into()),
                }
            }
            capture.push(
                &Input {
                    samples,
                    time,
                    arrived,
                    lost: 0,
                    first: number == 0,
                },
                &mut send,
            );
        }
        std::fs::write(format!("{base}.sent"), lines)?;
    }
    Ok(())
}
