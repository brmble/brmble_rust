//! The verdict on our echo canceller, by the rule in `echo/rule.md`. **It opens its rooms once.** Nobody runs
//! this before somebody else has read it, and every setting is fixed before.
//!
//! ```text
//! cargo run --release -p brmble-testkit --example echo_verdict -- open SPEECH OUT
//! uv run --project harness --extra metrics python crates/brmble-testkit/echo/score.py OUT/results
//! cargo run --release -p brmble-testkit --example echo_verdict -- close OUT
//! ```
//!
//! In the root of the repository, on a commit that is in `origin/main`. `open` first writes
//! `crates/brmble-testkit/echo/verdict.md`, with the commit, the settings, the speech and the machine, and only
//! then makes a sound. If that file is anywhere, it does nothing: in this folder or another worktree, or in the
//! history of any branch here or of `origin`. Then the rooms were opened, also if the run stopped halfway.
//!
//! `close` puts the table under it, or that the run broke off, which is no outcome. It does nothing if the results
//! are of another opening, or if the code is not the same any more. The file goes into the repository right after
//! `open`, and once more after `close`, whatever it says.
//!
//! All of it runs on one machine. Opus gives other bytes on an AMD than on an Intel processor.

mod echo_shared;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Command;

use brmble_testkit::echo::measure::DELAYS;
use brmble_testkit::echo::mumble::Version;
use brmble_testkit::echo::ours;
use brmble_testkit::echo::trial::{Set, Speaker, Who};
use echo_shared::{Result, run, speech, table};
use ring::digest::{Context, SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};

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
/// In the folder of the results: which opening they are of.
const OPENING: &str = "opening.txt";
/// And whether every run came to its end.
const COMPLETE: &str = "complete.txt";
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

const BROKE_OFF: &str = "\n**The run broke off.** The rooms were open, and this is no outcome.\n";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Of every sample of every sentence, in order, with how long each is.
fn hash_of(speakers: &[Speaker]) -> String {
    let mut all = Context::new(&SHA256);
    for speaker in speakers {
        all.update(&(speaker.len() as u64).to_le_bytes());
        for sentence in speaker {
            all.update(&(sentence.len() as u64).to_le_bytes());
            sentence.iter().for_each(|x| all.update(&x.to_le_bytes()));
        }
    }
    hex(all.finish().as_ref())
}

fn processor() -> String {
    // Windows says it in its environment, and Linux in a file.
    std::env::var("PROCESSOR_IDENTIFIER")
        .ok()
        .or_else(|| {
            let all = fs::read_to_string("/proc/cpuinfo").ok()?;
            let line = all.lines().find(|line| line.starts_with("model name"))?;
            Some(line.split_once(':')?.1.trim().to_owned())
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Stops if the rooms were opened before, as far as anybody can know here.
fn never_opened() -> Result<()> {
    git(&["fetch", "--quiet", "--prune", "origin"])?;
    let mut places = vec![git(&["log", "--all", "--format=%H", "--", TRACE])?];
    let worktrees = git(&["worktree", "list", "--porcelain"])?;
    let folders = worktrees
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "));
    places.extend(
        folders
            .filter(|folder| Path::new(folder).join(TRACE).exists())
            .map(str::to_owned),
    );
    places.retain(|place| !place.is_empty());
    if !places.is_empty() {
        return Err(format!("the rooms were opened before: {places:?}").into());
    }
    Ok(())
}

fn open(folder: &Path, out: &Path) -> Result<()> {
    if !Path::new(RULE).exists() {
        return Err("run this in the root of the repository".into());
    }
    if !git(&["status", "--porcelain"])?.is_empty() {
        return Err("something is not committed, so the commit would not say what ran".into());
    }
    never_opened()?;
    git(&["merge-base", "--is-ancestor", "HEAD", "origin/main"])
        .map_err(|_| "this commit is not in origin/main")?;
    // Everything else that can go wrong before the rooms are open.
    let speakers = speech(folder)?;
    let (commit, rule) = (git(&["rev-parse", "HEAD"])?, git(&["hash-object", RULE])?);
    let compiler = Command::new("rustc").arg("--version").output()?;
    let program = digest(&SHA256, &fs::read(std::env::current_exe()?)?);
    let mut number = [0; 16];
    SystemRandom::new()
        .fill(&mut number)
        .map_err(|_| "no random number")?;
    let opening = format!("{commit} {}", hex(&number));
    if out.exists() {
        return Err("the folder for the results is there already".into());
    }
    fs::create_dir_all(out)?;
    fs::write(out.join(OPENING), &opening)?;
    let mut trace = fs::File::create_new(TRACE).map_err(|error| {
        format!("the rooms were opened before, or the trace cannot be written: {error}")
    })?;
    writeln!(
        trace,
        "# Echo cancellation: the verdict\n\n\
         Written by `examples/echo_verdict.rs`, before it made its first sound.\n\n\
         - Commit, and the number of this opening: `{opening}`\n\
         - The rule, as git names that file: `{rule}`\n\
         - Rooms: {:?}\n\
         - Speech, SHA-256 of all samples: `{}`\n\
         - Compiler: {}\n\
         - Program, SHA-256: `{}`\n\
         - Processor: {}, {}\n\n\
         ## The settings\n\n```text\n{:#?}\n```",
        VERDICT.rooms,
        hash_of(&speakers),
        String::from_utf8(compiler.stdout)?.trim(),
        hex(program.as_ref()),
        processor(),
        std::env::consts::OS,
        ours::settings(),
    )?;
    trace.sync_all()?;
    if let Err(error) = run(&VERDICT, &everybody(), &speakers, &out.join("results")) {
        write!(trace, "{TABLE}{BROKE_OFF}")?;
        return Err(error);
    }
    Ok(fs::write(out.join(COMPLETE), &opening)?)
}

fn close(out: &Path) -> Result<()> {
    let trace = fs::read_to_string(TRACE)?;
    if trace.contains(TABLE) {
        return Err("the table is there already".into());
    }
    let opening = fs::read_to_string(out.join(OPENING))?;
    if !trace.contains(&format!("`{opening}`")) {
        return Err("these results are not of the opening in the trace".into());
    }
    // Only the trace may have changed since then, in a commit or not.
    let commit = opening
        .split(' ')
        .next()
        .ok_or("the opening has no commit")?;
    let changed = git(&["diff", "--name-only", commit])?;
    let new = git(&["ls-files", "--others", "--exclude-standard"])?;
    if changed.lines().chain(new.lines()).any(|file| file != TRACE) {
        return Err("the code is not the same as at the opening".into());
    }
    let results = out.join("results");
    let complete = fs::read_to_string(out.join(COMPLETE)).is_ok_and(|text| text == opening);
    if !complete {
        let mut trace = fs::OpenOptions::new().append(true).open(TRACE)?;
        write!(trace, "{TABLE}{BROKE_OFF}")?;
        return Err("the run broke off, and that is what the trace says now".into());
    }
    if !results.join("visqol.jsonl").exists() {
        return Err("ViSQOL is missing: run echo/score.py first".into());
    }
    let text = table(&VERDICT, &everybody(), &results)?;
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
