//! The rows of `echo/rule.md`: what is measured, and when a row fails.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use super::piece::{BEGIN, LENGTH, MIDDLE, Piece};
use super::sound::{Draws, FRAME, active, band, frames, power, power_where};
use super::trial::Set;
use super::{Parts, RATE, db};

/// The delays of rows 1 to 6, in ms.
pub const DELAYS: [usize; 3] = [20, 80, 200];
/// The near voice against the echo in rows 3, 4 and 5, in dB.
pub const NEAR_TO_ECHO: [i32; 3] = [10, 0, -10];

/// Less than this, and Mumble is no bar for the echo.
const NO_BAR: f64 = 6.0;
/// So many windows in a row have to be back after a jump.
const WINDOWS: usize = 10;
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
    /// Above 150 Hz.
    NearWeaker {
        to_echo: i32,
        delay: usize,
    },
    /// The same over all frequencies. It is shown and does not decide. Mumble has a high-pass that makes a voice
    /// weaker below 150 Hz, where there is more rumble than speech.
    NearWeakerOverall {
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
    /// Shown: the time until the echo of another room is as well gone.
    Move,
    /// With a microphone without noise.
    Quality,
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
            Self::NearWeaker { to_echo, .. } | Self::NearWeakerOverall { to_echo, .. } => {
                match to_echo {
                    10 => 3,
                    0 => 4,
                    _ => 5,
                }
            }
            Self::EchoWhileBoth { .. } => 6,
            Self::Jump { .. } | Self::Move => 7,
            Self::Quality | Self::Level | Self::Treble { .. } => 8,
            Self::Game => 9,
        }
    }

    /// If it counts for the verdict.
    pub fn decides(self) -> bool {
        !matches!(self, Self::NearWeakerOverall { .. } | Self::Move)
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
                    "near voice weaker above 150 Hz, {to_echo:+} dB to the echo, {delay} ms"
                )
            }
            Self::NearWeakerOverall { to_echo, delay } => {
                write!(
                    f,
                    "*shown:* the same over all frequencies, {to_echo:+} dB, {delay} ms"
                )
            }
            Self::EchoWhileBoth { to_echo, delay } => {
                write!(f, "echo left while both talk, {to_echo:+} dB, {delay} ms")
            }
            Self::Jump { up: true } => write!(f, "seconds after a jump from 20 to 80 ms"),
            Self::Jump { up: false } => write!(f, "seconds after a jump from 80 to 20 ms"),
            Self::Move => write!(f, "*shown:* seconds after a change of the room"),
            Self::Quality => write!(f, "headset, ViSQOL against no canceller"),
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
    /// Nothing if the parts of the run do not fit, or if it was not finite.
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
    // Not a number if there is no such frame.
    lost.iter().sum::<f64>() / lost.len() as f64
}

/// Rows 1 to 6, from a piece with this delay and this near voice against the echo.
pub fn with_a_room(piece: &Piece, parts: &Parts, delay: usize, to_echo: i32) -> Vec<(Row, f64)> {
    let both = MIDDLE..LENGTH - RATE / 10;
    // Decided before the cut below 150 Hz, so that it is the same for everybody.
    let count = active(&piece.voice);
    let weaker = |near: &[f32], part: &[f32]| near_weaker(near, part, &count, both.clone());
    let above = |sound: &[f32]| band(sound, 150.0, 24_000.0);
    let mut found = vec![
        (
            Row::NearWeakerOverall { to_echo, delay },
            weaker(&piece.near, &parts.near),
        ),
        (
            Row::NearWeaker { to_echo, delay },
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

fn median(values: &mut [f64]) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    let upper = *values.get(middle)?;
    let even = values.len() % 2 == 0;
    Some(if even {
        (values[middle - 1] + upper) / 2.0
    } else {
        upper
    })
}

/// Row 7: how long after the jump the echo is as well gone as before it.
pub fn after_a_jump(piece: &Piece, parts: &Parts, row: Row) -> (Row, f64) {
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
    let Some(before) = median(&mut before) else {
        return (row, f64::NAN);
    };
    let after: Vec<(usize, f64)> = (MIDDLE..=LENGTH - RATE / 10 - window)
        .step_by(step)
        .filter_map(|start| Some((start, gone(start)?)))
        .collect();
    // Too few to be back in: then nobody knows, and that is not the same as never.
    if after.len() < WINDOWS {
        return (row, f64::NAN);
    }
    let back = after
        .windows(WINDOWS)
        .find(|windows| windows.iter().all(|(_, gone)| *gone >= before - 3.0));
    let time = back.map_or(NEVER, |windows| {
        (windows[0].0 + window - MIDDLE) as f64 / RATE as f64
    });
    (row, time.min(NEVER))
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

/// Ours, Mumble and the difference on the same pieces, for what is only shown. Nothing if a number is missing.
pub fn compare(ours: &[Number], mumble: &[Number], row: Row) -> Option<(f64, f64, Found)> {
    let mine = |numbers: &[Number]| -> Vec<Number> {
        let mut mine: Vec<Number> = numbers.iter().copied().filter(|n| n.row == row).collect();
        mine.sort_by_key(|number| (number.speaker, number.place));
        mine
    };
    let (ours, mumble) = (mine(ours), mine(mumble));
    let places = |numbers: &[Number]| -> Vec<(usize, u64)> {
        numbers.iter().map(|n| (n.speaker, n.place)).collect()
    };
    let whole = ours
        .iter()
        .chain(&mumble)
        .all(|number| number.get().is_finite());
    if ours.is_empty() || !whole || places(&ours) != places(&mumble) {
        return None;
    }
    let pairs = ours.iter().zip(&mumble);
    let more: Vec<_> = pairs.map(|(a, b)| (a.speaker, a.get() - b.get())).collect();
    Some((mean(&ours, row), mean(&mumble, row), interval(&more)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Passes,
    Fails,
    /// Mumble is no bar, or a number is missing: then nobody knows, and it is not passed.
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

/// Holds every row of the rule against its margin. What has to be there follows from the set and not from what
/// was found, so a row with anything missing is open.
pub fn judge(set: &Set, speakers: usize, ours: &[Number], mumble: &[Number]) -> Vec<Judged> {
    let rows = set.rows().into_iter();
    rows.map(|row| judge_one(set, speakers, ours, mumble, row))
        .collect()
}

fn judge_one(set: &Set, speakers: usize, ours: &[Number], mumble: &[Number], row: Row) -> Judged {
    // One finite number for each speaker and piece, and nothing else.
    let whole = |numbers: &[Number], row: Row| {
        let places = set.places(row);
        let wanted =
            (0..speakers).flat_map(|speaker| places.iter().map(move |place| (speaker, *place)));
        let mine = numbers.iter().filter(|number| number.row == row);
        let mut found: Vec<_> = mine
            .clone()
            .map(|number| (number.speaker, number.place))
            .collect();
        found.sort_unstable();
        speakers > 0 && mine.clone().all(|number| number.get().is_finite()) && wanted.eq(found)
    };
    let compared = row.number() < 8;
    let mut there = whole(ours, row) && whole(ours, row.at_20_ms());
    there &= !compared || whole(mumble, row);
    if let Row::Jump { .. } = row {
        there &= [20, 80]
            .into_iter()
            .all(|delay| whole(mumble, Row::LaterEcho { delay }));
    }
    if !there {
        let nothing = f64::NAN;
        return Judged {
            row,
            ours: mean(ours, row),
            mumble: None,
            found: Found {
                mean: nothing,
                low: nothing,
                high: nothing,
            },
            margin: nothing,
            outcome: Outcome::Open,
            why: "a number is missing",
        };
    }
    let mut judged = judge_row(ours, mumble, row);
    if !whole(mumble, row) {
        judged.mumble = None;
    }
    let ends = [judged.found.mean, judged.found.low, judged.found.high];
    if !ends.into_iter().all(f64::is_finite) {
        (judged.outcome, judged.why) = (Outcome::Open, "not finite");
    }
    judged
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
        Row::Quality => {
            let found = interval(&own());
            line(found, -0.10, found.low >= -0.10, "against no canceller")
        }
        Row::Level => within(0.5, "against no canceller"),
        Row::Treble { .. } => within(1.0, "against no canceller"),
        Row::Game => below(&own(), -10.0, "against the noise"),
        Row::Jump { .. } | Row::Move => {
            let mut judged = below(&differences(ours, row, mumble, row), 0.5, "against Mumble");
            // Mumble takes too little away before the jump at one of the two delays.
            let bar = |delay| mean(mumble, Row::LaterEcho { delay }) <= -NO_BAR;
            if !(bar(20) && bar(80)) {
                (judged.outcome, judged.why) = (Outcome::Open, "Mumble is no bar");
            }
            judged
        }
        Row::NearWeaker { to_echo, .. } | Row::NearWeakerOverall { to_echo, .. } => {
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

#[cfg(test)]
mod tests {
    use super::super::trial::CHOOSING;
    use super::*;

    const SPEAKERS: usize = 10;

    /// Every number that the rule asks for, made up. Held against itself it passes everything.
    fn all() -> Vec<Number> {
        let value = |row: Row| match row {
            Row::FirstEcho { .. } | Row::LaterEcho { .. } | Row::EchoWhileBoth { .. } => -10.0,
            Row::NearWeaker { .. } | Row::NearWeakerOverall { .. } => 1.0,
            Row::Jump { .. } | Row::Move => 3.0,
            Row::Quality | Row::Level | Row::Treble { .. } => 0.0,
            Row::Game => -30.0,
        };
        let mut numbers = Vec::new();
        for row in CHOOSING.rows() {
            for speaker in 0..SPEAKERS {
                numbers.extend(CHOOSING.places(row).iter().map(|place| Number {
                    row,
                    speaker,
                    place: *place,
                    value: Some(value(row)),
                }));
            }
        }
        numbers
    }

    /// The same with another value for a row.
    fn with(row: Row, value: f64) -> Vec<Number> {
        let mut numbers = all();
        for number in numbers.iter_mut().filter(|number| number.row == row) {
            number.value = Some(value);
        }
        numbers
    }

    fn outcome(ours: &[Number], mumble: &[Number], row: Row) -> Outcome {
        judge_one(&CHOOSING, SPEAKERS, ours, mumble, row).outcome
    }

    #[test]
    fn what_is_whole_passes_and_has_every_row() {
        let judged = judge(&CHOOSING, SPEAKERS, &all(), &all());
        // Three delays with 1, 2 and three levels of 3 to 5, of what is shown and of 6; two jumps, and 8 and 9.
        assert_eq!(judged.len(), 3 * (2 + 3 * 3) + 2 + 5);
        for line in judged {
            assert_eq!(line.outcome, Outcome::Passes, "{line:?}");
        }
    }

    #[test]
    fn a_row_with_one_number_missing_twice_or_broken_is_open() {
        let whole = all();
        type Change = fn(&mut Vec<Number>, usize);
        let changes: [Change; 6] = [
            |numbers, n| {
                numbers.remove(n);
            },
            |numbers, n| numbers.push(numbers[n]),
            |numbers, n| numbers[n].value = None,
            |numbers, n| numbers[n].value = Some(f64::NAN),
            |numbers, n| numbers[n].value = Some(f64::NEG_INFINITY),
            |numbers, n| numbers[n].speaker = SPEAKERS,
        ];
        for row in CHOOSING.rows() {
            let last = whole
                .iter()
                .rposition(|number| number.row == row)
                .expect("it is there");
            for change in changes {
                let mut broken = whole.clone();
                change(&mut broken, last);
                assert_eq!(outcome(&broken, &whole, row), Outcome::Open, "ours, {row}");
                // Rows 8 and 9 are not held against Mumble.
                if row.number() < 8 {
                    assert_eq!(
                        outcome(&whole, &broken, row),
                        Outcome::Open,
                        "Mumble, {row}"
                    );
                }
            }
        }
        assert!(
            judge(&CHOOSING, SPEAKERS, &[], &whole)
                .iter()
                .all(|line| line.outcome == Outcome::Open)
        );
        assert!(
            judge(&CHOOSING, 0, &[], &[])
                .iter()
                .all(|line| line.outcome == Outcome::Open)
        );
    }

    #[test]
    fn a_jump_is_judged_only_if_mumble_takes_echo_away_before_it() {
        for up in [true, false] {
            let row = Row::Jump { up };
            assert_eq!(outcome(&with(row, 3.4), &all(), row), Outcome::Passes);
            assert_eq!(outcome(&with(row, 3.6), &all(), row), Outcome::Fails);
            for delay in [20, 80] {
                let weak = with(Row::LaterEcho { delay }, -5.9);
                assert_eq!(outcome(&all(), &weak, row), Outcome::Open);
            }
        }
    }

    #[test]
    fn where_mumble_is_no_bar_ours_is_held_against_itself() {
        let (near, far) = (Row::FirstEcho { delay: 20 }, Row::FirstEcho { delay: 200 });
        let weak = with(near, -5.9);
        assert_eq!(outcome(&with(near, -5.9), &weak, near), Outcome::Fails);
        assert_eq!(outcome(&with(near, -6.1), &weak, near), Outcome::Passes);
        let weak = with(far, -1.0);
        assert_eq!(outcome(&with(far, -7.1), &weak, far), Outcome::Passes);
        assert_eq!(outcome(&with(far, -6.9), &weak, far), Outcome::Fails);
    }

    #[test]
    fn a_jump_with_nobody_before_or_after_it_gives_no_number() {
        let sound = |talks: Range<usize>| -> Vec<f32> {
            let at = |n: usize| if n % 2 == 0 { 0.1 } else { -0.1 };
            let sound = (0..LENGTH).map(|n| if talks.contains(&n) { at(n) } else { 0.0 });
            sound.collect()
        };
        let time = |talks: Range<usize>| {
            let echo = sound(talks);
            let left: Vec<f32> = echo.iter().map(|x| 0.1 * x).collect();
            let silence = vec![0.0; LENGTH];
            let parts = Parts {
                heard: left.clone(),
                near: silence.clone(),
                echo: left,
                error: 0.0,
            };
            let piece = Piece {
                reference: silence.clone(),
                voice: silence.clone(),
                near: silence,
                echo,
            };
            after_a_jump(&piece, &parts, Row::Move).1
        };
        assert_eq!(time(BEGIN..LENGTH), 0.5);
        assert!(time(BEGIN..MIDDLE).is_nan());
        assert!(time(MIDDLE..LENGTH).is_nan());
    }

    #[test]
    fn a_broken_sound_or_no_voice_gives_no_number() {
        assert!(db(f64::NAN).is_nan());
        assert_eq!(db(0.0), -300.0);
        let sound = vec![0.1; 10 * FRAME];
        let broken = vec![f32::NAN; 10 * FRAME];
        let (nobody, everybody) = ([false; 10], [true; 10]);
        assert!(near_weaker(&sound, &sound, &nobody, 0..10 * FRAME).is_nan());
        assert!(near_weaker(&sound, &broken, &everybody, 0..10 * FRAME).is_nan());
        assert!(power_where(&sound, &nobody, 0..10 * FRAME).is_nan());
        assert_eq!(near_weaker(&sound, &sound, &everybody, 0..10 * FRAME), 0.0);
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [4.0, 1.0, 2.0, 3.0]), Some(2.5));
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), Some(2.0));
    }
}
