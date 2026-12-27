//! Items 9 to 12: when voice may leave, and what the server hears about our state.

use brmble_proto::bandwidth::AudioFormat;
use brmble_proto::control::ControlMessage;
use brmble_proto::control::messages::{self, UserState};
use brmble_proto::*;

use crate::rig::*;

/// The changes of our own state that the server was asked for.
fn changes(rig: &Rig) -> Vec<UserState> {
    let changes = rig.sent.iter().filter_map(|(_, sent)| match sent {
        Sent::Message(ControlMessage::UserState(state)) => Some(state.clone()),
        _ => None,
    });
    changes.collect()
}

fn lose_connection(rig: &mut Rig) {
    rig.forget();
    rig.session.on_connection_lost(rig.now);
    rig.settle();
}

/// The microphone keeps running, whatever the state is.
fn keep_talking(rig: &mut Rig, seconds: u64) {
    for _ in 0..seconds * 50 {
        rig.speak().ok();
        rig.run(ms(20));
    }
}

#[test]
fn item_09_muted_user_stays_silent_after_a_reconnect() {
    for deaf in [false, true] {
        let mut rig = Rig::online();
        if deaf {
            rig.session.set_self_deaf(rig.now, true);
        } else {
            rig.session.set_self_mute(rig.now, true);
        }
        rig.run(secs(1));
        lose_connection(&mut rig);
        keep_talking(&mut rig, 5);

        assert_eq!(rig.session.own_session(), Some(US));
        assert_eq!(rig.voice_sent(), 0);
        assert_eq!((rig.server.self_mute, rig.server.self_deaf), (true, deaf));
        assert_eq!(rig.session.voice_blocked(), Some(VoiceBlocked::SelfMuted));
        assert!(!rig.bob_speaks() || !deaf);
    }
}

/// The server shows us to the others as soon as it has the login, so the mute goes along. If it
/// waited for the answer, they would see us without it for a round trip.
#[test]
fn item_09_mute_goes_along_with_the_login() {
    for deaf in [false, true] {
        let mut rig = Rig::online();
        rig.session.set_self_mute(rig.now, true);
        rig.session.set_self_deaf(rig.now, deaf);
        rig.run(secs(1));
        rig.server.ignores_login = true;
        lose_connection(&mut rig);
        rig.run(secs(3));
        let login = rig.sent.iter().rev().take(2).map(|(_, sent)| sent);
        let [Sent::Message(last), Sent::Message(before)] = login.collect::<Vec<_>>()[..] else {
            panic!("{:?}", rig.sent);
        };
        assert!(matches!(before, ControlMessage::Authenticate(_)));
        let wanted = UserState {
            self_mute: Some(true),
            self_deaf: Some(deaf),
            ..Default::default()
        };
        assert_eq!(*last, ControlMessage::UserState(wanted));

        // Once is enough.
        rig.server.ignores_login = false;
        lose_connection(&mut rig);
        rig.run(secs(10));
        assert_eq!(rig.session.own_session(), Some(US));
        assert_eq!((rig.server.self_mute, rig.server.self_deaf), (true, deaf));
        assert_eq!(changes(&rig).len(), 1);
    }
}

/// If the server drops it, it comes again.
#[test]
fn item_09_a_mute_lost_at_the_login_is_sent_again() {
    let mut rig = Rig::new(config());
    rig.session.set_self_mute(rig.now, true);
    rig.server.ignores_changes = true;
    rig.connect();
    rig.run(secs(1));
    rig.server.ignores_changes = false;
    rig.run(secs(5));
    assert!(rig.server.self_mute);
    assert_eq!(rig.voice_sent(), 0);
}

#[test]
fn item_09_changes_while_offline_count() {
    let mut rig = Rig::online();
    lose_connection(&mut rig);
    rig.session.set_self_mute(rig.now, true);
    rig.session.join_channel(rig.now, LOBBY);
    keep_talking(&mut rig, 5);
    assert_eq!(rig.voice_sent(), 0);
    assert!(rig.server.self_mute);
    assert_eq!(rig.server.channel, LOBBY);

    rig.session.set_self_mute(rig.now, false);
    rig.settle();
    assert!(!rig.server.self_mute);
    assert_eq!(rig.speak(), Ok(()));
}

#[test]
fn item_09_deaf_user_hears_nothing_from_a_slow_server() {
    let mut rig = Rig::online();
    rig.server.ignores_changes = true;
    rig.session.set_self_deaf(rig.now, true);
    assert!(!rig.bob_speaks());
}

#[test]
fn item_09_voice_waits_for_the_old_channel() {
    let mut rig = Rig::online();
    rig.session.join_channel(rig.now, TEAM);
    rig.settle();
    lose_connection(&mut rig);
    keep_talking(&mut rig, 5);

    assert_eq!(rig.server.channel, TEAM);
    let joined = rig.sent.iter().position(|(_, sent)| {
        matches!(sent, Sent::Message(ControlMessage::UserState(state)) if state.channel_id == Some(TEAM))
    });
    let spoke = rig
        .sent
        .iter()
        .position(|(_, sent)| matches!(sent, Sent::Voice { .. }));
    assert!(joined.unwrap() < spoke.unwrap());
}

#[test]
fn item_09_no_voice_in_the_wrong_channel() {
    // The way back is refused, the channel is gone, or the server does not answer.
    let forbid: fn(&mut Rig) = |rig| rig.server.forbidden = vec![TEAM];
    let remove: fn(&mut Rig) = |rig| rig.server.channels = vec![ROOT, LOBBY];
    let ignore: fn(&mut Rig) = |rig| rig.server.ignores_changes = true;
    for (prepare, error) in [
        (forbid, JoinError::Denied),
        (remove, JoinError::UnknownChannel),
        (ignore, JoinError::NoAnswer),
    ] {
        let mut rig = Rig::online();
        rig.session.join_channel(rig.now, TEAM);
        rig.settle();
        prepare(&mut rig);
        lose_connection(&mut rig);
        rig.run(ms(2500));
        if error == JoinError::NoAnswer {
            assert_eq!(rig.session.voice_blocked(), Some(VoiceBlocked::Rejoining));
        }
        keep_talking(&mut rig, 10);
        assert_eq!(rig.voice_sent(), 0);
        assert_eq!(rig.speak(), Err(VoiceBlocked::NotInChannel));
        let failed = Event::JoinFailed {
            channel: TEAM,
            error,
        };
        assert!(rig.events.contains(&failed));
        assert_eq!(rig.session.voice_settings().channel, Some(TEAM));

        // The user picks another channel, or stays here on purpose.
        rig.server.ignores_changes = false;
        rig.session.join_channel(rig.now, ROOT);
        rig.settle();
        assert_eq!(rig.speak(), Ok(()));
    }
}

#[test]
fn item_09_follows_a_move_by_an_administrator() {
    let mut rig = Rig::online();
    rig.server.channel = LOBBY;
    rig.receive(UserState {
        session: Some(US),
        actor: Some(BOB),
        channel_id: Some(LOBBY),
        ..Default::default()
    });
    assert_eq!(rig.speak(), Ok(()));
    lose_connection(&mut rig);
    rig.run(secs(3));
    assert_eq!(rig.server.channel, LOBBY);
}

#[test]
fn item_09_push_to_talk_follows_the_key_after_a_reconnect() {
    let mut rig = Rig::online();
    rig.session.set_transmit_mode(TransmitMode::PushToTalk);
    rig.session.set_push_to_talk(true);
    assert_eq!(rig.speak(), Ok(()));
    lose_connection(&mut rig);
    rig.session.set_push_to_talk(false); // released while offline
    keep_talking(&mut rig, 5);
    assert_eq!(rig.voice_sent(), 0);
    assert_eq!(rig.session.voice_blocked(), Some(VoiceBlocked::KeyUp));
    rig.session.set_push_to_talk(true);
    assert_eq!(rig.speak(), Ok(()));
}

#[test]
fn item_09_server_mute_and_suppress_silence_us() {
    let muted: fn(&mut UserState) = |state| state.mute = Some(true);
    let deafened: fn(&mut UserState) = |state| state.deaf = Some(true);
    let suppressed: fn(&mut UserState) = |state| state.suppress = Some(true);
    for (change, blocked) in [
        (muted, VoiceBlocked::ServerMuted),
        (deafened, VoiceBlocked::ServerMuted),
        (suppressed, VoiceBlocked::Suppressed),
    ] {
        let mut rig = Rig::online();
        let mut state = UserState {
            session: Some(US),
            ..Default::default()
        };
        change(&mut state);
        rig.receive(state);
        assert_eq!(rig.speak(), Err(blocked));
        assert_eq!(rig.events, [Event::User(US)], "no error");
        assert_eq!(changes(&rig), [], "our own state is still ours");
    }
}

/// The server drops the whole message if it does not like the channel.
#[test]
fn item_09_mute_and_channel_are_separate_messages() {
    let mut rig = Rig::online();
    rig.server.forbidden = vec![TEAM];
    lose_connection(&mut rig);
    rig.session.set_self_mute(rig.now, true);
    rig.session.join_channel(rig.now, TEAM);
    rig.run(secs(3));
    let sent = changes(&rig);
    assert_eq!(sent.len(), 2);
    assert_eq!((sent[0].self_mute, sent[0].channel_id), (Some(true), None));
    assert_eq!((sent[1].self_mute, sent[1].channel_id), (None, Some(TEAM)));
    assert!(rig.server.self_mute);
}

#[test]
fn item_10_sequence_and_end_of_an_utterance() {
    let mut rig = Rig::online();
    rig.session.set_transmit_mode(TransmitMode::PushToTalk);
    rig.session.set_push_to_talk(true);
    rig.speak().unwrap();
    rig.speak().unwrap();
    // The key goes up: exactly one more packet, and it is marked as the last one.
    rig.session.set_push_to_talk(false);
    assert_eq!(rig.speak(), Err(VoiceBlocked::KeyUp));
    assert_eq!(rig.speak_packet(true), Ok(()));
    assert_eq!(rig.speak_packet(true), Err(VoiceBlocked::KeyUp));

    let voice = |sequence, last| Sent::Voice {
        route: Route::Udp,
        sequence,
        last,
    };
    let sent: Vec<_> = rig.sent.iter().map(|(_, sent)| sent.clone()).collect();
    assert_eq!(sent, [voice(2, false), voice(4, false), voice(8, true)]);
}

/// The server misreads one of 256 datagrams. None of them may be voice, and it may not count one as
/// lost either: that number is what tells how good the network is.
#[test]
fn item_10_every_packet_reaches_the_server() {
    let mut rig = Rig::online();
    let before = rig.server.understood;
    let mut spoken = 0;
    // Without a choice, the server would take about 30 of the 390 for a public ping.
    while spoken < 100_000 {
        rig.speak().unwrap();
        spoken += 1;
    }
    assert_eq!(rig.server.understood - before, spoken);
    assert_eq!(rig.server.crypt.stats().lost, 0);
}

#[test]
fn item_10_packets_that_cannot_be_right_are_refused() {
    let mut rig = Rig::online();
    let mut send = |opus: &[u8]| rig.session.send_voice(rig.now, 0, opus, true);
    assert!(matches!(send(&[]), Err(VoiceBlocked::Invalid(_))));
    assert!(matches!(send(&[0; 1020]), Err(VoiceBlocked::Invalid(_))));
    assert_eq!(send(&[0; 1000]), Ok(()));
}

#[test]
fn item_11_bandwidth_limit_comes_from_the_server() {
    let mut rig = Rig::new(config());
    rig.server.max_bandwidth = 72_000;
    rig.connect();
    assert!(rig.events.contains(&Event::BandwidthLimit(72_000)));
    let wanted = AudioFormat {
        bitrate: 64_000,
        frames_per_packet: 1,
    };
    let fitting = wanted.within(72_000);
    assert!(fitting.bandwidth() <= 72_000 && wanted.bandwidth() > 72_000);

    rig.forget();
    rig.receive(messages::ServerConfig {
        max_bandwidth: Some(40_000),
        ..Default::default()
    });
    assert_eq!(rig.events, [Event::BandwidthLimit(40_000)]);
}

#[test]
fn item_12_rapid_changes_end_in_the_final_state() {
    let mut rig = Rig::online();
    for step in 0..100u32 {
        rig.session.set_self_mute(rig.now, step % 2 == 0);
        rig.session.join_channel(rig.now, step % 3);
        rig.run(ms(20));
    }
    rig.session.set_self_mute(rig.now, true);
    rig.session.join_channel(rig.now, TEAM);
    rig.run(secs(5));
    assert_eq!(rig.server.rate_limited, 0);
    assert!(changes(&rig).len() <= 10, "{}", changes(&rig).len());
    assert!(rig.server.self_mute);
    assert_eq!(rig.server.channel, TEAM);
    assert_eq!(rig.session.users()[&US].channel, TEAM);
}

#[test]
fn item_12_changes_that_cancel_out_send_nothing() {
    let mut rig = Rig::online();
    rig.server.ignores_changes = true;
    for _ in 0..4 {
        rig.session.set_self_mute(rig.now, true);
        rig.session.set_self_mute(rig.now, false);
    }
    rig.settle();
    rig.forget();
    rig.session.set_self_mute(rig.now, true);
    rig.session.set_self_mute(rig.now, false);
    rig.run(ms(500));
    assert_eq!(changes(&rig), []);
}

#[test]
fn item_12_lost_change_is_sent_again() {
    let mut rig = Rig::online();
    rig.server.ignores_changes = true;
    rig.session.set_self_mute(rig.now, true);
    rig.run(secs(1));
    rig.server.ignores_changes = false;
    assert_eq!(rig.speak(), Err(VoiceBlocked::SelfMuted));
    rig.run(secs(5));
    assert!(rig.server.self_mute);
}
