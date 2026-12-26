//! The receivers that we compare with: they must work well where the real ones do, or the comparison
//! would flatter us.

use std::path::Path;
use std::time::Duration;

use brmble_engine::codec::EncoderConfig;
use brmble_engine::playout::PlayoutConfig;
use brmble_testkit::network::Network;
use brmble_testkit::sim::{
    Blocks, Brmble, Call, Device, Log, Mumble, NetEq, Packet, Receiver, Report, Speech, Talker,
};
use brmble_testkit::trace::{FORMAT, Period, Trace, VERSION};

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod common;

struct Condition {
    trace: &'static str,
    seconds: u64,
    units: usize,
    voice_activity: bool,
    phase_ms: u64,
}

const QUIET_NETWORK: Condition = Condition {
    trace: "N0",
    seconds: 30,
    units: 1,
    voice_activity: false,
    phase_ms: 5,
};

fn network(trace: &str) -> Network {
    let file = format!("../../traces/{trace}.json");
    let trace = Trace::read(&Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap();
    Network::new(&trace, 0).unwrap()
}

fn play(receiver: &mut dyn Receiver, condition: &Condition) -> Report {
    let network = network(condition.trace);
    let mut audio = common::speech(20.0);
    for pause in [4, 9, 15] {
        audio[pause * 48_000..][..48_000].fill(0.0);
    }
    let mut speech = Speech::new(audio, Duration::from_secs(condition.seconds));
    speech.units = condition.units;
    speech.voice_activity = condition.voice_activity;
    let talkers = speech.talkers(1).unwrap();
    let device = Device {
        phase: Duration::from_millis(condition.phase_ms),
        ..Device::default()
    };
    let call = Call::new(&talkers, &network);
    let (sound, log) = call.play(receiver, &device);
    let power = |samples: &[f32]| samples.iter().map(|s| s * s).sum::<f32>();
    let ratio = power(&sound) / power(&talkers[0].speech);
    assert!((0.7..1.3).contains(&ratio), "power {ratio}");
    log.report()
}

fn all() -> [(&'static str, Box<dyn Receiver>); 3] {
    [
        (
            "brmble",
            Box::new(Brmble::new(PlayoutConfig::default()).unwrap()),
        ),
        ("mumble", Box::new(Mumble::new(1, 1))),
        ("neteq", Box::new(NetEq::new(1))),
    ]
}

#[test]
fn on_a_perfect_network_everybody_plays_nearly_everything() {
    for units in [1, 2] {
        for voice_activity in [false, true] {
            for (name, mut receiver) in all() {
                let condition = Condition {
                    units,
                    voice_activity,
                    ..QUIET_NETWORK
                };
                let report = play(receiver.as_mut(), &condition);
                assert!(report.missing() < 1.0, "{name} {units}: {report:?}");
                assert!(
                    report.delay_without_codec.p95 < 80.0,
                    "{name} {units}: {report:?}"
                );
            }
        }
    }
}

/// On a perfect network Mumble still holds two packets that it does not need yet. One is the margin
/// of the Speex buffer. The other follows from `INTERAURAL_DELAY`: it decodes until it has slightly
/// more than the device asks for.
#[test]
fn mumble_plays_two_packets_later_than_it_could() {
    let report = play(&mut Mumble::new(1, 1), &QUIET_NETWORK);
    // The packet itself, the wait for the callback, and those two.
    let expected = 10.0 + 5.0 + 20.0;
    assert!(
        (report.delay_without_codec.p50 - expected).abs() < 1.0,
        "{report:?}"
    );
}

/// Mumble decodes the last packet of speech ahead. In the next round it throws that away, because
/// the speech is over. So nobody hears it, although it came and was decoded.
#[test]
fn the_last_packet_of_mumble_is_decoded_but_never_heard() {
    let tone = |n: usize| (n as f32 * std::f32::consts::TAU * 500.0 / 48e3).sin() * 0.3;
    let speech: Vec<f32> = (0..48_000).map(tone).collect();
    let config = EncoderConfig::mumble(40_000);
    let spurt = std::iter::once(0..50).collect::<Vec<_>>();
    let talkers = [Talker::new(speech, &spurt, config, 1).unwrap()];
    let network = network("N0");
    for block in [480, 240] {
        let device = Device {
            blocks: Blocks::Fixed(block),
            phase: Duration::from_millis(3),
            ..Device::default()
        };
        let call = Call::new(&talkers, &network);
        let (sound, log) = call.play(&mut Mumble::new(1, 1), &device);
        let report = log.report();
        assert_eq!(report.silent_ms, 10, "{block}: {report:?}");
        let loud = |ms: &[f32; 48]| ms.iter().any(|s| s.abs() > 0.02);
        let sound = sound.as_chunks().0;
        let end_ms = (sound.iter().rposition(loud).unwrap() + 1 + 3) as f64;
        let heard_to = end_ms - report.delay_without_codec.p50;
        assert!((heard_to - 490.0).abs() < 2.0, "{block}: {heard_to} ms");
    }
}

/// The delay of this network goes up from 20 to 80 ms after 5 s and down again after 10 s.
fn steps() -> Network {
    let step = |start_ms, duration_ms, delay_ms| Period {
        start_ms,
        duration_ms,
        delay_ms,
        ..Period::default()
    };
    let trace = Trace {
        format: FORMAT.into(),
        version: VERSION,
        name: "steps".into(),
        description: String::new(),
        seed: 1,
        slot_ms: 20,
        duration_ms: 20_000,
        keep_order: true,
        periods: vec![
            step(0, 5000, 20.0),
            step(5000, 5000, 80.0),
            step(10_000, 10_000, 20.0),
        ],
    };
    Network::new(&trace, 0).unwrap()
}

/// The delay in the log must be that of the sound, for every receiver and after every change.
#[test]
fn the_delay_of_every_receiver_is_that_of_its_sound() {
    let speech = Speech::new(common::speech(20.0), Duration::from_secs(20));
    let talkers = speech.talkers(1).unwrap();
    let device = Device::default();
    let call = Call::new(&talkers, &steps());
    let mut wrong = Vec::new();
    for (name, mut receiver) in all() {
        let (sound, log) = call.play(receiver.as_mut(), &device);
        for second in [4, 6, 9, 12, 18] {
            let said = &talkers[0].speech[second * 48_000..][..4800];
            let likeness = |lag: usize| {
                let heard = &sound[second * 48_000 + lag..][..4800];
                let both: f32 = said.iter().zip(heard).map(|(a, b)| a * b).sum();
                both / heard.iter().map(|s| s * s).sum::<f32>().sqrt().max(1e-6)
            };
            let lag = (0..9600).max_by(|a, b| likeness(*a).total_cmp(&likeness(*b)));
            let heard_ms = lag.unwrap() as f64 / 48.0 + device.phase.as_secs_f64() * 1e3;
            // When the middle of it plays.
            let middle = second as f64 + 0.05;
            let delays = log.delays_without_codec(0);
            let (_, delay) = delays[delays.partition_point(|(t, d)| t - f64::from(*d) < middle)];
            let logged = f64::from(delay) * 1e3 + log.report().codec_ms;
            println!("{name} {second} s: {heard_ms:.1} ms, in the log {logged:.1}");
            if (heard_ms - logged).abs() > 3.0 {
                wrong.push((name, second));
            }
        }
    }
    assert_eq!(wrong, []);
}

/// NetEq plays faster and slower in steps of a pitch period. Its own counters say by how much.
#[test]
fn what_neteq_adds_and_removes_is_counted() {
    let speech = Speech::new(common::speech(20.0), Duration::from_secs(20));
    let talkers = speech.talkers(1).unwrap();
    let mut neteq = NetEq::new(1);
    let (_, log) = Call::new(&talkers, &steps()).play(&mut neteq, &Device::default());
    let (report, own) = (log.report(), neteq.statistics(0));
    println!("{report:?}\n{own:?}");
    let ms = |samples: u64| samples / 48;
    let removed = ms(own.removed_samples_for_acceleration);
    let inserted = ms(own.inserted_samples_for_deceleration);
    assert!(removed > 30 && inserted > 0);
    assert!(report.cut_ms.abs_diff(removed) <= 3);
    assert!(report.repeated_ms.abs_diff(inserted) <= 1);
    // It also conceals before the first packet and after the last, where nobody speaks.
    let concealed = report.plain_ms + report.extra_ms;
    let late = ms(own.delayed_packet_outage_samples);
    assert!(late > 10 && concealed.abs_diff(late) <= 1);
    let all = report.packet_ms + report.cut_ms + report.plain_ms + report.silent_ms;
    assert_eq!(all, report.speech_ms);
}

/// Plays like our receiver, and compares the log with what the engine says is playing.
struct Checked(Brmble);

impl Receiver for Checked {
    fn insert(&mut self, talker: usize, packet: &Packet, arrival: Duration) {
        self.0.insert(talker, packet, arrival);
    }

    fn render(&mut self, out: &mut [f32], now: Duration, log: &mut Log) {
        let before = log.delays_without_codec(0).len();
        self.0.render(out, now, log);
        let new = log.delays_without_codec(0).get(before);
        let playhead = self.0.playout.playhead(0);
        if let (Some((time, delay)), Some(playhead)) = (new, playhead) {
            let position = playhead.sequence as f64 / 100.0 + playhead.samples as f64 / 48e3;
            let own = time - position;
            assert!((own - f64::from(*delay)).abs() < 1e-4, "{own} {delay}");
        }
    }
}

#[test]
fn the_log_and_our_engine_agree_on_the_delay() {
    for trace in ["N2", "N8"] {
        let condition = Condition {
            trace,
            voice_activity: true,
            ..QUIET_NETWORK
        };
        let brmble = Brmble::new(PlayoutConfig::default()).unwrap();
        play(&mut Checked(brmble), &condition);
    }
}

#[test]
fn a_larger_margin_makes_mumble_slower() {
    let delay = |margin| {
        let condition = Condition {
            trace: "N1",
            ..QUIET_NETWORK
        };
        play(&mut Mumble::new(1, margin), &condition)
            .delay_without_codec
            .p50
    };
    let (small, large) = (delay(1), delay(4));
    assert!(large > small + 15.0, "{small} {large}");
}

#[test]
fn lost_packets_are_concealed_by_everybody() {
    for (name, mut receiver) in all() {
        let condition = Condition {
            trace: "N3-10",
            ..QUIET_NETWORK
        };
        let report = play(receiver.as_mut(), &condition);
        assert!(
            (5.0..20.0).contains(&report.missing()),
            "{name}: {report:?}"
        );
        assert!(
            report.silent_ms < report.speech_ms / 100,
            "{name}: {report:?}"
        );
    }
}
