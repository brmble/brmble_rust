//! The decision logic on the committed traces, without sockets or clock.

use std::collections::BTreeSet;
use std::path::PathBuf;

use brmble_testkit::network::{Network, Phase, Source, Summary};
use brmble_testkit::profiles::{self, DURATION_MS, NAMES, SEED};
use brmble_testkit::trace::{FORMAT, NewSource, Period, Trace, VERSION};

const SECOND: i64 = 1_000_000;
const HOUR: i64 = 3600 * SECOND;

fn file(name: &str) -> PathBuf {
    let traces = concat!(env!("CARGO_MANIFEST_DIR"), "/../../traces");
    PathBuf::from(traces).join(format!("{name}.json"))
}

fn network(name: &str) -> Network {
    Network::new(&Trace::read(&file(name)).unwrap(), 0).unwrap()
}

fn custom(duration_ms: u64, periods: Vec<Period>) -> Trace {
    Trace {
        format: FORMAT.into(),
        version: VERSION,
        name: "test".into(),
        description: String::new(),
        seed: 7,
        slot_ms: 20,
        duration_ms,
        keep_order: true,
        periods,
    }
}

/// Send times of a client, from `phase_us` on.
fn stream(packet_us: i64, phase_us: i64, until_us: i64) -> impl Iterator<Item = i64> {
    (0..)
        .map(move |n| phase_us + n * packet_us)
        .take_while(move |t| *t < until_us)
}

fn lost_slots(network: &Network, packet_us: i64, phase_us: i64) -> BTreeSet<i64> {
    stream(packet_us, phase_us, HOUR)
        .filter(|t| network.decide(*t).lost)
        .map(|t| t / 20_000)
        .collect()
}

#[test]
fn committed_traces_are_exactly_what_the_generator_makes() {
    for name in NAMES {
        let made = profiles::generate(name, SEED, DURATION_MS)
            .unwrap()
            .to_json();
        let committed = std::fs::read_to_string(file(name)).unwrap();
        assert!(
            made == committed,
            "{name}.json differs; run `brmble-netproxy generate`"
        );
    }
}

/// The expected values come from a separate Python version of the documented formula.
#[test]
fn decisions_never_change_for_the_same_seed() {
    let losses: Vec<i64> = lost_slots(&network("N3-5"), 20_000, 0)
        .into_iter()
        .take(8)
        .collect();
    assert_eq!(losses, [3, 57, 73, 80, 92, 109, 138, 146]);
    let delays: Vec<i64> = stream(20_000, 0, 160_000)
        .map(|t| network("N1").decide(t).delay_us)
        .collect();
    assert_eq!(
        delays,
        [10968, 10968, 9934, 9091, 10127, 10127, 10599, 10599]
    );
}

#[test]
fn another_seed_gives_other_moments() {
    let with_seed = |seed| {
        let trace = profiles::generate("N3-5", seed, DURATION_MS).unwrap();
        lost_slots(&Network::new(&trace, 0).unwrap(), 20_000, 0)
    };
    let (one, two) = (with_seed(1), with_seed(2));
    let shared = one.intersection(&two).count() as f64 / one.len() as f64;
    assert!(shared < 0.08, "5% expected by accident, got {shared}");
}

#[test]
fn loss_and_bursts_match_the_profile() {
    // Name, loss, mean burst in ms. Independent loss has bursts of 20 / (1 - loss) ms.
    for (name, loss, burst_ms) in [
        ("N0", 0.0, 0.0),
        ("N1", 0.0, 0.0),
        ("N2", 0.005, 20.1),
        ("N3-2", 0.02, 20.4),
        ("N3-5", 0.05, 21.1),
        ("N3-10", 0.10, 22.2),
        ("N4", 0.0625, 66.7),
        ("N8", 0.0, 0.0),
    ] {
        let seen = Summary::of(&network(name));
        // Four standard errors. In N4 the losses come in clumps, which makes them less certain.
        let clump = if name == "N4" { 5.4 } else { 1.0 };
        let margin = 4.0 * (loss * (1.0 - loss) * clump / 180_000.0_f64).sqrt();
        assert!((seen.loss - loss).abs() <= margin, "{name}: {seen:?}");
        let margin = if name == "N4" { 0.06 } else { 0.03 };
        assert!(
            (seen.mean_burst_ms - burst_ms).abs() <= burst_ms * margin,
            "{name}: {seen:?}"
        );
    }
}

#[test]
fn ten_and_twenty_ms_clients_lose_the_same_periods() {
    for name in ["N2", "N3-2", "N3-5", "N3-10", "N4"] {
        let network = network(name);
        let long = lost_slots(&network, 20_000, 0);
        // Where in the slot a client happens to send makes no difference.
        for phase in [0, 3_000, 9_999, 19_999] {
            assert_eq!(
                long,
                lost_slots(&network, 20_000, phase),
                "{name}, phase {phase}"
            );
        }
        for phase in [0, 3_000, 9_999] {
            assert_eq!(
                long,
                lost_slots(&network, 10_000, phase),
                "{name}, phase {phase}"
            );
        }
        // The same share of the speech is gone, not only the same moments.
        let share = |packet| {
            let lost = stream(packet, 0, HOUR)
                .filter(|t| network.decide(*t).lost)
                .count();
            lost as f64 * packet as f64 / HOUR as f64
        };
        assert_eq!(share(10_000), share(20_000), "{name}");
    }
}

#[test]
fn delay_stays_in_range_and_spikes_drain() {
    let good = Summary::of(&network("N1"));
    assert!(
        (good.mean_delay_ms - 10.0).abs() < 0.05 && good.max_delay_ms <= 11.0,
        "{good:?}"
    );

    let wifi = network("N2");
    let delay = |ms: i64| wifi.decide(ms * 1000).delay_us;
    assert!((72_000..=88_000).contains(&delay(5_000)));
    // The queue empties at one ms per ms, so everything held up arrives at the same moment.
    assert_eq!(delay(5_020), delay(5_030) + 10_000);
    assert!((12_000..=28_000).contains(&delay(5_100)));
    for t in stream(10_000, 0, HOUR) {
        assert!((12_000..=88_000).contains(&wifi.decide(t).delay_us));
    }
}

#[test]
fn a_queue_never_changes_the_order_and_a_free_path_does() {
    let overtaken = |keep_order| {
        let trace = Trace {
            keep_order,
            ..Trace::read(&file("N2")).unwrap()
        };
        let network = Network::new(&trace, 0).unwrap();
        let arrivals: Vec<i64> = stream(1_000, 0, 60 * SECOND)
            .map(|t| t + network.decide(t).delay_us)
            .collect();
        arrivals.windows(2).filter(|w| w[1] < w[0]).count()
    };
    assert_eq!(overtaken(true), 0);
    assert!(overtaken(false) > 0);
}

/// For every held packet, how many later packets of the same client leave before it. The index is
/// that number, the value how often it happens.
fn overtaken(network: &Network, packet_us: i64, phase_us: i64) -> Vec<usize> {
    let mut leaving: Vec<(i64, i64)> = stream(packet_us, phase_us, HOUR)
        .map(|t| (t + network.decide(t).delay_us, t))
        .collect();
    leaving.sort_unstable();
    let mut counts = vec![0; 12];
    for (place, (_, sent)) in leaving.iter().enumerate() {
        if network.decide(*sent).reordered {
            // Nobody waits longer than 80 ms, so everything that passed left just before.
            let just_before = &leaving[place.saturating_sub(40)..place];
            counts[just_before.iter().filter(|(_, other)| other > sent).count()] += 1;
        } else {
            assert_eq!(network.decide(*sent).delay_us, 0);
        }
    }
    counts
}

#[test]
fn held_packets_are_overtaken_for_the_same_time_by_both_clients() {
    let network = network("N8");
    let seen = Summary::of(&network);
    assert!((seen.reordered - 0.02).abs() < 0.0015, "{seen:?}");
    assert!((seen.duplicated - 0.01).abs() < 0.001, "{seen:?}");
    // `share[n]` of the held packets are overtaken by n others. Sometimes by
    // none, because the next slot is held as well.
    let expect = |packet_us, share: &[f64]| {
        for phase in [0, 5_000, 9_999] {
            let counts = overtaken(&network, packet_us, phase);
            let total: usize = counts.iter().sum();
            for (n, count) in counts.iter().enumerate() {
                let expected = share.get(n).copied().unwrap_or(0.0);
                let margin = if expected > 0.0 { 0.03 } else { 0.0 };
                let seen = *count as f64 / total as f64;
                assert!(
                    (seen - expected).abs() <= margin,
                    "{packet_us} us, {n}: {counts:?}"
                );
            }
        }
    };
    let (third, sixth, twelfth) = (1.0 / 3.0, 1.0 / 6.0, 1.0 / 12.0);
    expect(20_000, &[0.007, third, third, third]);
    let ten_ms = [0.007, twelfth, sixth, sixth, sixth, sixth, sixth, twelfth];
    expect(10_000, &ten_ms);
}

#[test]
fn outside_the_trace_only_the_fixed_delay_remains() {
    let harsh = |start_ms, delay_ms| Period {
        start_ms,
        duration_ms: 500,
        loss: 1.0,
        delay_ms,
        jitter_ms: 5.0,
        reorder: 1.0,
        reorder_max_ms: 40.0,
        duplicate: 1.0,
        ..Period::default()
    };
    let trace = custom(1000, vec![harsh(0, 30.0), harsh(500, 50.0)]);
    let network = Network::new(&trace, 0).unwrap();
    for (time, phase, delay) in [
        (-(1 << 60), Phase::Before, 30_000),
        (-1, Phase::Before, 30_000),
        // Two slots later everything from inside the trace has drained.
        (1_100_000, Phase::Ended, 50_000),
        (1 << 60, Phase::Ended, 50_000),
    ] {
        let decision = network.decide(time);
        assert_eq!(
            (decision.phase, decision.delay_us),
            (phase, delay),
            "at {time}"
        );
        assert!(!decision.lost && !decision.reordered && !decision.duplicated);
    }
    let first = network.decide(0);
    assert!(first.phase == Phase::Running && first.lost && first.reordered && first.duplicated);
    assert_eq!(network.decide(999_999).phase, Phase::Running);
    assert_eq!(network.decide(1_000_000).phase, Phase::Ended);
}

#[test]
fn an_offset_uses_a_later_part_of_the_trace() {
    let trace = Trace::read(&file("N2")).unwrap();
    let whole = Network::new(&trace, 0).unwrap();
    let part = Network::new(&trace, 600_000).unwrap();
    // The first 100 ms can still differ, because nothing from before the offset is in the queue.
    for t in stream(10_000, 100_000, 60 * SECOND) {
        assert_eq!(part.decide(t), whole.decide(t + 600 * SECOND));
    }
    assert!(Network::new(&trace, 10).is_err());
    assert!(Network::new(&trace, DURATION_MS).is_err());
}

/// Teams traces (N5, N6) are a list of lost or received per 20 ms, the 3GPP profiles (N7) a delay
/// or a loss per packet.
#[test]
fn the_format_holds_recorded_traces() {
    let recorded = [Some(40.0), Some(95.0), None, Some(41.0), Some(38.0)];
    let periods = recorded
        .iter()
        .cycle()
        .take(7500)
        .enumerate()
        .map(|(i, delay)| Period {
            start_ms: i as u64 * 20,
            duration_ms: 20,
            loss: if delay.is_none() { 1.0 } else { 0.0 },
            delay_ms: delay.unwrap_or(0.0),
            ..Period::default()
        })
        .collect();
    let trace = Trace {
        keep_order: false,
        ..custom(150_000, periods)
    };
    let network = Network::new(&Trace::parse(&trace.to_json()).unwrap(), 0).unwrap();
    for (i, t) in stream(20_000, 0, 150 * SECOND).enumerate() {
        let decision = network.decide(t);
        match recorded[i % 5] {
            Some(delay) => assert_eq!(
                (decision.lost, decision.delay_us),
                (false, delay as i64 * 1000)
            ),
            None => assert!(decision.lost),
        }
    }
}

/// N12: where the server sees a client is a function of time as well.
#[test]
fn a_new_source_holds_from_its_period_on() {
    let period = |start_ms, new_source| Period {
        start_ms,
        duration_ms: 1000,
        new_source,
        ..Period::default()
    };
    let trace = custom(
        10_000,
        vec![
            period(2000, Some(NewSource::Port)),
            period(3000, None),
            Period {
                tcp_stalled: true,
                loss: 1.0,
                ..period(5000, None)
            },
            period(6000, Some(NewSource::Address)),
        ],
    );
    let source = |ports, addresses| Source { ports, addresses };
    let network = Network::new(&trace, 0).unwrap();
    for (ms, expected) in [
        (-100_000, source(0, 0)),
        (1999, source(0, 0)),
        (2000, source(1, 0)),
        (5999, source(1, 0)),
        (6000, source(2, 1)),
        (100_000, source(2, 1)),
    ] {
        assert_eq!(network.source(ms * 1000), expected, "at {ms} ms");
    }
    let stalled = [4999, 5000, 5999, 6000].map(|ms| network.tcp_stalled(ms * 1000));
    assert_eq!(stalled, [false, true, true, false]);
    assert_eq!(network.new_addresses(), 1);

    // What happened before the offset does not count.
    let later = Network::new(&trace, 4000).unwrap();
    assert_eq!(later.source(0), source(0, 0));
    assert_eq!(later.source(2 * SECOND), source(1, 1));
    assert!(later.tcp_stalled(SECOND) && !later.tcp_stalled(-1));
}

/// N10: blocked from the first packet, long before the start signal.
#[test]
fn before_start_blocks_what_comes_before_the_trace() {
    let blocked = Period {
        duration_ms: 1000,
        loss: 1.0,
        before_start: true,
        ..Period::default()
    };
    let network = Network::new(&custom(2000, vec![blocked]), 0).unwrap();
    let lost = [i64::MIN / 4, -1, 0, 999_999, 1_000_000].map(|time| network.decide(time).lost);
    assert_eq!(lost, [true, true, true, true, false]);
}
