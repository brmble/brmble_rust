//! Delay of our sending side for different microphones, and from mouth to ear, part by part.
//!
//! `cargo run --release -p brmble-testkit --example sending -- SPEECH.f32`, in the root of the
//! repository because it reads the traces there.
//!
//! The file has 48 kHz mono samples as little-endian `f32`, speech with pauses. The clock is
//! virtual, so the time for the computation is not in here: `cargo bench -p brmble-engine --bench
//! capture` measures that.

use std::path::Path;
use std::time::Duration;

use brmble_engine::capture::{CaptureConfig, Transmit};
use brmble_engine::playout::PlayoutConfig;
use brmble_testkit::network::Network;
use brmble_testkit::sim::{Brmble, Call, Device, Microphone, Percentiles, record};
use brmble_testkit::trace::Trace;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("give a file with speech")?;
    let bytes = std::fs::read(path)?;
    let samples = bytes.as_chunks::<4>().0.iter();
    let speech: Vec<f32> = samples.map(|bytes| f32::from_le_bytes(*bytes)).collect();

    let microphone = |block, first_block, late| Microphone {
        block,
        first_block,
        late: Duration::from_micros(late),
        ..Microphone::default()
    };
    println!("| Blocks | Transmission | Packet | Waited after it: mean | p50 | p95 | max |");
    println!("|---|---|---|---|---|---|---|");
    for (name, microphone) in [
        ("10 ms", microphone(480, 480, 0)),
        ("10 ms, first 3 ms", microphone(480, 144, 0)),
        ("7 ms", microphone(336, 336, 0)),
        ("3 ms", microphone(144, 144, 0)),
        ("2.67 ms", microphone(128, 128, 0)),
        ("10 ms, up to 2 ms late", microphone(480, 480, 2000)),
    ] {
        for transmit in [Transmit::Continuous, Transmit::VoiceActivation] {
            for frames_per_packet in [1, 2] {
                let mut config = CaptureConfig {
                    transmit,
                    ..CaptureConfig::default()
                };
                config.format.frames_per_packet = frames_per_packet;
                let recording = record(speech.clone(), &microphone, config, &[])?;
                // The first seconds show how a microphone begins, not how it goes on.
                let later = recording.sent.iter();
                let later = later.filter(|sent| sent.at > Duration::from_secs(5));
                let mut waited: Vec<f32> = later.map(|sent| sent.waited).collect();
                let Percentiles {
                    mean,
                    p50,
                    p95,
                    max,
                    ..
                } = Percentiles::of(&mut waited);
                println!(
                    "| {name} | {transmit:?} | {} ms | {mean:.1} | {p50:.1} | {p95:.1} | {max:.1} |",
                    10 * frames_per_packet
                );
            }
        }
    }

    println!("\nMean from mouth to ear in ms, without the devices, for continuous transmission:\n");
    println!(
        "| Trace | Blocks | Packet | Waited after it | Look-ahead | Network | Receiver | Sum |"
    );
    println!("|---|---|---|---|---|---|---|---|");
    for name in ["N0", "N1", "N2"] {
        let trace = Trace::read(Path::new(&format!("traces/{name}.json")))?;
        let network = Network::new(&trace, 0)?;
        for (blocks, block, frames_per_packet) in
            [("10 ms", 480, 1), ("7 ms", 336, 1), ("10 ms", 480, 2)]
        {
            let mut config = CaptureConfig {
                transmit: Transmit::Continuous,
                ..CaptureConfig::default()
            };
            config.format.frames_per_packet = frames_per_packet;
            let recording = record(speech.clone(), &microphone(block, block, 0), config, &[])?;
            let mut receiver = Brmble::new(PlayoutConfig::default())?;
            let talkers = std::slice::from_ref(&recording.talker);
            let (_, log) = Call::new(talkers, &network).play(&mut receiver, &Device::default());

            let packets = recording.talker.packets.iter();
            let decisions = packets.map(|packet| network.decide(packet.sent.as_micros() as i64));
            let mut travel: Vec<f32> = decisions
                .filter(|decision| !decision.lost)
                .map(|decision| decision.delay_us as f32 / 1e3)
                .collect();
            let travel = Percentiles::of(&mut travel).mean;
            let packet = 10.0 * f64::from(frames_per_packet);
            let waited = recording.waited().mean;
            let report = log.report();
            // The receiver is what is left of the whole.
            let whole = report.delay_without_codec.mean;
            let rest = whole - packet - waited - travel;
            println!(
                "| {name} | {blocks} | {packet:.0} | {waited:.1} | {:.1} | {travel:.1} | {rest:.1} | {:.1} |",
                report.codec_ms,
                whole + report.codec_ms
            );
        }
    }
    Ok(())
}
