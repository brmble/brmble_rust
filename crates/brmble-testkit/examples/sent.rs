//! `sent BASE...`: runs the sending side of Brmble over BASE.f32 (48 kHz mono) with the commands in BASE.plan
//! (`SECONDS WHAT`), on a virtual clock, and writes what left to BASE.sent: a line per packet with the sample of the
//! microphone at which it left, its number, whether it is the last, the sample of the microphone that comes first in
//! it, and the packet itself in hex. Opens no device and no network. For harness/src/brmble_harness/mute_starts.py.

use std::fmt::Write;
use std::time::Duration;

use brmble_engine::capture::{Capture, CaptureConfig, Input, KeyConfig, Outgoing, Transmit};

const WARM: usize = 300; // blocks of silence before the sound, as the talker waits for it

fn main() -> Result<(), Box<dyn std::error::Error>> {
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
                let _ = write!(
                    lines,
                    "{left} {} {} {recorded} ",
                    packet.sequence,
                    u8::from(packet.last)
                );
                for byte in packet.opus {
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
