//! The receivers that we compare with: they must work well where the real ones do, or the comparison
//! would flatter us.

use std::path::Path;
use std::time::Duration;

use brmble_engine::playout::PlayoutConfig;
use brmble_testkit::network::Network;
use brmble_testkit::sim::{Brmble, Call, Device, Mumble, NetEq, Receiver, Report, Speech};
use brmble_testkit::trace::Trace;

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

fn play(receiver: &mut dyn Receiver, condition: &Condition) -> Report {
    let file = format!("../../traces/{}.json", condition.trace);
    let trace = Trace::read(&Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap();
    let network = Network::new(&trace, 0).unwrap();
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
                assert!(report.delay_without_codec.p95 < 80.0, "{name} {units}: {report:?}");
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
    assert!((report.delay_without_codec.p50 - expected).abs() < 1.0, "{report:?}");
}

#[test]
fn a_larger_margin_makes_mumble_slower() {
    let delay = |margin| {
        let condition = Condition {
            trace: "N1",
            ..QUIET_NETWORK
        };
        play(&mut Mumble::new(1, margin), &condition).delay_without_codec.p50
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
