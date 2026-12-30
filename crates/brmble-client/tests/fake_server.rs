//! The client on real sockets, against the fake server. The numbers are the items of the connection
//! checklist in `docs/research/01-existing-brmble.md`, section 3.4.

mod common;

use std::net::{SocketAddr, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

use brmble_client::*;
use brmble_proto::control::messages::{TextMessage, UserState};
use brmble_testkit::fake_server::{FakeServer, Seen, WELCOME};
use brmble_testkit::relay::Relay;
use common::call::{self, Case};
use common::*;

fn start() -> (FakeServer, Server) {
    let fake = FakeServer::start("secret").unwrap();
    let server = Server {
        address: fake.address(),
        password: "secret".into(),
    };
    (fake, server)
}

#[test]
fn voice_goes_both_ways_over_udp() {
    let (fake, server) = start();
    voice_both_ways(&server, Route::Udp, ["anna", "ben"]);
    // Item 5: UDP uses the port that TCP uses. The fake server listens on no other.
    let tunnelled = |seen: &Seen| {
        matches!(
            seen,
            Seen::Voice {
                route: Route::Tunnel,
                ..
            }
        )
    };
    assert_eq!(fake.count(tunnelled), 0);
}

#[test]
fn item_06_voice_goes_both_ways_without_udp() {
    let (fake, server) = start();
    fake.block_udp(true);
    voice_both_ways(&server, Route::Tunnel, ["anna", "ben"]);
    // The small window of the chat would hold this voice up on a long way.
    let windows = fake.windows();
    assert_eq!(windows.len(), 2);
    assert!(
        windows.iter().all(|window| *window > 32 * 1024),
        "{windows:?}"
    );
}

/// `localhost` can be `::1` first, where nobody listens.
#[test]
fn item_01_looks_up_the_name_and_shows_our_certificate() {
    let (fake, server) = start();
    let mut config = config(&server, "anna");
    config.server.host = "localhost".into();
    let hash = config.identity.hash();
    let mut anna = TestUser::start(config);
    anna.wait_for_voice(Route::Udp);
    let expected = Seen::Handshake {
        identity: Some(hash),
    };
    assert_eq!(fake.count(|seen| *seen == expected), 1);

    let pinned = fake.certificate().fingerprint();
    assert_eq!(anna.client.snapshot().certificate, Some(pinned));
    assert_eq!(
        anna.seen[..2],
        [Event::Connecting, Event::CertificatePinned(pinned)]
    );
}

#[test]
fn item_01_problems_with_the_first_connection_are_named() {
    let (_fake, server) = start();
    let mut nowhere = config(&server, "anna");
    nowhere.server.host = "no-such-host.invalid".into();
    let (reason, error, retries) = TestUser::start(nowhere).offline(SOON);
    assert_eq!((reason, retries), (OfflineReason::ConnectionLost, false));
    assert!(matches!(error, Some(ConnectionError::NameLookup(_))));

    // A port where nobody listens, and one where nobody speaks TLS.
    let mut closed = config(&server, "anna");
    closed.server.port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let (_, error, _) = TestUser::start(closed).offline(SOON);
    assert!(matches!(error, Some(ConnectionError::Unreachable(_))));

    let relay = Relay::start(server.address).unwrap();
    relay.refuse(true);
    let mut refused = config(&server, "anna");
    refused.server.port = relay.address().port();
    let (_, error, _) = TestUser::start(refused).offline(SOON);
    assert!(matches!(error, Some(ConnectionError::Tls(_))), "{error:?}");
}

/// The server comes back with another certificate. It gets neither a login nor our own certificate.
#[test]
fn item_01_another_certificate_gets_nothing() {
    let (fake, server) = start();
    let relay = Relay::start(server.address).unwrap();
    let mut config = config(&server, "anna");
    config.server.port = relay.address().port();
    let mut anna = TestUser::start(config);
    anna.wait_for_voice(Route::Udp);

    let expected = fake.certificate().fingerprint();
    let other = brmble_testkit::fake_server::ServerCertificate::create();
    let presented = other.fingerprint();
    fake.set_certificate(other);
    relay.cut();
    assert_eq!(anna.offline(secs(5)).0, OfflineReason::ConnectionLost);
    let changed = OfflineReason::CertificateChanged {
        expected,
        presented,
    };
    assert_eq!(anna.offline(SOON), (changed.clone(), None, false));
    thread::sleep(secs(3));

    // One handshake that succeeded, before the change, and one that we broke off.
    let handshakes = |seen: &Seen| matches!(seen, Seen::Handshake { .. });
    assert_eq!(fake.count(|seen| *seen == Seen::Connected), 2);
    assert_eq!(fake.count(handshakes), 1);
    assert_eq!(fake.count(|seen| *seen == Seen::HandshakeFailed), 1);
    assert_eq!(fake.count(|seen| matches!(seen, Seen::Login { .. })), 1);
    assert_eq!(anna.client.snapshot().certificate, Some(expected));

    // Trying again changes nothing. Only the choice of the user does.
    anna.client.connect();
    assert_eq!(anna.offline(SOON), (changed, None, false));
    anna.client.trust_certificate(presented);
    anna.client.connect();
    anna.wait("login", SOON, |event| matches!(event, Event::Online { .. }));
}

/// A certificate is public. Somebody who shows it without having its key is an impostor.
#[test]
fn item_01_a_stolen_certificate_gets_nothing() {
    let (fake, server) = start();
    let mut config = config(&server, "anna");
    config.certificate = Some(fake.certificate().fingerprint());
    fake.set_certificate(fake.certificate().stolen());
    let (reason, error, _) = TestUser::start(config).offline(SOON);
    assert_eq!(reason, OfflineReason::ConnectionLost);
    assert!(matches!(error, Some(ConnectionError::Tls(_))), "{error:?}");
    thread::sleep(Duration::from_millis(200));
    assert_eq!(fake.count(|seen| *seen == Seen::HandshakeFailed), 1);
    assert_eq!(fake.count(|seen| matches!(seen, Seen::Handshake { .. })), 0);
}

#[test]
fn item_04_a_wrong_password_is_final() {
    let (fake, server) = start();
    wrong_password_is_final(&server);
    assert_eq!(fake.count(|seen| matches!(seen, Seen::Login { .. })), 2);
}

#[test]
fn item_07_survives_a_new_udp_port() {
    let (_fake, server) = start();
    survives_a_new_udp_port(&server);
}

/// Our own server damages nothing, so every packet counts.
fn hold(server: &Server, case: &Case) {
    assert_eq!(call::hold(server, case), 0, "{}", case.name);
}

#[test]
fn n10_udp_blocked_from_the_first_packet() {
    let (_fake, server) = start();
    hold(&server, &Case::blocked_from_the_first_packet());
}

#[test]
fn n10_udp_blocked_for_ten_seconds() {
    let (_fake, server) = start();
    hold(&server, &Case::blocked_for_ten_seconds());
}

#[test]
fn n10_udp_blocked_past_the_reconnect() {
    let (_fake, server) = start();
    hold(&server, &Case::blocked_past_the_reconnect());
}

#[test]
fn n12_new_port() {
    let (fake, server) = start();
    hold(&server, &Case::new_port());
    for name in ["anna", "carl"] {
        let [before, after] = udp_sources(&fake, name)[..] else {
            panic!("{:?}", fake.seen());
        };
        assert_eq!(before.ip(), after.ip());
        assert_ne!(before.port(), after.port());
    }
}

#[test]
#[ignore = "takes two minutes"]
fn n12_new_port_without_a_pause() {
    let (_fake, server) = start();
    hold(&server, &Case::new_port_without_a_pause());
}

#[test]
fn n12_new_address_after_an_outage() {
    let (fake, server) = start();
    hold(&server, &Case::new_address_after_an_outage());
    let ips = |name| -> Vec<String> {
        let sources = udp_sources(&fake, name).into_iter();
        sources.map(|source| source.ip().to_string()).collect()
    };
    assert_eq!(ips("anna"), ["127.0.0.1", "127.0.0.2"]);
    assert_eq!(ips("carl"), ["127.0.0.1", "127.0.0.2"]);
    assert_eq!(ips("ben"), ["127.0.0.1"]);
}

/// Where the datagrams of this user came from, for each connection that used UDP.
fn udp_sources(fake: &FakeServer, name: &str) -> Vec<SocketAddr> {
    let seen = fake.seen().into_iter();
    seen.filter_map(|(_, seen)| match seen {
        Seen::Linked { name: who, address } if who == name => Some(address),
        _ => None,
    })
    .collect()
}

/// Before UDP is proven, a ping of ours through the tunnel tells the server to use the tunnel. Here the
/// server handles it after the datagram that says the opposite. The client has to say it again.
#[test]
fn item_06_voice_gets_back_to_udp_when_tcp_was_late() {
    let (fake, server) = start();
    let mut ben = TestUser::online(&server, "ben");
    // Long enough for the datagram to be first on a busy computer too. With 20 ms it often was not.
    fake.delay_tcp(Duration::from_millis(200));
    // She comes last. Otherwise she could be free to say it again before anybody speaks.
    let mut anna = TestUser::online(&server, "anna");
    let us = fake.session_of("anna").unwrap();
    let deadline = Instant::now() + SOON;
    while !fake.undid_udp(us) {
        assert!(Instant::now() < deadline, "otherwise this proves nothing");
        thread::sleep(Duration::from_millis(5));
    }
    ben.say(0, false);
    let first = anna.hears("ben").route;
    assert_eq!(first, Route::Tunnel, "otherwise this proves nothing");

    let talker = ben.talk();
    let start = Instant::now();
    anna.hears_over_udp("ben");
    assert!(start.elapsed() < secs(3), "took {:?}", start.elapsed());
    ben.stop(talker);
}

/// Somebody else on the network sends us voice, even with the right key, and then noise.
#[test]
fn item_08_datagrams_from_other_addresses_are_ignored() {
    let (fake, server) = start();
    let mut users = ["anna", "ben"].map(|name| TestUser::online(&server, name));
    warm_up(&mut users, Route::Udp);
    let [anna, ben] = &mut users;
    let (us, speaker) = (
        fake.session_of("anna").unwrap(),
        fake.session_of("ben").unwrap(),
    );
    let address = fake.udp_address_of(us).unwrap();

    let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
    let forged = fake.encrypt_voice(us, speaker, 10).unwrap();
    // The system may report that nobody accepts this. That is what we want.
    let _ = stranger.send_to(&forged, address);
    for _ in 0..200 {
        let _ = stranger.send_to(&[0x55; 60], address);
    }
    thread::sleep(Duration::from_millis(300));
    assert!(anna.receiver.recv().is_none());
    let dropped = anna.client.snapshot().statistics.dropped;
    assert_eq!(dropped, Default::default(), "nothing reached the session");
    let resync = |seen: &Seen| matches!(seen, Seen::ResyncRequest(_));
    assert_eq!(fake.count(resync), 0);

    ben.say(0, true);
    assert_eq!(anna.hears("ben").route, Route::Udp);
}

#[test]
fn item_09_muted_user_stays_silent_after_a_reconnect() {
    let (fake, server) = start();
    stays_silent_after_a_reconnect(&server, false);
    voice_stopped_with_the_first_connection(&fake, "anna");
}

#[test]
fn item_09_deaf_user_stays_silent_after_a_reconnect() {
    let (fake, server) = start();
    stays_silent_after_a_reconnect(&server, true);
    voice_stopped_with_the_first_connection(&fake, "dora");
}

/// The second session of the talker sent nothing at all.
fn voice_stopped_with_the_first_connection(fake: &FakeServer, talker: &str) {
    let logins = |seen: &Seen| matches!(seen, Seen::Login { name, .. } if name == talker);
    assert_eq!(fake.count(logins), 2);
    // Sessions count from 1: the talker, the listener, and the talker again.
    let first = |seen: &Seen| matches!(seen, Seen::Voice { speaker: 1, .. });
    let second = |seen: &Seen| matches!(seen, Seen::Voice { speaker: 3, .. });
    assert!(fake.count(first) > 0);
    assert_eq!(fake.count(second), 0);
}

/// The kick is the last thing the server says before it closes the connection. Several times,
/// because the order of the two is a matter of timing.
#[test]
fn item_14_a_kick_right_before_the_end_is_seen() {
    let (fake, server) = start();
    let mut anna = TestUser::start(config(&server, "anna"));
    let talker = anna.talk();
    for _ in 0..10 {
        anna.wait("login", SOON, |event| matches!(event, Event::Online { .. }));
        anna.wait_for_voice(Route::Udp);
        fake.kick(fake.session_of("anna").unwrap(), "bye");
        let kicked = OfflineReason::Kicked {
            by: None,
            reason: "bye".into(),
            banned: false,
        };
        assert_eq!(anna.offline(SOON), (kicked, None, false));
        anna.client.connect();
    }
    anna.stop(talker);
}

#[test]
fn item_16_reconnects_after_the_network_was_gone() {
    let (_fake, server) = start();
    reconnects(&server);
}

#[test]
fn dropping_the_client_ends_the_connection() {
    let (fake, server) = start();
    let anna = TestUser::online(&server, "anna");
    let session = fake.session_of("anna").unwrap();
    drop(anna);
    let mut left = 0;
    for _ in 0..200 {
        left = fake.count(|seen| *seen == Seen::Left(session));
        if left == 1 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(left, 1);
}

/// Somebody mutes at another moment after each packet, so the network thread is anywhere.
#[test]
fn item_09_nothing_leaves_once_muting_returned() {
    const ROUNDS: u64 = 500;
    let (fake, server) = start();
    let mut anna = TestUser::online(&server, "anna");
    let mut sender = anna.take_sender();
    let client = &anna.client;
    let heard = |wanted: &dyn Fn(u64) -> bool| {
        fake.count(|seen| matches!(seen, Seen::Voice { sequence, .. } if wanted(*sequence)))
    };
    for round in 0..ROUNDS {
        let silence = |on| match round % 2 {
            0 => client.set_self_mute(on),
            _ => client.set_self_deaf(on),
        };
        let mut say = |number| {
            let sequence = 10 * round + number;
            sender.send(sequence, b"speech", false).unwrap();
        };
        say(0);
        let moment = Instant::now() + Duration::from_micros(round % 50);
        while Instant::now() < moment {
            std::hint::spin_loop();
        }
        silence(true);
        say(1);
        say(2);
        silence(false);
        client.snapshot(); // knows of all calls before it
        say(3);
        // The next mute would drop it if it still waited.
        let deadline = Instant::now() + SOON;
        while heard(&|sequence| sequence == 10 * round + 3) == 0 {
            assert!(Instant::now() < deadline, "no speech after unmuting");
            thread::sleep(Duration::from_micros(100));
        }
    }
    let muted = |sequence| matches!(sequence % 10, 1 | 2);
    assert_eq!(heard(&muted), 0, "speech of a muted user");
}

#[test]
fn text_goes_both_ways() {
    let (fake, server) = start();
    common::text_goes_both_ways(&server);
    assert_eq!(fake.count(|seen| matches!(seen, Seen::Text { .. })), 14);
    assert_eq!(fake.count(|seen| matches!(seen, Seen::Dropped(_))), 0);
}

#[test]
fn the_welcome_text_arrives() {
    let (_fake, server) = start();
    let mut anna = TestUser::start(config(&server, "anna"));
    anna.wait("welcome", SOON, |event| {
        *event == Event::Welcome(WELCOME.into())
    });
}

/// Nobody reads what others write, and it does not stop. Voice, events and commands go on as before.
#[test]
fn limits_a_flood_of_text_disturbs_nobody() {
    const TEXTS: u64 = 5000;
    let (fake, server) = start();
    let mut users = ["anna", "ben"].map(|name| TestUser::online(&server, name));
    warm_up(&mut users, Route::Udp);
    let [anna, ben] = &mut users;
    let session = fake.session_of("anna").unwrap();
    let text = TextMessage {
        channel_id: Some(0),
        message: "<b>a &lt;".repeat(1000).into(),
        ..Default::default()
    };
    let huge = TextMessage {
        message: vec![b'<'; 300 * 1024],
        ..text.clone()
    };
    let talker = ben.talk();
    anna.hears_over_udp("ben");
    fake.tell(session, vec![huge.into()]);
    for _ in 0..TEXTS / 50 {
        fake.tell(session, vec![text.clone().into(); 50]);
    }
    let deadline = Instant::now() + SOON;
    let mut before = anna.hears("ben").sequence;
    while anna.texts.missed() < TEXTS + 1 - 64 {
        assert!(Instant::now() < deadline, "{} missed", anna.texts.missed());
        let asked = Instant::now();
        anna.client.snapshot();
        assert!(asked.elapsed() < secs(1));
        let sequence = anna.hears("ben").sequence;
        assert_eq!(sequence, before + 2, "a packet is missing");
        before = sequence;
    }
    ben.stop(talker);
    let mut read = 0;
    while let Some(text) = anna.texts.try_recv() {
        assert!(text.text.starts_with("a <a <"));
        read += 1;
    }
    assert_eq!((read, anna.texts.missed()), (64, TEXTS + 1 - 64));
}

/// Every question of 6 bytes asks for an answer of 24. Without a limit they fill our memory.
#[test]
fn limits_a_server_that_stops_reading_is_left() {
    let (fake, server) = start();
    let mut anna = TestUser::online(&server, "anna");
    fake.flood(fake.session_of("anna").unwrap());
    let stalled = Some(ConnectionError::Stalled);
    assert_eq!(
        anna.offline(SOON),
        (OfflineReason::ConnectionLost, stalled, true)
    );
}

/// The server floods us with changes while the application is busy. The queue of events is limited,
/// so the server has to wait; no event is lost.
#[test]
fn events_that_are_not_read_slow_the_server_down() {
    const CHANGES: usize = 40_000;
    /// The last of so many changes has a number, as the name. The others are as small as they can be.
    const NUMBERED: usize = 1000;
    /// The client stops after about 12,000 events that nobody read. More than this never fits.
    const STOPS: usize = 12_000;
    const ROOM: usize = 16 * 1024;
    let number = |user: &User| match user.name.as_str() {
        "anna" => 0,
        name => name.parse::<usize>().unwrap(),
    };
    let (fake, server) = start();
    let mut anna = TestUser::online(&server, "anna");
    anna.catch_up();
    let session = fake.session_of("anna").unwrap();
    for number in 1..=CHANGES / NUMBERED {
        fake.repeat_user(session, NUMBERED - 1);
        let change = UserState {
            session: Some(session),
            name: Some(number.to_string().into()),
            ..Default::default()
        };
        fake.tell(session, vec![change.into()]);
    }

    // Until it handles nothing more, although it still runs and answers.
    let deadline = Instant::now() + SOON;
    let (mut handled, mut since) = (0, Instant::now());
    while handled * NUMBERED < STOPS || since.elapsed() < Duration::from_secs(1) {
        assert!(Instant::now() < deadline, "still busy after {handled}");
        thread::sleep(Duration::from_millis(50));
        let now = number(&anna.client.snapshot().users[&session]);
        if now != handled {
            (handled, since) = (now, Instant::now());
        }
    }
    assert!(
        handled * NUMBERED <= ROOM,
        "the server did not have to wait"
    );

    let (mut changes, mut newest, mut asked) = (0, 0, None);
    // For the next change. Reports keep coming, also if a change got lost.
    let mut deadline = Instant::now() + SOON;
    while changes < CHANGES {
        let left = deadline.saturating_duration_since(Instant::now());
        match anna.events.recv_timeout(left) {
            Some(Event::User { session: who, user }) if who == session => {
                deadline = Instant::now() + SOON;
                changes += 1;
                let number = number(&user);
                // The user is as after all that arrived together, so the number can be ahead.
                assert!(
                    number >= newest.max(changes / NUMBERED),
                    "{number} at {changes}"
                );
                newest = number;
            }
            // The answer to a ping of ours can be anywhere in between, but only once.
            Some(Event::Copies(CopyNews::Reported(answer))) => {
                assert!(asked < Some(answer.asked), "{answer:?} after {asked:?}");
                asked = Some(answer.asked);
            }
            event => panic!("{event:?} after {changes} changes"),
        }
    }
    assert_eq!(newest, CHANGES / NUMBERED);
}
