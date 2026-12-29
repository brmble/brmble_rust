//! The measure for echo cancellation has to refuse every planted fault, and the model of Mumble has to work.
//!
//! On synthetic speech and one room, so no number here says how good Mumble is. For that there is
//! `examples/echo.rs`. What the judge does when a number is missing is tested beside it, in
//! `src/echo/measure.rs`.

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod common;

use std::sync::LazyLock;

use brmble_testkit::echo::Fault;
use brmble_testkit::echo::measure::{DELAYS, Judged, Number, Outcome, Row, judge};
use brmble_testkit::echo::mumble::Version;
use brmble_testkit::echo::trial::{Set, Speaker, Who};

const SMALL: Set = Set {
    rooms: &[1],
    delays: &[20],
    games: 1,
    far_from: 0,
    near_from: 0,
};
/// For what cannot be seen at 20 ms alone. A row fails if it fails at one of the delays of the rule.
const ALL: Set = Set {
    delays: &DELAYS,
    ..SMALL
};
const SPEAKERS: usize = 3;

/// Voices that say something else at every moment.
fn speakers() -> Vec<Speaker> {
    let speech = common::speech(75.0);
    let sentence = |from: usize| speech[from..from + 96_000].to_vec();
    (0..SPEAKERS)
        .map(|speaker| {
            (0..15)
                .map(|n| sentence(24_000 * n + 480 * (700 * speaker + 13 * n)))
                .collect()
        })
        .collect()
}

fn numbers(set: &Set, who: Who) -> Vec<Number> {
    let speakers = speakers();
    (0..SPEAKERS)
        .flat_map(|speaker| {
            let numbers = set.numbers(who, &speakers, speaker, |_, _| {});
            numbers.expect("there is enough speech")
        })
        .collect()
}

/// Mumble as it decides, at all delays. More than one test needs it.
static MUMBLE: LazyLock<Vec<Number>> =
    LazyLock::new(|| numbers(&ALL, Who::Mumble(Version::Decides)));

fn small(ours: &[Number]) -> Vec<Judged> {
    judge(&SMALL, SPEAKERS, ours, &MUMBLE)
}

/// The lines of a row that decide. Without ViSQOL, which is not in Rust.
fn of(judged: &[Judged], number: usize) -> Vec<&Judged> {
    judged
        .iter()
        .filter(|judged| judged.row.decides() && judged.row.number() == number)
        .filter(|judged| judged.row != Row::Quality)
        .collect()
}

#[test]
fn the_parts_fit_in_all_versions_and_the_chain_takes_echo_away() {
    let decides = &*MUMBLE;
    let [defaults, filter] = [Version::Defaults, Version::FilterOnly]
        .map(|version| numbers(&SMALL, Who::Mumble(version)));
    for number in decides.iter().chain(&defaults).chain(&filter) {
        assert!(number.value.is_some(), "the parts do not fit: {number:?}");
    }
    let later = |numbers: &[Number]| {
        let mine = numbers
            .iter()
            .filter(|number| number.row == Row::LaterEcho { delay: 20 });
        let values: Vec<f64> = mine.filter_map(|number| number.value).collect();
        values.iter().sum::<f64>() / values.len() as f64
    };
    assert!(
        later(&filter) < -6.0,
        "the filter alone: {}",
        later(&filter)
    );
    // Else the version that decides has no residual suppression, and that is what it is for. It was 2.6 dB
    // here, and 5.4 dB on real speech.
    assert!(
        later(decides) < later(&filter) - 1.0,
        "{} {}",
        later(decides),
        later(&filter)
    );
}

#[test]
fn mumble_is_as_good_as_itself_and_each_fault_fails_its_rows() {
    let (without, mumble) = (small(&numbers(&SMALL, Who::Nothing)), small(&MUMBLE));
    let passes = |judged: &[Judged], row: usize| {
        let lines = of(judged, row);
        !lines.is_empty() && lines.iter().all(|line| line.outcome == Outcome::Passes)
    };
    let fails = |judged: &[Judged], row: usize| {
        of(judged, row)
            .iter()
            .any(|line| line.outcome == Outcome::Fails)
    };
    // Not row 8: with a headset a voice gets weaker in Mumble too.
    for row in [1, 2, 3, 4, 5, 6, 9] {
        assert!(passes(&mumble, row), "row {row}: {mumble:#?}");
    }
    for row in [8, 9] {
        assert!(passes(&without, row), "row {row}: {without:#?}");
    }
    for row in [1, 2, 6] {
        assert!(fails(&without, row), "row {row}: {without:#?}");
    }
    let mut wrong = Vec::new();
    for fault in Fault::ALL {
        // This one has a test of its own.
        if fault == Fault::KeepsOldDelay {
            continue;
        }
        // Twice as much suppression costs what the suppression of Mumble costs by itself, and that is less than
        // the margin at the short delays: +0.8 and +0.7 dB in row 4.
        let set = if fault == Fault::SuppressesTwice {
            &ALL
        } else {
            &SMALL
        };
        let judged = judge(set, SPEAKERS, &numbers(set, Who::Faulty(fault)), &MUMBLE);
        for row in fault.rows() {
            if !fails(&judged, *row) {
                let lines = of(&judged, *row);
                wrong.push(format!("{fault:?} does not fail row {row}: {lines:#?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// In Mumble that fault proves nothing, by the rule.
#[test]
fn ours_passes_the_first_row_and_fails_it_if_it_learns_nothing_there() {
    let row = |who: Who| -> Vec<Outcome> {
        let judged = small(&numbers(&SMALL, who));
        of(&judged, 1).iter().map(|line| line.outcome).collect()
    };
    assert_eq!(row(Who::Ours), [Outcome::Passes]);
    assert_eq!(row(Who::OursFaulty(Fault::LearnsNothing)), [Outcome::Fails]);
}

#[test]
fn a_filter_that_does_not_follow_a_jump_fails_its_row() {
    let judged = |ours: &[Number], mumble: &[Number]| -> Vec<Outcome> {
        let judged = judge(&ALL, SPEAKERS, ours, mumble);
        let jumps = judged.iter().filter(|line| line.row.number() == 7);
        jumps.map(|line| line.outcome).collect()
    };
    assert_eq!(judged(&MUMBLE, &MUMBLE), [Outcome::Passes; 2]);
    let faulty = numbers(&ALL, Who::Faulty(Fault::KeepsOldDelay));
    let outcomes = judged(&faulty, &MUMBLE);
    assert!(outcomes.contains(&Outcome::Fails), "{outcomes:?}");
    // Without knowing how much Mumble takes away before the jump, nobody may judge it.
    let mut less = MUMBLE.clone();
    less.retain(|number| number.row != Row::LaterEcho { delay: 80 });
    assert_eq!(judged(&faulty, &less), [Outcome::Open; 2]);
}

#[test]
fn too_little_speech_is_an_error_and_never_takes_the_next_sentences() {
    let who = Who::Mumble(Version::Decides);
    let few = vec![vec![vec![0.1; 96_000]; 14]; SPEAKERS];
    assert!(SMALL.numbers(who, &few, 0, |_, _| {}).is_err());
    // Sixteen, of which the first fifteen take 15 s.
    let mut short = vec![vec![0.1; 38_400]; 15];
    short.push(vec![0.1; 960_000]);
    assert!(
        SMALL
            .numbers(who, &vec![short; SPEAKERS], 0, |_, _| {})
            .is_err()
    );
}
