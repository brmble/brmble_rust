//! The verdict on our echo canceller, by the rule in `echo/rule.md`. **It opens its rooms once.** Nobody runs
//! this before somebody else has read it, and every setting is fixed before.
//!
//! ```text
//! cargo run --release -p brmble-testkit --example echo_verdict -- open SPEECH OUT
//! uv run --project harness --extra metrics python crates/brmble-testkit/echo/score.py OUT
//! cargo run --release -p brmble-testkit --example echo_verdict -- close OUT
//! ```
//!
//! In the root of the repository. `open` first writes `crates/brmble-testkit/echo/verdict.md`, with the commit
//! and the settings, and only then makes a sound. If that file is there, it does nothing: the rooms were opened,
//! also if the run stopped halfway. `close` puts the table under it. The file goes into the repository, whatever
//! it says.

mod echo_shared;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Command;

use brmble_testkit::echo::measure::DELAYS;
use brmble_testkit::echo::mumble::Version;
use brmble_testkit::echo::ours;
use brmble_testkit::echo::trial::{Set, Who};
use echo_shared::{Result, run, speech, table};

/// Nowhere else, so that nothing else can open these rooms.
const VERDICT: Set = Set {
    rooms: &[101, 102, 103, 104, 105, 106],
    delays: &DELAYS,
    games: 101,
    far_from: 30,
    near_from: 45,
};
const TRACE: &str = "crates/brmble-testkit/echo/verdict.md";
const RULE: &str = "crates/brmble-testkit/echo/rule.md";
const TABLE: &str = "\n## The table\n";

/// Ours is judged. The other two versions of Mumble are shown.
fn everybody() -> [Who; 4] {
    [
        Who::Ours,
        Who::Mumble(Version::Decides),
        Who::Mumble(Version::Defaults),
        Who::Mumble(Version::FilterOnly),
    ]
}

fn git(arguments: &[&str]) -> Result<String> {
    let output = Command::new("git").args(arguments).output()?;
    if !output.status.success() {
        return Err(format!("git {arguments:?} failed").into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn open(folder: &Path, out: &Path) -> Result<()> {
    if !Path::new(RULE).exists() {
        return Err("run this in the root of the repository".into());
    }
    if !git(&["status", "--porcelain"])?.is_empty() {
        return Err("something is not committed, so the commit would not say what ran".into());
    }
    // Everything that can go wrong before the rooms are open.
    let speakers = speech(folder)?;
    if out.exists() {
        return Err("the folder for the results is there already".into());
    }
    let (commit, rule) = (git(&["rev-parse", "HEAD"])?, git(&["hash-object", RULE])?);
    let mut trace = fs::File::create_new(TRACE).map_err(|error| {
        format!("the rooms were opened before, or the trace cannot be written: {error}")
    })?;
    writeln!(
        trace,
        "# Echo cancellation: the verdict\n\nWritten by `examples/echo_verdict.rs`, before it made its first sound.\n\n\
         - Commit: `{commit}`\n- The rule, as git names that file: `{rule}`\n- Rooms: {:?}\n\n\
         ## The settings\n\n```text\n{:#?}\n```",
        VERDICT.rooms,
        ours::settings(),
    )?;
    trace.sync_all()?;
    run(&VERDICT, &everybody(), &speakers, out)
}

fn close(out: &Path) -> Result<()> {
    if fs::read_to_string(TRACE)?.contains(TABLE) {
        return Err("the table is there already".into());
    }
    if !out.join("visqol.jsonl").exists() {
        return Err("ViSQOL is missing: run echo/score.py first".into());
    }
    let text = table(&VERDICT, &everybody(), out)?;
    print!("{text}");
    let mut trace = fs::OpenOptions::new().append(true).open(TRACE)?;
    Ok(write!(trace, "{TABLE}{text}")?)
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["open", folder, out] => open(Path::new(folder), Path::new(out)),
        ["close", out] => close(Path::new(out)),
        _ => Err("open SPEECH OUT, or close OUT".into()),
    }
}
