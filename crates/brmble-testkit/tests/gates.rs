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
use brmble_testkit::sim::{
    Blocks, Brmble, Call, Device, Kind, Log, Packet, Receiver, Speech, Talker,
};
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

fn play<'a>(
    talkers: &'a [Talker],
    network: &Network,
    device: &Device,
    config: PlayoutConfig,
) -> Played<'a> {
    let mut receiver = Brmble::new(config).unwrap();
    let mut played = play_with(talkers, network, device, &mut receiver);
    let counters = receiver.playout.counters();
    played.concealed = counters.deep + counters.plain;
    played
}

fn play_with<'a>(
    talkers: &'a [Talker],
    network: &Network,
    device: &Device,
    receiver: &mut dyn Receiver,
) -> Played<'a> {
    let (sound, log) = Call::new(talkers, network).play(receiver, device);
    Played {
        said: &talkers[0].speech,
        sound,
        rate: 48e3 * (1.0 + device.drift_ppm / 1e6),
        log,
        concealed: 0,
    }
}

struct Played<'a> {
    /// What the first talker said.
    said: &'a [f32],
    sound: Vec<f32>,
    /// Samples of `sound` per second, on the clock of the listener.
    rate: f64,
    log: Log,
    /// Samples, from the counters of the engine.
    concealed: u64,
}

impl Played<'_> {
    /// The gate for dropouts: the counters are 0, and all that was said was played, or taken out on
    /// purpose to make the delay shorter.
    fn is_whole(&self) -> bool {
        let report = self.log.report();
        let played = report.packet_ms + report.cut_ms;
        self.concealed == 0 && report.gaps == 0 && played == report.speech_ms
    }

    /// Lowest and highest delay in milliseconds between two times in seconds, without that of the
    /// codec.
    ///
    /// Fails unless everything that was said in that time was played, and the delay of it is known.
    /// What was said in the last 200 ms may play later.
    fn delay(&self, from: f64, to: f64) -> Result<(f32, f32), String> {
        const NEAR: f64 = 0.02;
        let said_to = (to - 0.2).min(self.said.len() as f64 / 48e3);
        let delays = self.log.delays_without_codec(0);
        let delays = &delays[delays.partition_point(|(time, _)| *time < from)..];
        let mut playing = delays
            .iter()
            .map(|(time, delay)| time - f64::from(*delay))
            .peekable();
        let speech = self.log.speech(0);
        for (said, kind) in speech.filter(|(said, _)| (from..said_to).contains(said)) {
            if !matches!(kind, Kind::Packet | Kind::Cut) {
                return Err(format!("what was said at {said} s: {kind:?}"));
            }
            while playing.next_if(|at| *at < said - NEAR).is_some() {}
            if playing.peek().is_none_or(|at| *at > said + NEAR) {
                return Err(format!("no delay is known for {said} s"));
            }
        }
        let first = delays.first().ok_or("no sound at all")?.1;
        let place = |seconds: f64| (seconds * 48e3) as usize;
        let said = &self.said[place(from)..place(said_to)];
        for (n, said) in said.as_chunks::<24_000>().0.iter().enumerate() {
            let at = from + n as f64 / 2.0;
            let heard = ((at + f64::from(first)) * self.rate) as usize;
            let heard = self.sound.get(heard..heard + 24_000).unwrap_or(&[]);
            let (said, heard) = (level(said), level(heard));
            // Without sound the level is not a number.
            let right = (heard - said).abs() <= 3.0;
            if said > -45.0 && !right {
                return Err(format!("at {at} s {heard} dB was heard of {said} dB"));
            }
        }
        let inside = delays.iter().take_while(|(time, _)| *time < to);
        Ok(
            inside.fold((f32::MAX, f32::MIN), |(low, high), (_, delay)| {
                (low.min(delay * 1e3), high.max(delay * 1e3))
            }),
        )
    }
}

/// Power in dB.
fn level(sound: &[f32]) -> f64 {
    let power = sound.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>();
    10.0 * (power / sound.len() as f64).log10()
}

/// Our receiver, which goes silent at some moment and stays so.
struct Silent {
    inner: Brmble,
    from: Duration,
    /// Still says that it plays.
    pretends: bool,
}

impl Silent {
    fn new(from: Duration, pretends: bool) -> Silent {
        Silent {
            inner: Brmble::new(PlayoutConfig::default()).unwrap(),
            from,
            pretends,
        }
    }
}

impl Receiver for Silent {
    fn insert(&mut self, talker: usize, packet: &Packet, arrival: Duration) {
        self.inner.insert(talker, packet, arrival);
    }

    fn render(&mut self, out: &mut [f32], now: Duration, log: &mut Log) {
        let silent = now >= self.from;
        if !silent || self.pretends {
            self.inner.render(out, now, log);
        }
        if silent {
            out.fill(0.0);
        }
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
    let talkers = talkers(length);
    let played = play(&talkers, &network(Vec::new()), &device, config);
    let normal = played.delay(5.0, 10.0)?.0;
    let (low, high) = played.delay(5.0, f64::MAX)?;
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

/// The same with a device that takes less than a packet at a time, and the settings of the client for it. Then
/// a drift is made up for all at once, now and then, and in between the speed is right.
fn short_rounds_gate(length: Duration, ppm: f64, block: usize) -> Result<(), String> {
    let device = Device {
        blocks: Blocks::Fixed(block),
        drift_ppm: ppm,
        ..Device::default()
    };
    let round = Duration::from_secs_f64(block as f64 / 48e3);
    let config = faulty(|config| config.delay = config.delay.for_rounds(round));
    let talkers = talkers(length);
    let mut receiver = Brmble::new(config).unwrap();
    let mut played = play_with(&talkers, &network(Vec::new()), &device, &mut receiver);
    let counters = *receiver.playout.counters();
    played.concealed = counters.deep + counters.plain;
    let what = format!("{ppm} ppm, rounds of {block}");
    if !played.is_whole() {
        return Err(format!("{what}: {:?}", played.log.report()));
    }
    let delays = played.log.delays_without_codec(0).iter();
    let mut delays: Vec<f32> = delays.filter(|d| d.0 > 10.0).map(|d| d.1 * 1e3).collect();
    delays.sort_by(f32::total_cmp);
    let at = |part: usize| delays[delays.len() * part / 100];
    let spread = at(95) - at(5);
    if spread > 3.5 {
        return Err(format!(
            "{what}: {spread} ms between the shortest and the longest delay"
        ));
    }
    Ok(())
}

#[test]
fn drift_with_short_rounds() {
    for block in [48, 336] {
        for ppm in [100.0, -100.0, 200.0, -200.0] {
            short_rounds_gate(Duration::from_secs(300), ppm, block).unwrap();
        }
    }
}

#[test]
#[ignore = "an hour of audio, four times"]
fn drift_with_short_rounds_for_an_hour() {
    for block in [48, 336] {
        for ppm in [100.0, -100.0] {
            short_rounds_gate(HOUR, ppm, block).unwrap();
        }
    }
}

// Recovery: within 10 ms of the normal delay in 5 s.

/// A stall of 200 ms, `start_ms` after the start.
fn stall_gate(start_ms: u64, receiver: &mut dyn Receiver) -> Result<(), String> {
    let network = network(vec![Period {
        start_ms,
        duration_ms: 20,
        delay_ms: 200.0,
        ..Period::default()
    }]);
    let talkers = talkers(Duration::from_secs(25));
    let played = play_with(&talkers, &network, &Device::default(), receiver);
    let normal = played.delay(8.0, 10.0)?.1;
    let back = start_ms as f64 / 1e3 + 5.2;
    let (_, after) = played.delay(back, 25.0)?;
    if after > normal + 10.0 {
        return Err(format!("{start_ms}: {after} ms, normal {normal}"));
    }
    Ok(())
}

/// The delay of the network is 20 ms, then 80 ms from 10 s on, then 20 ms again from 20 s on.
fn steps_gate(receiver: &mut dyn Receiver) -> Result<(), String> {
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
    let talkers = talkers(Duration::from_secs(35));
    let played = play_with(&talkers, &network, &Device::default(), receiver);
    let normal = played.delay(8.0, 10.0)?.1;
    // From exactly 5 s after each step.
    for (from, to, step) in [(15.0, 20.0, 60.0), (25.0, 35.0, 0.0)] {
        let (low, high) = played.delay(from, to)?;
        let right = normal + step - 10.0..=normal + step + 10.0;
        if !right.contains(&low) || !right.contains(&high) {
            return Err(format!("{from} s: {low} to {high} ms, normal {normal}"));
        }
    }
    Ok(())
}

#[test]
fn recovery_after_a_stall_of_200_ms() {
    for start_ms in [10_000, 10_440, 11_100] {
        let mut receiver = Brmble::new(PlayoutConfig::default()).unwrap();
        stall_gate(start_ms, &mut receiver).unwrap();
    }
}

#[test]
fn recovery_after_the_delay_steps_of_n9() {
    let mut receiver = Brmble::new(PlayoutConfig::default()).unwrap();
    steps_gate(&mut receiver).unwrap();
}

#[test]
fn recovery_gates_notice_silence() {
    // Right after the disturbance, and near the end.
    for (stall, steps) in [(10.1, 20.1), (21.0, 31.0)] {
        for pretends in [false, true] {
            let silent = |from| Silent::new(Duration::from_secs_f64(from), pretends);
            stall_gate(10_000, &mut silent(stall)).unwrap_err();
            steps_gate(&mut silent(steps)).unwrap_err();
        }
    }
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

/// Everybody says something else, as loud as speech at -3 dBFS peak gets. How many samples were made
/// quieter, and how many cut off.
fn eight_loud_talkers(config: PlayoutConfig) -> (u64, u64) {
    let peak = SPEECH.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    let loud = SPEECH.iter().map(|s| s * 0.708 / peak).collect();
    let talkers = Speech::new(loud, Duration::from_secs(20))
        .talkers(8)
        .unwrap();
    let mut receiver = Brmble::new(config).unwrap();
    Call::new(&talkers, &network(Vec::new())).play(&mut receiver, &Device::default());
    let counters = receiver.playout.counters();
    (counters.limited, counters.clipped)
}

#[test]
fn eight_loud_talkers_are_limited_and_not_clipped() {
    let (limited, clipped) = eight_loud_talkers(PlayoutConfig::default());
    assert_eq!(clipped, 0);
    assert!(limited > 48_000, "{limited}");
}

#[test]
fn a_missing_limiter_is_noticed() {
    let (limited, clipped) = eight_loud_talkers(faulty(|config| config.faults.no_limiter = true));
    assert_eq!(limited, 0);
    assert!(clipped > 100, "{clipped}");
}

// The simulator itself.

/// The delay in the report and the look-ahead of the encoder are together how late the sound is.
#[test]
fn the_delay_and_that_of_the_codec_are_all_there_is() {
    for (bitrate, codec_ms) in [(40_000, 6.5), (64_000, 2.5)] {
        let mut speech = Speech::new(SPEECH.clone(), Duration::from_secs(12));
        speech.config = EncoderConfig::new(bitrate);
        let talkers = speech.talkers(1).unwrap();
        let network = network(Vec::new());
        let device = Device::default();
        let played = play(&talkers, &network, &device, PlayoutConfig::default());
        let report = played.log.report();
        assert_eq!(report.codec_ms, codec_ms);

        let said = &played.said[9 * 48_000..][..9600];
        let likeness = |lag: usize| {
            let heard = &played.sound[9 * 48_000 + lag..];
            said.iter().zip(heard).map(|(a, b)| a * b).sum::<f32>()
        };
        let lag = (0..4800).max_by(|a, b| likeness(*a).total_cmp(&likeness(*b)));
        let heard_ms = lag.unwrap() as f64 / 48.0 + device.phase.as_secs_f64() * 1e3;
        let (low, high) = played.delay(9.0, 9.5).unwrap();
        assert!(high - low < 0.2);
        let sum = f64::from(low) + report.codec_ms;
        assert!((heard_ms - sum).abs() < 0.5, "{heard_ms} ms, not {sum}");
    }
}

/// Two packets that are a little late replace the rest of their concealment, so that is no delay.
/// The repetition that makes room for the next ones is.
#[test]
fn concealment_that_never_played_is_no_extra_delay() {
    let network = network(vec![Period {
        start_ms: 10_000,
        duration_ms: 20,
        delay_ms: 5.0,
        ..Period::default()
    }]);
    let device = Device {
        blocks: Blocks::Fixed(120),
        ..Device::default()
    };
    let talkers = talkers(Duration::from_secs(12));
    let played = play(&talkers, &network, &device, PlayoutConfig::default());
    let report = played.log.report();
    let concealed = report.deep_ms + report.plain_ms;
    assert!((1..20).contains(&concealed), "{report:?}");
    let played_ms = report.packet_ms + report.cut_ms + concealed;
    assert_eq!(played_ms, report.speech_ms);
    assert_eq!(report.extra_ms, 0);
    let delays = played.log.delays_without_codec(0);
    let at = |time: f64| delays[delays.partition_point(|(t, _)| *t < time)].1 * 1e3;
    let grown = at(10.05) - at(10.0);
    let repeated = report.repeated_ms as f32;
    assert!((grown - repeated).abs() < 1.5, "{grown} ms, {report:?}");
}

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
