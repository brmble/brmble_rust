//! Elapsed time of one block of 10 ms on the sending side, from samples to packet.
//!
//! `cargo bench -p brmble-engine --bench capture`
//!
//! This is wall-clock time, so other work on the machine shows in the highest values. All of it is
//! delay, because the packet leaves when it is done.

use std::time::{Duration, Instant};

use brmble_engine::capture::{Capture, CaptureConfig, Input, Transmit};
use brmble_engine::codec::FRAME_SAMPLES;

#[path = "../tests/common/mod.rs"]
mod common;

/// Seconds of sound: words of 1.5 s with 1 s of silence between them.
const LENGTH: usize = 300;

fn main() {
    let mut sound = common::speech(LENGTH as f32);
    for pause in sound.chunks_mut(120_000) {
        let from = pause.len().min(72_000);
        pause[from..].fill(0.0);
    }
    // With nothing but zeros the suppression would have little to do.
    let mut noise = common::Noise::new(4);
    let mut noisy = sound.clone();
    noisy.iter_mut().for_each(|s| *s += 0.003 * noise.next());
    println!("| Transmission | Bitrate | Blocks | p50 | p99 | p99.9 | max, µs |");
    println!("|---|---|---|---|---|---|---|");
    for transmit in [Transmit::Continuous, Transmit::VoiceActivation] {
        for (bitrate, noise_suppression, automatic_volume) in [
            (72_000, false, false),
            (40_000, false, false),
            (72_000, true, false),
            (72_000, false, true),
        ] {
            let sound = if noise_suppression { &noisy } else { &sound };
            let mut config = CaptureConfig {
                transmit,
                noise_suppression,
                automatic_volume,
                ..CaptureConfig::default()
            };
            config.format.bitrate = bitrate;
            let mut capture = Capture::new(config).expect("memory");
            let mut all = Vec::with_capacity(LENGTH * 100);
            for (n, samples) in sound.as_chunks::<FRAME_SAMPLES>().0.iter().enumerate() {
                let input = Input {
                    samples,
                    time: Duration::from_millis(n as u64 * 10),
                    arrived: Duration::from_millis(n as u64 * 10 + 10),
                    lost: 0,
                    first: n == 0,
                };
                let start = Instant::now();
                capture.push(&input, &mut |packet| {
                    std::hint::black_box(packet.opus);
                });
                all.push(start.elapsed().as_secs_f64() * 1e6);
            }
            all.sort_unstable_by(f64::total_cmp);
            let at = |share: f64| all[((all.len() - 1) as f64 * share) as usize];
            println!(
                "| {transmit:?}{}{} | {} kb/s | {} | {:.0} | {:.0} | {:.0} | {:.0} |",
                if noise_suppression {
                    ", noise suppression"
                } else {
                    ""
                },
                if automatic_volume {
                    ", automatic volume"
                } else {
                    ""
                },
                bitrate / 1000,
                all.len(),
                at(0.5),
                at(0.99),
                at(0.999),
                at(1.0)
            );
        }
    }
}
