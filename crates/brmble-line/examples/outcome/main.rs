//! What a file of the line test says, and traces of it for the simulator. See the README of `brmble-line`.
//!
//! ```console
//! $ cargo run --release -p brmble-line --example outcome -- line-test-3.txt --beside line-test-4.txt --suspect none
//! ```

mod numbers;
#[cfg(test)]
mod tests;
mod traces;

use std::error::Error;
use std::path::{Path, PathBuf};

use brmble_line::record::{Entry, Record};

use numbers::{
    Counting, DISTANCES, ENOUGH_PIECES, Losses, Suspect, TOO_LATE, TOO_LATE_FOR_A_COPY, Way,
};
use traces::With;

const HELP: &str = "\
What a file of the line test says.

  outcome FILE --suspect HH:MM|none
      --suspect HH:MM    a minute (UTC) in which the counter of the filter at the server went up.
                         It does not count. Once for each minute, or 'none' if there was none.
                         There is no outcome without this, because it looks like loss of the line
      --beside FILE      the file of the cable client that ran at the same time
      --traces FOLDER    write traces for the simulator there. They are not to be published";

struct Options {
    file: PathBuf,
    beside: Option<PathBuf>,
    suspect: Suspect,
    traces: Option<PathBuf>,
}

fn minute(text: &str) -> Option<u32> {
    let (hours, minutes) = text.split_once(':')?;
    let (hours, minutes): (u32, u32) = (hours.parse().ok()?, minutes.parse().ok()?);
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

fn options() -> Result<Option<Options>, Box<dyn Error>> {
    use lexopt::prelude::*;

    let (mut file, mut beside, mut traces) = (None, None, None);
    let mut suspect = Vec::new();
    let mut arguments = lexopt::Parser::from_env();
    while let Some(argument) = arguments.next()? {
        match argument {
            Value(path) if file.is_none() => file = Some(path.into()),
            Long("beside") => beside = Some(arguments.value()?.into()),
            Long("traces") => traces = Some(arguments.value()?.into()),
            Long("suspect") => suspect.push(arguments.value()?.string()?),
            Long("help") | Short('h') => return Ok(None),
            other => return Err(other.unexpected().into()),
        }
    }
    let file = file.ok_or("it needs a file, see --help")?;
    Ok(Some(Options {
        file,
        beside,
        suspect: suspects(&suspect)?,
        traces,
    }))
}

/// Somebody has to have looked at the counter of the filter, also if there is nothing to say about it.
fn suspects(words: &[String]) -> Result<Suspect, &'static str> {
    match words {
        [] => Err(
            "it needs --suspect for each minute in which the counter of the filter went up, or --suspect none",
        ),
        [none] if none == "none" => Ok(Suspect::new()),
        times => {
            let times = times.iter().map(|time| minute(time));
            let times: Option<Suspect> = times.collect();
            times.ok_or("--suspect is a time such as 19:43, or only 'none'")
        }
    }
}

fn read(path: &Path) -> Result<Record, Box<dyn Error>> {
    let text = std::fs::read_to_string(path)?;
    Ok(Record::parse(&text).map_err(|error| format!("{}: {error}", path.display()))?)
}

fn percent(part: usize, of: usize) -> String {
    format!("{:.2}%", 100.0 * part as f64 / of.max(1) as f64)
}

/// The numbers and, only if there is enough to say it, the percentage.
fn share(part: usize, of: usize, pieces: usize) -> String {
    match pieces >= ENOUGH_PIECES {
        true => format!("{part} of {of} ({})", percent(part, of)),
        false => format!("{part} of {of}"),
    }
}

fn rows(losses: &Losses) -> String {
    let count = |from: usize, to: usize| {
        let rows = losses.rows.iter();
        rows.filter(|row| (from..=to).contains(*row)).count()
    };
    let longest = losses.rows.last().copied().unwrap_or_default();
    format!(
        "1: {}, 2: {}, 3: {}, 4: {}, 5-9: {}, 10 or more: {}. The longest is {longest}",
        count(1, 1),
        count(2, 2),
        count(3, 3),
        count(4, 4),
        count(5, 9),
        count(10, usize::MAX)
    )
}

fn main() -> Result<(), Box<dyn Error>> {
    let Some(options) = options()? else {
        println!("{HELP}");
        return Ok(());
    };
    let record = read(&options.file)?;
    let beside = options.beside.as_deref().map(read).transpose()?;
    print!("{}", outcome(&record, beside.as_ref(), &options.suspect));
    if let Some(folder) = &options.traces {
        std::fs::create_dir_all(folder)?;
        for (name, trace) in all_traces(&record, &options.suspect) {
            let path = folder.join(format!("{name}.json"));
            std::fs::write(&path, trace.to_json())?;
            println!("Wrote {}", path.display());
        }
    }
    Ok(())
}

fn all_traces(record: &Record, suspect: &Suspect) -> Vec<(String, brmble_testkit::trace::Trace)> {
    let mut all = Vec::new();
    for (way, way_name) in [(Way::There, "there"), (Way::Back, "back")] {
        let pieces = numbers::pieces(record, way, suspect);
        for (with, with_name) in [(With::Losses, "losses"), (With::Delays, "delays")] {
            let line = record.connection.name();
            let name = format!("line-{}-{line}-{way_name}-{with_name}", record.code);
            all.extend(traces::trace(&name, &pieces, with).map(|trace| (name, trace)));
        }
    }
    all
}

/// Everything, as text.
fn outcome(record: &Record, beside: Option<&Record>, suspect: &Suspect) -> String {
    let mut out = String::new();
    let mut say = |line: String| {
        out += &line;
        out.push('\n');
    };
    let counted = numbers::counted(record, suspect);
    let breaks = record.entries.iter().filter_map(|entry| match entry {
        Entry::Break { length, .. } => Some(*length),
        Entry::Line(_) => None,
    });
    let breaks: Vec<f64> = breaks.collect();
    say(format!(
        "# Line {}, {}",
        record.code,
        record.connection.name()
    ));
    say(String::new());
    say("This is the way to a rented server, and not to the one that people talk on.".into());
    say(String::new());
    say(format!(
        "Seconds: {}. Of those the losses of {} count and the delays of {}. The filter took packets away in {}.",
        counted.all, counted.losses, counted.delays, counted.suspect
    ));
    if counted.losses * 100 < counted.all * 99 {
        say("**More than 1% does not count, so this line has to be measured again.**".into());
    }
    say(format!(
        "Breaks without a connection: {}, together {:.0} s. They are not in any number below.",
        breaks.len(),
        breaks.iter().fold(0.0, |all, length| all + length)
    ));
    say(format!(
        "The end: {}.",
        record.end.as_deref().unwrap_or("the window was closed")
    ));
    for way in [Way::There, Way::Back] {
        say(String::new());
        say(match way {
            Way::There => "## To the server".into(),
            Way::Back => {
                "## Back\n\nOnly measured for packets that arrived at the server, so not complete."
                    .into()
            }
        });
        let pieces = numbers::pieces(record, way, suspect);
        for counting in [Counting::OnlyLost, Counting::LostOrTooLate] {
            let losses = numbers::losses(&pieces, counting);
            say(String::new());
            say(match counting {
                Counting::OnlyLost => "**Never came**".into(),
                Counting::LostOrTooLate => {
                    format!("**Never came, or more than {TOO_LATE:.0} ms late**")
                }
            });
            say(String::new());
            let known = losses.known;
            say(format!(
                "- Lost: {} of {known} packets ({})",
                losses.lost,
                percent(losses.lost, known)
            ));
            if counting == Counting::LostOrTooLate && losses.no_moment > 0 {
                say(format!(
                    "- {} packets came at a moment that nobody knows, and count as in time",
                    losses.no_moment
                ));
            }
            say(format!(
                "- Separate pieces of loss: {}. In a row: {}",
                losses.rows.len(),
                rows(&losses)
            ));
            for (distance, (of, came)) in DISTANCES.iter().zip(losses.copies) {
                let ours = if *distance == 2 {
                    ". **This is the one that we use**"
                } else {
                    ""
                };
                say(format!(
                    "- Of the lost ones, the packet {distance} later was there: {}{ours}",
                    share(came, of, losses.rows.len())
                ));
            }
            if losses.rows.len() < ENOUGH_PIECES {
                say(format!(
                    "- **Too few losses to say:** fewer than {ENOUGH_PIECES} separate pieces"
                ));
            }
        }
        let (usual, before) = numbers::before_losses(&pieces);
        let ms = |value: Option<f64>| value.map_or("not known".into(), |ms| format!("{ms:.1} ms"));
        say(String::new());
        say(format!(
            "Above the lowest delay of 10 s, medians: {} as a rule, and {} in the 200 ms before a loss.",
            ms(usual),
            ms(before)
        ));
        if way == Way::There {
            let on = numbers::copies_on(&pieces);
            let time: f64 = on.iter().fold(0.0, |all, (from, until)| all + until - from);
            say(format!(
                "With our rule copies would go on {} times, together {time:.0} s:",
                on.len()
            ));
            for (from, until) in on {
                say(format!("- from {from:.0} s, for {:.0} s", until - from));
            }
        }
    }
    say(String::new());
    say(format!(
        "A copy is of use if its packet is at most {TOO_LATE_FOR_A_COPY:.0} ms late. The rule only knows what never came."
    ));
    if let Some(beside) = beside {
        let together = numbers::together(record, beside, suspect);
        say(String::new());
        say(format!(
            "## Beside line {}, {}\n\nOf {} seconds with a loss to the server, the other line had one too in {} of them, within 2 s. By chance that would be {:.1}. Loss on both is on the side of the server.",
            beside.code,
            beside.connection.name(),
            together.lines,
            together.both,
            together.by_chance
        ));
    }
    out
}
