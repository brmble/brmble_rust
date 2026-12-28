//! Turns a file into traces for the simulator, so that a call can meet the same losses as the line had.
//!
//! A trace has a slot of 10 ms for each packet, and so has our voice. So each packet meets what the one with its number
//! met. Lines that do not count are left out and not filled in, and so are breaks
//! and places for packets that were never sent.

use brmble_line::record::LINE;
use brmble_testkit::trace::{FORMAT, MAX_DELAY_MS, Period, Trace, VERSION};

use crate::numbers::{Fate, Hundredths, Piece, ms};

/// The two clocks do not run equally fast. The lowest delay of so many packets around each one, 60 s, takes that out.
const AROUND: usize = 3_000;
const SLOT: u64 = 10;

/// Whether the trace also has the delays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum With {
    Losses,
    Delays,
}

/// The lowest known delay around each packet.
fn lowest(piece: &Piece) -> Vec<Hundredths> {
    let delay = |fate: &Fate| match fate {
        Fate::Came(Some(delay)) => *delay,
        _ => Hundredths::MAX,
    };
    // Of each hundred first, so that this is not slow.
    let parts: Vec<Hundredths> = piece
        .fates
        .chunks(LINE)
        .map(|part| {
            part.iter()
                .map(delay)
                .fold(Hundredths::MAX, Hundredths::min)
        })
        .collect();
    let around = AROUND / LINE;
    let lowest = |n: usize| {
        let part = n / LINE;
        let parts = &parts[part.saturating_sub(around)..(part + around + 1).min(parts.len())];
        parts.iter().copied().fold(Hundredths::MAX, Hundredths::min)
    };
    (0..piece.fates.len()).map(lowest).collect()
}

/// `None` if nothing of it counts.
pub fn trace(name: &str, pieces: &[Piece], with: With) -> Option<Trace> {
    let mut periods: Vec<Period> = Vec::new();
    let mut now = 0;
    for piece in pieces {
        let lowest = lowest(piece);
        // What is not known gets the delay of the one before.
        let mut last = 0.0;
        for (n, fates) in piece.fates.chunks(LINE).enumerate() {
            let counts = with == With::Losses || piece.timed[n];
            let is_known = fates.iter().any(|fate| *fate != Fate::Unknown);
            if !counts || !is_known {
                continue;
            }
            for (i, fate) in fates.iter().enumerate() {
                if let Fate::Came(Some(delay)) = fate {
                    last = ms(delay - lowest[n * LINE + i]).clamp(0.0, MAX_DELAY_MS);
                }
                let period = Period {
                    start_ms: now,
                    duration_ms: SLOT,
                    loss: f64::from(u8::from(*fate == Fate::Lost)),
                    delay_ms: match with {
                        With::Delays if *fate != Fate::Lost => last,
                        _ => 0.0,
                    },
                    ..Period::default()
                };
                now += SLOT;
                let is_same = |before: &&mut Period| {
                    before.start_ms + before.duration_ms == period.start_ms
                        && (before.loss, before.delay_ms) == (period.loss, period.delay_ms)
                };
                match periods.last_mut().filter(is_same) {
                    Some(before) => before.duration_ms += SLOT,
                    // Time without a period is a perfect network.
                    None if period.loss == 0.0 && period.delay_ms == 0.0 => {}
                    None => periods.push(period),
                }
            }
        }
    }
    (now > 0).then(|| Trace {
        format: FORMAT.into(),
        version: VERSION,
        name: name.into(),
        description: "A real line, measured with brmble-line. Not to be published.".into(),
        seed: 1,
        slot_ms: SLOT as u32,
        duration_ms: now,
        keep_order: false,
        periods,
    })
}
