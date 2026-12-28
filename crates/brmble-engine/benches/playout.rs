//! Elapsed time of one round of playout, when many talkers lose the same packets.
//!
//! `cargo bench -p brmble-engine --bench playout [-- talkers]`
//!
//! This is wall-clock time, so other work on the machine shows in the highest values. The gate of
//! milestone 3 is a p99.9 below half of the period, so 5 ms, with 10 talkers.

use std::time::{Duration, Instant};

use brmble_engine::codec::{EncoderConfig, FRAME_SAMPLES};
use brmble_engine::playout::{Budget, ConcealConfig, Playout, PlayoutConfig, Received};

#[path = "../tests/common/mod.rs"]
mod common;

/// Rounds of 10 ms.
const ROUNDS: usize = 30_000;
/// Of every so many packets, the first few are lost for everybody.
const EVERY: usize = 40;
const GAP: usize = 4;

fn main() {
    let talkers = std::env::args().skip(1).find_map(|arg| arg.parse().ok());
    let talkers: usize = talkers.unwrap_or(10);
    let pcm = common::speech(10.0);
    let packets = common::encode(EncoderConfig::mumble(40_000), &pcm, FRAME_SAMPLES);

    println!("{talkers} talkers, a gap of {GAP} packets for all of them after every {EVERY}, µs\n");
    println!("| Deep starts | Deep frames | Rounds | p50 | p99 | p99.9 | max | Deep share |");
    println!("|---|---|---|---|---|---|---|---|");
    let limited = |starts| Budget {
        starts,
        frames: starts + talkers,
    };
    for budget in [
        Budget::NONE,
        limited(1),
        limited(2),
        limited(3),
        Budget::UNLIMITED,
    ] {
        // Without a budget it is what the program does.
        let mut playout = Playout::new(PlayoutConfig {
            talkers,
            conceal: ConcealConfig {
                deep: true,
                ..ConcealConfig::default()
            },
            ..PlayoutConfig::default()
        })
        .expect("memory");
        let mut out = [0.0; FRAME_SAMPLES];
        let mut all = Vec::with_capacity(ROUNDS);
        let mut with_gap = Vec::new();
        for round in 0..ROUNDS {
            let now = Duration::from_millis(round as u64 * 10);
            let lost = round >= EVERY && round % EVERY < GAP;
            let start = Instant::now();
            for talker in 0..talkers {
                if !lost {
                    // Everybody says something else.
                    let opus = &packets[(round + talker * 37) % packets.len()];
                    playout.insert(&Received {
                        talker: talker as u32,
                        sequence: round as u64,
                        last: false,
                        opus,
                        arrival: now,
                    });
                }
            }
            playout.render(&mut out, now + Duration::from_millis(5), budget);
            let time = start.elapsed().as_secs_f64() * 1e6;
            all.push(time);
            if lost {
                with_gap.push(time);
            }
        }
        let counters = playout.counters();
        let share = counters.deep as f64 / (counters.deep + counters.plain).max(1) as f64;
        let number = |n: usize| match n {
            1_000_000.. => "all".to_owned(),
            n => n.to_string(),
        };
        for (what, mut times) in [("all", all), ("in a gap", with_gap)] {
            times.sort_by(f64::total_cmp);
            let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
            println!(
                "| {} | {} | {what} | {:.0} | {:.0} | {:.0} | {:.0} | {:.0}% |",
                number(budget.starts),
                number(budget.frames),
                at(0.5),
                at(0.99),
                at(0.999),
                at(1.0),
                share * 100.0,
            );
        }
    }
}
