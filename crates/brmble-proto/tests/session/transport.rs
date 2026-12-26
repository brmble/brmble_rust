//! Items 5 to 8: pings, UDP or tunnel, getting UDP back, and resynchronising the encryption.

use brmble_proto::control::messages::{self, CryptSetup};
use brmble_proto::control::{ControlMessage, tunnel_frame};
use brmble_proto::packet::{Legacy, Packet, PacketFormat};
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
    // Three packets of voice, and echoes at 0, 5, 10, 15 and from 20 to 24 s.
    assert_eq!((last.good(), last.lost()), (12, 0));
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
fn item_06_dead_udp_is_noticed_after_three_missed_pings() {
    let mut rig = Rig::online();
    rig.server.uplink = false;
    rig.server.downlink = false;
    let start = rig.now;
    rig.run(secs(9));
    let notices = rig.times(&Sent::Ping(Route::Tunnel));
    assert!(notices[0] - start <= secs(8), "{notices:?}");
    assert_eq!(rig.events, [Event::Route(Route::Tunnel)]);
    // Before the fallback: the ping without an answer and the repeats, one second apart.
    let pings = rig.times(&Sent::Ping(Route::Udp));
    assert_eq!(pings[1] - pings[0], secs(1));
    assert_eq!(pings[3], notices[0]);
}

/// Time from the death of UDP to the change to the tunnel, for any moment between two pings.
fn times_to_the_tunnel(before: fn(&mut Rig), during: fn(&mut Rig)) -> (Time, Time) {
    let times = (0..50).map(|offset| {
        let mut rig = Rig::online();
        rig.run(secs(20));
        before(&mut rig);
        rig.run(ms(offset * 100));
        rig.server.uplink = false;
        rig.server.downlink = false;
        let died = rig.now;
        while rig.route() == Route::Udp {
            during(&mut rig);
            rig.run(ms(20));
        }
        rig.now - died
    });
    times.fold((Time::MAX, Time::ZERO), |(min, max), time| {
        (min.min(time), max.max(time))
    })
}

#[test]
fn item_06_a_conversation_loses_at_most_four_seconds() {
    let speak: fn(&mut Rig) = |rig| rig.speak().unwrap();
    let listen: fn(&mut Rig) = |rig| {
        rig.bob_speaks();
    };
    let nothing: fn(&mut Rig) = |_| {};
    for (name, before, during) in [
        ("we talk", speak, speak),
        ("bob talks", listen, listen),
        ("we just talked", speak, nothing),
        ("we start to talk", nothing, speak),
    ] {
        let (min, max) = times_to_the_tunnel(before, during);
        println!("{name}: {min:?} to {max:?}");
        assert!(max <= ms(4020), "{name}: {max:?}");
    }
    // Nobody talks, so nothing is lost.
    let (min, max) = times_to_the_tunnel(nothing, nothing);
    println!("silence: {min:?} to {max:?}");
    assert!(max <= ms(8020), "{max:?}");
}

#[test]
fn item_05_pings_are_faster_during_a_conversation() {
    let mut rig = Rig::online();
    rig.run(secs(20));
    rig.forget();
    let start = rig.now;
    rig.speak().unwrap();
    rig.run(secs(30));
    let pings = rig.times(&Sent::Ping(Route::Udp));
    let early = pings.iter().filter(|time| **time <= start + secs(10));
    assert_eq!(early.count(), 10, "every second");
    let late = pings.iter().filter(|time| **time > start + secs(11));
    assert!(late.count() <= 4, "every 5 s again");
    assert_eq!(tcp_pings(&rig).len(), 6, "these stay at 5 s");
}

#[test]
fn item_06_single_lost_ping_changes_nothing() {
    let mut rig = Rig::online();
    rig.run(ms(4900));
    rig.server.uplink = false;
    rig.run(ms(1000));
    rig.server.uplink = true;
    rig.run(secs(10));
    assert_eq!(rig.events, []);
    assert_eq!(rig.route(), Route::Udp);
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
        let timestamp = (rig.now - ms(age)).as_micros() as u64;
        let echo = Legacy::Server.encode(&Packet::Ping { timestamp }).unwrap();
        rig.server_datagram(&echo);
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
    let frame = tunnel_frame(&bob_voice(2));
    rig.session.on_tcp(rig.now, &frame[..frame.len() - 1]);
    rig.settle();
    assert_eq!((rig.events.len(), rig.sent.len()), (0, 0));
    // The connection ends in the middle, and nothing of it reaches the next one.
    rig.session.on_connection_lost(rig.now);
    rig.run(secs(3));
    assert_eq!(rig.session.own_session(), Some(US));
    assert_eq!(rig.voice_events(), 0);
}

#[test]
fn limits_bad_voice_is_dropped_and_counted() {
    let mut rig = Rig::online();
    let good = bob_voice(2);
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
