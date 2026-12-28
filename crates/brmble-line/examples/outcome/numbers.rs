//! What is computed from a file. All of it was fixed before the first file was there.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use brmble_line::record::{Entry, LINE, Line, Mark, Record};
use brmble_proto::copies::{CopySwitch, Reported};
use brmble_proto::crypt::CryptStats;

/// Delays in hundredths of a ms, as they are in the file. In whole numbers, so that 32.20 - 1.20 is not over 31.
pub type Hundredths = i64;

pub fn ms(delay: Hundredths) -> f64 {
    delay as f64 / 100.0
}

/// If more than so many percent of the seconds do not count, there is no outcome.
///
/// This was 1% until the review of this program, before there was any file of a real line. It was made when a fault took
/// one second out. Now each one takes 13, and a minute of the filter takes 72, which is 2% of an hour by itself.
pub const MOST_LEFT_OUT: usize = 5;

/// A packet that is later than this, above the lowest delay of the last 10 s, comes too late to be heard: 11 ms of our
/// buffer, and 20 ms more while it waits for copies.
pub const TOO_LATE: Hundredths = 31_00;
/// A copy has to be there when the packet should have been. The packet that has it leaves later, by as much as the
/// buffer waits longer for it. So what is left is this.
pub const TOO_LATE_FOR_A_COPY: Hundredths = 11_00;
/// Packets in those 10 s.
const LOWEST_OF: usize = 1_000;
/// With fewer separate pieces of loss there is no percentage.
pub const ENOUGH_PIECES: usize = 50;
/// How far back a copy can be. We send the one of two places back, and the others are only to describe.
pub const DISTANCES: [usize; 4] = [1, 2, 3, 4];
/// Before a loss, 200 ms.
const BEFORE: usize = 20;
/// The server says how much got lost when we ask, every 5 s.
const ASKS_EVERY: f64 = 5.0;

/// One packet in one direction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fate {
    /// With its delay in ms. That is between two clocks, so only the changes mean something. It is not known if the
    /// answer got lost, or if the delays of this line do not count.
    Came(Option<Hundredths>),
    Lost,
    /// Nobody knows, or it was our own fault and not that of the line.
    Unknown,
}

/// Packets in a row, without a break between them.
pub struct Piece {
    /// When the first of each [`LINE`] packets left, in seconds since the measurement began.
    pub at: Vec<f64>,
    /// Whether their delays count.
    pub timed: Vec<bool>,
    pub fates: Vec<Fate>,
}

impl Piece {
    fn new() -> Self {
        Self {
            at: vec![],
            timed: vec![],
            fates: vec![],
        }
    }
}

/// To the server, or back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    There,
    Back,
}

/// Minutes of the day by the clock of the server in which the filter in front of it took packets away.
pub type Suspect = BTreeSet<u32>;

/// How many seconds count, and why the others do not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counted {
    pub all: usize,
    pub losses: usize,
    pub delays: usize,
    pub suspect: usize,
    /// For each word in the file. A second can have more than one.
    pub why: BTreeMap<String, usize>,
}

impl Counted {
    fn is_enough(&self, count: usize) -> bool {
        self.all > 0 && (self.all - count) * 100 <= self.all * MOST_LEFT_OUT
    }

    /// Whether there is an outcome at all.
    pub fn has_losses(&self) -> bool {
        self.is_enough(self.losses)
    }

    /// Whether there is one about what came too late.
    pub fn has_delays(&self) -> bool {
        self.is_enough(self.delays)
    }
}

/// A code lasts for 75 minutes, and a minute more for how it ends.
const LONGEST: f64 = 76.0 * 60.0;
/// Between the clocks of the client and the server, in ms. More does not fit in a packet.
const MOST_BETWEEN_CLOCKS: f64 = u32::MAX as f64 / 100.0;

/// Somebody can have changed a file. Whether each number is one that the client could have written.
pub fn check(record: &Record) -> Result<(), String> {
    let within = |number: f64, most: f64| (0.0..=most).contains(&number);
    let mut before = 0.0;
    let mut is_possible = |entry: &Entry| {
        let (at, is_good) = match entry {
            Entry::Break { at, length } => (*at, within(*length, LONGEST)),
            Entry::Line(line) => {
                let is_sent = |mark: &Mark| *mark != Mark::NotSent;
                let sent = line.there.iter().take_while(|mark| is_sent(mark)).count();
                let is_whole = |marks: &[Mark; LINE]| {
                    let (first, rest) = marks.split_at(sent);
                    first.iter().all(is_sent) && !rest.iter().any(is_sent)
                };
                let base = line.base.iter();
                let is_good = sent > 0
                    && is_whole(&line.there)
                    && is_whole(&line.back)
                    && within(line.late, LONGEST * 1e3)
                    && base
                        .into_iter()
                        .all(|base| within(base.abs(), MOST_BETWEEN_CLOCKS));
                (line.at, is_good)
            }
        };
        let is_good = is_good && within(at, LONGEST) && at >= before;
        before = at;
        is_good
    };
    match record.entries.iter().position(|entry| !is_possible(entry)) {
        Some(n) => Err(format!("number {} after its head cannot be", n + 1)),
        None if record.began >= 24 * 3600 => Err("no day has the time at which it began".into()),
        None => Ok(()),
    }
}

fn is_suspect(record: &Record, line: &Line, suspect: &Suspect) -> bool {
    let from = f64::from(record.began) + line.at;
    // The clock is only known to a second, and a packet that was held back for 10 s only meets the filter then.
    [from - 1.0, from + 12.0]
        .iter()
        .any(|at| suspect.contains(&((*at as u32 / 60) % 1440)))
}

/// How many lines count.
pub fn counted(record: &Record, suspect: &Suspect) -> Counted {
    let mut counted = Counted::default();
    for entry in &record.entries {
        let Entry::Line(line) = entry else { continue };
        counted.all += 1;
        let why = line.why.to_string();
        for word in why.split('+').filter(|word| *word != "ok") {
            *counted.why.entry(word.into()).or_default() += 1;
        }
        if is_suspect(record, line, suspect) {
            counted.suspect += 1;
            continue;
        }
        counted.losses += usize::from(line.why.losses_count());
        counted.delays += usize::from(line.why.delays_count());
    }
    counted
}

/// All packets of a file in one direction. What does not count is not known.
pub fn pieces(record: &Record, way: Way, suspect: &Suspect) -> Vec<Piece> {
    pieces_of(record, way, |line| {
        line.why.losses_count() && !is_suspect(record, line, suspect)
    })
}

/// Only what does not count. It shows whether leaving that out makes a line look better.
pub fn left_out(record: &Record, way: Way, suspect: &Suspect) -> Vec<Piece> {
    pieces_of(record, way, |line| {
        !line.why.losses_count() || is_suspect(record, line, suspect)
    })
}

fn pieces_of(record: &Record, way: Way, is_wanted: impl Fn(&Line) -> bool) -> Vec<Piece> {
    let mut pieces = vec![Piece::new()];
    for entry in &record.entries {
        let line = match entry {
            Entry::Line(line) => line,
            Entry::Break { .. } => {
                pieces.push(Piece::new());
                continue;
            }
        };
        let (marks, base) = match way {
            Way::There => (&line.there, line.base[0]),
            Way::Back => (&line.back, line.base[1]),
        };
        // After the last one before a break there are places for packets that were never sent.
        let sent = marks.iter().take_while(|mark| **mark != Mark::NotSent);
        let is_wanted = is_wanted(line);
        let delays_count = is_wanted && line.why.delays_count();
        let base = (base * 100.0).round() as Hundredths;
        let Some(piece) = pieces.last_mut() else {
            continue;
        };
        piece.at.push(line.at);
        piece.timed.push(delays_count);
        piece.fates.extend(sent.map(|mark| match mark {
            _ if !is_wanted => Fate::Unknown,
            Mark::After(ms) => {
                Fate::Came(delays_count.then_some(base + 100 * Hundredths::from(*ms)))
            }
            Mark::Came => Fate::Came(None),
            Mark::Lost => Fate::Lost,
            Mark::NoAnswer | Mark::Unknown | Mark::NotSent => Fate::Unknown,
        }));
        if piece.fates.len() % LINE > 0 {
            pieces.push(Piece::new());
        }
    }
    pieces.retain(|piece| !piece.fates.is_empty());
    pieces
}

/// How much later than the lowest delay of the last 10 s each packet was, if that is known.
pub fn lateness(piece: &Piece) -> Vec<Option<Hundredths>> {
    let mut lowest: std::collections::VecDeque<(usize, Hundredths)> = Default::default();
    let mut late = Vec::with_capacity(piece.fates.len());
    for (n, fate) in piece.fates.iter().enumerate() {
        while lowest.front().is_some_and(|(at, _)| at + LOWEST_OF <= n) {
            lowest.pop_front();
        }
        let Fate::Came(Some(delay)) = *fate else {
            late.push(None);
            continue;
        };
        while lowest.back().is_some_and(|(_, other)| *other >= delay) {
            lowest.pop_back();
        }
        lowest.push_back((n, delay));
        late.push(lowest.front().map(|(_, least)| delay - least));
    }
    late
}

/// Whether a packet that came too late is lost too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counting {
    OnlyLost,
    LostOrTooLate,
}

/// What of a packet is of use. `None` is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Use {
    itself: Option<bool>,
    its_copy: Option<bool>,
}

fn uses(piece: &Piece, counting: Counting) -> Vec<Use> {
    let fates = piece.fates.iter().zip(lateness(piece)).enumerate();
    let uses = fates.map(|(n, (fate, late))| {
        // Without the delays only the lost ones would be known here, and that looks like more loss than there was.
        let is_known = counting == Counting::OnlyLost || piece.timed[n / LINE];
        let within = |most: Hundredths| match (counting, fate) {
            _ if !is_known => None,
            (_, Fate::Unknown) => None,
            (_, Fate::Lost) => Some(false),
            (Counting::OnlyLost, Fate::Came(_)) => Some(true),
            // One that came at a moment that nobody knows counts as in time.
            (Counting::LostOrTooLate, Fate::Came(_)) => Some(late.is_none_or(|late| late <= most)),
        };
        Use {
            itself: within(TOO_LATE),
            its_copy: within(TOO_LATE_FOR_A_COPY),
        }
    });
    uses.collect()
}

/// Losses in one direction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Losses {
    /// Packets of which the fate is known, and how many of those got lost.
    pub known: usize,
    pub lost: usize,
    /// Packets that came, but nobody knows when.
    pub no_moment: usize,
    /// How long each piece of losses in a row was, sorted.
    pub rows: Vec<usize>,
    /// For each of [`DISTANCES`]: lost packets of which it is known whether the later one came, and how many did.
    pub copies: [(usize, usize); DISTANCES.len()],
}

pub fn losses(pieces: &[Piece], counting: Counting) -> Losses {
    let mut losses = Losses::default();
    for piece in pieces {
        let uses = uses(piece, counting);
        let mut row = 0;
        for (n, used) in uses.iter().enumerate() {
            losses.known += usize::from(used.itself.is_some());
            let has_no_moment = piece.fates[n] == Fate::Came(None) && used.itself.is_some();
            losses.no_moment += usize::from(has_no_moment);
            if used.itself != Some(false) {
                losses.rows.extend((row > 0).then_some(row));
                row = 0;
                continue;
            }
            losses.lost += 1;
            row += 1;
            for (copies, distance) in losses.copies.iter_mut().zip(DISTANCES) {
                if let Some(came) = uses.get(n + distance).and_then(|used| used.its_copy) {
                    copies.0 += 1;
                    copies.1 += usize::from(came);
                }
            }
        }
        losses.rows.extend((row > 0).then_some(row));
    }
    losses.rows.sort_unstable();
    losses
}

/// When the rule would send copies, as (from, until) in seconds since the measurement began.
///
/// The server only counts what never comes, so what comes too late says nothing here. In a break nobody talks to the
/// server, so there is no answer either.
pub fn copies_on(pieces: &[Piece]) -> Vec<(f64, f64)> {
    let mut switch = CopySwitch::default();
    let (mut good, mut lost) = (0, 0);
    let mut on: Vec<(f64, f64)> = Vec::new();
    let mut since = None;
    let mut asks = ASKS_EVERY;
    let mut last = 0.0;
    for piece in pieces {
        // Nothing is sent in a break, so no copies either.
        on.extend(since.take().map(|since| (since, last + 0.01)));
        for (from, fates) in piece.at.iter().zip(piece.fates.chunks(LINE)) {
            for (n, fate) in fates.iter().enumerate() {
                let now = from + n as f64 / 100.0;
                let time = Duration::from_secs_f64(now.max(0.0));
                if now >= asks {
                    asks = now + ASKS_EVERY;
                    let counted = CryptStats {
                        good,
                        lost,
                        ..CryptStats::default()
                    };
                    switch.reported(Reported {
                        asked: time,
                        answered: time,
                        counted,
                    });
                }
                if switch.is_on(time) {
                    since.get_or_insert(now);
                } else if let Some(since) = since.take() {
                    on.push((since, now.min(last + 0.01)));
                }
                last = now;
                match fate {
                    Fate::Came(_) => good += 1,
                    Fate::Lost => lost += 1,
                    Fate::Unknown => {}
                }
            }
        }
    }
    on.extend(since.map(|since| (since, last + 0.01)));
    on
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let (low, high) = (values.len().checked_sub(1)? / 2, values.len() / 2);
    Some((values[low] + values[high]) / 2.0)
}

/// How late packets are as a rule, and in the 200 ms before a loss. Both are medians in ms, the second one of the means
/// before each piece of losses. A line that loses packets because its queue is full has long delays before that.
pub fn before_losses(pieces: &[Piece]) -> (Option<f64>, Option<f64>) {
    let (mut usual, mut before) = (Vec::new(), Vec::new());
    for piece in pieces {
        let late = lateness(piece);
        usual.extend(late.iter().flatten().map(|late| ms(*late)));
        for n in 1..piece.fates.len() {
            if piece.fates[n] == Fate::Lost && matches!(piece.fates[n - 1], Fate::Came(_)) {
                let known: Vec<f64> = late[n.saturating_sub(BEFORE)..n]
                    .iter()
                    .flatten()
                    .map(|late| ms(*late))
                    .collect();
                if !known.is_empty() {
                    before.push(known.iter().sum::<f64>() / known.len() as f64);
                }
            }
        }
    }
    (median(usual), median(before))
}

/// Lines of one file with a loss, how many of those had one in the other file at the same moment, and how many would
/// have by chance. Loss on both lines is on the side of the server.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Together {
    pub lines: usize,
    pub both: usize,
    pub by_chance: f64,
}

/// Compares two files by the clock of the server, which both know to a second. So two seconds before and after count
/// as the same moment.
pub fn together(ours: &Record, other: &Record, suspect: &Suspect) -> Together {
    let day = 24 * 3600;
    let seconds = |record: &Record, of: fn(&[Fate]) -> bool| -> BTreeSet<i64> {
        let pieces = pieces(record, Way::There, suspect);
        let lines = pieces
            .iter()
            .flat_map(|piece| piece.at.iter().zip(piece.fates.chunks(LINE)));
        let lines = lines.filter(|(_, fates)| of(fates));
        lines
            .map(|(at, _)| i64::from(record.began) + *at as i64)
            .collect()
    };
    let has_loss = |fates: &[Fate]| fates.contains(&Fate::Lost);
    let is_known = |fates: &[Fate]| fates.iter().any(|fate| *fate != Fate::Unknown);
    let theirs = seconds(other, has_loss);
    let is_near = |at: i64| {
        (-2..=2).any(|by| {
            [-day, 0, day]
                .iter()
                .any(|days| theirs.contains(&(at + by + days)))
        })
    };
    let known = seconds(other, is_known);
    let known: BTreeSet<i64> = seconds(ours, is_known)
        .into_iter()
        .filter(|at| {
            [-day, 0, day]
                .iter()
                .any(|days| known.contains(&(at + days)))
        })
        .collect();
    let lost: BTreeSet<i64> = seconds(ours, has_loss)
        .intersection(&known)
        .copied()
        .collect();
    let near = known.iter().filter(|at| is_near(**at)).count();
    Together {
        lines: lost.len(),
        both: lost.iter().filter(|at| is_near(**at)).count(),
        by_chance: lost.len() as f64 * near as f64 / known.len().max(1) as f64,
    }
}
