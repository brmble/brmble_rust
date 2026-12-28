//! Items 5 to 8: pings, UDP or tunnel, getting UDP back, and resynchronising the encryption.

use std::time::Duration;

use brmble_proto::control::messages::{self, CryptSetup};
use brmble_proto::control::{ControlMessage, tunnel_frame};
use brmble_proto::copies::{CopyNews, CopySwitch};
use brmble_proto::packet::Packet;
use brmble_proto::*;

use crate::rig::*;

fn tcp_pings(rig: &Rig) -> Vec<messages::Ping> {
    let pings = rig.sent.iter().filter_map(|(_, sent)| match sent {
        Sent::Message(ControlMessage::Ping(ping)) => Some(*ping),
        _ => None,
    });
    pings.collect()
}

fn resync_requests(rig: &Rig) -> usize {
    rig.times(&Sent::Message(CryptSetup::default().into()))
        .len()
}

/// Both of us talk for a while, ten times per second. Returns how many packets of Bob arrived.
fn talk(rig: &mut Rig, seconds: u64) -> usize {
    let mut heard = 0;
    for _ in 0..seconds * 10 {
        rig.speak().ok();
        heard += usize::from(rig.bob_speaks());
        rig.run(ms(100));
    }
    heard
}

/// A server from before 1.5 only knows the old format, and says so by its version. A new one takes ours for the new
/// format, because we announce 1.5.
#[test]
fn format_follows_the_version_of_the_server() {
    let mut rig = Rig::new(config());
    for version in [0x01_03_04, 0x01_04_ff, 0x01_05_00, 0x01_06_00, 0x02_00_00] {
        // It was replaced by another one while we were away.
        rig.server.version = version;
        rig.session.on_connection_lost(rig.now);
        rig.connect();
        rig.run(secs(3));
        assert_eq!(rig.route(), Route::Udp, "{version:x}");
        rig.server.understood = 0;
        assert_eq!(talk(&mut rig, 10), 100, "{version:x}");
        assert_eq!(rig.server.understood, 100, "{version:x}");

        rig.server.uplink = false;
        talk(&mut rig, 12);
        assert_eq!(rig.route(), Route::Tunnel, "{version:x}");
        assert_eq!(talk(&mut rig, 5), 50, "{version:x}");
        rig.server.uplink = true;
        talk(&mut rig, 10);
        assert_eq!(rig.route(), Route::Udp, "{version:x}");
        assert_eq!(rig.server.not_understood, 0, "{version:x}");
        assert_eq!(rig.session.statistics().dropped, Dropped::default());
    }
}

/// No server does this, and then both sides would no longer understand each other.
#[test]
fn a_version_in_the_middle_of_a_call_changes_nothing() {
    for (version, other) in [(0x01_05_00, 0x01_04_00), (0x01_04_00, 0x01_05_00)] {
        let mut rig = Rig::new(config());
        rig.server.version = version;
        rig.connect();
        rig.run(secs(3));
        assert_eq!(rig.route(), Route::Udp, "{version:x}");
        for late in [None, Some(other)] {
            rig.receive(messages::Version {
                version_v1: late,
                ..Default::default()
            });
            rig.server.understood = 0;
            assert_eq!(talk(&mut rig, 10), 100, "{version:x} {late:?}");
            assert_eq!(rig.server.understood, 100, "{version:x} {late:?}");
            assert_eq!(rig.server.not_understood, 0, "{version:x} {late:?}");
            assert_eq!(rig.session.statistics().dropped, Dropped::default());
        }
    }
}

#[test]
fn item_05_pings_over_both_ways_every_five_seconds() {
    let mut rig = Rig::new(config());
    let start = rig.now;
    rig.connect();
    assert_eq!(rig.times(&Sent::Ping(Route::Udp))[0], start, "at once");
    rig.run(secs(20));
    let expected = [0, 5, 10, 15, 20].map(|seconds| start + secs(seconds));
    assert_eq!(rig.times(&Sent::Ping(Route::Udp)), expected);
    assert_eq!(tcp_pings(&rig).len(), 5);

    for _ in 0..3 {
        rig.bob_speaks();
    }
    rig.run(secs(5));
    let last = tcp_pings(&rig)[5];
    // Three packets of voice, and echoes at 0, 5, 10, 15, from 20 to 24 s, and one more when the voice
    // stopped without an end.
    assert_eq!((last.good(), last.lost()), (13, 0));
    assert_eq!(rig.session.statistics().received_by_server.lost, 0);
}

#[test]
fn item_05_silent_server_times_out() {
    let mut rig = Rig::online();
    rig.server.answers_tcp = false;
    let start = rig.now;
    rig.run(secs(26));
    let (reason, retry_at) = rig.offline_reason().unwrap();
    assert_eq!(reason, &OfflineReason::TimedOut);
    let gone = retry_at.unwrap() - secs(2) - start;
    assert!((secs(20)..=secs(25)).contains(&gone), "{gone:?}");
}

#[test]
fn item_06_tunnel_until_udp_is_proven() {
    let mut rig = Rig::new(config());
    rig.server.uplink = false;
    rig.connect();
    assert_eq!(rig.speak(), Ok(()));
    assert!(rig.bob_speaks(), "through the tunnel");
    assert_eq!(rig.route(), Route::Tunnel);
    rig.run(secs(12));

    rig.server.uplink = true;
    rig.forget();
    rig.run(secs(1));
    assert_eq!(rig.events, [Event::Route(Route::Udp)]);
    rig.speak().unwrap();
    assert!(matches!(
        rig.sent.last().unwrap().1,
        Sent::Voice {
            route: Route::Udp,
            ..
        }
    ));
}

#[test]
fn item_06_voice_over_udp_also_proves_it() {
    let mut rig = Rig::new(config());
    rig.server.drops_ping_echoes = true;
    rig.connect();
    assert_eq!(rig.route(), Route::Tunnel);
    // Our ping over UDP overtook the notice that we use the tunnel.
    rig.server.use_udp = true;
    assert!(rig.bob_speaks());
    assert_eq!(rig.route(), Route::Udp);
}

/// UDP counted as dead already when the first voice proved it. It must be able to die again.
#[test]
fn item_06_udp_proven_late_by_voice_can_still_die() {
    let mut rig = Rig::new(config());
    rig.server.drops_ping_echoes = true;
    rig.connect();
    rig.run(secs(10));
    rig.server.use_udp = true;
    assert!(rig.bob_speaks());
    assert_eq!(rig.route(), Route::Udp);

    rig.server.uplink = false;
    rig.server.downlink = false;
    rig.run(secs(9));
    assert_eq!(rig.route(), Route::Tunnel);
    assert!(rig.bob_speaks());
}

#[test]
fn item_06_dead_udp_is_noticed_when_no_ping_is_answered() {
    let mut rig = Rig::online();
    rig.server.uplink = false;
    rig.server.downlink = false;
    rig.run(secs(9));
    let notices = rig.times(&Sent::Ping(Route::Tunnel));
    assert_eq!(rig.events, [Event::Route(Route::Tunnel)]);
    // The first ping without an answer, and then one every 50 ms from the moment that is late.
    let pings = rig.times(&Sent::Ping(Route::Udp));
    let after = pings[..16]
        .iter()
        .map(|time| (*time - pings[0]).as_micros());
    let expected = std::iter::once(0).chain((100_000..=800_000).step_by(50_000));
    assert_eq!(after.collect::<Vec<_>>(), expected.collect::<Vec<_>>());
    assert_eq!(pings[15], notices[0]);
}

/// Time from the death of UDP to the change to the tunnel, for any moment between two pings. `before`
/// and `during` say what happens every 20 ms.
fn time_to_the_tunnel(before: fn(&mut Rig), during: fn(&mut Rig)) -> (Time, Time) {
    let times = (0..250).map(|offset| {
        let mut rig = Rig::online();
        rig.run(secs(20));
        // Bob said something a while ago.
        rig.bob_speaks();
        for _ in 0..offset {
            before(&mut rig);
            rig.run(ms(20));
        }
        rig.server.uplink = false;
        rig.server.downlink = false;
        let died = rig.now;
        while rig.route() == Route::Udp {
            during(&mut rig);
            rig.run(ms(10));
        }
        rig.now - died
    });
    times.fold((Time::MAX, Time::ZERO), |(min, max), time| {
        (min.min(time), max.max(time))
    })
}

#[test]
fn item_06_a_conversation_loses_a_second() {
    let speak: fn(&mut Rig) = |rig| rig.speak().unwrap();
    let listen: fn(&mut Rig) = |rig| {
        rig.bob_speaks();
    };
    let nothing: fn(&mut Rig) = |_| {};
    for (name, before, during, limit) in [
        ("we talk", speak, speak, 1060),
        ("bob talks", listen, listen, 960),
        ("we start to talk", nothing, speak, 1060),
        // Nothing comes in, and nothing tells us that something should.
        ("bob starts to talk", nothing, listen, 1810),
    ] {
        let (min, max) = time_to_the_tunnel(before, during);
        println!("{name}: {min:?} to {max:?}");
        assert!(max <= ms(limit), "{name}: {max:?}");
    }
}

/// After a long silence we ask only every 5 s. Our own voice makes us ask at once.
#[test]
fn item_06_dead_udp_is_noticed_in_silence_too() {
    let mut rig = Rig::online();
    rig.run(ms(20_010));
    rig.server.uplink = false;
    rig.server.downlink = false;
    let died = rig.now;
    while rig.route() == Route::Udp {
        rig.run(ms(10));
    }
    assert!(rig.now - died <= ms(5810));
}

#[test]
fn item_05_pings_are_faster_during_a_conversation() {
    let mut rig = Rig::online();
    rig.run(secs(20));
    rig.forget();
    let start = rig.now;
    talk(&mut rig, 5);
    rig.run(secs(30));
    let pings = rig.times(&Sent::Ping(Route::Udp));
    let count = |from: u64, until: u64| {
        let time = start + secs(from)..start + secs(until);
        pings.iter().filter(|ping| time.contains(ping)).count()
    };
    assert_eq!(count(1, 4), 12, "four per second while we talk");
    assert_eq!(
        count(6, 14),
        8,
        "one per second in the rest of a conversation"
    );
    assert!(count(16, 35) <= 4, "one every 5 s in silence");
    assert_eq!(tcp_pings(&rig).len(), 7, "these stay at 5 s");
}

/// Voice of others shows that UDP works, so somebody who listens asks less often.
#[test]
fn item_05_pings_are_slower_for_a_listener() {
    let mut rig = Rig::online();
    rig.run(secs(20));
    rig.forget();
    for _ in 0..500 {
        assert!(rig.bob_speaks());
        rig.run(ms(20));
    }
    let pings = rig.times(&Sent::Ping(Route::Udp)).len();
    assert!((9..=11).contains(&pings), "{pings}");
}

#[test]
fn item_06_a_short_outage_changes_nothing() {
    for offset in 0..50 {
        for (we, bob) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut rig = Rig::online();
            let speak = |rig: &mut Rig, time: Duration| {
                for _ in 0..time.as_millis() / 20 {
                    if we {
                        rig.speak().unwrap();
                    }
                    if bob {
                        rig.bob_speaks();
                    }
                    rig.run(ms(20));
                }
            };
            speak(&mut rig, secs(5));
            rig.run(ms(offset * 21));
            rig.server.uplink = false;
            rig.server.downlink = false;
            // The decision falls at a ping, and those are 50 ms apart.
            speak(&mut rig, ms(740));
            rig.server.uplink = true;
            rig.server.downlink = true;
            speak(&mut rig, secs(5));
            assert_eq!(
                rig.times(&Sent::Ping(Route::Tunnel)),
                [],
                "{offset} {we} {bob}"
            );
            assert_eq!(rig.route(), Route::Udp);
        }
    }
}

/// A computer that slept did not ask anything, so it cannot know that UDP is dead.
#[test]
fn item_06_a_pause_of_the_client_changes_nothing() {
    let mut rig = Rig::online();
    talk(&mut rig, 5);
    rig.forget();
    // A ping leaves, and its answer waits in the socket while the client stands still.
    rig.server.drops_ping_echoes = true;
    rig.run(ms(260));
    rig.server.drops_ping_echoes = false;
    rig.now += secs(10);
    rig.session.on_timeout(rig.now);
    rig.settle();
    talk(&mut rig, 5);
    assert_eq!(rig.events.iter().filter(is_route).count(), 0);
}

/// The same when it stands still in the middle of a burst of losses. The answers that came in that
/// time are still in the socket.
#[test]
fn item_06_a_pause_in_the_middle_of_losses_is_no_silence() {
    for lost in [300, 450, 600, 740] {
        for pause in [160, 250, 500, 3000] {
            let mut rig = Rig::online();
            talk(&mut rig, 5);
            rig.forget();
            rig.server.uplink = false;
            for _ in 0..lost / 10 {
                rig.speak().unwrap();
                rig.run(ms(10));
            }
            rig.server.uplink = true;
            rig.now += ms(pause);
            rig.session.on_timeout(rig.now);
            rig.settle();
            talk(&mut rig, 5);
            assert_eq!(
                rig.events.iter().filter(is_route).count(),
                0,
                "{lost} ms without an answer, then {pause} ms without us"
            );
        }
    }
}

/// After such a pause a dead UDP is still found, with fresh pings.
#[test]
fn item_06_dead_udp_is_noticed_after_a_pause() {
    let mut rig = Rig::online();
    talk(&mut rig, 5);
    rig.server.uplink = false;
    rig.server.downlink = false;
    for _ in 0..50 {
        rig.speak().unwrap();
        rig.run(ms(10));
    }
    rig.now += ms(500);
    let woke = rig.now;
    while rig.route() == Route::Udp {
        rig.speak().unwrap();
        rig.run(ms(10));
    }
    let took = rig.now - woke;
    assert!((ms(800)..=ms(860)).contains(&took), "{took:?}");
}

/// The network is gone in both ways, and TCP with it. Returns the pings over TCP since then.
fn all_is_silent(rig: &mut Rig, time: Duration) -> Vec<messages::Ping> {
    talk(rig, 5);
    rig.forget();
    rig.server.uplink = false;
    rig.server.downlink = false;
    rig.server.answers_tcp = false;
    speak_for(rig, time);
    tcp_pings(rig)
}

fn speak_for(rig: &mut Rig, time: Duration) {
    for _ in 0..time.as_millis() / 10 {
        rig.speak().unwrap();
        rig.run(ms(10));
    }
}

/// TCP crosses the same network, so voice through the tunnel would get there later or not at all.
#[test]
fn item_06_voice_stays_on_udp_while_tcp_is_silent_too() {
    let mut rig = Rig::online();
    let stuck = all_is_silent(&mut rig, secs(12));
    assert!(
        stuck.len() <= 4,
        "one more than usual at most, because each can get stuck: {}",
        stuck.len()
    );
    // UDP is back first. What was stuck in TCP comes after it and changes nothing.
    rig.server.uplink = true;
    rig.server.downlink = true;
    speak_for(&mut rig, ms(100));
    for ping in stuck {
        rig.receive(ping);
    }
    rig.server.answers_tcp = true;
    talk(&mut rig, 5);
    assert_eq!(rig.events.iter().filter(is_route).count(), 0);
    assert_eq!(rig.times(&Sent::Ping(Route::Tunnel)), []);
}

/// TCP is back first. A ping that was stuck in it does not say how it is now, so we ask again.
#[test]
fn item_06_the_first_way_that_answers_gets_the_voice() {
    // In the longest one two pings got stuck.
    for silent in [1500, 2500, 3500, 6500] {
        let mut rig = Rig::online();
        let stuck = all_is_silent(&mut rig, ms(silent));
        assert_eq!(rig.route(), Route::Udp);
        rig.server.answers_tcp = true;
        for ping in stuck {
            rig.receive(ping);
        }
        // A question and a decision at the next pings.
        speak_for(&mut rig, ms(50));
        assert_eq!(rig.route(), Route::Udp, "{silent} ms");
        speak_for(&mut rig, ms(60));
        assert_eq!(rig.route(), Route::Tunnel, "{silent} ms");
        assert!(!rig.server.use_udp);
    }
}

/// The regular ping over TCP leaves together with the first one over UDP that gets lost. The server
/// returns our time in microseconds, and that must not make the answer seem older than the silence.
#[test]
fn item_06_a_ping_over_tcp_from_the_begin_of_the_silence_counts() {
    let mut rig = Rig::online();
    speak_for(&mut rig, ms(4990));
    rig.forget();
    rig.server.uplink = false;
    rig.server.downlink = false;
    let died = rig.now;
    speak_for(&mut rig, ms(10));
    let pings = rig.sent.iter().filter(|(_, sent)| {
        let over_tcp = matches!(sent, Sent::Message(ControlMessage::Ping(_)));
        over_tcp || *sent == Sent::Ping(Route::Udp)
    });
    let times: Vec<Time> = pings.map(|(time, _)| *time).collect();
    assert_eq!(times, [died + ms(10); 2], "one over TCP and one over UDP");
    while rig.route() == Route::Udp {
        assert!(rig.now - died <= ms(900), "still on UDP");
        speak_for(&mut rig, ms(10));
    }
    assert_eq!(tcp_pings(&rig).len(), 1, "no reason to ask again");
}

/// Every answer counts once.
#[test]
fn item_06_a_second_copy_of_an_answer_over_tcp_changes_nothing() {
    // Of one that was stuck: it is not the answer to our second question.
    let mut rig = Rig::online();
    let stuck = all_is_silent(&mut rig, ms(1500));
    assert_eq!(stuck.len(), 1);
    rig.receive(stuck[0]);
    rig.receive(stuck[0]);
    speak_for(&mut rig, ms(1000));
    assert_eq!(rig.route(), Route::Udp);
    let asked = tcp_pings(&rig);
    assert_eq!(asked.len(), 2);
    rig.receive(asked[1]);
    speak_for(&mut rig, ms(60));
    assert_eq!(rig.route(), Route::Tunnel);

    // Of one that was answered at once: we do not have to ask again.
    let mut rig = Rig::online();
    talk(&mut rig, 4);
    speak_for(&mut rig, ms(700));
    rig.forget();
    rig.server.uplink = false;
    rig.server.downlink = false;
    speak_for(&mut rig, ms(310));
    let answered = tcp_pings(&rig);
    assert_eq!(answered.len(), 1);
    speak_for(&mut rig, ms(300));
    rig.receive(answered[0]);
    while rig.route() == Route::Udp {
        speak_for(&mut rig, ms(10));
    }
    assert_eq!(tcp_pings(&rig).len(), 1);
}

/// The regular ping from just before the silence got stuck. When it is answered, the question that
/// left after it is still on its way.
#[test]
fn item_06_a_late_answer_from_before_the_silence_is_no_reason_to_ask_again() {
    let mut rig = Rig::online();
    talk(&mut rig, 4);
    rig.forget();
    rig.server.answers_tcp = false;
    speak_for(&mut rig, ms(1300));
    assert_eq!(tcp_pings(&rig).len(), 1);
    rig.server.uplink = false;
    rig.server.downlink = false;
    speak_for(&mut rig, ms(1100));
    let stuck = tcp_pings(&rig);
    assert_eq!(stuck.len(), 2, "the regular one and the question");
    rig.receive(stuck[0]);
    speak_for(&mut rig, ms(500));
    assert_eq!(tcp_pings(&rig).len(), 2);
    assert_eq!(rig.route(), Route::Udp);
}

/// A TCP that is always a second slower than UDP is still better than a dead UDP.
#[test]
fn item_06_a_slow_tunnel_replaces_a_dead_udp() {
    let mut rig = Rig::online();
    all_is_silent(&mut rig, Duration::ZERO);
    let died = rig.now;
    let mut answered = 0;
    while rig.route() == Route::Udp {
        // Until we ask, and twice the time for an answer.
        assert!(rig.now - died <= ms(3100), "still on UDP");
        speak_for(&mut rig, ms(10));
        let pings = tcp_pings(&rig);
        if let Some(ping) = pings.get(answered)
            && rig.now >= Duration::from_micros(ping.timestamp()) + secs(1)
        {
            rig.receive(*ping);
            answered += 1;
        }
    }
}

/// We stood still while packets got lost. TCP is read first after that, but the answers over UDP
/// are there as well.
#[test]
fn item_06_a_pause_before_an_answer_over_tcp_is_no_silence() {
    for pause in [160, 500, 3000] {
        let mut rig = Rig::online();
        talk(&mut rig, 5);
        rig.server.answers_tcp = false;
        rig.forget();
        while tcp_pings(&rig).is_empty() {
            speak_for(&mut rig, ms(10));
        }
        let ping = tcp_pings(&rig)[0];
        // The one before it is lost too.
        rig.server.uplink = false;
        speak_for(&mut rig, ms(700));
        rig.server.uplink = true;
        rig.server.answers_tcp = true;
        rig.now += ms(pause);
        rig.receive(messages::Ping {
            timestamp: Some(ping.timestamp() + 250_000),
            ..ping
        });
        talk(&mut rig, 5);
        assert_eq!(
            rig.events.iter().filter(is_route).count(),
            0,
            "{pause} ms without us"
        );
    }
}

/// In a network that loses packets each one more over TCP is a chance that it stands still.
#[test]
fn item_06_the_question_over_tcp_takes_the_place_of_the_next_ping() {
    let mut rig = Rig::online();
    let asked = all_is_silent(&mut rig, ms(900));
    assert_eq!(asked.len(), 1);
    rig.server.uplink = true;
    rig.server.downlink = true;
    rig.server.answers_tcp = true;
    talk(&mut rig, 11);
    let times: Vec<u64> = tcp_pings(&rig)
        .iter()
        .map(|ping| ping.timestamp())
        .collect();
    let between: Vec<u64> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(between, [5_000_000; 2]);
}

/// The question whether the tunnel works must not move the voice of the others. Only what goes
/// through the tunnel does that.
#[test]
fn item_06_a_ping_over_tcp_does_not_change_the_way_of_the_server() {
    let mut rig = Rig::online();
    all_is_silent(&mut rig, ms(900));
    assert_eq!(tcp_pings(&rig).len(), 1);
    assert!(rig.server.use_udp);
}

fn is_route(event: &&Event) -> bool {
    matches!(event, Event::Route(_))
}

/// UDP that dies again and again. Voice goes back later each time, so it does not swing.
#[test]
fn item_06_unsteady_udp_is_left_alone_longer_and_longer() {
    let mut rig = Rig::online();
    let mut changes = vec![];
    // 8 s that work, 2 s that do not.
    for round in 0..60 {
        for (works, seconds) in [(true, 8), (false, 2)] {
            rig.server.uplink = works;
            rig.server.downlink = works;
            talk(&mut rig, seconds);
        }
        changes.push(rig.events.iter().filter(is_route).count());
        rig.forget();
        assert_eq!(rig.times(&Sent::Connect), [], "{round}");
    }
    assert!(changes[..6].iter().sum::<usize>() >= 4, "{changes:?}");
    let later: usize = changes[30..].iter().sum();
    assert!(later <= 10, "in five minutes: {changes:?}");
}

/// One answer does not bring UDP back after it died. They have to keep coming for a while.
#[test]
fn item_06_udp_is_back_after_a_steady_run_of_answers() {
    let mut rig = Rig::online();
    talk(&mut rig, 3);
    rig.server.uplink = false;
    talk(&mut rig, 4);
    assert_eq!(rig.route(), Route::Tunnel);
    // Now and then a moment that works.
    rig.forget();
    for _ in 0..10 {
        rig.server.uplink = true;
        talk(&mut rig, 1);
        rig.server.uplink = false;
        talk(&mut rig, 2);
    }
    assert_eq!(rig.events.iter().filter(is_route).count(), 0);
    rig.server.uplink = true;
    let start = rig.now;
    while rig.route() == Route::Tunnel {
        talk(&mut rig, 1);
    }
    let took = rig.now - start;
    assert!((secs(2)..=secs(3)).contains(&took), "{took:?}");
}

/// Both sides kept sending over UDP during the outage, so neither knows the nonce of the other.
#[test]
fn item_06_udp_is_back_soon_after_an_outage_with_voice() {
    let mut rig = Rig::online();
    rig.server.uplink = false;
    rig.server.downlink = false;
    for _ in 0..1000 {
        rig.speak().unwrap();
        rig.bob_speaks();
        rig.run(ms(10));
    }
    assert_eq!(rig.route(), Route::Tunnel);
    rig.server.uplink = true;
    rig.server.downlink = true;
    rig.run(secs(4));
    assert_eq!(rig.route(), Route::Udp);
    assert!(rig.bob_speaks());
    assert_eq!(rig.times(&Sent::Connect).len(), 0);
}

/// The server follows our voice, not our pings. Somebody who only listens needs a message that
/// makes the server change with us, in both directions.
#[test]
fn item_06_silent_listener_changes_the_way_of_the_server() {
    let mut rig = Rig::online();
    rig.session.set_self_mute(rig.now, true);
    rig.server.uplink = false;
    rig.server.downlink = false;
    rig.run(secs(9));
    assert!(!rig.server.use_udp);
    assert!(rig.bob_speaks(), "through the tunnel");

    rig.server.uplink = true;
    rig.server.downlink = true;
    rig.run(secs(2));
    assert!(rig.server.use_udp);
    assert!(rig.bob_speaks(), "over UDP");
    assert_eq!(rig.voice_sent(), 0, "still silent for everybody");
}

/// Until UDP is proven, we ask every second and use the tunnel. Then the server handles our last ping
/// through the tunnel after our first message over UDP, and we have to correct it.
#[test]
fn item_06_voice_leaves_the_tunnel_within_a_second_after_the_login() {
    let mut rig = Rig::new(config());
    rig.server.uplink = false;
    let start = rig.now;
    rig.connect();
    rig.run(ms(3500));
    let pings = [0, 1, 2, 3].map(|seconds| start + secs(seconds));
    assert_eq!(rig.times(&Sent::Ping(Route::Udp)), pings);

    rig.server.uplink = true;
    rig.run(ms(520));
    assert_eq!(rig.route(), Route::Udp);
    // The message that UDP works got lost behind that ping, more than once.
    for _ in 0..3 {
        rig.server.use_udp = false;
        let corrected = rig.now;
        while !rig.server.use_udp {
            assert!(rig.bob_speaks());
            rig.run(ms(20));
        }
        let took = rig.now - corrected;
        assert!(took <= ms(1020), "{took:?}");
    }
}

/// A tunnel packet that arrives long after the change to UDP puts the server back on the tunnel.
#[test]
fn item_06_server_that_stays_on_the_tunnel_is_told_again() {
    let mut rig = Rig::online();
    rig.run(secs(11));
    rig.server.use_udp = false;
    assert!(rig.bob_speaks());
    assert!(rig.server.use_udp);
    rig.forget();
    for _ in 0..40 {
        rig.server.use_udp = false;
        assert!(rig.bob_speaks());
        rig.run(ms(100));
    }
    assert!(rig.times(&Sent::Claim).len() <= 1, "not for every packet");
}

/// An answer after more than 3 s means that the way is too slow for voice.
#[test]
fn item_06_late_echo_does_not_bring_udp_back() {
    let mut rig = Rig::online();
    rig.server.drops_ping_echoes = true;
    rig.run(secs(9));
    assert_eq!(rig.route(), Route::Tunnel);
    for (age, route) in [(3000, Route::Tunnel), (2900, Route::Udp)] {
        for _ in 0..5 {
            let timestamp = (rig.now - ms(age)).as_micros() as u64;
            let ping = Packet::Ping { timestamp };
            let echo = rig.server.format().encode(&ping).unwrap();
            rig.server_datagram(&echo);
            rig.run(ms(500));
        }
        assert_eq!(rig.route(), route);
    }
}

/// The router gives us a new port, so the server no longer knows us over UDP.
#[test]
fn item_07_new_port_for_a_talker() {
    let mut rig = Rig::online();
    talk(&mut rig, 3);
    rig.server.client_port += 100;
    rig.forget();
    let start = rig.now;

    // Every packet we send goes through the tunnel after the fallback, and Bob is heard.
    talk(&mut rig, 9);
    assert_eq!(rig.route(), Route::Tunnel);
    assert_eq!(talk(&mut rig, 20), 200);

    // Nobody pauses, so the reconnect waits a minute and then comes anyway.
    talk(&mut rig, 80);
    let connects = rig.times(&Sent::Connect);
    assert_eq!(connects.len(), 1);
    let waited = connects[0] - start;
    assert!((secs(90)..=secs(100)).contains(&waited), "{waited:?}");
    assert_eq!(rig.route(), Route::Udp);
    assert_eq!(talk(&mut rig, 5), 50);
}

#[test]
fn item_07_new_port_for_a_silent_listener() {
    let mut rig = Rig::online();
    rig.session.set_self_mute(rig.now, true);
    rig.server.client_port += 100;
    rig.forget();
    let start = rig.now;
    rig.run(secs(9));
    assert!(rig.bob_speaks());
    rig.run(secs(40));

    let (closed, connects) = (rig.times(&Sent::Close), rig.times(&Sent::Connect));
    assert_eq!(connects.len(), 1);
    assert_eq!(closed, connects, "the old connection goes first");
    assert!(connects[0] - start <= secs(38));
    let position = |wanted| rig.sent.iter().position(|(_, sent)| *sent == wanted);
    assert!(position(Sent::Close) < position(Sent::Connect));
    assert_eq!(rig.route(), Route::Udp);
    assert!(rig.bob_speaks());
    assert!(rig.server.self_mute);
}

#[test]
fn item_07_no_second_reconnect_when_udp_stays_blocked() {
    let mut rig = Rig::online();
    rig.server.uplink = false;
    rig.server.downlink = false;
    rig.run(secs(3600));
    assert_eq!(rig.times(&Sent::Connect).len(), 1);
    assert_eq!(rig.route(), Route::Tunnel);
    assert_eq!(rig.speak(), Ok(()));
    assert!(rig.bob_speaks());
}

#[test]
fn item_07_no_reconnect_when_udp_never_worked() {
    let mut rig = Rig::new(config());
    rig.server.uplink = false;
    rig.connect();
    rig.run(secs(600));
    assert_eq!(rig.times(&Sent::Connect).len(), 1, "the first one");
}

/// UDP that keeps dying after a short while does not make us reconnect again and again.
#[test]
fn item_07_second_reconnect_needs_ten_good_minutes() {
    for (minutes, connects) in [(5, 1), (11, 2)] {
        let mut rig = Rig::online();
        rig.server.client_port += 100;
        rig.run(secs(60));
        assert_eq!(rig.times(&Sent::Connect).len(), 1);
        rig.run(secs(minutes * 60));
        rig.server.client_port += 100;
        rig.run(secs(600));
        assert_eq!(rig.times(&Sent::Connect).len(), connects);
    }
}

#[test]
fn item_08_lost_nonce_is_repaired() {
    let mut rig = Rig::online();
    rig.run(secs(1));
    // The server is far ahead, as after a long gap.
    for _ in 0..200 {
        rig.server.crypt.encrypt(b"lost");
    }
    for _ in 0..12 {
        rig.bob_speaks();
        rig.run(ms(20));
    }
    assert_eq!(resync_requests(&rig), 1);
    assert_eq!(rig.session.statistics().received.resync, 1);
    assert!(rig.bob_speaks());
}

#[test]
fn item_08_server_gets_our_nonce() {
    let mut rig = Rig::online();
    rig.receive(CryptSetup::default());
    let nonces: Vec<_> = rig.sent.iter().map(|(_, sent)| sent).collect();
    let Sent::Message(ControlMessage::CryptSetup(answer)) = nonces[0] else {
        panic!("{nonces:?}");
    };
    assert_eq!(answer.client_nonce().len(), 16);
    assert_eq!((&answer.key, &answer.server_nonce), (&None, &None));
}

/// Item 8 and its negative test.
#[test]
fn item_08_invalid_datagrams_cause_few_requests_and_no_silence() {
    let mut rig = Rig::online();
    rig.server.uplink = false;
    rig.server.downlink = false;
    let mut heard = 0;
    for step in 0..2500u64 {
        rig.session.on_udp(rig.now, &[step as u8; 60]);
        if step % 5 == 0 && step >= 1000 {
            heard += usize::from(rig.bob_speaks());
            assert_eq!(rig.speak(), Ok(()));
        }
        rig.run(ms(10));
    }
    let requests = resync_requests(&rig);
    assert!((1..=5).contains(&requests), "{requests} in 25 s");
    assert_eq!(heard, 300);
    assert_eq!(rig.session.statistics().dropped.undecryptable, 2500);
}

#[test]
fn item_08_one_good_packet_resets_the_count() {
    let mut rig = Rig::online();
    for _ in 0..100 {
        for _ in 0..9 {
            rig.session.on_udp(rig.now, &[7; 60]);
        }
        assert!(rig.bob_speaks());
        rig.run(ms(100));
    }
    assert_eq!(resync_requests(&rig), 0);
}

#[test]
fn item_08_nonces_and_keys_of_the_wrong_length_are_ignored() {
    let mut rig = Rig::online();
    for (key, client, server) in [
        (None, None, Some(vec![1; 15])),
        (None, None, Some(vec![])),
        (Some(vec![1; 17]), Some(vec![1; 16]), Some(vec![1; 16])),
        (Some(vec![1; 16]), Some(vec![1; 16]), Some(vec![1; 3])),
    ] {
        rig.receive(CryptSetup {
            key,
            client_nonce: client,
            server_nonce: server,
        });
        assert!(rig.bob_speaks(), "the old key still works");
    }

    // The same during the login: no UDP, but the tunnel works.
    let mut rig = Rig::new(config());
    rig.server.ignores_login = true;
    rig.connect();
    for message in rig.server.login_messages() {
        let broken = CryptSetup {
            key: Some(vec![1; 5]),
            client_nonce: Some(vec![]),
            server_nonce: Some(vec![1; 16]),
        };
        let is_setup = matches!(message, ControlMessage::CryptSetup(_));
        rig.receive(if is_setup { broken.into() } else { message });
    }
    rig.run(secs(20));
    assert_eq!(rig.speak(), Ok(()));
    assert!(rig.bob_speaks());
    assert_eq!(rig.route(), Route::Tunnel);
}

#[test]
fn limits_header_of_2_gb_closes_the_connection() {
    let mut rig = Rig::online();
    rig.session
        .on_tcp(rig.now, &[0, 9, 0x80, 0, 0, 0, 1, 2, 3, 4]);
    rig.settle();
    assert!(matches!(
        rig.offline_reason(),
        Some((OfflineReason::Protocol(_), Some(_)))
    ));
}

#[test]
fn limits_truncated_frame_does_nothing() {
    let mut rig = Rig::online();
    let frame = tunnel_frame(&rig.server.bob_voice(2));
    rig.session.on_tcp(rig.now, &frame[..frame.len() - 1]);
    rig.settle();
    assert_eq!((rig.events.len(), rig.sent.len()), (0, 0));
    // The connection ends in the middle, and nothing of it reaches the next one.
    rig.session.on_connection_lost(rig.now);
    rig.run(secs(3));
    assert_eq!(rig.session.own_session(), Some(US));
    assert_eq!(rig.voice_events(), 0);
}

/// We talk alone, fifty times per second, and the server misses this share. Returns whether copies are needed then.
fn talk_with_loss(rig: &mut Rig, seconds: u64, percent: u64) -> bool {
    for n in 0..seconds * 50 {
        rig.server.uplink = n * percent / 100 == (n + 1) * percent / 100;
        rig.speak().ok();
        rig.server.uplink = true;
        rig.run(ms(20));
    }
    rig.session.needs_copies(rig.now)
}

#[test]
fn copies_are_needed_while_the_server_misses_much() {
    let mut rig = Rig::online();
    assert!(!talk_with_loss(&mut rig, 20, 0));
    assert!(!talk_with_loss(&mut rig, 20, 4));
    assert!(talk_with_loss(&mut rig, 11, 8));
    assert_eq!(rig.route(), Route::Udp);
    // Three answers, of which the first is still about the time before.
    assert!(talk_with_loss(&mut rig, 11, 0));
    assert!(!talk_with_loss(&mut rig, 10, 0));
}

#[test]
fn no_copies_without_a_count_that_goes_on() {
    let needed = || {
        let mut rig = Rig::online();
        assert!(talk_with_loss(&mut rig, 12, 10));
        rig
    };
    // The server asks for our nonce, or gives us its own.
    for nonce in [None, Some(vec![7; 16])] {
        let mut rig = needed();
        rig.receive(CryptSetup {
            server_nonce: nonce,
            ..Default::default()
        });
        assert!(!rig.session.needs_copies(rig.now));
        assert!(talk_with_loss(&mut rig, 12, 10));
    }
    let mut rig = needed();
    rig.session.on_connection_lost(rig.now);
    assert!(!rig.session.needs_copies(rig.now));
}

/// It neither turns copies on nor off, and the next whole answer goes on from the last whole one.
#[test]
fn an_answer_that_leaves_a_number_out_says_nothing_about_copies() {
    type LeaveOut = fn(&mut messages::Ping);
    let fields: [(&str, LeaveOut); 5] = [
        ("timestamp", |pong| pong.timestamp = None),
        ("good", |pong| pong.good = None),
        ("late", |pong| pong.late = None),
        ("lost", |pong| pong.lost = None),
        ("resync", |pong| pong.resync = None),
    ];
    for (field, leave_out) in fields {
        let mut rig = Rig::online();
        rig.server.answers_tcp = false;
        let mut answer = |good, lost, is_whole: bool| {
            rig.run(secs(5));
            let mut pong = messages::Ping {
                timestamp: Some(rig.now.as_micros() as u64),
                good: Some(good),
                late: Some(20),
                lost: Some(lost),
                resync: Some(3),
                ..Default::default()
            };
            if !is_whole {
                leave_out(&mut pong);
            }
            rig.receive(pong);
            rig.session.needs_copies(rig.now)
        };
        assert!(!answer(1000, 100, true));
        assert!(!answer(1500, 100, false), "{field}");
        assert!(!answer(2000, 100, true), "nothing got lost, {field}");
        assert!(answer(2450, 150, true), "{field}");
        assert!(answer(2900, 200, false), "{field}");
        assert!(answer(3350, 250, true), "{field}");
    }
}

/// The lines have all that the rule got. So the same rule turns copies on and off at the same lines again.
#[test]
fn the_news_about_copies_is_enough_to_do_it_again() {
    let mut rig = Rig::online();
    talk_with_loss(&mut rig, 12, 10);
    talk_with_loss(&mut rig, 25, 0);
    talk_with_loss(&mut rig, 12, 10);
    rig.receive(CryptSetup::default());
    talk_with_loss(&mut rig, 12, 10);
    // Only pings, so after half a minute nobody knows, and that is between two answers.
    rig.run(secs(40));
    rig.session.on_connection_lost(rig.now);
    rig.settle();

    let (mut switch, mut on) = (CopySwitch::default(), false);
    let (mut switched, mut anew, mut answers) = (Vec::new(), 0, 0);
    let mut lines = rig.copies.iter().map(ToString::to_string).peekable();
    while let Some(line) = lines.next() {
        let at = match line.parse().unwrap() {
            CopyNews::Reported(reported) => {
                switch.reported(reported);
                answers += 1;
                reported.answered
            }
            CopyNews::Anew { at } => {
                switch = CopySwitch::default();
                anew += 1;
                at
            }
            CopyNews::Switched { at, on: now } => {
                switched.push(now);
                on = now;
                at
            }
        };
        // If this turned them on or off, the next line says so.
        let next = lines.peek().map(|line| line.parse());
        if !matches!(next, Some(Ok(CopyNews::Switched { .. }))) {
            assert_eq!(switch.is_on(at), on, "{line}");
        }
    }
    assert_eq!(switched, [true, false, true, false, true, false]);
    assert_eq!((anew, answers), (2, 20), "{:?}", rig.copies);
}

/// Over TCP nothing gets lost. The server still counts what we try over UDP.
#[test]
fn no_copies_over_the_tunnel() {
    let mut rig = Rig::online();
    assert!(talk_with_loss(&mut rig, 12, 10));
    rig.server.client_port += 100;
    while rig.route() == Route::Udp {
        talk_with_loss(&mut rig, 1, 10);
    }
    for _ in 0..20 {
        assert_eq!(rig.route(), Route::Tunnel);
        assert!(!talk_with_loss(&mut rig, 1, 10));
    }

    // Now only the echoes of our pings do not reach us. The server gets most pings and misses some.
    let mut rig = Rig::online();
    rig.server.downlink = false;
    let mut over_the_tunnel = 0;
    for n in 0..300 {
        rig.server.uplink = n % 5 != 0;
        rig.speak().ok();
        rig.run(ms(100));
        if rig.route() == Route::Tunnel {
            over_the_tunnel += 1;
            assert!(!rig.session.needs_copies(rig.now), "{n}");
        }
    }
    assert!(over_the_tunnel > 250, "{over_the_tunnel}");
}

#[test]
fn limits_bad_voice_is_dropped_and_counted() {
    let mut rig = Rig::online();
    let good = rig.server.bob_voice(2);
    let truncated = &good[..good.len() - 1];
    let mut inconsistent = good.clone();
    inconsistent.push(0);
    for packet in [truncated, &inconsistent, &[0x80], &[0x80, 0xff]] {
        rig.server_datagram(packet);
        rig.session.on_tcp(rig.now, &tunnel_frame(packet));
    }
    rig.settle();
    assert_eq!(rig.events, []);
    assert_eq!(rig.session.statistics().dropped.malformed, 8);

    let huge = [0x80; MAX_UDP_PACKET + 1];
    let mut frame = vec![0, 1, 0, 0, 4, 1];
    frame.extend(huge);
    rig.session.on_tcp(rig.now, &frame);
    rig.session.on_udp(rig.now, &huge);
    assert_eq!(rig.session.statistics().dropped.oversized, 2);
    assert!(rig.bob_speaks());
}

#[test]
fn limits_broken_crypt_setup_closes_the_connection() {
    let mut rig = Rig::online();
    // Type 15, field 1 says 9 bytes but only one follows.
    rig.session
        .on_tcp(rig.now, &[0, 15, 0, 0, 0, 3, 0x0a, 9, 1]);
    rig.settle();
    assert!(matches!(
        rig.offline_reason(),
        Some((OfflineReason::Protocol(_), Some(_)))
    ));
}
