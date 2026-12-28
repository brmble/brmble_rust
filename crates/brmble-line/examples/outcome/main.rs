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
    Counting, DISTANCES, ENOUGH_PIECES, Losses, MOST_LEFT_OUT, Suspect, TOO_LATE,
    TOO_LATE_FOR_A_COPY, Way,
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
    let record = Record::parse(&text).and_then(|record| numbers::check(&record).map(|()| record));
    Ok(record.map_err(|error| format!("{}: {error}", path.display()))?)
}

/// The numbers and, only if there is enough to say it, the percentage.
fn share(part: usize, of: usize, pieces: usize) -> String {
    let percent = 100.0 * part as f64 / of as f64;
    match pieces >= ENOUGH_PIECES && of > 0 {
        true => format!("{part} of {of} ({percent:.2}%)"),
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
        let traces = all_traces(&record, &options.suspect);
        println!("\nTraces for the simulator: {}", traces.len());
        for (name, trace) in traces {
            let path = folder.join(format!("{name}.json"));
            std::fs::write(&path, trace.to_json())?;
            println!("Wrote {}", path.display());
        }
    }
    Ok(())
}

/// None if too much is left out. A trace with delays needs delays that count, apart from the losses.
fn all_traces(record: &Record, suspect: &Suspect) -> Vec<(String, brmble_testkit::trace::Trace)> {
    let counted = numbers::counted(record, suspect);
    let mut all = Vec::new();
    for (way, way_name) in [(Way::There, "there"), (Way::Back, "back")] {
        let pieces = numbers::pieces(record, way, suspect);
        for (with, with_name, is_enough) in [
            (With::Losses, "losses", counted.has_losses()),
            (With::Delays, "delays", counted.has_delays()),
        ] {
            let line = record.connection.name();
            let name = format!("line-{}-{line}-{way_name}-{with_name}", record.code);
            let trace = is_enough.then(|| traces::trace(&name, &pieces, with));
            all.extend(trace.flatten().map(|trace| (name, trace)));
        }
    }
    all
}

/// How a measurement can end, in the words of the client. Nothing else of that line in the file is used: its numbers
/// are from before anybody looked at the filter, and anybody can write there.
const ENDS: [&str; 3] = [
    "it is complete",
    "there was no connection for five minutes",
    "the time at the server is over, as planned",
];

fn ended(record: &Record) -> &'static str {
    let Some(said) = &record.end else {
        return "the window was closed";
    };
    let said = said.split(';').next();
    let known = ENDS.into_iter().find(|end| said == Some(*end));
    known.unwrap_or("not in words that we know")
}

/// Everything, as text.
fn outcome(record: &Record, beside: Option<&Record>, suspect: &Suspect) -> String {
    let mut out = vec![
        format!("# Line {}, {}", record.code, record.connection.name()),
        String::new(),
        "This is the way to a rented server, and not to the one that people talk on.".into(),
        String::new(),
    ];
    let counted = numbers::counted(record, suspect);
    out.push(format!(
        "Seconds: {}. Of those the losses of {} count and the delays of {}.",
        counted.all, counted.losses, counted.delays
    ));
    let why = counted
        .why
        .iter()
        .map(|(why, count)| format!(", {why} {count}"));
    out.push(format!(
        "Why others do not, in seconds, sometimes with more than one reason: the filter {}{}.",
        counted.suspect,
        why.collect::<String>()
    ));
    let breaks = record.entries.iter().filter_map(|entry| match entry {
        Entry::Break { length, .. } => Some(*length),
        Entry::Line(_) => None,
    });
    let breaks: Vec<f64> = breaks.collect();
    out.push(format!(
        "Breaks without a connection: {}, together {:.0} s. They are not in any number below.",
        breaks.len(),
        breaks.iter().fold(0.0, |all, length| all + length)
    ));
    out.push(format!("The end: {}.", ended(record)));
    if !counted.has_losses() {
        out.push(format!(
            "\n**There is no outcome, because more than {MOST_LEFT_OUT}% of the seconds do not count or there are none.** \
             This line has to be measured again."
        ));
        return out.join("\n") + "\n";
    }
    if !counted.has_delays() {
        out.push(format!(
            "\n**Nothing here is about what came too late,** because the delays of more than {MOST_LEFT_OUT}% of the \
             seconds do not count."
        ));
    }
    for way in [Way::There, Way::Back] {
        out.push(String::new());
        out.extend(one_way(record, way, suspect, counted.has_delays()));
    }
    if let Some(beside) = beside {
        out.push(String::new());
        out.push(side_by_side(record, beside, suspect));
    }
    out.join("\n") + "\n"
}

fn one_way(record: &Record, way: Way, suspect: &Suspect, has_delays: bool) -> Vec<String> {
    let mut out = vec![match way {
        Way::There => "## To the server".into(),
        Way::Back => {
            "## Back\n\nOnly measured for packets that arrived at the server, so not complete."
                .into()
        }
    }];
    let pieces = numbers::pieces(record, way, suspect);
    out.push("\n**Never came**\n".into());
    out.extend(rows_of(&numbers::losses(&pieces, Counting::OnlyLost)));
    let left_out = numbers::left_out(record, way, suspect);
    let left_out = numbers::losses(&left_out, Counting::OnlyLost);
    if left_out.known > 0 {
        out.push(format!(
            "- Packets lost in the seconds that were left out, as far as anybody knows: {}. That has in it what the \
             server and the filter took away",
            share(left_out.lost, left_out.known, left_out.rows.len())
        ));
    }
    if has_delays {
        let late = numbers::ms(TOO_LATE);
        out.push(format!(
            "\n**Never came, or more than {late:.0} ms late**\n"
        ));
        let losses = numbers::losses(&pieces, Counting::LostOrTooLate);
        out.extend(rows_of(&losses));
        if losses.no_moment > 0 {
            out.push(format!(
                "- {} packets came at a moment that nobody knows, and count as in time",
                losses.no_moment
            ));
        }
        out.push(format!(
            "- A copy is of use if its packet is at most {:.0} ms late",
            numbers::ms(TOO_LATE_FOR_A_COPY)
        ));
        let (usual, before) = numbers::before_losses(&pieces);
        let ms = |value: Option<f64>| value.map_or("not known".into(), |ms| format!("{ms:.1} ms"));
        out.push(format!(
            "\nAbove the lowest delay of 10 s, medians: {} as a rule, and {} in the 200 ms before a loss.",
            ms(usual),
            ms(before)
        ));
    }
    if way == Way::There {
        let on = numbers::copies_on(&pieces);
        let time: f64 = on.iter().fold(0.0, |all, (from, until)| all + until - from);
        out.push(format!(
            "\nWith our rule copies would go on {} times, together {time:.0} s. It only knows what never came.",
            on.len()
        ));
        let one = |(from, until)| format!("- from {from:.0} s, for {:.0} s", until - from);
        out.extend(on.into_iter().map(one));
    }
    out
}

fn rows_of(losses: &Losses) -> Vec<String> {
    let pieces = losses.rows.len();
    if losses.known == 0 {
        return vec!["- Nothing was measured".into()];
    }
    let mut out = vec![
        format!(
            "- Packets lost: {}",
            share(losses.lost, losses.known, pieces)
        ),
        format!(
            "- Separate pieces of loss: {pieces}. In a row: {}",
            rows(losses)
        ),
    ];
    for (distance, (of, came)) in DISTANCES.iter().zip(losses.copies) {
        let ours = match distance {
            2 => ". **This is the one that we use**",
            _ => "",
        };
        out.push(format!(
            "- Of the lost ones, the packet {distance} later was there: {}{ours}",
            share(came, of, pieces)
        ));
    }
    if pieces < ENOUGH_PIECES {
        out.push(format!(
            "- **Too few losses to say:** fewer than {ENOUGH_PIECES} separate pieces"
        ));
    }
    out
}

fn side_by_side(record: &Record, beside: &Record, suspect: &Suspect) -> String {
    let title = format!(
        "## Beside line {}, {}",
        beside.code,
        beside.connection.name()
    );
    if !numbers::counted(beside, suspect).has_losses() {
        return format!(
            "{title}\n\nToo much of that line does not count, so it says nothing here."
        );
    }
    let together = numbers::together(record, beside, suspect);
    format!(
        "{title}\n\nOf {} seconds with a loss to the server, the other line had one too in {} of them, within 2 s. By \
         chance that would be {:.1}. Loss on both is on the side of the server.",
        together.lines, together.both, together.by_chance
    )
}
