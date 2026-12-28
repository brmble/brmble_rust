//! How fast this computer is.

use std::time::{Duration, Instant};

use brmble_engine::codec::{Encoder, EncoderConfig, Error, FRAME_SAMPLES, MAX_PACKET_BYTES};
use brmble_engine::playout::{Budget, ConcealConfig, Costs, Playout, PlayoutConfig, Received};

/// Rounds of 10 ms. In every group the last ones have no packet.
const GROUPS: usize = 8;
const GROUP: usize = 12;
const GAP: usize = 4;

/// Measures what the voice of one talker costs. Takes about 20 ms on a PC, so call it once, on the
/// thread that will do the work.
pub(super) fn measure() -> Result<Costs, Error> {
    let mut encoder = Encoder::new(EncoderConfig::new(40_000))?;
    let mut playout = Playout::new(PlayoutConfig {
        talkers: 1,
        // Also while the program does not use it: this is what it would cost.
        conceal: ConcealConfig {
            deep: true,
            ..ConcealConfig::default()
        },
        ..PlayoutConfig::default()
    })?;
    let mut buffer = [0; MAX_PACKET_BYTES];
    let mut out = [0.0; FRAME_SAMPLES];
    let (mut usual, mut first, mut next) = (Vec::new(), Vec::new(), Vec::new());
    for round in 0..GROUPS * GROUP {
        let packet = encoder.encode(&vowel(round), &mut buffer)?;
        let now = Duration::from_millis(10) * round as u32;
        let in_gap = (round % GROUP + GAP).checked_sub(GROUP);
        let start = Instant::now();
        if in_gap.is_none() {
            playout.insert(&Received {
                talker: 0,
                sequence: round as u64,
                last: false,
                opus: packet,
                arrival: now,
            });
        }
        let before = playout.counters().deep;
        playout.render(&mut out, now, Budget::UNLIMITED);
        let time = start.elapsed();
        match (in_gap, playout.counters().deep > before) {
            (None, _) => usual.push(time),
            // The packets that wait make up for the first rounds of a gap.
            (Some(_), true) if first.len() <= round / GROUP => first.push(time),
            (Some(_), true) => next.push(time),
            (Some(_), false) => {}
        }
    }
    let usual = high(usual);
    Ok(Costs {
        talker: usual,
        deep_start: high(first).max(usual),
        deep_next: high(next).max(usual),
    })
}

/// Nearly the longest: one of them can have met something else on this computer.
fn high(mut times: Vec<Duration>) -> Duration {
    times.sort();
    let place = times.len().saturating_sub(1 + times.len() / 5);
    // Without any measurement it costs too much to be used.
    times.get(place).copied().unwrap_or(Duration::from_secs(1))
}

/// 10 ms of a held vowel, so that there is something to conceal.
fn vowel(frame: usize) -> [f32; FRAME_SAMPLES] {
    std::array::from_fn(|n| {
        let time = (frame * FRAME_SAMPLES + n) as f64 / 48_000.0;
        let wave = |k: u32| {
            let k = f64::from(k);
            (std::f64::consts::TAU * 150.0 * time * k + k * k).sin() / (1.0 + (k - 4.0).powi(2))
        };
        (0.15 * (1..=20).map(wave).sum::<f64>()) as f32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_concealment_was_really_measured() {
        let costs = measure().unwrap();
        assert!(costs.talker > Duration::ZERO, "{costs:?}");
        assert!(costs.deep_start > costs.talker, "{costs:?}");
        assert!(costs.deep_next < Duration::from_secs(1), "{costs:?}");
    }
}
