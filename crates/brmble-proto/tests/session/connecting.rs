//! Items 1 to 4 and 13 to 16: logging in, being refused, and reconnecting.

use brmble_proto::control::ControlMessage;
use brmble_proto::control::messages::{self, permission_denied::DenyType, reject::RejectType};
use brmble_proto::*;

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
fn item_02_login_starts_with_version_1_4_and_credentials() {
    let mut rig = Rig::new(config());
    rig.connect();
    let Sent::Message(ControlMessage::Version(version)) = &rig.sent[1].1 else {
        panic!("{:?}", rig.sent[1]);
    };
    assert_eq!(version.version_v1, Some(0x01_04_00));
    assert_eq!(version.version_v2, None, "would announce 1.5 or later");

    let Sent::Message(ControlMessage::Authenticate(login)) = &rig.sent[2].1 else {
        panic!("{:?}", rig.sent[2]);
    };
    assert_eq!(login.username(), b"us");
    assert_eq!(login.password(), b"hunter2");
    assert_eq!(login.tokens, [b"token"]);
    assert_eq!(login.opus, Some(true));
}

/// The encryption and codec may also come last, and unknown messages may come in between.
#[test]
fn item_03_order_of_the_login_does_not_matter() {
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
    rig.server.reachable = false;
    let start = rig.now;
    rig.session.on_connection_lost(start);
    rig.run(secs(130));
    assert_eq!(pauses(&rig, start), [2, 4, 8, 16, 30, 30, 30]);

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

#[test]
fn item_16_connect_skips_the_pause() {
    let mut rig = Rig::online();
    rig.session.on_connection_lost(rig.now);
    rig.session.connect(rig.now);
    rig.settle();
    assert_eq!(rig.session.own_session(), Some(US));
}
