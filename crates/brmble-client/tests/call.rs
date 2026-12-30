//! Complete calls with all their threads and real sockets, against the fake server. Only the sound
//! cards are imagined.
//!
//! These run in real time next to other tests, so the limits are wide. `src/call/whole.rs` has the
//! strict ones, with a clock of its own.

mod common;

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use brmble_client::call::*;
use brmble_client::*;
use brmble_device::Backend;
use brmble_device::fake::Spec;
use brmble_device::{Periods, Stats, Status};
use brmble_engine::codec::EncoderConfig;
use brmble_testkit::fake_chat::{FRIEND, FakeChat};
use brmble_testkit::fake_server::{FakeServer, Seen};
use brmble_testkit::path::{LongCheck, Person, Stage, line_up};
use brmble_testkit::relay::Relay;
use common::*;

fn start() -> (FakeServer, Server) {
    let fake = FakeServer::start("secret").unwrap();
    let server = Server {
        address: fake.address(),
        password: "secret".into(),
    };
    (fake, server)
}

/// Voice that the server got, with the end of each utterance.
fn voice(fake: &FakeServer) -> Vec<bool> {
    let seen = fake.seen().into_iter();
    seen.filter_map(|(_, seen)| match seen {
        Seen::Voice { last, .. } => Some(last),
        _ => None,
    })
    .collect()
}

/// Nothing more arrives at the server, and the last that did was the end of an utterance.
fn is_silent(fake: &FakeServer) {
    // What left just now is still on its way.
    thread::sleep(ms(50));
    let before = voice(fake);
    thread::sleep(ms(200));
    assert_eq!(voice(fake).len(), before.len(), "still sending");
    assert_eq!(before.last(), Some(&true), "no clean end");
}

#[test]
fn two_people_hear_each_other() {
    let (_fake, server) = start();
    assert_eq!(hear_each_other(&server), 72_000);
}

#[test]
fn mute_is_complete_when_it_returns() {
    let (fake, server) = start();
    let stage = Stage::new().unwrap();
    let anna = enter(&stage, &server, "anna", Transmit::Continuous);
    let ben = enter(&stage, &server, "ben", Transmit::Continuous);
    ben.call.set_muted(true);
    for round in 0..3 {
        anna.say(sound::speech(5.0), true);
        wait_until("anna is heard", || !ben.call.talking().is_empty());
        thread::sleep(ms(30 * round));
        match round {
            0 => anna.call.set_muted(true),
            1 => anna.call.set_deafened(true),
            _ => anna.call.disconnect(),
        }
        assert!(anna.call.is_muted());
        assert_eq!(anna.call.is_deafened(), round == 1);
        assert!(!anna.call.meter().sending);
        is_silent(&fake);
        // The others heard an end and not a loss.
        wait_until("the end is heard", || ben.call.talking().is_empty());

        match round {
            0 => anna.call.set_muted(false),
            1 => anna.call.set_deafened(false),
            _ => anna.call.connect(),
        }
        wait_until("open again", || !anna.call.is_muted());
    }
    wait_until("anna is heard", || !ben.call.talking().is_empty());
    assert!(ben.call.is_muted());
}

/// The chat gets as much as the server can send, while two people talk. Nobody hears that, and a mute is as quick as
/// always.
#[test]
fn a_flood_of_chat_disturbs_no_voice() {
    use brmble_client::chat::{Chat, ChatConfig, Conversation};

    let (fake, server) = start();
    let written = FakeChat::start().unwrap();
    let chat = Chat::start(ChatConfig {
        api: written.api(),
        identity: Identity::create().unwrap(),
        name: "anna".into(),
        certificate: None,
    })
    .unwrap();
    chat.set_channels([1, 2].into());
    chat.open(Some(Conversation::Channel(1)));
    let done = AtomicBool::new(false);
    let read = thread::scope(|scope| {
        let flood = scope.spawn(|| {
            let text = "flood ".repeat(2000);
            let mut read = 0;
            while !done.load(Ordering::Relaxed) {
                for _ in 0..5 {
                    written.write(1, FRIEND, &text);
                }
                read += usize::from(chat.news(ms(10)).is_some());
            }
            read
        });
        let result = std::panic::catch_unwind(|| {
            assert_eq!(hear_each_other(&server), 72_000);
            let stage = Stage::new().unwrap();
            let anna = enter(&stage, &server, "anna", Transmit::Continuous);
            for _ in 0..20 {
                anna.say(sound::speech(1.0), true);
                wait_until("anna is heard", || anna.call.meter().sending);
                let start = Instant::now();
                anna.call.set_muted(true);
                let time = start.elapsed();
                assert!(time < ms(250), "{time:?}");
                anna.call.set_muted(false);
                wait_until("open again", || !anna.call.is_muted());
            }
            // Not right after the last unmute: that throws away the end of the utterance before it if the network thread
            // did not send it yet.
            anna.say(sound::speech(1.0), true);
            wait_until("anna is heard", || anna.call.meter().sending);
            anna.call.set_muted(true);
            is_silent(&fake);
        });
        done.store(true, Ordering::Relaxed);
        let read = flood.join().unwrap();
        result.unwrap();
        read
    });
    assert!(read > 50, "the chat was not busy: {read}");
}

/// The server mutes: the program shows it, although the user did nothing.
#[test]
fn what_is_shown_follows_the_server() {
    let (fake, server) = start();
    let stage = Stage::new().unwrap();
    let anna = enter(&stage, &server, "anna", Transmit::Continuous);
    wait_until("open", || !anna.call.is_muted());
    // The session closes by itself. Nobody asked the engine.
    fake.kick(fake.session_of("anna").unwrap(), "bye");
    wait_until("closed", || anna.call.is_muted());
}

#[test]
fn only_what_was_said_with_the_key_down_is_heard() {
    let (fake, server) = start();
    let stage = Stage::new().unwrap();
    let anna = enter(&stage, &server, "anna", Transmit::PushToTalk);
    let ben = enter(&stage, &server, "ben", Transmit::PushToTalk);
    anna.say(sound::speech(5.0), true);
    thread::sleep(ms(300));
    assert!(voice(&fake).is_empty());

    // The first packets after a login can get lost in the server.
    anna.call.press();
    wait_until("anna is heard", || !ben.call.talking().is_empty());
    anna.call.release();
    wait_until("the end", || ben.call.talking().is_empty());
    is_silent(&fake);

    let one_word = || {
        ben.heard();
        let down = stage.fake.now();
        anna.call.press();
        thread::sleep(ms(600));
        anna.call.release();
        let up = stage.fake.now();
        thread::sleep(ms(600));
        is_silent(&fake);
        let line = line_up(&ben.heard(), down, 48 * 1300);
        let loud = |sample: &f32| sample.abs() > 1e-3;
        let first = line.iter().position(loud).ok_or("nothing was heard")? / 48;
        let last = line.iter().rposition(loud).unwrap_or(0) / 48;
        let held = (up - down).as_millis() as usize;
        if first < 150 && (held..held + 200 + 150).contains(&last) {
            Ok(())
        } else {
            Err(format!("heard from {first} to {last} ms of {held}"))
        }
    };
    unless_too_busy(one_word, || stage.fake.take_overslept(), || ()).unwrap();
}

#[test]
fn a_call_goes_on_after_the_connection_was_lost() {
    let (_fake, server) = start();
    let relay = Relay::start(server.address).unwrap();
    let stage = Stage::new().unwrap();
    let behind = Server {
        address: relay.address(),
        ..server.clone()
    };
    let anna = enter(&stage, &behind, "anna", Transmit::Continuous);
    let ben = enter(&stage, &server, "ben", Transmit::Continuous);
    until_both_are_heard(&anna, &ben);
    relay.cut();
    wait_until("closed", || anna.call.is_muted());
    wait_until("anna is gone", || ben.call.talking().is_empty());
    wait_until("open again", || !anna.call.is_muted());
    wait_until("both are heard", || {
        !anna.call.talking().is_empty() && !ben.call.talking().is_empty()
    });
    say_and_compare(&anna, &ben);
}

#[test]
fn a_microphone_that_disappears_ends_the_utterance() {
    let (_fake, server) = start();
    let stage = Stage::new().unwrap();
    let anna = enter(&stage, &server, "anna", Transmit::Continuous);
    let ben = enter(&stage, &server, "ben", Transmit::Continuous);
    let broken_off = || anna.call.report().sending.broken_off;
    let unplug = || {
        // A sound card that gets no processor for 60 ms ends the utterance too, and that is right. But
        // then it overslept, and without that nothing may end it before the plug is pulled.
        let begin = broken_off();
        until_both_are_heard(&anna, &ben);
        let plugged_in = broken_off();
        stage.fake.unplug(&anna.microphone);
        stage.fake.unplug(&ben.speaker);
        // Shown although ben has no loudspeaker any more.
        wait_until("the end", || ben.call.talking().is_empty());
        match (plugged_in - begin, broken_off() - plugged_in) {
            (0, 1) => Ok(()),
            (before, after) => Err(format!(
                "broken off: {before} before the end, {after} at the end"
            )),
        }
    };
    let plug_in = || {
        stage.fake.plug_in(&anna.microphone);
        stage.fake.plug_in(&ben.speaker);
    };
    unless_too_busy(unplug, || stage.fake.take_overslept(), plug_in).unwrap();
    let is_lost = |(_, event): (_, brmble_device::Event)| {
        matches!(event, brmble_device::Event::Stopped { .. })
    };
    assert!(anna.devices.try_iter().any(is_lost));
    plug_in();
    wait_until("anna is back", || !ben.call.talking().is_empty());
    ben.heard();
    wait_until("the loudspeaker is back", || !ben.heard().is_empty());
    say_and_compare(&anna, &ben);
}

/// The microphone of the headset is the only one, so there is no voice before the user agrees.
#[test]
fn a_bluetooth_headset_waits_for_a_yes() {
    let (_fake, server) = start();
    let stage = Stage::new().unwrap();
    let ben = enter(&stage, &server, "ben", Transmit::Continuous);
    let headset = Spec {
        connection: Connection::Bluetooth,
        ..Spec::default()
    };
    let wait = |allowed: Vec<DeviceId>, name: &str| {
        let config = CallConfig {
            bluetooth: allowed,
            ..call_config(Transmit::Continuous)
        };
        let speaker = Spec::default();
        let anna = stage.enter(
            common::config(&server, name),
            config,
            headset.clone(),
            speaker,
        );
        let anna = anna.unwrap();
        anna.say(sound::speech(5.0), true);
        anna
    };
    let anna = wait(vec![], "anna");
    wait_until("the question", || anna.call.bluetooth_question().is_some());
    let asked = anna.call.bluetooth_question().unwrap();
    assert_eq!(asked.id, anna.microphone);
    thread::sleep(ms(1000));
    assert_eq!(stage.fake.opened(&anna.microphone), 0);
    assert!(ben.call.talking().is_empty());

    anna.call.allow_bluetooth(asked.id);
    wait_until("anna is heard", || !ben.call.talking().is_empty());
    assert_eq!(anna.call.bluetooth_question(), None);
    // The same choice once more is no reason for a gap.
    let same = Selection::Fixed(anna.microphone.clone());
    anna.call.set_microphone(same);
    thread::sleep(ms(300));
    assert_eq!(stage.fake.opened(&anna.microphone), 1);
    drop(anna);

    // The next call knows the answer.
    let again = wait(vec![DeviceId("fake:microphone of again".into())], "again");
    wait_until("again is heard", || !ben.call.talking().is_empty());
    assert_eq!(again.call.bluetooth_question(), None);
}

#[test]
fn volumes_are_told_as_the_engine_has_them() {
    let (fake, server) = start();
    let stage = Stage::new().unwrap();
    let anna = enter(&stage, &server, "anna", Transmit::Continuous);
    let ben = enter(&stage, &server, "ben", Transmit::Continuous);
    let id = fake.session_of("ben").unwrap();
    // The server knows ben a moment before anna does, and a level for somebody unknown is lost.
    wait_until("anna knows ben", || {
        anna.call.snapshot().users.contains_key(&id)
    });
    assert_eq!(
        (anna.call.volume(), anna.call.level(id)),
        (1.0, Level::default())
    );
    for (wish, volume) in [(0.5, 0.5), (1e9, Level::MAX), (f32::NAN, 0.0), (-1.0, 0.0)] {
        let level = |volume| Level {
            volume,
            muted: true,
        };
        assert!(anna.call.set_volume(wish));
        anna.call.set_level(id, level(wish));
        wait_until("both are in force", || {
            anna.call.volume() == volume && anna.call.level(id) == level(volume)
        });
    }
    assert!(anna.call.set_transmit(Transmit::PushToTalk));
    wait_until("the key", || anna.call.transmit() == Transmit::PushToTalk);

    // Nobody is there with this id, so nothing happens.
    anna.call.set_level(id + 1, anna.call.level(id));
    thread::sleep(ms(300));
    assert_eq!(anna.call.level(id + 1), Level::default());
    drop(ben);
    wait_until("ben left", || anna.call.level(id) == Level::default());
}

/// The server gives an id again later. Whoever gets it was muted by nobody.
#[test]
fn nobody_inherits_the_level_of_somebody_else() {
    let (fake, server) = start();
    let stage = Stage::new().unwrap();
    let anna = enter(&stage, &server, "anna", Transmit::Continuous);
    let muted = Level {
        muted: true,
        ..Level::default()
    };
    let loud = |listener: &Person| {
        let heard = listener.heard();
        let mut samples = heard.iter().flat_map(|played| &played.samples);
        samples.any(|sample| sample.abs() > 0.05)
    };
    for (late, names) in [(false, ["ben", "carl"]), (true, ["dora", "emma"])] {
        let ben = enter(&stage, &server, names[0], Transmit::Continuous);
        let id = fake.session_of(names[0]).unwrap();
        ben.say(sound::speech(5.0), true);
        wait_until("ben is heard", || loud(&anna));
        if !late {
            anna.call.set_level(id, muted);
            thread::sleep(ms(300));
            assert_eq!(anna.call.level(id), muted);
            anna.heard();
            thread::sleep(ms(1000));
            assert!(!loud(&anna));
        }
        drop(ben);
        wait_until("ben left", || !anna.call.snapshot().users.contains_key(&id));
        if late {
            // The user still sees ben for a moment.
            anna.call.set_level(id, muted);
        }
        fake.give_next(id);
        let carl = enter(&stage, &server, names[1], Transmit::Continuous);
        assert_eq!(fake.session_of(names[1]), Some(id));
        assert_eq!(anna.call.level(id), Level::default());
        anna.heard();
        carl.say(sound::speech(5.0), true);
        wait_until("carl is heard", || loud(&anna));
        drop(carl);
        wait_until("carl left", || {
            !anna.call.snapshot().users.contains_key(&id)
        });
        fake.give_next(id + 10);
    }
}

/// A busy computer proves nothing. A failure without that does, at the first try.
#[test]
fn only_a_busy_computer_gets_another_try() {
    // How late the sound card is in each try, and how many of them fail. Returns the number of tries.
    // It is also very late before the first one and between them, which excuses nothing.
    let run = |during: [u64; 3], failures: usize| {
        let (tries, late) = (Cell::new(0), Cell::new(ms(500)));
        let test = || {
            late.set(late.get().max(ms(during[tries.get()])));
            tries.set(tries.get() + 1);
            if tries.get() > failures {
                return Ok(());
            }
            Err("wrong".to_owned())
        };
        let result = unless_too_busy(test, || late.take(), || late.set(ms(500)));
        (tries.get(), result.is_ok())
    };
    assert_eq!(run([500, 0, 0], 0), (1, true));
    assert_eq!(run([9, 500, 500], 1), (1, false));
    assert_eq!(run([10, 0, 0], 1), (2, true));
    assert_eq!(run([10, 9, 500], 2), (2, false));
    assert_eq!(run([500, 500, 500], 3), (3, false));
}

/// Dropping a call in the middle of a word: a clean end, and it does not take long.
#[test]
fn the_end_of_a_call_is_clean_and_quick() {
    let (fake, server) = start();
    let stage = Stage::new().unwrap();
    let anna = enter(&stage, &server, "anna", Transmit::Continuous);
    anna.say(sound::speech(5.0), true);
    wait_until("anna is sent", || voice(&fake).len() > 20);
    // The real server also handles UDP before the end of the connection, usually.
    fake.delay_tcp(ms(100));
    let microphone = anna.microphone.clone();
    let start = Instant::now();
    drop(anna.call);
    assert!(start.elapsed() < ms(1500), "{:?}", start.elapsed());
    assert!(!stage.fake.is_open(&microphone));
    is_silent(&fake);
}

/// A call without devices still connects, and the loudspeaker of somebody else works.
#[test]
fn copies_go_along_while_the_server_misses_much() {
    let (_fake, server) = start();
    copies_go_along(&server);
}

#[test]
fn a_call_can_be_without_devices() {
    let (_fake, server) = start();
    let stage = Stage::new().unwrap();
    let anna = enter(&stage, &server, "anna", Transmit::Continuous);
    anna.say(sound::speech(5.0), true);
    let backend: Arc<dyn Backend> = Arc::new(brmble_device::NoDevices::default());
    let nobody = CallConfig {
        microphone: None,
        loudspeaker: None,
        ..call_config(Transmit::Continuous)
    };
    let started = Call::start(backend, config(&server, "ben"), nobody).unwrap();
    started.call.connect();
    wait_until("anna is shown", || !started.call.talking().is_empty());
    let report = started.call.report();
    assert_eq!((report.microphone, report.loudspeaker), (None, None));
    assert_eq!(report.sending.counters.packets, 0);
}

/// The hardest work for the playout thread: ten people talk, and all lose the same packets. The sound
/// has to be ready within 5 ms after the thread was woken.
///
/// `cargo test --release -p brmble-client --test call ten_people -- --ignored --nocapture`
#[test]
#[ignore = "takes a minute and needs a computer with nothing else to do"]
fn ten_people_who_lose_the_same_packets() {
    let (fake, server) = start();
    let relay = Relay::start(server.address).unwrap();
    let behind = Server {
        address: relay.address(),
        ..server.clone()
    };
    let packets = sound::encode(EncoderConfig::new(72_000), &sound::speech(20.0), 480);
    let mut talkers: Vec<_> = (0..10)
        .map(|n| Client::start(config(&server, &format!("talker {n}"))).unwrap())
        .collect();
    for talker in &talkers {
        talker.client.connect();
    }
    let ready = |now: Snapshot| now.voice_blocked.is_none();
    wait_until("everybody", || {
        talkers.iter().all(|t| ready(t.client.snapshot()))
    });

    // The loudspeaker of the owner with 7 ms, and the shortest period that Windows offers.
    for period in [336, 144] {
        let stage = Stage::new().unwrap();
        let speaker = Spec {
            periods: Periods {
                default: 480,
                step: 48,
                shortest: period,
                longest: 480,
            },
            ..Spec::default()
        };
        let mut calls = call_config(Transmit::PushToTalk);
        calls.playout.talkers = 16;
        let anna = stage.enter(config(&behind, "anna"), calls, Spec::default(), speaker);
        let anna = anna.unwrap();
        wait_until("voice", || {
            ready(anna.call.snapshot()) && anna.call.snapshot().statistics.route == Route::Udp
        });
        let stop = std::sync::atomic::AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                let start = Instant::now();
                let base = fake.seen().len() as u64;
                for n in 0u32.. {
                    if stop.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    for (index, talker) in talkers.iter_mut().enumerate() {
                        let packet = &packets[(n as usize + index * 191) % packets.len()];
                        let sequence = base + u64::from(n);
                        let _ = talker.voice_sender.send(sequence, packet, false);
                    }
                    thread::sleep((ms(10) * (n + 1)).saturating_sub(start.elapsed()));
                }
            });
            // One packet of everybody is gone, or two, or five.
            for round in 0..60 {
                thread::sleep(ms(400 - 10 * (round % 7)));
                relay.block_udp(true);
                thread::sleep(ms([10, 20, 50][round as usize % 3]));
                relay.block_udp(false);
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let report = anna.call.report();
        let (status, stats): (Status, Stats) = report.loudspeaker.unwrap();
        println!("{status:?}\n{stats:?}");
        println!("round {}", report.receiving.round);
        println!("{:?}", report.receiving.counters);
        assert_eq!((stats.underruns, stats.late), (0, 0));
        let counters = report.receiving.counters;
        assert!(counters.deep + counters.plain > 100 * 480);
        assert!(report.receiving.round.most < 5.0);
    }
}

/// The same as `an_hour_of_talking_is_heard_completely` in `src/call/whole.rs`, but in real time, with
/// all threads and real sockets. `BRMBLE_TEST_MINUTES` makes it shorter.
///
/// `cargo test --release -p brmble-client --test call an_hour -- --ignored --nocapture`
#[test]
#[ignore = "takes an hour"]
fn an_hour_in_real_time() {
    let minutes = std::env::var("BRMBLE_TEST_MINUTES").map_or(60, |text| text.parse().unwrap());
    let (_fake, server) = start();
    let stage = Stage::new().unwrap();
    let with_clock = |ppm| Spec {
        ppm,
        ..Spec::default()
    };
    let talks = call_config(Transmit::Continuous);
    let anna = stage.enter(
        config(&server, "anna"),
        talks.clone(),
        with_clock(40.0),
        with_clock(0.0),
    );
    let ben = stage.enter(
        config(&server, "ben"),
        talks,
        with_clock(0.0),
        with_clock(-60.0),
    );
    let (anna, ben) = (anna.unwrap(), ben.unwrap());
    let voice = sound::speech(20.0);
    let start = anna.say(voice.clone(), true);
    thread::sleep(ms(5000));
    let before = faults(&anna, &ben);
    ben.heard();
    let mut check = LongCheck::new(voice, start, stage.fake.now());
    // One thread looks while the others work, so this does not hold them up.
    let (time, look) = (Duration::from_secs(60 * minutes), Duration::from_secs(20));
    let (pieces, mut delays) = compare_for(time, look, &stage, (&anna, &ben), &mut check).unwrap();
    delays.sort_by(f64::total_cmp);
    let at = |share: f64| delays[((delays.len() - 1) as f64 * share) as usize];
    println!(
        "{} of {pieces} pieces of 200 ms are there. Microphone to loudspeaker p5 {:.1}, p50 {:.1}, \
         p95 {:.1}, most {:.1} ms",
        delays.len(),
        at(0.05),
        at(0.5),
        at(0.95),
        at(1.0)
    );
    let (sent, played) = (anna.call.report().sending, ben.call.report().receiving);
    println!(
        "microphone {}\nwaited     {}\nqueued     {}",
        sent.microphone, sent.waited, sent.queued
    );
    println!(
        "buffered   {}\nspeaker    {}",
        played.buffered, played.loudspeaker
    );
    println!(
        "round      {}\n{:?}\n{:?}",
        played.round, sent.counters, played.counters
    );
    // A third of the speech is pauses.
    assert!(pieces > minutes as usize * 180, "{pieces}");
    assert_eq!(delays.len(), pieces);
    assert_eq!(faults(&anna, &ben), before);
}

/// Compares what is said and heard in the next `time`, every `look`. Returns the number of pieces, and
/// the delay in ms of each that is there. An error as soon as nothing more is heard to compare.
fn compare_for(
    time: Duration,
    look: Duration,
    stage: &Stage,
    (anna, ben): (&Person, &Person),
    check: &mut LongCheck,
) -> Result<(usize, Vec<f64>), String> {
    let begin = stage.fake.now();
    let (mut pieces, mut delays) = (0, Vec::new());
    let mut seen = faults(anna, ben);
    let (mut checked, mut since) = (check.checked(), Instant::now());
    let end = checked + time;
    while check.checked() < end {
        thread::sleep(look);
        let at = (stage.fake.now() - begin).as_secs();
        for piece in check.hear(&ben.heard()) {
            pieces += 1;
            match piece.likeness > 0.8 {
                true => delays.push(piece.delay as f64 / 48.0),
                false => println!("{at} s: {piece:?}"),
            }
        }
        let now = faults(anna, ben);
        if now != seen {
            println!("{at} s: {now:?}");
            seen = now;
        }
        if check.checked() > checked {
            (checked, since) = (check.checked(), Instant::now());
        } else if since.elapsed() > 2 * look + ms(1000) {
            return Err(format!("nothing was heard any more at {at} s: {now:?}"));
        }
    }
    Ok((pieces, delays))
}

#[test]
fn a_long_test_ends_when_nothing_is_heard_any_more() {
    let (_fake, server) = start();
    let stage = Stage::new().unwrap();
    let anna = enter(&stage, &server, "anna", Transmit::Continuous);
    let ben = enter(&stage, &server, "ben", Transmit::Continuous);
    let voice = sound::speech(5.0);
    let start = anna.say(voice.clone(), true);
    wait_until("anna is heard", || !ben.call.talking().is_empty());
    ben.heard();
    let mut check = LongCheck::new(voice, start, stage.fake.now());
    let begin = Instant::now();
    let mut compare = |time| compare_for(time, ms(200), &stage, (&anna, &ben), &mut check);
    assert!(compare(ms(1000)).unwrap().0 > 2);
    stage.fake.unplug(&ben.speaker);
    let error = compare(ms(60_000)).unwrap_err();
    assert!(error.contains("nothing was heard"), "{error}");
    assert!(begin.elapsed() < Duration::from_secs(20));
}

/// Everything that can go wrong between anna's microphone and ben's loudspeaker.
fn faults(anna: &Person, ben: &Person) -> [u64; 20] {
    let (sent, played) = (anna.call.report(), ben.call.report());
    let device = |device: Option<(Status, Stats)>| device.unwrap().1;
    let (microphone, speaker) = (device(sent.microphone), device(played.loudspeaker));
    let (sending, heard) = (sent.sending, played.receiving.counters);
    [
        microphone.gaps,
        microphone.lost,
        microphone.dropped,
        speaker.late,
        speaker.starved,
        speaker.underruns,
        speaker.missed,
        sending.refused,
        sending.broken_off,
        sending.counters.failed,
        heard.late,
        heard.duplicates,
        heard.strays,
        heard.invalid,
        heard.no_room,
        heard.discarded,
        heard.from_fec,
        heard.deep,
        heard.plain,
        played.receiving.unheard,
    ]
}
