//! What the measurement of echo cancellation and the program for its verdict have in common.

use std::error::Error;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use brmble_engine::codec::{
    Application, Decoder, Encoder, EncoderConfig, FRAME_SAMPLES, MAX_PACKET_BYTES, Packet,
    SAMPLE_RATE,
};
use brmble_testkit::echo::measure::{Number, Outcome, Row, judge};
use brmble_testkit::echo::mumble::Version;
use brmble_testkit::echo::piece::BEGIN;
use brmble_testkit::echo::trial::{Set, Speaker, Who};
use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// The rule has so many.
pub const SPEAKERS: usize = 10;

/// A line of the results.
#[derive(Serialize, Deserialize)]
struct Line {
    who: String,
    #[serde(flatten)]
    number: Number,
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

/// The sentences of all speakers.
pub fn speech(speech: &Path) -> Result<Vec<Speaker>> {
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
    Ok(speakers)
}

/// Every number of the set for all of these, and the sound for ViSQOL.
pub fn run(set: &Set, who: &[Who], speakers: &[Speaker], out: &Path) -> Result<()> {
    fs::create_dir_all(out)?;
    // Numbers and sound of another run would be taken for those of this one.
    if fs::read_dir(out)?.next().is_some() {
        return Err("the folder for the results is not empty".into());
    }
    let mut lines = fs::File::create(out.join("numbers.jsonl"))?;
    for &who in who {
        for speaker in 0..speakers.len() {
            let mut kept = Vec::new();
            let mut unfit = Vec::new();
            let numbers = set.numbers(who, speakers, speaker, |piece, parts| {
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

/// The numbers, and those of ViSQOL if `score.py` was there. Without it row 8 is open.
fn lines(out: &Path) -> Result<Vec<Line>> {
    let mut lines = Vec::new();
    for name in ["numbers.jsonl", "visqol.jsonl"] {
        let path = out.join(name);
        if name == "numbers.jsonl" || path.exists() {
            for line in BufReader::new(fs::File::open(path)?).lines() {
                lines.push(serde_json::from_str(&line?)?);
            }
        }
    }
    Ok(lines)
}

/// The names of everybody who has a number at all.
#[allow(dead_code)] // The program for the verdict expects everybody.
pub fn names(out: &Path) -> Result<Vec<String>> {
    Ok(lines(out)?.into_iter().map(|line| line.who).collect())
}

/// The table of the rule for all of these. Whoever has no number gets every row, open.
pub fn table(set: &Set, everybody: &[Who], out: &Path) -> Result<String> {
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
    for &who in everybody {
        let numbers = of(&who.name());
        text += &format!("\n### {}\n\n", who.name());
        text += "| # | | This | Mumble | Held against the margin (95%) | Margin | |\n|---|---|---|---|---|---|---|\n";
        for line in judge(set, SPEAKERS, &numbers, &mumble) {
            // A fault is only measured for its own rows.
            if matches!(who, Who::Faulty(fault) | Who::OursFaulty(fault) if !fault.rows().contains(&line.row.number()))
            {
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
    Ok(text)
}
