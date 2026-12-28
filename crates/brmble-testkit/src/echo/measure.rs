//! The rows of `echo/rule.md`: what is measured, and when a row fails.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use super::piece::{BEGIN, LENGTH, MIDDLE, Piece};
use super::sound::{Draws, FRAME, active, band, frames, power, power_where};
use super::{Parts, RATE, db};

/// The delays of rows 1 to 6, in ms.
pub const DELAYS: [usize; 3] = [20, 80, 200];
/// The near voice against the echo in rows 3, 4 and 5, in dB.
pub const NEAR_TO_ECHO: [i32; 3] = [10, 0, -10];

/// Less than this, and Mumble is no bar for the echo.
const NO_BAR: f64 = 6.0;
/// The longest time after a jump, in seconds.
const NEVER: f64 = 10.0;

/// A thing that is measured. The number is the row of the rule; one row can have several.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Row {
    FirstEcho {
        delay: usize,
    },
    LaterEcho {
        delay: usize,
    },
    NearWeaker {
        to_echo: i32,
        delay: usize,
    },
    /// The same above 150 Hz. It is shown and does not decide: the rule was fixed without it. Mumble has a
    /// high-pass that makes a voice weaker below that, where there is more rumble than speech.
    NearWeakerAbove {
        to_echo: i32,
        delay: usize,
    },
    EchoWhileBoth {
        to_echo: i32,
        delay: usize,
    },
    Jump {
        up: bool,
    },
    Quality,
    /// The same, held against what the microphone picked up in place of the clean voice. It is shown and does
    /// not decide. Against the clean voice the noise of the microphone alone costs more than a point, so that
    /// score rises when a canceller takes noise away.
    QualityToMicrophone,
    Level,
    Treble {
        from: usize,
    },
    Game,
}

impl Row {
    pub fn number(self) -> usize {
        match self {
            Self::FirstEcho { .. } => 1,
            Self::LaterEcho { .. } => 2,
            Self::NearWeaker { to_echo, .. } | Self::NearWeakerAbove { to_echo, .. } => {
                match to_echo {
                    10 => 3,
                    0 => 4,
                    _ => 5,
                }
            }
            Self::EchoWhileBoth { .. } => 6,
            Self::Jump { .. } => 7,
            Self::Quality | Self::QualityToMicrophone | Self::Level | Self::Treble { .. } => 8,
            Self::Game => 9,
        }
    }

    /// If it counts for the verdict.
    pub fn decides(self) -> bool {
        !matches!(
            self,
            Self::NearWeakerAbove { .. } | Self::QualityToMicrophone
        )
    }

    /// The delay, for the rows about echo that is left.
    fn echo_at(self) -> Option<usize> {
        match self {
            Self::FirstEcho { delay }
            | Self::LaterEcho { delay }
            | Self::EchoWhileBoth { delay, .. } => Some(delay),
            _ => None,
        }
    }

    fn at_20_ms(self) -> Self {
        let delay = DELAYS[0];
        match self {
            Self::FirstEcho { .. } => Self::FirstEcho { delay },
            Self::LaterEcho { .. } => Self::LaterEcho { delay },
            Self::EchoWhileBoth { to_echo, .. } => Self::EchoWhileBoth { to_echo, delay },
            other => other,
        }
    }
}

impl fmt::Display for Row {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::FirstEcho { delay } => write!(f, "echo left in the first 2 s, {delay} ms"),
            Self::LaterEcho { delay } => write!(f, "echo left after 5 s, {delay} ms"),
            Self::NearWeaker { to_echo, delay } => {
                write!(
                    f,
                    "near voice weaker by, {to_echo:+} dB to the echo, {delay} ms"
                )
            }
            Self::NearWeakerAbove { to_echo, delay } => {
                write!(
                    f,
                    "*shown:* the same above 150 Hz, {to_echo:+} dB, {delay} ms"
                )
            }
            Self::EchoWhileBoth { to_echo, delay } => {
                write!(f, "echo left while both talk, {to_echo:+} dB, {delay} ms")
            }
            Self::Jump { up: true } => write!(f, "seconds after a jump from 20 to 80 ms"),
            Self::Jump { up: false } => write!(f, "seconds after a jump from 80 to 20 ms"),
            Self::Quality => write!(f, "headset, ViSQOL against no canceller"),
            Self::QualityToMicrophone => {
                write!(f, "*shown:* the same, with the microphone as the example")
            }
            Self::Level => write!(f, "headset, level of the voice"),
            Self::Treble { from } => {
                write!(
                    f,
                    "headset, {} to {} kHz of the voice",
                    from / 1000,
                    treble_end(*from) / 1000
                )
            }
            Self::Game => write!(f, "headset, game sound against the noise"),
        }
    }
}

/// The two parts of the treble in row 8 begin here, in Hz.
pub const TREBLE: [usize; 2] = [8_000, 16_000];

fn treble_end(from: usize) -> usize {
    if from == TREBLE[0] { TREBLE[1] } else { 20_000 }
}

/// A number, the group that it is averaged in (the speaker), and which piece it is from.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Number {
    pub row: Row,
    pub speaker: usize,
    pub place: u64,
    /// Nothing if the parts of the run do not fit.
    pub value: Option<f64>,
}

impl Number {
    /// Not a number if there is none, and then nothing that is made of it is one.
    fn get(&self) -> f64 {
        self.value.unwrap_or(f64::NAN)
    }
}

/// Echo left in this time, in dB of the echo at the microphone. Only where that is active.
fn echo_left(piece: &Piece, parts: &Parts, time: Range<usize>) -> f64 {
    let count = active(&piece.echo);
    db(power_where(&parts.echo, &count, time.clone())) - db(power_where(&piece.echo, &count, time))
}

/// The mean over the active frames of how much weaker the near voice got, in dB.
fn near_weaker(near: &[f32], part: &[f32], count: &[bool], time: Range<usize>) -> f64 {
    let (before, after) = (frames(near), frames(part));
    let used = (time.start / FRAME..time.end / FRAME).filter(|n| count[*n]);
    let lost: Vec<f64> = used
        .map(|n| (db(before[n]) - db(after[n])).clamp(-10.0, 20.0))
        .collect();
    lost.iter().sum::<f64>() / lost.len().max(1) as f64
}

/// Rows 1 to 6, from a piece with this delay and this near voice against the echo.
pub fn with_a_room(piece: &Piece, parts: &Parts, delay: usize, to_echo: i32) -> Vec<(Row, f64)> {
    let both = MIDDLE..LENGTH - RATE / 10;
    let count = active(&piece.voice);
    let weaker = |near: &[f32], part: &[f32]| near_weaker(near, part, &count, both.clone());
    let above = |sound: &[f32]| band(sound, 150.0, 24_000.0);
    let mut found = vec![
        (
            Row::NearWeaker { to_echo, delay },
            weaker(&piece.near, &parts.near),
        ),
        (
            Row::NearWeakerAbove { to_echo, delay },
            weaker(&above(&piece.near), &above(&parts.near)),
        ),
        (
            Row::EchoWhileBoth { to_echo, delay },
            echo_left(piece, parts, both.clone()),
        ),
    ];
    if to_echo == 0 {
        let first = echo_left(piece, parts, BEGIN..BEGIN + 2 * RATE);
        let later = echo_left(piece, parts, BEGIN + 5 * RATE..MIDDLE);
        found.push((Row::FirstEcho { delay }, first));
        found.push((Row::LaterEcho { delay }, later));
    }
    found
}

/// Row 7: how long after the jump the echo is as well gone as before it.
pub fn after_a_jump(piece: &Piece, parts: &Parts, up: bool) -> (Row, f64) {
    let (window, step) = (RATE / 2, RATE / 10);
    let count = active(&piece.echo);
    // A window in which nobody talks says nothing.
    let gone = |start: usize| {
        let used = start / FRAME..(start + window) / FRAME;
        let talks = used.into_iter().any(|n| count[n]);
        talks.then(|| -echo_left(piece, parts, start..start + window))
    };
    let mut before: Vec<f64> = (BEGIN + 5 * RATE..=MIDDLE - window)
        .step_by(step)
        .filter_map(gone)
        .collect();
    before.sort_by(f64::total_cmp);
    let before = before[before.len() / 2];
    let after: Vec<(usize, f64)> = (MIDDLE..=LENGTH - RATE / 10 - window)
        .step_by(step)
        .filter_map(|start| Some((start, gone(start)?)))
        .collect();
    let back = after
        .windows(10)
        .find(|windows| windows.iter().all(|(_, gone)| *gone >= before - 3.0));
    let time = back.map_or(NEVER, |windows| {
        (windows[0].0 + window - MIDDLE) as f64 / RATE as f64
    });
    (Row::Jump { up }, time.min(NEVER))
}

/// Row 8 without ViSQOL: how far the level and the treble of the voice are off, up or down.
pub fn with_a_headset(piece: &Piece, parts: &Parts) -> Vec<(Row, f64)> {
    let count = active(&piece.voice);
    let level = |sound: &[f32]| db(power_where(sound, &count, BEGIN..LENGTH - RATE / 10));
    let mut found = vec![(Row::Level, level(&parts.heard) - level(&piece.near))];
    for from in TREBLE {
        let [heard, near] = [&parts.heard, &piece.near]
            .map(|sound| level(&band(sound, from as f64, treble_end(from) as f64)));
        found.push((Row::Treble { from }, heard - near));
    }
    found
}

/// Row 9: what of the game leaves, against the noise of the microphone, in dB.
pub fn game_left(piece: &Piece, parts: &Parts) -> (Row, f64) {
    let time = BEGIN..LENGTH - RATE / 10;
    let left = db(power(&parts.echo[time.clone()])) - db(power(&piece.near[time]));
    (Row::Game, left)
}

/// Mean and 95% interval over the speakers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    pub mean: f64,
    pub low: f64,
    pub high: f64,
}

/// Averages each speaker, and then draws the speakers again 10,000 times.
pub fn interval(values: &[(usize, f64)]) -> Found {
    let mut speakers: BTreeMap<usize, (f64, u32)> = BTreeMap::new();
    for (speaker, value) in values {
        let (sum, count) = speakers.entry(*speaker).or_default();
        (*sum, *count) = (*sum + value, *count + 1);
    }
    let means: Vec<f64> = speakers
        .values()
        .map(|(sum, count)| sum / f64::from(*count))
        .collect();
    let count = means.len();
    let mut draws = Draws::new(1);
    let mut again: Vec<f64> = (0..10_000)
        .map(|_| {
            (0..count)
                .map(|_| means[draws.below(count as u64) as usize])
                .sum::<f64>()
                / count as f64
        })
        .collect();
    again.sort_by(f64::total_cmp);
    Found {
        mean: means.iter().sum::<f64>() / count as f64,
        low: again[249],
        high: again[9_749],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Passes,
    Fails,
    /// Nothing to compare with, or a run whose parts do not fit.
    Open,
}

/// One line of the table.
#[derive(Debug)]
pub struct Judged {
    pub row: Row,
    pub ours: f64,
    /// Not for rows without a comparison.
    pub mumble: Option<f64>,
    /// What the margin is held against.
    pub found: Found,
    pub margin: f64,
    pub outcome: Outcome,
    pub why: &'static str,
}

fn mean(numbers: &[Number], row: Row) -> f64 {
    let values = numbers
        .iter()
        .filter(|number| number.row == row)
        .map(Number::get);
    let (sum, count) = values.fold((0.0, 0), |(sum, count), value| (sum + value, count + 1));
    sum / f64::from(count)
}

/// The difference of each piece of the one with its counterpart in the other.
fn differences(one: &[Number], row: Row, other: &[Number], other_row: Row) -> Vec<(usize, f64)> {
    let others: BTreeMap<_, _> = other
        .iter()
        .filter(|number| number.row == other_row)
        .map(|number| ((number.speaker, number.place), number.get()))
        .collect();
    one.iter()
        .filter(|number| number.row == row)
        .map(|number| {
            (
                number.speaker,
                number.get() - others[&(number.speaker, number.place)],
            )
        })
        .collect()
}

/// Holds every row that was measured against its margin.
pub fn judge(ours: &[Number], mumble: &[Number]) -> Vec<Judged> {
    let mut rows: Vec<Row> = ours.iter().map(|number| number.row).collect();
    rows.sort();
    rows.dedup();
    let judge = |row| {
        let mut judged = judge_row(ours, mumble, row);
        if judged.found.mean.is_nan() || judged.mumble.is_some_and(f64::is_nan) {
            (judged.outcome, judged.why) = (Outcome::Open, "the parts of a run do not fit");
        }
        judged
    };
    rows.into_iter().map(judge).collect()
}

fn judge_row(ours: &[Number], mumble: &[Number], row: Row) -> Judged {
    let own = || -> Vec<(usize, f64)> {
        let mine = ours.iter().filter(|number| number.row == row);
        mine.map(|number| (number.speaker, number.get())).collect()
    };
    let line = |found: Found, margin: f64, passes: bool, why| Judged {
        row,
        ours: mean(ours, row),
        mumble: mumble
            .iter()
            .any(|number| number.row == row)
            .then(|| mean(mumble, row)),
        found,
        margin,
        outcome: if passes {
            Outcome::Passes
        } else {
            Outcome::Fails
        },
        why,
    };
    let below = |values: &[(usize, f64)], margin: f64, why| {
        let found = interval(values);
        line(found, margin, found.high <= margin, why)
    };
    let within = |margin: f64, why| {
        let found = interval(&own());
        line(
            found,
            margin,
            found.high <= margin && found.low >= -margin,
            why,
        )
    };
    match row {
        Row::Quality | Row::QualityToMicrophone => {
            let found = interval(&own());
            line(found, -0.10, found.low >= -0.10, "against no canceller")
        }
        Row::Level => within(0.5, "against no canceller"),
        Row::Treble { .. } => within(1.0, "against no canceller"),
        Row::Game => below(&own(), -10.0, "against the noise"),
        Row::Jump { .. } => {
            let mut judged = below(&differences(ours, row, mumble, row), 0.5, "against Mumble");
            // Mumble takes too little away before the jump at one of the two delays.
            let bar = |delay| mean(mumble, Row::LaterEcho { delay }) <= -NO_BAR;
            if !(bar(20) && bar(80)) {
                (judged.outcome, judged.why) = (Outcome::Open, "Mumble is no bar");
            }
            judged
        }
        Row::NearWeaker { to_echo, .. } | Row::NearWeakerAbove { to_echo, .. } => {
            let against = below(&differences(ours, row, mumble, row), 1.0, "against Mumble");
            if to_echo != 10 || against.outcome == Outcome::Fails {
                return against;
            }
            let alone = below(&own(), 3.0, "by itself");
            if alone.outcome == Outcome::Fails {
                alone
            } else {
                against
            }
        }
        Row::FirstEcho { .. } | Row::LaterEcho { .. } | Row::EchoWhileBoth { .. } => {
            let delay = row.echo_at().expect("a row about echo");
            if mean(mumble, row) <= -NO_BAR {
                let margin = if matches!(row, Row::LaterEcho { .. }) {
                    1.0
                } else {
                    3.0
                };
                below(
                    &differences(ours, row, mumble, row),
                    margin,
                    "against Mumble",
                )
            } else if delay == DELAYS[0] {
                below(&own(), -NO_BAR, "Mumble is no bar: at least 6 dB")
            } else {
                let near = differences(ours, row, ours, row.at_20_ms());
                below(&near, 3.0, "Mumble is no bar: against ours at 20 ms")
            }
        }
    }
}
