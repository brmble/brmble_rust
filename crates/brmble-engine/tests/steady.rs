//! Playback keeps its speed as long as its delay is about right, on devices that take less than a packet
//! at a time.

use std::time::Duration;

use brmble_engine::codec::{EncoderConfig, FRAME_SAMPLES};
use brmble_engine::playout::{Budget, Counters, DelayConfig, Playout, PlayoutConfig, Received};

mod common;

const PACKET: Duration = Duration::from_millis(10);
/// Until here the start is corrected, and what was learned about the network.
const LEARN: usize = 600;

fn time(samples: u64) -> Duration {
    Duration::from_nanos(samples * 1_000_000_000 / 48_000)
}

/// The settings that the client takes for rounds of this many samples.
fn fitted(round: usize) -> DelayConfig {
    DelayConfig::default().for_rounds(time(round as u64))
}

/// Somebody talks for `count` packets, and packet `n` comes `late(n)` after its moment. The device takes
/// `round` samples at a time. Returns what was counted when each packet came.
fn play(
    delay: DelayConfig,
    round: usize,
    count: usize,
    late: impl Fn(usize) -> Duration,
) -> Vec<Counters> {
    play_held_up(delay, round, count, late, None)
}

/// The same, and from packet `held.0` on all rounds come `held.1` samples later, which the engine gets to know.
fn play_held_up(
    delay: DelayConfig,
    round: usize,
    count: usize,
    late: impl Fn(usize) -> Duration,
    held: Option<(usize, u64)>,
) -> Vec<Counters> {
    let packets = common::encode(
        EncoderConfig::mumble(40_000),
        &common::speech(5.0),
        FRAME_SAMPLES,
    );
    let mut playout = Playout::new(PlayoutConfig {
        delay,
        ..PlayoutConfig::default()
    })
    .unwrap();
    let mut out = vec![0.0; round];
    let (mut made, mut counted) = (0, Vec::new());
    let mut begin = Duration::from_secs(1);
    for n in 0..count {
        let arrival = Duration::from_secs(1) + PACKET * n as u32 + late(n);
        while begin + time(made) < arrival {
            playout.render(&mut out, begin + time(made), Budget::UNLIMITED);
            made += round as u64;
        }
        if let Some((_, samples)) = held.filter(|held| held.0 == n) {
            begin += time(samples);
            playout.shift_rounds(samples as i64);
        }
        playout.insert(&Received {
            talker: 1,
            sequence: n as u64,
            last: false,
            opus: &packets[n % packets.len()],
            arrival,
        });
        counted.push(*playout.counters());
    }
    counted
}

fn changes(counted: &[Counters], from: usize, to: usize) -> u64 {
    counted[to].speed_changes - counted[from].speed_changes
}

/// Every few seconds a packet is 0.1 ms later than the others. Just at the edge of a round that asks for a
/// whole round more. With rounds of 144 the steps can be 96 samples, and that has to be followed.
#[test]
fn a_packet_at_the_edge_of_a_round_does_not_change_the_speed() {
    for (round, most) in [(48, 0), (128, 0), (144, 2)] {
        let (mut with, mut without) = (0, 0);
        for edge in 0..20u32 {
            let late = |n: usize| {
                let now_and_then = u32::from(n.is_multiple_of(700));
                time(round as u64) * edge / 20 + Duration::from_micros(100) * now_and_then
            };
            let counted = play(fitted(round), round, 2_200, late);
            with += changes(&counted, LEARN, 2_199);
            let counted = play(DelayConfig::default(), round, 2_200, late);
            without += changes(&counted, LEARN, 2_199);
        }
        assert!(with <= most, "{round}: {with}");
        assert!(without > 0, "{round}: {without} without the settings");
        println!("{round}: {with} changes, {without} without the settings");
    }
}

/// A bit later than the others is covered by what there is. More than that is followed at once.
#[test]
fn a_late_packet_changes_the_speed_only_if_it_has_to() {
    const ROUND: usize = 48;
    for phase in (0..10u32).step_by(3) {
        let once = |micros: u64| {
            move |n: usize| {
                let late = Duration::from_micros(if n == 1_000 { micros } else { 0 });
                time(ROUND as u64) * phase / 10 + late
            }
        };
        let little = play(fitted(ROUND), ROUND, 2_000, once(300));
        assert_eq!(changes(&little, LEARN, 1_999), 0, "{phase}");
        let much = play(fitted(ROUND), ROUND, 2_000, once(2_000));
        assert!(changes(&much, 1_000, 1_002) > 0, "{phase}");
        assert_eq!(much[1_999].plain, much[LEARN].plain, "{phase}");
    }
}

/// A correction that goes on is over when something else changed meanwhile and now there is a bit too much. It does
/// not turn round for what would not start one.
#[test]
fn a_correction_does_not_turn_round_for_a_small_difference() {
    const ROUND: usize = 48;
    // From here on there are 2 ms too little, and 20 packets later the rounds come later by more than what is left.
    let late = |n: usize| Duration::from_millis(if n >= 1_000 { 2 } else { 0 });
    for shift in (96..=192).step_by(12) {
        let counted = play_held_up(fitted(ROUND), ROUND, 1_300, late, Some((1_020, shift)));
        assert_eq!(changes(&counted, 999, 1_020), 1, "{shift}");
        assert_eq!(changes(&counted, 1_020, 1_299), 0, "{shift}");
    }
}

/// There a step is a whole packet, and nothing of it may stay.
#[test]
fn rounds_as_long_as_a_packet_keep_the_usual_settings() {
    for round in [480, 512, 960] {
        assert_eq!(fitted(round), DelayConfig::default());
    }
    for round in [48, 128, 144, 336, 441] {
        let config = fitted(round);
        assert!(config.up < config.margin, "{round}: {config:?}");
        assert_ne!(config, DelayConfig::default());
    }
}
