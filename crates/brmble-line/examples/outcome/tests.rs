//! Lines that are made up, of which every number is known.

use brmble_line::record::{Connection, LINE, Line, Why};
use brmble_testkit::trace::Trace;

use super::*;
use crate::numbers::{Fate, before_losses, copies_on, counted, losses, pieces, together};
use brmble_line::record::Mark;

/// A file of so many seconds. `there` says how late each packet was, and `None` is lost.
fn record(seconds: usize, there: impl Fn(usize) -> Option<u16>) -> Record {
    let line = |second: usize| {
        let mut line = Line {
            at: second as f64,
            why: Why::default(),
            late: 0.1,
            base: [-250.0, 270.0],
            there: [Mark::Lost; LINE],
            back: [Mark::NoAnswer; LINE],
        };
        for i in 0..LINE {
            if let Some(ms) = there(second * LINE + i) {
                (line.there[i], line.back[i]) = (Mark::After(ms), Mark::After(3));
            }
        }
        Entry::Line(Box::new(line))
    };
    Record {
        code: 3,
        connection: Connection::Wifi,
        began: 19 * 3600 + 59,
        entries: (0..seconds).map(line).collect(),
        end: None,
    }
}

fn why(record: &mut Record, second: usize) -> &mut Why {
    match &mut record.entries[second] {
        Entry::Line(line) => &mut line.why,
        Entry::Break { .. } => panic!(),
    }
}

fn there(record: &Record) -> Vec<numbers::Piece> {
    pieces(record, Way::There, &Suspect::new())
}

#[test]
fn it_counts_losses_rows_and_what_came_afterwards() {
    // Each second: one alone at 10, two at 30, five at 50.
    let is_lost = |n: usize| matches!(n % 100, 10 | 30 | 31 | 50..55);
    let record = record(20, |n| (!is_lost(n)).then_some(2));
    let losses = losses(&there(&record), Counting::OnlyLost);
    assert_eq!((losses.known, losses.lost), (2_000, 160));
    assert_eq!(losses.rows.len(), 60);
    assert_eq!(losses.rows.iter().filter(|row| **row == 5).count(), 20);
    // One later: 10, 31 and 54. Two later: 10, 30, 31, 53 and 54. And so on.
    let came: Vec<usize> = losses.copies.iter().map(|(_, came)| *came / 20).collect();
    assert_eq!(came, [3, 5, 6, 7]);
    assert!(losses.copies.iter().all(|(of, _)| *of == 160));
    // The way back is only known for what arrived, and nothing got lost there.
    let back = numbers::losses(
        &pieces(&record, Way::Back, &Suspect::new()),
        Counting::OnlyLost,
    );
    assert_eq!((back.known, back.lost), (1_840, 0));
}

#[test]
fn what_comes_too_late_is_lost_and_so_is_its_copy() {
    // 31 ms is in time for itself, and 11 ms for a copy.
    let late = |n: usize| match n % 100 {
        10 => Some(31),
        20 => Some(32),
        22 => Some(11),
        30 => Some(32),
        32 => Some(12),
        40 => None,
        _ => Some(0),
    };
    let record = record(60, late);
    let only_lost = losses(&there(&record), Counting::OnlyLost);
    assert_eq!((only_lost.lost, only_lost.copies[1]), (60, (60, 60)));
    let all = losses(&there(&record), Counting::LostOrTooLate);
    assert_eq!((all.lost, all.copies[1]), (180, (180, 120)));
}

/// Its answer got lost. It did come, and it says nothing about delays.
#[test]
fn a_packet_without_a_moment_came() {
    let mut record = record(10, |n| (n % 100 != 9).then_some(2));
    for entry in &mut record.entries {
        if let Entry::Line(line) = entry {
            (line.there[11], line.back[11]) = (Mark::Came, Mark::Lost);
        }
    }
    let came = losses(&there(&record), Counting::LostOrTooLate);
    assert_eq!((came.known, came.lost, came.no_moment), (1_000, 10, 10));
    assert_eq!(came.copies[1], (10, 10));
    let back = losses(
        &pieces(&record, Way::Back, &Suspect::new()),
        Counting::OnlyLost,
    );
    assert_eq!((back.known, back.lost), (990, 10));
}

/// The lowest delay is that of the last 10 s only, so a route that gets longer is late for 10 s and not for ever.
#[test]
fn late_is_above_the_lowest_of_ten_seconds() {
    let record = record(40, |n| Some(if n < 2_000 { 0 } else { 40 }));
    let late = losses(&there(&record), Counting::LostOrTooLate);
    assert_eq!((late.known, late.lost), (4_000, 999));
}

#[test]
fn there_is_no_outcome_without_the_counter_of_the_filter() {
    let words =
        |words: &[&str]| suspects(&words.iter().map(ToString::to_string).collect::<Vec<_>>());
    assert!(words(&[]).is_err());
    assert_eq!(words(&["none"]), Ok(Suspect::new()));
    let two = Suspect::from([19 * 60 + 43, 0]);
    assert_eq!(words(&["19:43", "00:00"]), Ok(two));
    for wrong in [&["19:43", "none"][..], &["none", "none"], &["24:00"], &[""]] {
        assert!(words(wrong).is_err(), "{wrong:?}");
    }
}

/// What was held back for 10 s was sent in the minute before.
#[test]
fn a_minute_of_the_filter_begins_earlier() {
    let record = record(200, |_| Some(1));
    // From 19:00:59 on, so 19:02 begins after 61 s and ends after 121 s.
    let suspect = Suspect::from([19 * 60 + 2]);
    let pieces = pieces(&record, Way::There, &suspect);
    let known: Vec<bool> = pieces[0]
        .fates
        .chunks(LINE)
        .map(|fates| fates[0] != Fate::Unknown)
        .collect();
    let left_out: Vec<usize> = (0..200).filter(|n| !known[*n]).collect();
    assert_eq!((left_out[0], left_out.last()), (49, Some(&121)));
    assert_eq!(left_out.len(), 73);
}

#[test]
fn what_was_our_fault_does_not_count() {
    let mut record = record(100, |n| (n % 50 != 0).then_some(1));
    why(&mut record, 10).server_dropped = true;
    why(&mut record, 11).client_late = true;
    // The file began at 19:00:59, and the clock is known to a second, so this is second 0 to 62.
    let suspect = Suspect::from([19 * 60 + 1]);
    let all = counted(&record, &Suspect::new());
    assert_eq!(
        (all.all, all.losses, all.delays, all.suspect),
        (100, 99, 98, 0)
    );
    assert_eq!(counted(&record, &suspect).suspect, 62);
    let counting = |suspect: &Suspect, counting| {
        let losses = losses(&pieces(&record, Way::There, suspect), counting);
        (losses.known, losses.lost)
    };
    assert_eq!(counting(&Suspect::new(), Counting::OnlyLost), (9_900, 198));
    // Seconds without delays that count say nothing about what came too late, also not about their losses.
    assert_eq!(
        counting(&Suspect::new(), Counting::LostOrTooLate),
        (9_800, 196)
    );
    assert_eq!(counting(&suspect, Counting::OnlyLost), (3_800, 76));
    let text = outcome(&record, None, &suspect);
    assert!(text.contains("has to be measured again"), "{text}");
}

#[test]
fn the_rule_goes_on_and_off_as_in_a_call() {
    // 10% from 60 s to 120 s.
    let is_lost = |n: usize| (6_000..12_000).contains(&n) && n.is_multiple_of(10);
    let on = copies_on(&there(&record(300, |n| (!is_lost(n)).then_some(1))));
    assert_eq!(on.len(), 1);
    let (from, until) = on[0];
    // On at the first answer with a whole piece in it, off after three calm ones.
    assert!((60.0..=70.0).contains(&from), "{from}");
    assert!((132.0..=140.0).contains(&until), "{until}");
    // 2% is never enough.
    assert!(copies_on(&there(&record(300, |n| (n % 50 != 0).then_some(1)))).is_empty());
}

#[test]
fn a_full_queue_shows_before_a_loss() {
    // The delay goes up to 40 ms in 20 packets, and then one gets lost.
    let queue = |n: usize| match n % 1_000 {
        500..520 => Some(2 * (n % 1_000 - 499) as u16),
        520 => None,
        _ => Some(0),
    };
    let (usual, before) = before_losses(&there(&record(60, queue)));
    assert_eq!((usual, before), (Some(0.0), Some(21.0)));
}

#[test]
fn loss_on_both_lines_at_once_is_seen() {
    let ours = record(1_000, |n| (n % 10_000 != 0).then_some(1));
    let mut same = ours.clone();
    // It began a minute later, by the same clock.
    same.began += 60;
    same.entries.drain(..60);
    for (second, entry) in same.entries.iter_mut().enumerate() {
        if let Entry::Line(line) = entry {
            line.at = second as f64;
        }
    }
    let found = together(&ours, &same, &Suspect::new());
    assert_eq!((found.lines, found.both), (9, 9));
    assert!(found.by_chance < 0.5, "{found:?}");
    let other = record(1_000, |n| (n % 10_000 != 5_000).then_some(1));
    assert_eq!(together(&ours, &other, &Suspect::new()).both, 0);
}

/// Each packet of a call meets what the one with its number met.
#[test]
fn a_trace_has_the_losses_and_the_delays() {
    let mut record = record(70, |n| match n % 100 {
        7 => None,
        8 => Some(40),
        _ => Some(5),
    });
    why(&mut record, 3).server_limited = true;
    record.entries.insert(
        20,
        Entry::Break {
            at: 20.0,
            length: 100.0,
        },
    );
    let pieces = there(&record);
    for with in [With::Losses, With::Delays] {
        let trace = traces::trace("t", &pieces, with).unwrap();
        // It is one that the simulator takes, without the second that does not count.
        assert_eq!(Trace::parse(&trace.to_json()).unwrap(), trace);
        assert_eq!((trace.duration_ms, trace.keep_order), (69_000, false));
        let at = |n: u64| {
            let mut periods = trace.periods.iter();
            let period = periods.find(|period| {
                (period.start_ms..period.start_ms + period.duration_ms).contains(&n)
            });
            period.map_or((0.0, 0.0), |period| (period.loss, period.delay_ms))
        };
        for second in 0..69 {
            let late = if with == With::Delays { 35.0 } else { 0.0 };
            assert_eq!(at(second * 1_000 + 65), (0.0, 0.0));
            assert_eq!(at(second * 1_000 + 70), (1.0, 0.0));
            assert_eq!(at(second * 1_000 + 80), (0.0, late));
            assert_eq!(at(second * 1_000 + 90), (0.0, 0.0));
        }
    }
    assert_eq!(all_traces(&record, &Suspect::new()).len(), 4);
}

/// Two clocks that do not run equally fast, by 0.2 s in an hour, are no delay.
#[test]
fn the_clocks_are_no_delay() {
    let mut record = record(3_600, |_| Some(0));
    for (second, entry) in record.entries.iter_mut().enumerate() {
        if let Entry::Line(line) = entry {
            line.base[0] += second as f64 * 200.0 / 3_600.0;
        }
    }
    let pieces = there(&record);
    assert_eq!(losses(&pieces, Counting::LostOrTooLate).lost, 0);
    let trace = traces::trace("t", &pieces, With::Delays).unwrap();
    assert!(trace.periods.iter().all(|period| period.delay_ms < 2.0));
}

#[test]
fn few_losses_have_no_percentage() {
    let few = outcome(
        &record(100, |n| (n % 1_000 != 0).then_some(1)),
        None,
        &Suspect::new(),
    );
    assert!(few.contains("Too few losses to say"), "{few}");
    assert!(
        few.contains("the packet 2 later was there: 10 of 10. **"),
        "{few}"
    );
    let many = record(100, |n| (n % 100 != 0).then_some(1));
    let many = outcome(&many, Some(&many), &Suspect::new());
    assert!(
        many.contains("the packet 2 later was there: 100 of 100 (100.00%)"),
        "{many}"
    );
    assert!(
        many.contains("the other line had one too in 100 of them"),
        "{many}"
    );
}

/// A file from before there was a first line, one that was cut off, and one with a break only.
#[test]
fn a_file_with_nothing_in_it_is_no_panic() {
    let empty = record(0, |_| None);
    let text = outcome(&empty, Some(&empty), &Suspect::new());
    assert!(!text.contains("-0") && !text.contains("NaN"), "{text}");
    assert!(all_traces(&empty, &Suspect::new()).is_empty());
    let mut lost = record(30, |_| None);
    lost.entries.push(Entry::Break {
        at: 30.0,
        length: 9.0,
    });
    outcome(&lost, Some(&lost), &Suspect::new());
    let fates = there(&lost);
    assert!(fates[0].fates.iter().all(|fate| *fate == Fate::Lost));
}
