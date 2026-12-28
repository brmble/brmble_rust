//! Measures echo cancellation on real speech, by the rule in `echo/rule.md`.
//!
//! ```text
//! cargo run --release -p brmble-testkit --example echo -- run SPEECH OUT [NAME...]
//! uv run --project harness --extra metrics python crates/brmble-testkit/echo/score.py OUT
//! cargo run --release -p brmble-testkit --example echo -- table OUT
//! ```
//!
//! `SPEECH` has a folder per speaker with a sentence per file, 48 kHz mono as little-endian `f32`.
//! `suppression/score.py prepare` makes it. `run` writes `OUT/numbers.jsonl`, and the sound of row 8 for
//! ViSQOL. `NAME` is a version of Mumble or a fault, and without one it does all of them. It only uses the
//! rooms for choosing.

use std::error::Error;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use brmble_engine::codec::{
    Application, Decoder, Encoder, EncoderConfig, FRAME_SAMPLES, MAX_PACKET_BYTES, Packet,
    SAMPLE_RATE,
};
use brmble_testkit::echo::Fault;
use brmble_testkit::echo::measure::{Number, Outcome, Row, judge};
use brmble_testkit::echo::mumble::Version;
use brmble_testkit::echo::piece::BEGIN;
use brmble_testkit::echo::trial::{CHOOSING, Speaker, Who};
use serde::{Deserialize, Serialize};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// The rule has so many.
const SPEAKERS: usize = 10;

/// A line of the results.
#[derive(Serialize, Deserialize)]
struct Line {
    who: String,
    #[serde(flatten)]
    number: Number,
}

fn everybody() -> Vec<Who> {
    let versions = [Version::Decides, Version::Defaults, Version::FilterOnly].map(Who::Mumble);
    [Who::Nothing]
        .into_iter()
        .chain(versions)
        .chain(Fault::ALL.map(Who::Faulty))
        .collect()
}

fn sorted(folder: &Path) -> Result<Vec<PathBuf>> {
    let files = fs::read_dir(folder)?.map(|entry| Ok(entry?.path()));
    let mut files = files.collect::<Result<Vec<_>>>()?;
    files.sort();
    Ok(files)
}

fn read(path: &Path) -> Result<Vec<f32>> {
    let bytes = fs::read(path)?;
    let samples = bytes.as_chunks::<4>().0.iter();
    Ok(samples.map(|bytes| f32::from_le_bytes(*bytes)).collect())
}

/// The sound of row 8 from 1 s on. With `opus` as others hear it: our own settings and a perfect network.
fn write(folder: &Path, speaker: usize, sound: &[f32], opus: bool) -> Result<()> {
    fs::create_dir_all(folder)?;
    let mut out = sound.to_vec();
    if opus {
        let mut encoder = Encoder::new(EncoderConfig {
            application: Application::LowDelay,
            ..EncoderConfig::new(72_000)
        })?;
        let mut decoder = Decoder::new()?;
        let delay = encoder.look_ahead();
        let mut packet = [0; MAX_PACKET_BYTES];
        out.clear();
        for frame in sound.as_chunks::<FRAME_SAMPLES>().0 {
            let packet = encoder.encode(frame, &mut packet)?;
            let mut decoded = [0.0; FRAME_SAMPLES];
            decoder.decode(&Packet::parse(packet)?, &mut decoded)?;
            out.extend(decoded);
        }
        out.drain(..delay);
        out.resize(sound.len(), 0.0);
    }
    let format = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut file = hound::WavWriter::create(folder.join(format!("{speaker}.wav")), format)?;
    // Without the last 0.1 s, as everywhere.
    for sample in &out[BEGIN..out.len() - SAMPLE_RATE as usize / 10] {
        file.write_sample(*sample)?;
    }
    Ok(file.finalize()?)
}

fn run(speech: &Path, out: &Path, names: &[String]) -> Result<()> {
    let mut who = everybody();
    who.retain(|who| names.is_empty() || names.contains(&who.name()));
    if who.is_empty()
        || names
            .iter()
            .any(|name| who.iter().all(|who| who.name() != *name))
    {
        return Err("no version and no fault has such a name".into());
    }
    let speakers = sorted(speech)?;
    let speakers = speakers.iter().map(|folder| {
        let sentences = sorted(folder)?;
        sentences
            .iter()
            .map(|file| read(file))
            .collect::<Result<Speaker>>()
    });
    let speakers = speakers.collect::<Result<Vec<_>>>()?;
    if speakers.len() != SPEAKERS || speakers.iter().any(|sentences| sentences.len() < 60) {
        return Err("the rule needs ten speakers with sixty sentences each".into());
    }
    fs::create_dir_all(out)?;
    // Numbers and sound of another run would be taken for those of this one.
    if fs::read_dir(out)?.next().is_some() {
        return Err("the folder for the results is not empty".into());
    }
    let mut lines = fs::File::create(out.join("numbers.jsonl"))?;
    for who in who {
        for speaker in 0..speakers.len() {
            let mut kept = Vec::new();
            let mut unfit = Vec::new();
            let numbers = CHOOSING.numbers(who, &speakers, speaker, |piece, parts| {
                if parts.fit(piece) {
                    kept.push((piece.voice.clone(), piece.near.clone(), parts.heard.clone()));
                } else {
                    // Without sound there is no score either.
                    unfit.push(Number {
                        row: Row::Quality,
                        speaker,
                        place: 0,
                        value: None,
                    });
                }
            })?;
            for number in numbers.into_iter().chain(unfit) {
                let who = who.name();
                writeln!(lines, "{}", serde_json::to_string(&Line { who, number })?)?;
            }
            for (voice, near, heard) in kept {
                write(&out.join("voice"), speaker, &voice, false)?;
                write(&out.join("heard/without"), speaker, &near, true)?;
                write(&out.join("heard").join(who.name()), speaker, &heard, true)?;
            }
        }
        println!("{} done", who.name());
    }
    Ok(())
}

/// The numbers, and those of ViSQOL if `score.py` was there.
fn lines(out: &Path) -> Result<Vec<Line>> {
    let mut lines = Vec::new();
    for name in ["numbers.jsonl", "visqol.jsonl"] {
        let path = out.join(name);
        if path.exists() {
            for line in BufReader::new(fs::File::open(path)?).lines() {
                lines.push(serde_json::from_str(&line?)?);
            }
        }
    }
    Ok(lines)
}

fn table(out: &Path) -> Result<()> {
    let lines = lines(out)?;
    let of = |name: &str| -> Vec<Number> {
        lines
            .iter()
            .filter(|line| line.who == name)
            .map(|line| line.number)
            .collect()
    };
    let mumble = of(&Who::Mumble(Version::Decides).name());
    let mut text = String::new();
    for who in everybody() {
        let numbers = of(&who.name());
        if numbers.is_empty() {
            continue;
        }
        text += &format!("\n### {}\n\n", who.name());
        text += "| # | | This | Mumble | Held against the margin (95%) | Margin | |\n|---|---|---|---|---|---|---|\n";
        for line in judge(&CHOOSING, SPEAKERS, &numbers, &mumble) {
            // A fault is only measured for its own rows.
            if matches!(who, Who::Faulty(fault) if !fault.rows().contains(&line.row.number())) {
                continue;
            }
            let mumble = line
                .mumble
                .map_or("-".to_owned(), |mumble| format!("{mumble:.2}"));
            let sign = if matches!(line.row, Row::Level | Row::Treble { .. }) {
                "±"
            } else {
                ""
            };
            let outcome = match line.outcome {
                _ if !line.row.decides() => "",
                Outcome::Passes => "passes",
                Outcome::Fails => "**FAILS**",
                Outcome::Open => "**OPEN**",
            };
            text += &format!(
                "| {} | {} | {:.2} | {mumble} | {:+.2} ({:+.2} to {:+.2}), {} | {sign}{:.2} | {outcome} |\n",
                line.row.number(),
                line.row,
                line.ours,
                line.found.mean,
                line.found.low,
                line.found.high,
                line.why,
                line.margin,
            );
        }
    }
    print!("{text}");
    Ok(fs::write(out.join("table.md"), text)?)
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["run", speech, out, ..] => run(Path::new(speech), Path::new(out), &arguments[3..]),
        ["table", out] => table(Path::new(out)),
        _ => Err("run SPEECH OUT [NAME...], or table OUT".into()),
    }
}
