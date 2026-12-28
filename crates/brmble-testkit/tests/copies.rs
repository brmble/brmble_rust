//! Copies of lost packets and a narrow line in the simulator. The trial of milestone 5 rests on them.

use std::time::Duration;

use brmble_engine::codec::EncoderConfig;
use brmble_engine::playout::PlayoutConfig;
use brmble_testkit::network::Network;
use brmble_testkit::sim::{
    Brmble, Call, CopyWait, Device, Line, Log, Mumble, Receiver, Sending, Speech, Talker,
};
use brmble_testkit::trace::{FORMAT, Period, Trace, VERSION};

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod common;

const SECONDS: u64 = 20;
const WAIT: Duration = Duration::from_millis(20);

/// 20 ms of delay, and every 500 ms nothing comes through for `burst_ms`.
fn network(burst_ms: u64) -> Network {
    bursts(burst_ms, 20.0, 1.0)
}

/// 20 ms of delay, but every 500 ms another delay and loss for `burst_ms`. Packets can overtake each other.
fn bursts(burst_ms: u64, delay_ms: f64, loss: f64) -> Network {
    let mut periods = Vec::new();
    for start_ms in (0..SECONDS * 1000).step_by(500) {
        for (start_ms, duration_ms, delay_ms, loss) in [
            (start_ms, 500 - burst_ms, 20.0, 0.0),
            (start_ms + 500 - burst_ms, burst_ms, delay_ms, loss),
        ] {
            if duration_ms > 0 {
                periods.push(Period {
                    start_ms,
                    duration_ms,
                    delay_ms,
                    loss,
                    ..Period::default()
                });
            }
        }
    }
    let trace = Trace {
        format: FORMAT.into(),
        version: VERSION,
        name: "bursts".into(),
        description: String::new(),
        seed: 1,
        slot_ms: 10,
        duration_ms: SECONDS * 1000,
        keep_order: false,
        periods,
    };
    Network::new(&trace, 0).unwrap()
}

fn talkers(count: usize, voice_activity: bool) -> Vec<Talker> {
    let mut audio = common::speech(10.0);
    audio[4 * 48_000..5 * 48_000].fill(0.0);
    let mut speech = Speech::new(audio, Duration::from_secs(SECONDS));
    speech.config = EncoderConfig::mumble(72_000);
    speech.voice_activity = voice_activity;
    speech.talkers(count).unwrap()
}

fn copies(copies: &[usize]) -> Sending {
    Sending {
        copies: copies.to_vec(),
        line: None,
    }
}

fn brmble(copy_wait: CopyWait) -> Brmble {
    let mut receiver = Brmble::new(PlayoutConfig::default()).unwrap();
    receiver.copy_wait = copy_wait;
    receiver
}

fn play(receiver: &mut dyn Receiver, call: &Call) -> (Vec<f32>, Log) {
    call.play(receiver, &Device::default())
}

/// A copy two packets later, and the time to wait for it: whatever is shorter than that is not missed. Only 10 ms
/// at the end of all are, because just one packet comes after the last burst.
#[test]
fn a_copy_in_time_is_as_good_as_the_packet() {
    let talkers = talkers(1, false);
    let sending = copies(&[2]);
    let wait = CopyWait::Always(WAIT);
    for burst in [0, 10, 20] {
        let call = Call::sent_as(&talkers, &network(burst), &sending);
        assert!((call.loss() - burst as f64 / 500.0).abs() < 1e-9);
        let report = play(&mut brmble(wait), &call).1.report();
        let missing = report.deep_ms + report.plain_ms + report.silent_ms;
        assert_eq!(missing, if burst > 0 { 10 } else { 0 }, "{report:?}");
        assert_eq!(report.gaps, u64::from(burst > 0), "{report:?}");
    }
    // Of 40 ms the last two packets are in the two that come after it, and the first two are in each other.
    let missing = |burst: u64, sending: &Sending| {
        let call = Call::sent_as(&talkers, &network(burst), sending);
        play(&mut brmble(wait), &call).1.report().missing()
    };
    let (without, with) = (missing(40, &copies(&[])), missing(40, &sending));
    assert!((without - 8.0).abs() < 0.3, "{without}");
    assert!((with - 4.0).abs() < 0.3, "{with}");
}

/// A packet that is only late can be overtaken by its copy, which then takes its place.
#[test]
fn a_copy_can_come_before_its_packet() {
    let talkers = talkers(1, false);
    let network = bursts(20, 2000.0, 0.0);
    let missing = |sending: &Sending| {
        let call = Call::sent_as(&talkers, &network, sending);
        assert_eq!(call.loss(), 0.0);
        let mut receiver = brmble(CopyWait::Always(WAIT));
        play(&mut receiver, &call).1.report().missing()
    };
    let (without, with) = (missing(&copies(&[])), missing(&copies(&[2])));
    assert!(without > 3.0, "{without}");
    assert!(with < 0.2, "{with}");
}

/// The wait makes the delay longer by just that, and only where packets are lost.
#[test]
fn we_wait_for_copies_only_while_packets_are_lost() {
    let talkers = talkers(1, false);
    let delay = |burst: u64, copy_wait: CopyWait| {
        let call = Call::sent_as(&talkers, &network(burst), &copies(&[2]));
        play(&mut brmble(copy_wait), &call)
            .1
            .report()
            .delay_without_codec
            .p50
    };
    for burst in [0, 10, 20] {
        let never = delay(burst, CopyWait::Never);
        let always = delay(burst, CopyWait::Always(WAIT));
        assert!(
            (always - never - 20.0).abs() < 1.0,
            "{burst}: {never}, {always}"
        );
        // 2% is not enough to begin with it, 4% is.
        let sometimes = delay(burst, CopyWait::WithLoss(WAIT));
        let expected = if burst == 20 { always } else { never };
        assert!(
            (sometimes - expected).abs() < 1.0,
            "{burst}: {sometimes}, {expected}"
        );
    }
}

/// The model of official Mumble hears the same, whatever else is in a packet.
#[test]
fn official_mumble_does_not_notice_copies() {
    let talkers = talkers(1, true);
    let network = network(20);
    let sound = |sending: &Sending| {
        let call = Call::sent_as(&talkers, &network, sending);
        (play(&mut Mumble::new(1, 1), &call).0, call.loss())
    };
    assert_eq!(sound(&copies(&[1, 2])), sound(&Sending::default()));
}

/// A line that carries less than what is sent loses the rest, and what does come waits behind the others.
#[test]
fn a_narrow_line_makes_loss_and_delay() {
    let network = network(0);
    for count in [1, 4] {
        let talkers = talkers(count, false);
        // Bits per second of the Opus data with the headers of IP, UDP and the encryption. What Mumble adds is 4%.
        let bytes = |talker: &Talker| {
            let each = talker.packets.iter().map(|packet| packet.opus.len() + 32);
            each.sum::<usize>()
        };
        let needs = talkers.iter().map(bytes).sum::<usize>() as f64 * 8.0 / SECONDS as f64;
        let on_a_line = |share: f64, copies: &[usize]| {
            let line = Line {
                rate: needs * share,
                queue: Duration::from_millis(100),
            };
            let sending = Sending {
                copies: copies.to_vec(),
                line: Some(line),
            };
            let call = Call::sent_as(&talkers, &network, &sending);
            let (_, log) = play(&mut brmble(CopyWait::Never), &call);
            (call.loss(), log.report().delay_without_codec.p50)
        };
        let (loss, delay) = on_a_line(10.0, &[]);
        assert_eq!(loss, 0.0);
        let (half, slow) = on_a_line(0.5, &[]);
        assert!((half - 0.5).abs() < 0.03, "{count}: {half}");
        assert!(
            (slow - delay - 100.0).abs() < 25.0,
            "{count}: {delay}, {slow}"
        );
        // Copies make it worse there: nearly twice as much has to fit in.
        let (with_copies, _) = on_a_line(1.1, &[2]);
        assert!(
            (0.25..0.45).contains(&with_copies),
            "{count}: {with_copies}"
        );
        assert!(on_a_line(1.1, &[]).0 < 0.01);
    }
}
