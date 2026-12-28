//! Items 1 to 4 and 13 to 16: logging in, being refused, and reconnecting.

use brmble_proto::control::ControlMessage;
use brmble_proto::control::messages::{self, permission_denied::DenyType, reject::RejectType};
use brmble_proto::*;
use proptest::prelude::*;

use crate::rig::*;

const OTHER_CERTIFICATE: Fingerprint = Fingerprint([2; 32]);

#[test]
fn item_01_first_certificate_is_pinned() {
    let mut rig = Rig::new(Config {
        certificate: None,
        ..config()
    });
    rig.connect();
    assert_eq!(rig.events[0], Event::CertificatePinned(CERTIFICATE));
    assert_eq!(rig.session.certificate(), Some(CERTIFICATE));
    assert_eq!(rig.session.own_session(), Some(US));
}

#[test]
fn item_01_nothing_is_sent_to_another_certificate() {
    let mut rig = Rig::online();
    rig.server.certificate = OTHER_CERTIFICATE;
    rig.session.on_connection_lost(rig.now);
    rig.run(secs(600));

    let sent: Vec<_> = rig.sent.iter().map(|(_, sent)| sent.clone()).collect();
    assert_eq!(sent, [Sent::Close, Sent::Connect, Sent::Close]);
    let expected = OfflineReason::CertificateChanged {
        expected: CERTIFICATE,
        presented: OTHER_CERTIFICATE,
    };
    assert_eq!(rig.offline_reason(), Some((&expected, None)));
    assert_eq!(rig.session.certificate(), Some(CERTIFICATE), "pin stays");

    // Asking again does not help. Only the choice of the user does.
    rig.connect();
    assert_eq!(rig.offline_reason(), Some((&expected, None)));
    rig.session.trust_certificate(OTHER_CERTIFICATE);
    rig.connect();
    assert_eq!(rig.session.own_session(), Some(US));
}

#[test]
fn item_02_login_starts_with_version_1_5_and_credentials() {
    let mut rig = Rig::new(config());
    rig.connect();
    let Sent::Message(ControlMessage::Version(version)) = &rig.sent[1].1 else {
        panic!("{:?}", rig.sent[1]);
    };
    // Both numbers, because servers before 1.5 only know the first.
    assert_eq!(version.version_v1, Some(0x01_05_00));
    assert_eq!(version.version_v2, Some(0x0001_0005_0000_0000));

    let Sent::Message(ControlMessage::Authenticate(login)) = &rig.sent[2].1 else {
        panic!("{:?}", rig.sent[2]);
    };
    assert_eq!(login.username(), b"us");
    assert_eq!(login.password(), b"hunter2");
    assert_eq!(login.tokens, [b"token"]);
    assert_eq!(login.opus, Some(true));
}

/// Unknown messages may come in between.
#[test]
fn item_03_encryption_and_codec_may_come_last() {
    let mut rig = Rig::new(config());
    rig.server.ignores_login = true;
    rig.connect();
    let mut messages = rig.server.login_messages();
    messages.rotate_left(3);
    for message in messages {
        let unknown = [0, 99, 0, 0, 0, 2, 1, 2];
        rig.session.on_tcp(rig.now, &unknown);
        rig.receive(message);
    }
    assert_eq!(rig.session.own_session(), Some(US));
    assert_eq!(rig.session.users()[&BOB].name, "bob");
    assert_eq!(rig.session.channels().len(), 3);
    assert_eq!(rig.route(), Route::Udp);
    assert_eq!(rig.speak(), Ok(()));
}

/// The server always announces us first. Without that we do not know our channel.
#[test]
fn item_03_login_without_our_own_user_closes_the_connection() {
    let mut rig = Rig::new(config());
    rig.server.ignores_login = true;
    rig.connect();
    rig.receive(user(BOB, "bob", ROOT));
    rig.receive(messages::ServerSync {
        session: Some(US),
        ..Default::default()
    });
    let reason = OfflineReason::UnknownOwnSession;
    assert_eq!(rig.offline_reason(), Some((&reason, None)));
    assert_eq!(rig.speak(), Err(VoiceBlocked::Offline));
}

#[test]
fn item_03_login_that_never_ends_times_out() {
    let mut rig = Rig::new(config());
    rig.server.ignores_login = true;
    rig.connect();
    rig.run(secs(29));
    assert_eq!(rig.offline_reason(), None);
    rig.run(secs(1));
    assert_eq!(rig.offline_reason(), Some((&OfflineReason::TimedOut, None)));
}

#[test]
fn item_03_server_without_opus_is_final() {
    let mut rig = Rig::online();
    rig.receive(messages::CodecVersion {
        opus: Some(false),
        ..Default::default()
    });
    let reason = OfflineReason::OpusUnsupported;
    assert_eq!(rig.offline_reason(), Some((&reason, None)));
}

fn rejected(kind: RejectType) -> OfflineReason {
    OfflineReason::Rejected {
        kind,
        reason: "no".into(),
    }
}

#[test]
fn item_04_wrong_password_leads_to_one_attempt() {
    for kind in [RejectType::WrongUserPw, RejectType::ServerFull] {
        let mut rig = Rig::new(config());
        rig.server.reject = Some(kind);
        rig.connect();
        rig.run(secs(600));
        assert_eq!(rig.offline_reason(), Some((&rejected(kind), None)));
        assert_eq!(rig.times(&Sent::Connect).len(), 1);
    }
}

#[test]
fn item_04_reject_ends_reconnecting() {
    let mut rig = Rig::online();
    rig.server.reject = Some(RejectType::WrongServerPw);
    rig.session.on_connection_lost(rig.now);
    rig.run(secs(600));
    assert_eq!(rig.times(&Sent::Connect).len(), 1);
}

#[test]
fn item_04_unknown_reject_is_final() {
    let mut rig = Rig::online();
    rig.receive(messages::Reject {
        r#type: Some(999),
        reason: None,
    });
    rig.run(secs(600));
    assert!(matches!(
        rig.offline_reason(),
        Some((OfflineReason::Rejected { .. }, None))
    ));
    assert_eq!(rig.times(&Sent::Connect).len(), 0);
}

#[test]
fn item_04_full_server_gets_five_attempts_while_reconnecting() {
    for kind in [RejectType::ServerFull, RejectType::AuthenticatorFail] {
        let mut rig = Rig::online();
        rig.server.reject = Some(kind);
        rig.session.on_connection_lost(rig.now);
        rig.run(secs(600));
        assert_eq!(rig.times(&Sent::Connect).len(), 5);
        assert_eq!(rig.offline_reason(), Some((&rejected(kind), None)));
    }
}

#[test]
fn item_13_refusal_changes_nothing() {
    let mut rig = Rig::online();
    rig.server.forbidden = vec![TEAM];
    rig.session.join_channel(rig.now, TEAM);
    rig.settle();
    assert!(rig.events.contains(&Event::PermissionDenied {
        kind: DenyType::Permission,
        permission: Some(4),
        channel: Some(TEAM),
        reason: None,
    }));
    assert!(rig.events.contains(&Event::JoinFailed {
        channel: TEAM,
        error: JoinError::Denied,
    }));
    assert_eq!(rig.session.users()[&US].channel, ROOT);
    assert_eq!(rig.session.voice_settings().channel, Some(ROOT));
    assert_eq!(rig.speak(), Ok(()), "still talking to the old channel");
}

#[test]
fn item_14_kick_and_ban_are_final() {
    for banned in [false, true] {
        let mut rig = Rig::online();
        rig.receive(messages::UserRemove {
            session: US,
            actor: Some(BOB),
            reason: Some("bye".into()),
            ban: Some(banned),
        });
        // The server closes the connection right after.
        rig.session.on_connection_lost(rig.now);
        rig.run(secs(600));
        let reason = OfflineReason::Kicked {
            by: Some("bob".into()),
            reason: "bye".into(),
            banned,
        };
        assert_eq!(rig.offline_reason(), Some((&reason, None)));
        assert_eq!(rig.times(&Sent::Connect).len(), 0);
    }
}

#[test]
fn item_14_others_may_leave() {
    let mut rig = Rig::online();
    rig.receive(messages::UserRemove {
        session: BOB,
        ..Default::default()
    });
    assert_eq!(rig.events, [Event::UserLeft(BOB)]);
    assert!(!rig.bob_speaks(), "nobody we know");
    assert_eq!(rig.session.statistics().dropped.unknown_speaker, 1);
}

#[test]
fn item_15_login_elsewhere_is_final() {
    let mut rig = Rig::online();
    rig.receive(messages::UserRemove {
        session: US,
        reason: Some("You connected to the server from another device".into()),
        ..Default::default()
    });
    rig.run(secs(600));
    let reason = OfflineReason::LoggedInElsewhere;
    assert_eq!(rig.offline_reason(), Some((&reason, None)));
    assert_eq!(rig.times(&Sent::Connect).len(), 0);
}

/// Pauses between the attempts, in seconds.
fn pauses(rig: &Rig, start: Time) -> Vec<u64> {
    let mut last = start;
    let connects = rig.times(&Sent::Connect);
    let pause = |time: &Time| {
        let pause = (*time - last).as_secs();
        last = *time;
        pause
    };
    connects.iter().map(pause).collect()
}

#[test]
fn item_16_reconnects_with_growing_pauses_until_cancelled() {
    let mut rig = Rig::online();
    rig.run(secs(300));
    rig.forget();
    rig.server.reachable = false;
    let start = rig.now;
    rig.session.on_connection_lost(start);
    rig.run(secs(160));
    // The seventh attempt waits 2 s longer, until the first one is 2 minutes ago.
    assert_eq!(pauses(&rig, start), [2, 4, 8, 16, 30, 30, 32, 30]);

    rig.session.disconnect(rig.now);
    rig.settle();
    rig.forget();
    rig.server.reachable = true;
    rig.run(secs(600));
    assert_eq!(rig.sent, []);
    assert_eq!(rig.session.next_timeout(), None);
}

#[test]
fn item_16_a_failed_first_attempt_is_only_reported() {
    let mut rig = Rig::new(config());
    rig.server.reachable = false;
    rig.connect();
    rig.run(secs(600));
    let reason = OfflineReason::ConnectionLost;
    assert_eq!(rig.offline_reason(), Some((&reason, None)));
    assert_eq!(rig.times(&Sent::Connect).len(), 1);
}

/// More than 10 connections in 2 minutes get our address banned.
#[test]
fn item_16_connections_that_keep_breaking_slow_us_down() {
    let mut rig = Rig::online();
    let start = rig.now;
    rig.session.on_connection_lost(rig.now);
    while rig.now < start + secs(100) {
        rig.run(ms(500));
        if rig.session.own_session().is_some() {
            rig.session.on_connection_lost(rig.now);
        }
    }
    let connects = rig.times(&Sent::Connect);
    assert!(connects.len() < 8, "{} connections", connects.len());
}

/// The most attempts within 2 minutes that end with an automatic one.
fn busiest_two_minutes(connects: &[Time], by_user: &[Time]) -> usize {
    let automatic = connects.iter().filter(|time| !by_user.contains(time));
    let recent = |end: &Time| {
        let recent = |time: &&Time| *time <= end && **time + secs(120) > *end;
        connects.iter().filter(recent).count()
    };
    automatic.map(recent).max().unwrap_or(0)
}

/// The server bans an address, with everybody behind it, for 5 minutes after more than 10
/// connections in 2 minutes. A good connection now and then does not make more of them harmless.
#[test]
fn item_16_at_most_six_automatic_attempts_in_two_minutes() {
    let mut rig = Rig::online();
    for _ in 0..10 {
        for lifetime in [0, 0, 0, 30] {
            while rig.session.own_session().is_none() {
                rig.run(secs(1));
            }
            rig.run(secs(lifetime));
            rig.session.on_connection_lost(rig.now);
            rig.settle();
        }
    }
    let connects = rig.times(&Sent::Connect);
    assert_eq!(connects.len(), 39);
    assert_eq!(busiest_two_minutes(&connects, &[]), 6);
}

/// While the limit does not allow a new connection, the old one stays, with voice in the tunnel.
#[test]
fn item_16_restoring_udp_waits_for_the_limit() {
    let mut rig = Rig::online();
    for _ in 0..5 {
        rig.session.on_connection_lost(rig.now);
        while rig.session.own_session().is_none() {
            rig.run(secs(1));
        }
    }
    let used_up = rig.now;
    rig.forget();
    rig.server.client_port += 100;
    rig.run(secs(50));
    assert_eq!(rig.route(), Route::Tunnel);
    assert_eq!(rig.times(&Sent::Close), [], "since {used_up:?}");
    assert_eq!(rig.speak(), Ok(()));
    rig.run(secs(100));
    assert_eq!(rig.times(&Sent::Connect).len(), 1);
    assert_eq!(rig.route(), Route::Udp);
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 100, ..Default::default() })]

    #[test]
    fn item_16_limit_holds_for_any_trouble(
        steps in prop::collection::vec((0..70u64, 0..6u8), 1..60),
    ) {
        let mut rig = Rig::online();
        let mut by_user = vec![rig.now];
        rig.sent.push((rig.now, Sent::Connect)); // the first one, which `online` forgot
        for (seconds, trouble) in steps {
            rig.run(secs(seconds));
            match trouble {
                0..=2 => rig.session.on_connection_lost(rig.now),
                3 => rig.server.client_port += 100,
                4 => rig.server.reachable = !rig.server.reachable,
                _ => {
                    by_user.push(rig.now);
                    rig.session.connect(rig.now);
                }
            }
            rig.settle();
        }
        prop_assert!(busiest_two_minutes(&rig.times(&Sent::Connect), &by_user) <= 6);
    }
}

#[test]
fn item_16_connect_skips_the_pause() {
    let mut rig = Rig::online();
    rig.session.on_connection_lost(rig.now);
    rig.session.connect(rig.now);
    rig.settle();
    assert_eq!(rig.session.own_session(), Some(US));
}
