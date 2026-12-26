//! Elapsed time of each codec call, per packet.
//!
//! `cargo bench -p brmble-engine --bench codec [-- speech.s16]`, with raw 16-bit mono samples at
//! 48 kHz. Without a file it uses the synthetic speech of the tests.
//!
//! This is wall-clock time, so other work on the machine shows in the p99 and the maximum.

use std::time::Instant;

use brmble_engine::codec::{
    Application, Concealment, Decoder, Encoder, EncoderConfig, FRAME_SAMPLES, MAX_PACKET_BYTES,
    MAX_PACKET_SAMPLES, Packet,
};

#[path = "../tests/common/mod.rs"]
mod common;

/// Good packets between two gaps. With 10 ms packets this is long enough to make the first deep
/// frame as expensive as it gets.
const BETWEEN_GAPS: usize = 40;
const GAP: usize = 4;

#[derive(Default)]
struct Times(Vec<f64>);

impl Times {
    fn measure<T>(&mut self, call: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = call();
        self.0.push(start.elapsed().as_secs_f64() * 1e6);
        result
    }

    /// Values at these fractions of the sorted times, in µs.
    fn at<const N: usize>(&mut self, fractions: [f64; N]) -> [f64; N] {
        self.0.sort_by(f64::total_cmp);
        let last = self.0.len() as f64 - 1.0;
        fractions.map(|fraction| self.0[(last * fraction) as usize])
    }

    fn print(&mut self, what: &str) {
        let [median, p99, max] = self.at([0.5, 0.99, 1.0]);
        let n = self.0.len();
        println!("| {what} | {median:.0} | {p99:.0} | {max:.0} | {n} |");
    }
}

fn main() {
    let file = std::env::args().skip(1).find(|arg| !arg.starts_with("--"));
    let pcm = match &file {
        Some(path) => std::fs::read(path)
            .expect("readable file")
            .as_chunks()
            .0
            .iter()
            .map(|&bytes| f32::from(i16::from_le_bytes(bytes)) / 32_768.0)
            .take(10 * 48_000)
            .collect(),
        None => common::speech(10.0),
    };
    println!("input: {}", file.as_deref().unwrap_or("synthetic"));

    // Deep concealment does different work after each of the two coders, so measure them apart.
    let speech_coder = EncoderConfig {
        application: Application::Voip,
        ..EncoderConfig::new(40_000)
    };
    let low_delay = EncoderConfig::new(72_000);
    for (name, config) in [
        ("speech coder, 40 kb/s", speech_coder),
        ("low delay, 72 kb/s", low_delay),
    ] {
        for frames in [1, 2] {
            println!("\n{name}, {} ms packets", frames * 10);
            calls(config, &pcm, frames * FRAME_SAMPLES);
        }
    }

    println!("\nFirst deep frame after n good packets of 10 ms, median in µs");
    println!("| n | speech coder | low delay |\n|---|---|---|");
    for good in [1, 2, 4, 8, 14, 20, 40] {
        let times = [speech_coder, low_delay].map(|config| first_deep(config, &pcm, good));
        println!("| {good} | {:.0} | {:.0} |", times[0], times[1]);
    }
}

fn calls(config: EncoderConfig, pcm: &[f32], samples: usize) {
    let protected = EncoderConfig {
        fec: true,
        expected_loss: 10,
        ..config
    };
    let packets = common::encode(config, pcm, samples);
    let with_fec = common::encode(protected, pcm, samples);
    let coders = ["SILK", "hybrid", "CELT"].map(|coder| {
        (
            coder,
            packets.iter().filter(|p| common::coder(p) == coder).count(),
        )
    });
    println!("packets: {coders:?}");
    println!("| call | median µs | p99 | max | n |\n|---|---|---|---|---|");

    let [
        mut encode,
        mut decode,
        mut plain,
        mut first,
        mut next,
        mut fec,
    ] = <[Times; 6]>::default();
    let mut out = [0.0; MAX_PACKET_SAMPLES];
    let mut encoder = Encoder::new(config).unwrap();
    let mut buffer = [0; MAX_PACKET_BYTES];
    for _ in 0..3 {
        for frame in pcm.chunks_exact(samples) {
            encode.measure(|| encoder.encode(frame, &mut buffer).unwrap().len());
        }
    }

    for how in [Concealment::Plain, Concealment::Deep] {
        let mut decoder = Decoder::new().unwrap();
        // A start that moves by one packet puts the gaps in other sounds each time.
        for start in 0..20 * samples / FRAME_SAMPLES {
            for (i, packet) in packets[start..].iter().enumerate() {
                let position = i % (BETWEEN_GAPS + GAP);
                if position < BETWEEN_GAPS {
                    let packet = Packet::parse(packet).unwrap();
                    decode.measure(|| decoder.decode(&packet, &mut out).unwrap());
                    continue;
                }
                let times = match how {
                    Concealment::Plain => &mut plain,
                    Concealment::Deep if position == BETWEEN_GAPS => &mut first,
                    Concealment::Deep => &mut next,
                };
                times.measure(|| decoder.conceal(how, &mut out[..samples]).unwrap());
            }
        }
    }

    let mut decoder = Decoder::new().unwrap();
    for start in 0..5 {
        for group in with_fec[start..].as_chunks::<5>().0 {
            // The first packet of five is lost.
            for (i, packet) in group[1..].iter().enumerate() {
                let packet = Packet::parse(packet).unwrap();
                if i == 0 && decoder.fec_samples(&packet) > 0 {
                    fec.measure(|| decoder.decode_fec(&packet, &mut out).unwrap());
                }
                decoder.decode(&packet, &mut out).unwrap();
            }
        }
    }

    encode.print("encode");
    decode.print("decode");
    plain.print("plain PLC");
    first.print("deep PLC, first");
    next.print("deep PLC, following");
    if !fec.0.is_empty() {
        fec.print("FEC decode");
    }
}

fn first_deep(config: EncoderConfig, pcm: &[f32], good: usize) -> f64 {
    let packets = common::encode(config, pcm, FRAME_SAMPLES);
    let mut decoder = Decoder::new().unwrap();
    let mut out = [0.0; MAX_PACKET_SAMPLES];
    let mut times = Times::default();
    for run in packets.chunks_exact(good + 1).cycle().take(200) {
        for packet in &run[..good] {
            let packet = Packet::parse(packet).unwrap();
            decoder.decode(&packet, &mut out).unwrap();
        }
        times.measure(|| {
            decoder
                .conceal(Concealment::Deep, &mut out[..FRAME_SAMPLES])
                .unwrap();
        });
    }
    times.at([0.5])[0]
}
