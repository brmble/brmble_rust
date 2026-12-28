//! Judges the candidates for noise suppression on real speech.
//!
//! `cargo run --release -p brmble-testkit --example suppression -- SPEECH OUT [THREADS [WAY...]]`
//!
//! `SPEECH` has a folder per speaker with a sentence per file, 48 kHz mono as little-endian `f32`.
//! `suppression/score.py prepare` makes it. The results go to `OUT`, with each sentence as others hear
//! it, for ViSQOL: the clean speech, and the same in a quiet room. The README of this crate has the
//! measures and the limits.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use brmble_engine::codec::{
    Application, Decoder, Encoder, EncoderConfig, FRAME_SAMPLES, MAX_PACKET_BYTES, Packet,
    SAMPLE_RATE,
};
use brmble_testkit::suppression::Kind;
use brmble_testkit::suppression::measure::{
    CUT, ClickLeft, Found, Hears, Lost, NOISES, Trial, Verdict, Way,
};
use brmble_testkit::suppression::mumble::Noise;
use sonora::config::NoiseSuppressionLevel;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// Sound around a sentence for ViSQOL: 200 ms.
const AROUND: usize = SAMPLE_RATE as usize / 5;

fn ways() -> Vec<Way> {
    let everything = |kind| Way {
        kind,
        hears: Hears::Everything,
    };
    let key = |kind, lead| Way {
        kind,
        hears: Hears::FromTheKey(lead),
    };
    let rnnoise = |floor| Kind::Rnnoise { floor };
    let webrtc = |level| Kind::WebRtc { level };
    let mumble = |noise| everything(Kind::Mumble { noise });
    vec![
        everything(Kind::Nothing),
        everything(Kind::Mute),
        everything(rnnoise(None)),
        everything(rnnoise(Some(24.0))),
        everything(rnnoise(Some(12.0))),
        everything(webrtc(NoiseSuppressionLevel::VeryHigh)),
        everything(webrtc(NoiseSuppressionLevel::Moderate)),
        everything(Kind::Engine),
        key(Kind::Engine, 800),
        key(Kind::Engine, 20),
        key(Kind::Nothing, 800),
        key(rnnoise(None), 800),
        key(rnnoise(Some(24.0)), 800),
        key(Kind::Nothing, 20),
        key(rnnoise(None), 20),
        key(rnnoise(Some(24.0)), 20),
        key(webrtc(NoiseSuppressionLevel::VeryHigh), 800),
        key(webrtc(NoiseSuppressionLevel::VeryHigh), 20),
        mumble(Noise::Off),
        mumble(Noise::Speex),
        mumble(Noise::Rnnoise),
        mumble(Noise::Both),
    ]
}

fn read(path: &Path) -> Result<Vec<f32>> {
    let bytes = fs::read(path)?;
    let samples = bytes.as_chunks::<4>().0.iter();
    Ok(samples.map(|bytes| f32::from_le_bytes(*bytes)).collect())
}

fn sorted(folder: &Path) -> Result<Vec<PathBuf>> {
    let files = fs::read_dir(folder)?.map(|entry| Ok(entry?.path()));
    let mut files = files.collect::<Result<Vec<_>>>()?;
    files.sort();
    Ok(files)
}

fn write(path: &Path, sound: &[f32]) -> Result<()> {
    let format = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut file = hound::WavWriter::create(path, format)?;
    for sample in sound {
        file.write_sample((sample * 32_767.0).clamp(-32_768.0, 32_767.0) as i16)?;
    }
    Ok(file.finalize()?)
}

/// What a listener gets with our own settings and a perfect network.
fn heard(sound: &[f32]) -> Result<Vec<f32>> {
    let mut encoder = Encoder::new(EncoderConfig {
        application: Application::LowDelay,
        ..EncoderConfig::new(72_000)
    })?;
    let mut decoder = Decoder::new()?;
    let delay = encoder.look_ahead();
    let mut packet = [0; MAX_PACKET_BYTES];
    let mut out = Vec::with_capacity(sound.len() + FRAME_SAMPLES);
    for frame in sound.as_chunks::<FRAME_SAMPLES>().0 {
        let packet = encoder.encode(frame, &mut packet)?;
        let mut decoded = [0.0; FRAME_SAMPLES];
        decoder.decode(&Packet::parse(packet)?, &mut decoded)?;
        out.extend(decoded);
    }
    out.drain(..delay);
    out.resize(sound.len(), 0.0);
    Ok(out)
}

fn write_sentences(folder: &Path, speaker: &str, trial: &Trial, sound: &[f32]) -> Result<()> {
    fs::create_dir_all(folder)?;
    for (number, part) in trial.speech().1.into_iter().enumerate() {
        let part = part.start - AROUND..part.end + AROUND;
        write(
            &folder.join(format!("{speaker}_{number:03}.wav")),
            &sound[part],
        )?;
    }
    Ok(())
}

/// At this part of all, from the lowest.
fn at(values: impl Iterator<Item = f32>, part: f32) -> f32 {
    let mut values: Vec<f32> = values.collect();
    values.sort_by(f32::total_cmp);
    let place = (values.len() as f32 * part) as usize;
    values
        .get(place.min(values.len().saturating_sub(1)))
        .copied()
        .unwrap_or(f32::NAN)
}

fn mean(values: impl Iterator<Item = f32>) -> f32 {
    let values: Vec<f32> = values.collect();
    values.iter().sum::<f32>() / values.len() as f32
}

fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1);
    let mut folder = || {
        arguments
            .next()
            .ok_or("give a folder with speech, and one for the results")
    };
    let (speech, out) = (PathBuf::from(folder()?), PathBuf::from(folder()?));
    let threads = arguments.next().map_or(Ok(4), |threads| threads.parse())?;
    // Only these, or all.
    let names: Vec<String> = arguments.collect();
    let mut ways = ways();
    ways.retain(|way| names.is_empty() || names.contains(&way.name()));
    if ways.is_empty() {
        return Err("no way has such a name".into());
    }

    let mut speakers = Vec::new();
    for (number, folder) in sorted(&speech)?.into_iter().enumerate() {
        let name = folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let sentences = sorted(&folder)?;
        let sentences = sentences
            .iter()
            .map(|file| read(file))
            .collect::<Result<Vec<_>>>()?;
        let trial = Trial::new(&sentences, number as u64 + 1);
        let trial = trial.ok_or_else(|| format!("{name} has a sentence without speech"))?;
        write_sentences(&out.join("speech"), &name, &trial, trial.speech().0)?;
        speakers.push((name, trial));
    }
    println!(
        "{} speakers, {} sentences",
        speakers.len(),
        speakers
            .iter()
            .map(|(_, trial)| trial.speech().1.len())
            .sum::<usize>()
    );

    let jobs: Vec<(usize, usize)> = (0..ways.len())
        .flat_map(|way| (0..speakers.len()).map(move |speaker| (way, speaker)))
        .collect();
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, usize, Found)>> = Mutex::default();
    std::thread::scope(|scope| {
        let work = || -> Result<()> {
            while let Some((way, speaker)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)).copied()
            {
                let (name, trial) = &speakers[speaker];
                let mut found = trial.judge(ways[way]);
                let sounds = [
                    ("clean", std::mem::take(&mut found.clean)),
                    ("room", std::mem::take(&mut found.room)),
                ];
                for (folder, sound) in sounds {
                    write_sentences(
                        &out.join(folder).join(ways[way].name()),
                        name,
                        trial,
                        &heard(&sound)?,
                    )?;
                }
                results
                    .lock()
                    .expect("no thread stops halfway")
                    .push((way, speaker, found));
            }
            Ok(())
        };
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        threads
            .into_iter()
            .try_for_each(|thread| thread.join().expect("no panic"))
    })?;
    let mut results = results.into_inner()?;
    results.sort_by_key(|(way, speaker, _)| (*way, *speaker));

    // For `suppression/against_mumble.py`: everything per speaker, and the losses per sentence in ms.
    let mut table = String::new();
    for (way, speaker, found) in &results {
        let edges = |of: fn(&Lost) -> u32| {
            let noises = found.lost.iter();
            noises
                .map(|lost| lost.iter().map(of).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        };
        let line = serde_json::json!({
            "way": ways[*way].name(),
            "speaker": speakers[*speaker].0,
            "noise_db": NOISES.map(|below| -below),
            "start_lost_ms": edges(|lost| lost.start),
            "end_lost_ms": edges(|lost| lost.end),
            "noise_less_db": found.quieter,
            "noise_less_after_db": found.quieter_after,
            "noise_left_dbfs": found.noise_left,
            "noise_left_after_dbfs": found.noise_left_after,
            "voice_db": found.voice,
            "treble_db": found.treble,
            "clicks_gone": found.clicks.iter().filter(|click| click.is_gone()).count(),
            "clicks": found.clicks.len(),
        });
        table += &format!("{line}\n");
    }
    fs::write(out.join("speakers.jsonl"), table)?;

    let mut lines = String::new();
    for (number, way) in ways.iter().enumerate() {
        let mine = results.iter().filter(|(way, _, _)| *way == number);
        let (names, found): (Vec<_>, Vec<_>) = mine
            .map(|(_, speaker, found)| (speakers[*speaker].0.as_str(), found))
            .unzip();
        lines += &show(way.name(), &names, &found);
    }
    print!("{lines}");
    fs::write(out.join("results.txt"), lines)?;
    Ok(())
}

fn show(name: String, names: &[&str], found: &[&Found]) -> String {
    let verdict = Verdict::of(found.iter().copied());
    let yes = |yes: bool| if yes { "yes" } else { "NO" };
    let mut text = format!(
        "\n{name}: keeps speech {}, takes out clicks {}\n",
        yes(verdict.keeps_speech()),
        verdict.takes_out_clicks().map_or("-", yes),
    );
    for (n, below) in NOISES.into_iter().enumerate() {
        let ((starts, all), (ends, _)) = (verdict.starts[n], verdict.ends[n]);
        let quieter = mean(found.iter().map(|found| found.quieter[n]));
        let after = mean(found.iter().map(|found| found.quieter_after[n]));
        let per_speaker = found.iter().zip(names).map(|(found, name)| {
            let cut = |end: bool| {
                let lost = found.lost[n]
                    .iter()
                    .map(|lost| if end { lost.end } else { lost.start });
                lost.filter(|lost| *lost > CUT).count()
            };
            format!("{name} {}+{}", cut(false), cut(true))
        });
        let per_speaker: Vec<String> = per_speaker.collect();
        text += &format!(
            "  noise at -{below:.0} dB: {starts} starts and {ends} ends of {all} cut ({}); noise {quieter:.1} dB weaker before a sentence, {after:.1} dB just after it\n",
            per_speaker.join(", ")
        );
    }
    let range = |values: &dyn Fn(&Found) -> f32| {
        let all = || found.iter().map(|found| values(found));
        format!(
            "{:+.1} ({:+.1} to {:+.1})",
            mean(all()),
            at(all(), 0.0),
            at(all(), 1.0)
        )
    };
    text += &format!(
        "  level of speech {} dB, from 8 to 16 kHz {} dB, mean and range of the speakers\n",
        range(&|found| found.voice),
        range(&|found| found.treble)
    );
    let of = |clicks: &dyn Fn(&Found) -> &Vec<ClickLeft>, low: f32, high: f32| {
        let all = found.iter().flat_map(|found| clicks(found).clone());
        let all: Vec<_> = all
            .filter(|click| (low..high).contains(&click.loud))
            .collect();
        if all.is_empty() {
            return "none".to_owned();
        }
        let values = |value: fn(&ClickLeft) -> f32, part| at(all.iter().map(value), part);
        format!(
            "{} of {} gone; weaker by {:.1} dB (p5 {:.1}); above the noise that is left: {:.1} dB (p95 {:.1})",
            all.iter().filter(|click| click.is_gone()).count(),
            all.len(),
            values(|click| click.weaker, 0.5),
            values(|click| click.weaker, 0.05),
            values(|click| click.left, 0.5),
            values(|click| click.left, 0.95),
        )
    };
    for (n, below) in NOISES.into_iter().enumerate() {
        let speakers: Vec<_> = found.iter().filter_map(|f| f.by_gains.as_ref()).collect();
        if speakers.is_empty() {
            break;
        }
        let all: Vec<Lost> = speakers.iter().flat_map(|f| f.lost[n].clone()).collect();
        let cut = |of: fn(&Lost) -> u32| all.iter().filter(|lost| of(lost) > CUT).count();
        text += &format!(
            "  the speech alone with the gains of the mix, noise at -{below:.0} dB: {} starts and {} ends of {} cut; the parts differ from the whole by {:.1} dB against the speech, at most {:.1}\n",
            cut(|lost| lost.start),
            cut(|lost| lost.end),
            all.len(),
            at(speakers.iter().map(|f| f.rest[n]), 0.5),
            at(speakers.iter().map(|f| f.rest[n]), 1.0),
        );
    }
    let far: &dyn Fn(&Found) -> &Vec<ClickLeft> = &|found| &found.clicks;
    let inside: &dyn Fn(&Found) -> &Vec<ClickLeft> = &|found| &found.in_words;
    text += &format!(
        "  clicks far from speech: {}\n",
        of(far, f32::MIN, f32::MAX)
    );
    for (low, high) in [(15.0, 25.0), (25.0, 35.0), (35.0, 45.0)] {
        text += &format!(
            "    {low:.0} to {high:.0} dB above the room: {}\n",
            of(far, low, high)
        );
    }
    text += &format!(
        "  clicks in a word: speech hurt by {} of {}; for information: {}\n",
        verdict.hurt.0,
        verdict.hurt.1,
        of(inside, f32::MIN, f32::MAX)
    );
    text
}
