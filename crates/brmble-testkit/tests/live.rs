//! Senders that turn copies on and off by what the server tells them, with real packets.

use std::time::Duration;

use brmble_engine::codec::EncoderConfig;
use brmble_engine::codec::copies::Opened;
use brmble_engine::playout::PlayoutConfig;
use brmble_testkit::network::Network;
use brmble_testkit::sim::{
    Brmble, Call, CopyWait, Device, Line, Live, Log, Narrow, Scene, Sending, Speech, Talker, When,
};
use brmble_testkit::trace::{FORMAT, Period, Trace, VERSION};

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod common;

/// 20 ms of delay, and the loss of each part: its length in seconds and the share that gets lost.
fn network(parts: &[(u64, f64)]) -> Network {
    network_with_delay(20.0, parts)
}

fn network_with_delay(delay_ms: f64, parts: &[(u64, f64)]) -> Network {
    let mut start_ms = 0;
    let period = |(seconds, loss): &(u64, f64)| {
        let period = Period {
            start_ms,
            duration_ms: seconds * 1000,
            delay_ms,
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

/// Of each talker the mean share of their packets that the server missed.
fn lost(live: &Live) -> Vec<f64> {
    let mean = |reports: &Vec<brmble_testkit::sim::News>| {
        let sum: f64 = reports.iter().map(|news| news.lost).sum();
        sum / reports.len() as f64
    };
    live.reports.iter().map(mean).collect()
}

/// In step the same talkers always find the queue full. With clocks of their own everybody gets a share of the loss,
/// though it takes minutes until they have changed places.
#[test]
fn with_clocks_of_their_own_all_lose_on_a_full_line() {
    let network = network(&[(400, 0.0)]);
    let talk = |seconds, own_clocks| {
        let mut speech = speech(seconds);
        speech.voice_activity = false;
        let scene = Scene {
            networks: vec![&network; 4],
            narrow: Some(Narrow::ToServer(line(0.8 * 4.0 * 102.0))),
            when: When::Never,
            own_clocks,
            upload: false,
        };
        Live::play_scene(&speech, &scene).unwrap()
    };
    let (in_step, own) = (lost(&talk(60, false)), lost(&talk(400, true)));
    assert!(in_step[0] < 0.01 && in_step[3] > 0.6, "{in_step:?}");
    assert!(own.iter().all(|lost| (0.08..0.4).contains(lost)), "{own:?}");
    // It is the same line, so together they lose as much.
    let (in_step, own): (f64, f64) = (in_step.iter().sum(), own.iter().sum());
    assert!((in_step - own).abs() < 0.12, "{in_step} {own}");
}

/// When a talker began and how fast their clock runs is not a delay.
#[test]
fn the_delay_does_not_count_the_clock_of_the_talker() {
    let mut speech = speech(120);
    speech.voice_activity = false;
    let network = network(&[(120, 0.0)]);
    let talk = |own_clocks| {
        let scene = Scene {
            networks: vec![&network],
            narrow: None,
            when: When::Never,
            own_clocks,
            upload: false,
        };
        Live::play_scene(&speech, &scene).unwrap()
    };
    let median = |live: &Live| {
        let report = play(&live.call()).1.report();
        assert!(report.missing() < 0.1, "{}", report.missing());
        report.delay_without_codec.p50
    };
    let (in_step, mut own) = (talk(false), talk(true));
    // At another moment in the callback, so at most one of 10 ms.
    let (before, now) = (median(&in_step), median(&own));
    assert!((before - now).abs() <= 10.0, "{before} {now}");
    // The same packets from somebody who began 100 ms later had 100 ms less delay.
    own.talkers[0].clock.begin += Duration::from_millis(100);
    let later = median(&own);
    assert!((now - later - 100.0).abs() < 0.1, "{now} {later}");
    // And from a clock that is 1 ms per second slower 60 ms less, halfway the two minutes.
    own.talkers[0].clock.ppm -= 1000.0;
    let slower = median(&own);
    assert!((later - slower - 60.0).abs() < 2.0, "{later} {slower}");
}

/// A file fills the queue whatever the rate is: the pings take longer, and some packets are lost.
#[test]
fn a_file_on_the_same_line_makes_the_pings_longer() {
    let speech = speech(60);
    let network = network(&[(60, 0.0)]);
    let talk = |upload| {
        let scene = Scene {
            networks: vec![&network],
            narrow: Some(Narrow::ToServer(line(2000.0))),
            when: When::Never,
            own_clocks: true,
            upload,
        };
        Live::play_scene(&speech, &scene).unwrap()
    };
    let (alone, file) = (talk(false), talk(true));
    let ping = |live: &Live| {
        let mut all: Vec<_> = live.reports[0]
            .iter()
            .filter_map(|news| news.trips)
            .collect();
        all.sort_unstable();
        all[all.len() / 2].0.as_secs_f64() * 1e3
    };
    assert!(lost(&alone)[0] == 0.0 && ping(&alone) < 45.0);
    let (lost, ping) = (lost(&file)[0], ping(&file));
    assert!((0.01..0.15).contains(&lost), "{lost}");
    assert!((80.0..145.0).contains(&ping), "{ping}");
}

/// The client asks the server every 5 s by a timer of its own, also while it is silent and pings over UDP only once a
/// second.
#[test]
fn the_server_is_asked_every_five_seconds_also_in_a_pause() {
    let mut speech = speech(120);
    // A word now and then.
    let quiet = speech.audio.len() / 10;
    speech.audio[quiet..].fill(0.0);
    let network = network(&[(120, 0.0)]);
    for own_clocks in [false, true] {
        let scene = Scene {
            networks: vec![&network, &network],
            narrow: None,
            when: When::News,
            own_clocks,
            upload: false,
        };
        let live = Live::play_scene(&speech, &scene).unwrap();
        for reports in &live.reports {
            assert!(reports.len() >= 23, "{}", reports.len());
            for two in reports.windows(2) {
                let apart = (two[1].at - two[0].at).as_secs_f64();
                assert!((apart - 5.0).abs() < 0.011, "{own_clocks} {apart}");
            }
        }
    }
}

/// An answer that takes longer than the time to the next question still belongs to its own one. The first piece of time
/// that counts is at least 4 s long: from the first answer until the first question after it that is so much later.
#[test]
fn a_late_answer_keeps_the_time_of_its_question() {
    let speech = speech(40);
    for (delay_ms, first, on) in [(2800.0, 5.6, 15.6), (4500.0, 9.0, 24.0)] {
        let network = network_with_delay(delay_ms, &[(40, 0.1)]);
        let live = Live::talk(&speech, 1, &network, None, When::Switch).unwrap();
        let reports = &live.reports[0];
        let near = |at: Duration, wanted: f64| (at.as_secs_f64() - wanted).abs() < 0.011;
        for (n, report) in reports.iter().enumerate() {
            assert!(near(report.at, first + 5.0 * n as f64), "{report:?}");
        }
        let begins = reports.iter().find(|report| report.on).unwrap();
        assert!(near(begins.at, on), "{delay_ms} ms: {begins:?}");
    }
}

/// One with a bad network of their own, and nobody else hears of it.
/// The first ping of each talker comes 1.25 s after that of the one before.
#[test]
fn nobody_pings_after_the_end_of_the_call() {
    let speech = speech(2);
    let network = network(&[(10, 0.0)]);
    let scene = Scene {
        networks: vec![&network; 4],
        narrow: None,
        when: When::Never,
        own_clocks: true,
        upload: false,
    };
    let live = Live::play_scene(&speech, &scene).unwrap();
    for (n, (talker, (good, lost))) in live.talkers.iter().zip(&live.counted).enumerate() {
        let pings = (good + lost) as usize - talker.packets.len();
        assert_eq!(pings > 0, n < 2, "{pings} pings of talker {n}");
    }
}

#[test]
fn everybody_has_their_own_network() {
    let speech = speech(40);
    let (bad, good) = (network(&[(40, 0.1)]), network(&[(40, 0.0)]));
    let scene = Scene {
        networks: vec![&bad, &good, &good],
        narrow: None,
        when: When::News,
        own_clocks: true,
        upload: false,
    };
    let live = Live::play_scene(&speech, &scene).unwrap();
    let lost = lost(&live);
    assert!(
        lost[0] > 0.05 && lost[1] == 0.0 && lost[2] == 0.0,
        "{lost:?}"
    );
    assert!(live.copies[1].is_empty() && live.copies[2].is_empty());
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

/// The way that goes to the second exam must never fill a line more than today.
#[test]
fn the_switch_never_sends_more_than_without_copies() {
    let speech = speech(120);
    let parts: Vec<(u64, f64)> = [0.0, 0.1, 0.0, 0.3, 0.0, 0.08]
        .map(|loss| (20, loss))
        .into();
    let network = network(&parts);
    let never = Live::talk(&speech, 1, &network, None, When::Never).unwrap();
    let live = Live::talk(&speech, 1, &network, None, When::Switch).unwrap();
    let on = &seconds(&live)[0];
    assert!(!on.is_empty(), "{on:?}");
    let (now, before) = (&live.talkers[0].packets, &never.talkers[0].packets);
    assert_eq!(now.len(), before.len());
    let (mut copies, mut largest) = (0, 0);
    for (now, before) in now.iter().zip(before) {
        assert_eq!((now.sequence, now.sent), (before.sequence, before.sent));
        assert!(now.opus.len() <= before.opus.len(), "{:?}", now.sent);
        if Opened::of(&now.opus).is_some() {
            copies += 1;
            largest = largest.max(now.opus.len());
        }
    }
    assert!(copies > 1000, "{copies}");
    assert_eq!(largest, 90);
    let missing = |live: &Live| play(&live.call()).1.report().missing();
    let (with, without) = (missing(&live), missing(&never));
    assert!(with < 0.7 * without, "{with} {without}");
}
