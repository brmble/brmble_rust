//! The gates of milestone 3 that the simulator can judge, from section 7.4 of
//! docs/research/03-automated-audio-testing.md, and proof that they notice a broken engine.
//!
//! These are the short versions. `cargo test --release -p brmble-testkit --test gates -- --ignored`
//! runs the ones of an hour.

use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use brmble_engine::codec::EncoderConfig;
use brmble_engine::playout::{Budget, PlayoutConfig};
use brmble_testkit::network::Network;
use brmble_testkit::sim::{Blocks, Brmble, Call, Device, Log, Speech, Talker};
use brmble_testkit::trace::{FORMAT, Period, Trace, VERSION};

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod common;

const HOUR: Duration = Duration::from_secs(3600);

/// Speech with pauses, 48 kHz.
static SPEECH: LazyLock<Vec<f32>> = LazyLock::new(|| {
    let mut speech = common::speech(20.0);
    for pause in [5, 11, 17] {
        speech[pause * 48_000..][..36_000].fill(0.0);
    }
    speech
});

fn talkers(length: Duration) -> Vec<Talker> {
    Speech::new(SPEECH.clone(), length).talkers(1).unwrap()
}

fn committed(name: &str) -> Trace {
    let file = format!("../../traces/{name}.json");
    Trace::read(&Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap()
}

/// A network with these conditions and nothing else.
fn network(periods: Vec<Period>) -> Network {
    let trace = Trace {
        format: FORMAT.into(),
        version: VERSION,
        name: "test".into(),
        description: String::new(),
        seed: 1,
        slot_ms: 20,
        duration_ms: 3_600_000,
        keep_order: true,
        periods,
    };
    Network::new(&trace, 0).unwrap()
}

fn play(talkers: &[Talker], network: &Network, device: &Device, config: PlayoutConfig) -> Played {
    let mut receiver = Brmble::new(config).unwrap();
    let (sound, log) = Call::new(talkers, network).play(&mut receiver, device);
    let counters = *receiver.playout.counters();
    Played {
        sound,
        log,
        concealed: counters.deep + counters.plain,
    }
}

struct Played {
    sound: Vec<f32>,
    log: Log,
    /// Samples, from the counters of the engine.
    concealed: u64,
}

impl Played {
    /// The gate for dropouts: the counters are 0, and all that was said was played.
    fn is_whole(&self) -> bool {
        let report = self.log.report();
        self.concealed == 0 && report.gaps == 0 && report.packet_ms == report.speech_ms
    }

    /// Lowest and highest delay in milliseconds between two times in seconds.
    fn delay(&self, from: f64, to: f64) -> (f32, f32) {
        let delays = self.log.delays(0).iter();
        let inside = delays.filter(|(time, _)| (from..to).contains(time));
        inside.fold((f32::MAX, f32::MIN), |(low, high), (_, delay)| {
            (low.min(delay * 1e3), high.max(delay * 1e3))
        })
    }
}

fn faulty(change: impl FnOnce(&mut PlayoutConfig)) -> PlayoutConfig {
    let mut config = PlayoutConfig::default();
    change(&mut config);
    config
}

// Drift: the delay stays within ±10 ms, without dropouts.

fn drift_gate(length: Duration, ppm: f64, config: PlayoutConfig) -> Result<(), String> {
    let device = Device {
        drift_ppm: ppm,
        ..Device::default()
    };
    let played = play(&talkers(length), &network(Vec::new()), &device, config);
    let normal = played.delay(5.0, 10.0).0;
    let (low, high) = played.delay(5.0, f64::MAX);
    if low < normal - 10.0 || high > normal + 10.0 {
        return Err(format!(
            "{ppm} ppm: delay from {low} to {high}, at first {normal}"
        ));
    }
    if !played.is_whole() {
        return Err(format!("{ppm} ppm: {:?}", played.log.report()));
    }
    Ok(())
}

#[test]
fn drift() {
    for ppm in [200.0, -200.0] {
        drift_gate(Duration::from_secs(150), ppm, PlayoutConfig::default()).unwrap();
    }
}

#[test]
fn drift_gate_notices_missing_correction() {
    let config = faulty(|config| config.faults.fixed_speed = true);
    for ppm in [200.0, -200.0] {
        drift_gate(Duration::from_secs(150), ppm, config).unwrap_err();
    }
}

#[test]
#[ignore = "an hour of audio, twice"]
fn drift_for_an_hour() {
    for ppm in [200.0, -200.0] {
        drift_gate(HOUR, ppm, PlayoutConfig::default()).unwrap();
    }
}

// Recovery: within 10 ms of the normal delay in 5 s.

#[test]
fn recovery_after_a_stall_of_200_ms() {
    let stall = Period {
        start_ms: 10_000,
        duration_ms: 20,
        delay_ms: 200.0,
        ..Period::default()
    };
    for start_ms in [10_000, 10_440, 11_100] {
        let network = network(vec![Period { start_ms, ..stall }]);
        let played = play(
            &talkers(Duration::from_secs(25)),
            &network,
            &Device::default(),
            PlayoutConfig::default(),
        );
        let normal = played.delay(8.0, 10.0).1;
        let back = start_ms as f64 / 1e3 + 5.2;
        let (_, after) = played.delay(back, 25.0);
        assert!(
            after <= normal + 10.0,
            "{start_ms}: {after} ms, normal {normal}"
        );
    }
}

#[test]
fn recovery_after_the_delay_steps_of_n9() {
    // 20 ms, then 80 ms, then 20 ms again.
    let step = |start_ms, duration_ms, delay_ms| Period {
        start_ms,
        duration_ms,
        delay_ms,
        ..Period::default()
    };
    let network = network(vec![
        step(0, 10_000, 20.0),
        step(10_000, 10_000, 80.0),
        step(20_000, 15_000, 20.0),
    ]);
    let played = play(
        &talkers(Duration::from_secs(35)),
        &network,
        &Device::default(),
        PlayoutConfig::default(),
    );
    let normal = played.delay(8.0, 10.0).1;
    let (_, slow) = played.delay(15.0, 20.0);
    assert!(
        (slow - normal - 60.0).abs() <= 10.0,
        "{slow} ms, normal {normal}"
    );
    let (_, back) = played.delay(25.2, 35.0);
    assert!(back <= normal + 10.0, "{back} ms, normal {normal}");
}

// Dropouts: none on N0 and N1.

fn dropout_gate(name: &str, length: Duration, config: PlayoutConfig) -> Result<(), String> {
    let network = Network::new(&committed(name), 0).unwrap();
    let talkers = talkers(length);
    // At 0 a packet and a callback come at the same moment.
    for phase in [0, 5, 9] {
        let device = Device {
            phase: Duration::from_millis(phase),
            ..Device::default()
        };
        let played = play(&talkers, &network, &device, config);
        if !played.is_whole() {
            return Err(format!(
                "{name}, phase {phase} ms: {:?}",
                played.log.report()
            ));
        }
    }
    Ok(())
}

#[test]
fn no_dropouts_on_a_good_network() {
    for name in ["N0", "N1"] {
        dropout_gate(name, Duration::from_secs(60), PlayoutConfig::default()).unwrap();
    }
}

#[test]
#[ignore = "an hour of audio, six times"]
fn no_dropouts_for_an_hour() {
    for name in ["N0", "N1"] {
        dropout_gate(name, HOUR, PlayoutConfig::default()).unwrap();
    }
}

#[test]
fn dropout_gate_notices_a_buffer_without_margin() {
    let config = faulty(|config| {
        config.delay.margin = Duration::ZERO;
        config.delay.max = Duration::ZERO;
    });
    dropout_gate("N1", Duration::from_secs(60), config).unwrap_err();
}

/// Without concealment a lost packet leaves silence. That is not a gate of this milestone in the
/// simulator, but it has to be visible.
#[test]
fn missing_concealment_is_visible() {
    let network = Network::new(&committed("N3-5"), 0).unwrap();
    let talkers = talkers(Duration::from_secs(60));
    let silent = |config| {
        let played = play(&talkers, &network, &Device::default(), config);
        played.log.report().silent_ms
    };
    assert_eq!(silent(PlayoutConfig::default()), 0);
    let config = faulty(|config| {
        config.conceal.fade_from = Duration::ZERO;
        config.conceal.fade_to = Duration::ZERO;
    });
    assert!(silent(config) > 1000);
}

// Gain within ±0.5 dB, response within ±1 dB from 100 Hz to 12 kHz at 64 kb/s.

/// Level in dB of a tone after the whole receiving side, against what went in.
fn response(frequency: f64, device: &Device, config: PlayoutConfig) -> f32 {
    const LEVEL: f64 = 0.4;
    let turn = |n: usize| (frequency * n as f64 / 48e3).fract() * std::f64::consts::TAU;
    let audio = (0..10 * 48_000).map(|n| (LEVEL * turn(n).sin()) as f32);
    let mut speech = Speech::new(audio.collect(), Duration::from_secs(10));
    speech.config = EncoderConfig::new(64_000);
    let talkers = speech.talkers(1).unwrap();
    let played = play(&talkers, &network(Vec::new()), device, config);
    // The power and not the amplitude of the tone, because a small change of the delay turns its
    // phase.
    let part = played.sound[3 * 48_000..8 * 48_000].iter();
    let power = part.map(|s| f64::from(*s).powi(2)).sum::<f64>() / (5.0 * 48e3);
    (10.0 * (2.0 * power / LEVEL.powi(2)).log10()) as f32
}

fn response_gate(config: PlayoutConfig) -> Result<(), String> {
    for drift_ppm in [0.0, 200.0] {
        let device = Device {
            drift_ppm,
            ..Device::default()
        };
        for tone in [100.0, 1000.0, 4000.0, 8000.0, 12_000.0] {
            let level = response(tone, &device, config);
            if level.abs() > 1.0 {
                return Err(format!("{level} dB at {tone} Hz, drift {drift_ppm} ppm"));
            }
        }
    }
    Ok(())
}

#[test]
fn response_from_100_hz_to_12_khz() {
    response_gate(PlayoutConfig::default()).unwrap();
}

#[test]
fn response_gate_notices_another_resampler() {
    response_gate(faulty(|config| config.faults.linear_resampler = true)).unwrap_err();
}

#[test]
fn gain() {
    let level = response(1000.0, &Device::default(), PlayoutConfig::default());
    assert!(level.abs() <= 0.5, "{level} dB");
}

// Clipping: one talker at -3 dBFS peak gets no clipped samples.

#[test]
fn one_loud_talker_is_not_clipped() {
    let peak = SPEECH.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    let loud = SPEECH.iter().map(|s| s * 0.708 / peak).collect();
    let talkers = Speech::new(loud, Duration::from_secs(20))
        .talkers(1)
        .unwrap();
    let mut receiver = Brmble::new(PlayoutConfig::default()).unwrap();
    Call::new(&talkers, &network(Vec::new())).play(&mut receiver, &Device::default());
    assert_eq!(receiver.playout.counters().clipped, 0);
}

// The simulator itself.

#[test]
fn the_same_input_gives_the_same_output() {
    let device = Device {
        blocks: Blocks::Random(1, 1500),
        late: Duration::from_millis(8),
        drift_ppm: 90.0,
        ..Device::default()
    };
    let network = Network::new(&committed("N2"), 0).unwrap();
    let run = || {
        let speech = Speech::new(SPEECH.clone(), Duration::from_secs(20));
        let talkers = speech.talkers(3).unwrap();
        let mut receiver = Brmble::new(PlayoutConfig::default()).unwrap();
        receiver.budget = Budget {
            starts: 1,
            frames: 3,
        };
        let (sound, log) = Call::new(&talkers, &network).play(&mut receiver, &device);
        (sound, log.report())
    };
    assert_eq!(run(), run());
}
