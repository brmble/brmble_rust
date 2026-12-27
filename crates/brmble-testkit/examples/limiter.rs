//! What the limiter does to several loud talkers, next to cutting them off as official Mumble does.
//!
//! `cargo run --release -p brmble-testkit --example limiter -- SPEECH.wav [PEAK [OUT]]`
//!
//! The file has one channel at 48 kHz, 24 minutes for 20 mixes in which nobody says the same. Every talker is
//! brought to PEAK dB below full scale, 3 without it. OUT is a directory for the sound: the sum without a
//! limit, with the limiter, and cut off, as three channels.
//!
//! What the error is measured against is the sum of all talkers, each played alone. Making everything quieter
//! is no error, so for each 20 ms the sum first gets the gain that fits best.

use std::path::{Path, PathBuf};
use std::time::Duration;

use brmble_engine::codec::EncoderConfig;
use brmble_engine::playout::{Counters, PlayoutConfig};
use brmble_testkit::network::Network;
use brmble_testkit::sim::{Brmble, Call, Device, Talker, read_wav, write_wav};
use brmble_testkit::trace::Trace;

const MIXES: usize = 20;
const MOST: usize = 8;
/// Units of 10 ms.
const LENGTH: usize = 1000;
/// Samples from the start of one piece of speech to the next. They overlap a bit, to fit in 24 minutes.
const STEP: usize = 427_200;
const SEGMENT: usize = 960;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let speech = read_wav(Path::new(&args.next().ok_or("give a file with speech")?))?;
    let below = args.next().map_or(Ok(3.0), |arg| arg.parse::<f32>())?;
    let out = args.next().map(PathBuf::from);
    let trace = Trace::read(Path::new("traces/N0.json"))?;
    let network = Network::new(&trace, 0)?;

    println!(
        "| Talkers | Mix | Loudest | Gain, median | Lowest | SNR | Cut off: SNR | Largest step, dB | Cut off: step | Limited | Clipped | Cut off |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
    for count in [2, 4, MOST] {
        for mix in 0..MIXES {
            let talkers: Result<Vec<Talker>, _> = (0..count)
                .map(|number| talker(&speech, mix * MOST + number, below))
                .collect();
            let talkers = talkers?;
            let mut sum = Vec::new();
            for alone in &talkers {
                let (sound, counters) = play(std::slice::from_ref(alone), &network, false)?;
                assert_eq!(counters.limited + counters.clipped, 0, "loud alone");
                sum.resize(sound.len(), 0.0);
                for (sum, sample) in sum.iter_mut().zip(sound) {
                    *sum += sample;
                }
            }
            let (limited, counters) = play(&talkers, &network, false)?;
            let (cut, cut_counters) = play(&talkers, &network, true)?;
            // Proves that the sum is what the mix would be. The order of adding makes a small difference.
            for (cut, sum) in cut.iter().zip(&sum) {
                assert!((cut - sum.clamp(-1.0, 1.0)).abs() < 1e-5, "another sum");
            }
            let mut gains = gains(&limited, &sum);
            let loudest = sum
                .iter()
                .fold(0.0f32, |most, sample| most.max(sample.abs()));
            let steps = (step(&limited, &sum), step(&cut, &sum));
            gains.sort_by(f32::total_cmp);
            println!(
                "| {count} | {mix} | {loudest:.2} | {:.1} | {:.1} | {:.1} | {:.1} | {:.2} | {:.2} | {} | {} | {} |",
                gains[gains.len() / 2],
                gains[0],
                snr(&limited, &sum),
                snr(&cut, &sum),
                steps.0,
                steps.1,
                counters.limited,
                counters.clipped,
                cut_counters.clipped,
            );
            if let Some(out) = &out {
                let file = out.join(format!("{count}-{mix}.wav"));
                write_wav(&file, &[&sum, &limited, &cut])?;
            }
        }
    }
    Ok(())
}

/// Says one piece of the speech.
fn talker(speech: &[f32], piece: usize, below: f32) -> Result<Talker, Box<dyn std::error::Error>> {
    let start = piece * STEP;
    let audio = speech.get(start..start + LENGTH * 480);
    let audio = audio.ok_or("the speech is too short")?;
    let peak = audio
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    let factor = 10f32.powf(-below / 20.0) / peak;
    let audio = audio.iter().map(|sample| sample * factor).collect();
    let config = EncoderConfig::mumble(72_000);
    let whole = std::iter::once(0..LENGTH).collect::<Vec<_>>();
    Ok(Talker::new(audio, &whole, config, 1)?)
}

fn play(
    talkers: &[Talker],
    network: &Network,
    no_limiter: bool,
) -> Result<(Vec<f32>, Counters), Box<dyn std::error::Error>> {
    let mut config = PlayoutConfig::default();
    config.faults.no_limiter = no_limiter;
    let mut receiver = Brmble::new(config)?;
    receiver.lead = Duration::ZERO;
    let (sound, _) = Call::new(talkers, network).play(&mut receiver, &Device::default());
    Ok((sound, *receiver.playout.counters()))
}

/// In decibels, where the sum is loud enough to tell.
fn gains(sound: &[f32], sum: &[f32]) -> Vec<f32> {
    let pairs = sound.iter().zip(sum).filter(|(_, sum)| sum.abs() > 0.01);
    pairs
        .map(|(sound, sum)| 20.0 * (sound / sum).log10())
        .collect()
}

/// The largest change of the gain from one sample to the next, in decibels.
fn step(sound: &[f32], sum: &[f32]) -> f32 {
    let pairs = sound.windows(2).zip(sum.windows(2));
    let loud = pairs.filter(|(_, sum)| sum.iter().all(|sample| sample.abs() > 0.01));
    loud.map(|(sound, sum)| (20.0 * (sound[1] / sum[1] / (sound[0] / sum[0])).log10()).abs())
        .fold(0.0, f32::max)
}

/// All energy over that of all errors.
fn snr(sound: &[f32], sum: &[f32]) -> f64 {
    let (mut energy, mut error) = (0.0, 1e-12);
    for (sound, sum) in sound.chunks(SEGMENT).zip(sum.chunks(SEGMENT)) {
        let pairs = || {
            sound
                .iter()
                .zip(sum)
                .map(|(a, b)| (f64::from(*a), f64::from(*b)))
        };
        let own: f64 = pairs().map(|(_, sum)| sum * sum).sum();
        if own > 0.0 {
            let gain = pairs().map(|(sound, sum)| sound * sum).sum::<f64>() / own;
            energy += gain * gain * own;
            error += pairs().map(|(a, b)| (a - gain * b).powi(2)).sum::<f64>();
        }
    }
    10.0 * (energy / error).log10()
}
