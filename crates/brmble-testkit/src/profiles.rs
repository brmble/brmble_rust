//! Generates the traces for the network profiles of docs/research/03-automated-audio-testing.md,
//! section 5. The files in `traces/` are the reference; a test keeps them equal to this code.

use crate::network::{Draw, chance};
use crate::trace::{FORMAT, Period, Trace, VERSION};

/// Used for every committed trace, so nobody has to wonder how it was picked.
pub const SEED: u64 = 1;
pub const DURATION_MS: u64 = 3_600_000;
pub const NAMES: [&str; 8] = ["N0", "N1", "N2", "N3-2", "N3-5", "N3-10", "N4", "N8"];

/// The longest packet of the clients that are compared.
const SLOT_MS: u32 = 20;
/// N2: one stall in the middle of every 10 s.
const SPIKE_FIRST_MS: u64 = 5_000;
const SPIKE_EVERY_MS: u64 = 10_000;

/// The trace for a profile, or nothing if the name is not in [`NAMES`].
/// `duration_ms` is rounded up to a whole number of slots.
pub fn generate(name: &str, seed: u64, duration_ms: u64) -> Option<Trace> {
    let slot = u64::from(SLOT_MS);
    let duration_ms = duration_ms.next_multiple_of(slot);
    let whole = Period {
        duration_ms,
        ..Period::default()
    };
    let random_loss = |loss| vec![Period { loss, ..whole }];

    let (description, periods) = match name {
        "N0" => ("Perfect network: no impairment.", Vec::new()),
        "N1" => (
            "Good wired network: 10 ms delay, jitter 1 ms, no loss.",
            vec![Period {
                delay_ms: 10.0,
                jitter_ms: 1.0,
                ..whole
            }],
        ),
        "N2" => (
            "Home Wi-Fi: 20 ms delay, jitter 8 ms, 0.5% loss, and every 10 s one slot with \
             60 ms extra delay, after which the queue empties.",
            wifi(duration_ms),
        ),
        "N3-2" => ("Random loss of 2%.", random_loss(0.02)),
        "N3-5" => ("Random loss of 5%.", random_loss(0.05)),
        "N3-10" => ("Random loss of 10%.", random_loss(0.10)),
        "N4" => (
            "Burst loss: Gilbert-Elliott per slot, enter 2%, leave 30%. Everything is lost in \
             the bad state, nothing in the good state.",
            gilbert_elliott(seed, duration_ms, 0.02, 0.30),
        ),
        "N8" => (
            "2% of the slots held back by 20 to 80 ms, and 1% duplicated. 1 to 3 packets of 20 ms, \
             or 1 to 7 of 10 ms, overtake a held one.",
            vec![Period {
                reorder: 0.02,
                reorder_min_ms: 20.0,
                reorder_max_ms: 80.0,
                duplicate: 0.01,
                ..whole
            }],
        ),
        _ => return None,
    };
    Some(Trace {
        format: FORMAT.into(),
        version: VERSION,
        name: name.into(),
        description: description.into(),
        seed,
        slot_ms: SLOT_MS,
        duration_ms,
        keep_order: true,
        periods,
    })
}

fn wifi(duration_ms: u64) -> Vec<Period> {
    let calm = |start_ms, end_ms| Period {
        start_ms,
        duration_ms: end_ms - start_ms,
        loss: 0.005,
        delay_ms: 20.0,
        jitter_ms: 8.0,
        ..Period::default()
    };
    let mut periods = Vec::new();
    let mut start = 0;
    let mut spike = SPIKE_FIRST_MS;
    while spike + u64::from(SLOT_MS) < duration_ms {
        let end = spike + u64::from(SLOT_MS);
        periods.push(calm(start, spike));
        periods.push(Period {
            delay_ms: 80.0,
            ..calm(spike, end)
        });
        start = end;
        spike += SPIKE_EVERY_MS;
    }
    periods.push(calm(start, duration_ms));
    periods
}

fn gilbert_elliott(seed: u64, duration_ms: u64, enter: f64, leave: f64) -> Vec<Period> {
    let slot_ms = u64::from(SLOT_MS);
    let mut periods: Vec<Period> = Vec::new();
    let mut bad = false;
    for slot in 0..duration_ms / slot_ms {
        let change = if bad { leave } else { enter };
        let was_bad = bad;
        bad ^= chance(seed, Draw::Burst, slot as i64, change);
        match periods.last_mut() {
            Some(burst) if bad && was_bad => burst.duration_ms += slot_ms,
            _ if bad => periods.push(Period {
                start_ms: slot * slot_ms,
                duration_ms: slot_ms,
                loss: 1.0,
                ..Period::default()
            }),
            _ => {}
        }
    }
    periods
}
