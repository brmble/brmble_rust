//! Measures echo cancellation on real speech, by the rule in `echo/rule.md`.
//!
//! ```text
//! cargo run --release -p brmble-testkit --example echo -- run SPEECH OUT [NAME...]
//! uv run --project harness --extra metrics python crates/brmble-testkit/echo/score.py OUT
//! cargo run --release -p brmble-testkit --example echo -- table OUT
//! cargo run --release -p brmble-testkit --example echo -- shown SPEECH OUT NAME
//! cargo run --release -p brmble-testkit --example echo -- cost SPEECH
//! ```
//!
//! `SPEECH` has a folder per speaker with a sentence per file, 48 kHz mono as little-endian `f32`.
//! `suppression/score.py prepare` makes it. `run` writes `OUT/numbers.jsonl`, and the sound of row 8 for
//! ViSQOL. `NAME` is ours, a version of Mumble or a fault, and without one it does all of them. `shown` does what
//! the rule only wants to show: clocks that differ, one of eight channels, a change of the room. `cost` says how
//! long a frame takes.
//!
//! It only uses the rooms for choosing. The others belong to `examples/echo_verdict.rs`.

mod echo_shared;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use brmble_testkit::echo::Fault;
use brmble_testkit::echo::measure::{Number, compare};
use brmble_testkit::echo::mumble::{self, Version};
use brmble_testkit::echo::ours;
use brmble_testkit::echo::piece::{ECHO, Far, ms};
use brmble_testkit::echo::room::Room;
use brmble_testkit::echo::trial::{CHOOSING, Shown, Who};
use echo_shared::{Result, names, run, speech, table};

fn everybody() -> Vec<Who> {
    let versions = [Version::Decides, Version::Defaults, Version::FilterOnly].map(Who::Mumble);
    [Who::Nothing]
        .into_iter()
        .chain(versions)
        .chain(Fault::ALL.map(Who::Faulty))
        .chain([Who::Ours])
        .chain([Fault::LearnsNothing, Fault::LearnsSlower].map(Who::OursFaulty))
        .collect()
}

fn named(names: &[String]) -> Result<Vec<Who>> {
    let mut who = everybody();
    let unknown = |name: &String| who.iter().all(|who| who.name() != *name);
    if names.iter().any(unknown) {
        return Err("no version and no fault has such a name".into());
    }
    who.retain(|who| names.is_empty() || names.contains(&who.name()));
    Ok(who)
}

/// Ours and Mumble for one thing that does not decide.
fn show(folder: &Path, out: &Path, name: &str) -> Result<()> {
    let shown = Shown::ALL.into_iter().find(|shown| shown.name() == name);
    let shown = shown.ok_or("nothing that is shown has such a name")?;
    let speakers = speech(folder)?;
    fs::create_dir_all(out)?;
    let mut file = fs::File::create_new(out.join(format!("{name}.md")))?;
    let mut both = [Who::Ours, Who::Mumble(Version::Decides)].map(|who| (who, Vec::new()));
    for (who, numbers) in &mut both {
        for speaker in 0..speakers.len() {
            let found: Vec<Number> = CHOOSING.shown(shown, *who, &speakers, speaker)?;
            numbers.extend(found);
        }
    }
    writeln!(
        file,
        "### {name}\n\n| | Ours | Mumble | Ours less Mumble (95%) |"
    )?;
    writeln!(file, "|---|---|---|---|")?;
    for row in shown.rows() {
        match compare(&both[0].1, &both[1].1, row) {
            Some((ours, mumble, more)) => writeln!(
                file,
                "| {row} | {ours:.2} | {mumble:.2} | {:+.2} ({:+.2} to {:+.2}) |",
                more.mean, more.low, more.high
            )?,
            None => writeln!(file, "| {row} | a number is missing | | |")?,
        }
    }
    Ok(())
}

/// How long 10 ms of sound take, while both talk. Only on a PC that does nothing else.
fn cost(folder: &Path) -> Result<()> {
    let speakers = speech(folder)?;
    let far = Far::new(&speakers[0][..15], &Room::new(1));
    let piece = far.talks_with(&speakers[5][15..30], ms(80), ECHO, 1000);
    let report = |name: &str, times: &mut Vec<f64>| {
        times.sort_by(f64::total_cmp);
        let at = |part: f64| times[((times.len() - 1) as f64 * part) as usize];
        println!(
            "{name}: p50 {:.1} us, p99 {:.1}, p99.9 {:.1}, longest {:.1}, of {} frames",
            at(0.5),
            at(0.99),
            at(0.999),
            at(1.0),
            times.len()
        );
    };
    let mut times = [Vec::new(), Vec::new()];
    // One after the other, so that a slow moment does not hit only one of them.
    for _ in 0..10 {
        let [mine, theirs] = &mut times;
        ours::blocks(&piece, |work| mine.push(time(work)));
        mumble::blocks(&piece, |work| theirs.push(time(work)));
    }
    report("Ours", &mut times[0]);
    report("Mumble", &mut times[1]);
    let late = |samples: usize| samples as f64 / 48.0;
    println!(
        "delay: ours {:.1} ms, Mumble {:.1} ms",
        late(brmble_echo::DELAY),
        late(mumble::DELAY)
    );
    Ok(())
}

/// In microseconds.
fn time(work: &mut dyn FnMut()) -> f64 {
    let start = Instant::now();
    work();
    start.elapsed().as_secs_f64() * 1e6
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["run", folder, out, ..] => {
            let who = named(&arguments[3..])?;
            run(&CHOOSING, &who, &speech(Path::new(folder))?, Path::new(out))
        }
        ["table", out] => {
            // A run can be of some of them only.
            let there = names(Path::new(out))?;
            let mut who = everybody();
            who.retain(|who| there.contains(&who.name()));
            let text = table(&CHOOSING, &who, Path::new(out))?;
            print!("{text}");
            Ok(fs::write(Path::new(out).join("table.md"), text)?)
        }
        ["shown", folder, out, name] => show(Path::new(folder), Path::new(out), name),
        ["cost", folder] => cost(Path::new(folder)),
        _ => {
            Err("run SPEECH OUT [NAME...], table OUT, shown SPEECH OUT NAME, or cost SPEECH".into())
        }
    }
}
