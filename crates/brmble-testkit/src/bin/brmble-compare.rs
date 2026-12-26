//! Looks for speech in a recording: is all of it there, and with how much delay?

use std::error::Error;
use std::path::{Path, PathBuf};

use brmble_testkit::path::{Found, compare};
use hound::{SampleFormat, WavReader};
use lexopt::prelude::*;

const HELP: &str = "\
brmble-compare SAID.wav HEARD.wav [options]
brmble-compare BOTH.wav [options]
    Looks for every 200 ms of what was said in what was heard. With one file, its left channel is
    what was said. All at 48 kHz.

    --begins SECONDS    where the first file begins in the second, 0 by default
    --align             the first sound of both is the same moment. Then the delays only say how much
                        they differ from each other
    --most MS           longest delay to look for, 1000 by default
    --skip SECONDS      leave out the start";

const RATE: usize = 48_000;
/// 200 ms.
const PIECE: usize = 9600;
/// Sound that was made up is less alike than this, and two codecs in a row leave more.
const ALIKE: f32 = 0.7;

fn main() -> Result<(), Box<dyn Error>> {
    let mut files: Vec<PathBuf> = Vec::new();
    let (mut begins, mut most, mut skip, mut align) = (0.0, 1000.0, 0.0, false);
    let mut arguments = lexopt::Parser::from_env();
    while let Some(argument) = arguments.next()? {
        match argument {
            Value(file) => files.push(file.into()),
            Long("begins") => begins = arguments.value()?.parse()?,
            Long("align") => align = true,
            Long("most") => most = arguments.value()?.parse()?,
            Long("skip") => skip = arguments.value()?.parse()?,
            Long("help") => {
                println!("{HELP}");
                return Ok(());
            }
            other => return Err(other.unexpected().into()),
        }
    }
    let mut channels = Vec::new();
    for file in &files {
        channels.extend(read(file)?);
    }
    let [said, heard] = channels.try_into().map_err(|_| HELP)?;
    let first = |sound: &[f32]| sound.iter().position(|sample| sample.abs() > 1e-3);
    let begins = match align {
        // A little earlier, so that nothing has a delay below zero.
        true => first(&heard)
            .ok_or("nothing was heard")?
            .saturating_sub(first(&said).unwrap_or(0) + RATE / 10),
        false => samples(begins),
    };
    let (said, heard) = (
        said.get(samples(skip)..).unwrap_or_default(),
        heard.get(begins + samples(skip)..).unwrap_or_default(),
    );
    let found = compare(said, heard, PIECE, samples(most / 1e3));
    let is_alike = |piece: &&Found| piece.likeness >= ALIKE;
    let mut delays: Vec<f64> = found
        .iter()
        .filter(is_alike)
        .map(|piece| piece.delay as f64 * 1e3 / RATE as f64)
        .collect();
    delays.sort_by(f64::total_cmp);
    let at = |share: f64| {
        let index = delays.len().saturating_sub(1) as f64 * share;
        delays.get(index as usize).copied().unwrap_or(f64::NAN)
    };
    println!(
        "{} of {} pieces are there; delay p5 {:.1}, p50 {:.1}, p95 {:.1} ms",
        delays.len(),
        found.len(),
        at(0.05),
        at(0.5),
        at(0.95)
    );
    for piece in found.iter().filter(|piece| !is_alike(piece)) {
        let place = piece.at as f64 / RATE as f64 + skip;
        println!("  not at {place:.1} s: {:.2} alike", piece.likeness);
    }
    Ok(())
}

fn samples(seconds: f64) -> usize {
    (seconds * RATE as f64).round() as usize
}

fn read(path: &Path) -> Result<Vec<Vec<f32>>, Box<dyn Error>> {
    let reader = WavReader::open(path)?;
    let spec = reader.spec();
    if spec.sample_rate as usize != RATE {
        return Err(format!("{}: not at 48 kHz", path.display()).into());
    }
    let samples: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Float, 32) => reader.into_samples::<f32>().collect::<Result<_, _>>()?,
        (SampleFormat::Int, 16) => reader
            .into_samples::<i16>()
            .map(|sample| sample.map(|sample| f32::from(sample) / 32_768.0))
            .collect::<Result<_, _>>()?,
        _ => return Err(format!("{}: not 16 bits or float", path.display()).into()),
    };
    let count = usize::from(spec.channels);
    let channel = |n| samples.iter().skip(n).step_by(count).copied().collect();
    Ok((0..count).map(channel).collect())
}
