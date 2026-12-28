//! The measure for echo cancellation has to refuse every planted fault, and the model of Mumble has to work.
//!
//! On synthetic speech and one or two rooms, so no number here says how good Mumble is. For that there is
//! `examples/echo.rs`.

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod common;

use std::sync::LazyLock;

use brmble_testkit::echo::Fault;
use brmble_testkit::echo::measure::{Judged, Number, Outcome, Row, judge};
use brmble_testkit::echo::mumble::Version;
use brmble_testkit::echo::trial::{CHOOSING, Set, Speaker, VERDICT, Who};

const SMALL: Set = Set {
    rooms: &[1],
    delays: &[20],
    games: 1,
    far_from: 0,
    near_from: 0,
};

/// Voices that say something else at every moment.
fn speakers() -> Vec<Speaker> {
    let speech = common::speech(75.0);
    let sentence = |from: usize| speech[from..from + 120_000].to_vec();
    (0..3)
        .map(|speaker| {
            (0..9)
                .map(|n| sentence(24_000 * n + 480 * (700 * speaker + 13 * n)))
                .collect()
        })
        .collect()
}

fn numbers(who: Who) -> Vec<Number> {
    let speakers = speakers();
    (0..speakers.len())
        .flat_map(|speaker| SMALL.numbers(who, &speakers, speaker, |_, _| {}))
        .collect()
}

/// Mumble as it decides. More than one test needs it.
static MUMBLE: LazyLock<Vec<Number>> = LazyLock::new(|| numbers(Who::Mumble(Version::Decides)));

fn of(judged: &[Judged], number: usize) -> Vec<&Judged> {
    judged
        .iter()
        .filter(|judged| judged.row.number() == number)
        .collect()
}

#[test]
fn the_parts_fit_in_all_versions_and_the_chain_takes_echo_away() {
    let decides = &*MUMBLE;
    let [defaults, filter] =
        [Version::Defaults, Version::FilterOnly].map(|version| numbers(Who::Mumble(version)));
    for number in decides.iter().chain(&defaults).chain(&filter) {
        assert!(number.value.is_some(), "the parts do not fit: {number:?}");
    }
    let later = |numbers: &[Number]| {
        let mine = numbers
            .iter()
            .filter(|number| matches!(number.row, Row::LaterEcho { .. }));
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
    let nothing = numbers(Who::Nothing);
    let (without, mumble) = (judge(&nothing, &MUMBLE), judge(&MUMBLE, &MUMBLE));
    let passes = |judged: &[Judged], rows: &[usize]| {
        let mut lines = rows.iter().flat_map(|row| of(judged, *row));
        lines.all(|line| line.outcome == Outcome::Passes)
    };
    // By itself Mumble does not have to pass rows 3 and 8, which are not only about the difference with it.
    assert!(passes(&mumble, &[1, 2, 4, 5, 6, 9]), "{mumble:#?}");
    assert!(passes(&without, &[8, 9]), "{without:#?}");
    assert!(!passes(&without, &[1]) && !passes(&without, &[2]) && !passes(&without, &[6]));
    let mut wrong = Vec::new();
    for fault in Fault::ALL {
        // A jump is only judged if Mumble is a bar at 80 ms too, which this small set does not measure.
        if fault == Fault::KeepsOldDelay {
            continue;
        }
        let judged = judge(&numbers(Who::Faulty(fault)), &MUMBLE);
        for row in fault.rows() {
            // In row 3 it has to be the difference, because the other half fails without a fault too.
            let fails = |line: &&Judged| {
                line.outcome == Outcome::Fails && (*row != 3 || line.why == "against Mumble")
            };
            let lines = of(&judged, *row);
            if !lines.iter().any(fails) {
                wrong.push(format!("{fault:?} does not fail row {row}: {lines:#?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_filter_that_does_not_follow_takes_longer_after_a_jump() {
    let time = |numbers: &[Number]| {
        let mine = numbers
            .iter()
            .filter(|number| matches!(number.row, Row::Jump { .. }));
        let values: Vec<f64> = mine.filter_map(|number| number.value).collect();
        assert_eq!(values.len(), 6);
        values.iter().sum::<f64>() / 6.0
    };
    let faulty = numbers(Who::Faulty(Fault::KeepsOldDelay));
    let (follows, keeps) = (time(&MUMBLE), time(&faulty));
    assert!(keeps > follows + 0.5, "{keeps} s and {follows} s");
}

#[test]
fn the_verdict_uses_no_room_no_sentence_and_no_game_of_the_choice() {
    assert!(
        CHOOSING
            .rooms
            .iter()
            .all(|room| !VERDICT.rooms.contains(room))
    );
    assert_eq!((CHOOSING.rooms.len(), VERDICT.rooms.len()), (6, 6));
    // Each piece takes at most 20 s, which is less than 15 sentences.
    let starts = [
        CHOOSING.far_from,
        CHOOSING.near_from,
        VERDICT.far_from,
        VERDICT.near_from,
    ];
    assert_eq!(starts, [0, 15, 30, 45]);
    const { assert!(CHOOSING.games + 10 <= VERDICT.games) };
}
