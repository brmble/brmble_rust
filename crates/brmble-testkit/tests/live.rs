//! Senders that turn copies on and off by what the server tells them, with real packets.

use std::time::Duration;

use brmble_engine::codec::EncoderConfig;
use brmble_engine::codec::copies::Opened;
use brmble_engine::playout::PlayoutConfig;
use brmble_testkit::network::Network;
use brmble_testkit::sim::{
    Brmble, Call, CopyWait, Device, Line, Live, Log, Narrow, Sending, Speech, Talker, When,
};
use brmble_testkit::trace::{FORMAT, Period, Trace, VERSION};

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod common;

/// 20 ms of delay, and the loss of each part: its length in seconds and the share that gets lost.
fn network(parts: &[(u64, f64)]) -> Network {
    let mut start_ms = 0;
    let period = |(seconds, loss): &(u64, f64)| {
        let period = Period {
            start_ms,
            duration_ms: seconds * 1000,
            delay_ms: 20.0,
            loss: *loss,
            ..Period::default()
        };
        start_ms += seconds * 1000;
        period
    };
    let periods: Vec<Period> = parts.iter().map(period).collect();
    let trace = Trace {
        format: FORMAT.into(),
        version: VERSION,
        name: "parts".into(),
        description: String::new(),
        seed: 1,
        slot_ms: 10,
        duration_ms: start_ms,
        keep_order: false,
        periods,
    };
    Network::new(&trace, 0).unwrap()
}

fn speech(seconds: u64) -> Speech {
    let mut audio = common::speech(10.0);
    audio[4 * 48_000..5 * 48_000].fill(0.0);
    let mut speech = Speech::new(audio, Duration::from_secs(seconds));
    speech.config = EncoderConfig::mumble(72_000);
    speech.voice_activity = true;
    speech
}

fn line(kbps: f64) -> Line {
    Line {
        rate: kbps * 1000.0,
        queue: Duration::from_millis(100),
    }
}

fn play(call: &Call) -> (Vec<f32>, Log) {
    let config = PlayoutConfig {
        talkers: call.talkers.len(),
        ..PlayoutConfig::default()
    };
    call.play(&mut Brmble::new(config).unwrap(), &Device::default())
}

fn seconds(live: &Live) -> Vec<Vec<(f64, f64)>> {
    let on = |talker: &Vec<std::ops::Range<Duration>>| {
        talker
            .iter()
            .map(|on| (on.start.as_secs_f64(), on.end.as_secs_f64()))
            .collect()
    };
    live.copies.iter().map(on).collect()
}

/// Off, everything is as it was before there were copies: the same bytes at the same moments, and the same sound.
#[test]
fn without_copies_the_packets_and_the_sound_are_the_same_as_before() {
    let speech = speech(40);
    let lossy = network(&[(10, 0.0), (10, 0.1), (20, 0.02)]);
    let clean = network(&[(40, 0.0)]);
    for count in [1, 3] {
        let talkers: Vec<Talker> = speech.talkers(count).unwrap();
        let before = play(&Call::new(&talkers, &lossy)).0;
        let never = Live::talk(&speech, count, &lossy, None, When::Never).unwrap();
        for (now, before) in never.talkers.iter().zip(&talkers) {
            assert!(now.packets == before.packets);
        }
        assert!(play(&never.call()).0 == before);
        // Without loss it is the same when they are allowed.
        let news = Live::talk(&speech, count, &clean, None, When::News).unwrap();
        for (now, before) in news.talkers.iter().zip(&talkers) {
            assert!(now.packets == before.packets);
        }
        assert!(play(&news.call()).0 == play(&Call::new(&talkers, &clean)).0);
    }
}

/// A line gives what the older way to simulate it gives.
#[test]
fn a_line_to_the_server_is_the_same_as_before() {
    let mut speech = speech(20);
    speech.voice_activity = false;
    let network = network(&[(20, 0.0)]);
    let talkers = speech.talkers(1).unwrap();
    let sending = Sending {
        copies: Vec::new(),
        line: Some(line(82.0)),
    };
    let before = play(&Call::sent_as(&talkers, &network, &sending)).1;
    let narrow = Some(Narrow::ToServer(line(82.0)));
    let live = Live::talk(&speech, 1, &network, narrow, When::Never).unwrap();
    let now = play(&live.call()).1;
    // Only the pings are new, less than 1% of the bits.
    let (before, now) = (before.report().missing(), now.report().missing());
    assert!(
        before > 10.0 && (now - before).abs() < 1.5,
        "{before} {now}"
    );
}

#[test]
fn copies_come_with_the_loss_and_go_with_it() {
    let speech = speech(60);
    let network = network(&[(20, 0.0), (20, 0.1), (20, 0.0)]);
    let live = Live::talk(&speech, 1, &network, None, When::News).unwrap();
    let on = &seconds(&live)[0];
    assert_eq!(on.len(), 1, "{on:?}");
    // The news is up to 5 s late, and the first report can have too little loss in it.
    let (start, end) = on[0];
    assert!((20.0..=30.1).contains(&start), "{on:?}");
    assert!((40.0..=50.1).contains(&end), "{on:?}");
    // Packets have copies then, and only then. Not the first two of each piece of speech.
    for packet in &live.talkers[0].packets {
        let sent = packet.sent.as_secs_f64();
        let has_copy = Opened::of(&packet.opus).is_some();
        assert!(!has_copy || (start..=end).contains(&sent), "{sent}");
    }
    let never = Live::talk(&speech, 1, &network, None, When::Never).unwrap();
    let (with, without) = (play(&live.call()).1, play(&never.call()).1);
    let (with, without) = (with.report().missing(), without.report().missing());
    assert!(with < 0.6 * without, "{with} {without}");
}

/// The line of a listener is something that no talker can see. Then the guard does nothing.
#[test]
fn nobody_sees_the_narrow_line_of_a_listener() {
    let mut speech = speech(40);
    speech.voice_activity = false;
    let network = network(&[(40, 0.1)]);
    let talk = |narrow| Live::talk(&speech, 4, &network, narrow, When::News).unwrap();
    let narrow = talk(Some(Narrow::ToListener(line(0.8 * 4.0 * 102.0))));
    let wide = talk(None);
    assert_eq!(narrow.copies, wide.copies);
    assert_eq!(narrow.reports, wide.reports);
    let missing = |live: &Live| play(&live.call()).1.report().missing();
    assert!(missing(&narrow) > missing(&wide) + 2.0);
}

/// The trial let copies come in by themselves. With real packets it has to be the same.
#[test]
fn real_copies_do_what_the_trial_assumed() {
    let mut speech = speech(60);
    speech.config.bitrate = 43_000;
    let network = network(&[(60, 0.1)]);
    let live = Live::talk(&speech, 1, &network, None, When::Always).unwrap();
    let real = play(&live.call()).1.report();
    let talkers = speech.talkers(1).unwrap();
    let sending = Sending {
        copies: vec![2],
        line: None,
    };
    let call = Call::sent_as(&talkers, &network, &sending);
    let mut receiver = Brmble::new(PlayoutConfig::default()).unwrap();
    receiver.copy_wait = CopyWait::WithLoss(Duration::from_millis(20));
    let assumed = call.play(&mut receiver, &Device::default()).1.report();
    let difference = (real.missing() - assumed.missing()).abs();
    assert!(difference < 0.3, "{} {}", real.missing(), assumed.missing());
    let (real, assumed) = (real.delay_without_codec, assumed.delay_without_codec);
    assert!((real.p50 - assumed.p50).abs() < 1.0, "{real:?} {assumed:?}");
}
