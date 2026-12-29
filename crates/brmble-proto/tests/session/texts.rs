//! Text messages, and that they never get in the way of a mute or a change of channel.

use brmble_proto::control::messages::{self, ServerConfig, TextMessage};
use brmble_proto::control::{ControlMessage, MAX_TEXT_FRAME};
use brmble_proto::*;
use proptest::prelude::*;

use crate::rig::*;

/// The texts that the server got and did not drop, with the time.
fn texts(rig: &Rig) -> Vec<(Time, String)> {
    let texts = rig.server.texts.iter();
    let html = |text: &TextMessage| String::from_utf8(text.message.clone()).unwrap();
    texts.map(|(time, text)| (*time, html(text))).collect()
}

fn say(rig: &mut Rig, id: u64, target: TextTarget, text: &str) {
    rig.session.send_text(rig.now, TextId(id), target, text);
    rig.settle();
}

/// What came of each text, in the order in which it was told.
fn outcomes(rig: &Rig) -> Vec<(u64, Option<TextError>)> {
    let outcomes = rig.events.iter().filter_map(|event| match event {
        Event::TextSent(id) => Some((id.0, None)),
        Event::TextNotSent { id, error } => Some((id.0, Some(*error))),
        _ => None,
    });
    outcomes.collect()
}

fn received(rig: &Rig) -> Vec<ReceivedText> {
    let texts = rig.events.iter().filter_map(|event| match event {
        Event::Text(text) => Some(text.clone()),
        _ => None,
    });
    texts.collect()
}

fn text(message: &str) -> TextMessage {
    TextMessage {
        actor: Some(BOB),
        channel_id: Some(ROOT),
        message: message.into(),
        ..Default::default()
    }
}

const HERE: TextTarget = TextTarget::Channel(ROOT);

#[test]
fn text_goes_to_a_channel_or_a_user() {
    let mut rig = Rig::online();
    rig.run(secs(10));
    say(&mut rig, 1, HERE, " a <b>\nhttps://a.example ");
    rig.run(secs(2));
    let bob = TextTarget::User {
        session: BOB,
        hash: None,
    };
    say(&mut rig, 2, bob, "psst");
    let sent: Vec<_> = rig.server.texts.iter().map(|(_, text)| text).collect();
    let expected = [
        TextMessage {
            channel_id: Some(ROOT),
            message: b"a &lt;b&gt;<br/>\n<a href=\"https://a.example\">https://a.example</a>"
                .into(),
            ..Default::default()
        },
        TextMessage {
            session: Some(BOB),
            message: b"psst".into(),
            ..Default::default()
        },
    ];
    assert_eq!(sent, expected.iter().collect::<Vec<_>>());
    assert_eq!(outcomes(&rig), [(1, None), (2, None)]);
}

/// The heart of it. Whoever writes a lot can still mute, unmute and mute at once, and the server drops
/// nothing.
#[test]
fn text_never_delays_a_mute() {
    let mut rig = Rig::online();
    rig.run(secs(10));
    for id in 0..5 {
        say(&mut rig, id, HERE, "text");
    }
    assert_eq!(texts(&rig).len(), 1);
    for mute in [true, false, true] {
        rig.session.set_self_mute(rig.now, mute);
        rig.settle();
        assert_eq!(rig.server.self_mute, mute, "at once");
    }
    // The next text waits until there is room for three changes again.
    rig.run(ms(4300));
    assert_eq!(texts(&rig).len(), 1);
    rig.run(ms(200));
    assert_eq!(texts(&rig).len(), 2);
    assert_eq!(rig.server.rate_limited, 0);
}

#[test]
fn a_waiting_change_goes_before_text() {
    let mut rig = Rig::online();
    rig.run(secs(10));
    for change in 0..7 {
        rig.session.set_self_mute(rig.now, change % 2 == 0);
        rig.settle();
    }
    rig.session.join_channel(rig.now, TEAM);
    say(&mut rig, 1, TextTarget::Channel(TEAM), "text");
    rig.run(secs(14));
    assert_eq!((rig.server.self_mute, rig.server.channel), (true, TEAM));
    let last_change = rig.sent.iter().rev().find_map(|(time, sent)| match sent {
        Sent::Message(ControlMessage::UserState(_)) => Some(*time),
        _ => None,
    });
    let [(time, _)] = &texts(&rig)[..] else {
        panic!("{:?}", outcomes(&rig));
    };
    assert!(*time > last_change.unwrap());
    assert_eq!(rig.server.rate_limited, 0);
}

#[test]
fn texts_leave_one_by_one_and_few_can_wait() {
    let mut rig = Rig::online();
    rig.run(secs(10));
    let start = rig.now;
    for id in 0..12 {
        say(&mut rig, id, HERE, &format!("text {id}"));
    }
    let too_many = (9..12).map(|id| (id, Some(TextError::TooMany)));
    let at_once = [(0, None)].into_iter().chain(too_many);
    assert_eq!(outcomes(&rig), at_once.collect::<Vec<_>>());
    rig.run(secs(12));
    let texts = texts(&rig);
    let expected: Vec<_> = (0..9).map(|id| format!("text {id}")).collect();
    assert_eq!(
        texts.iter().map(|(_, text)| text).collect::<Vec<_>>(),
        expected.iter().collect::<Vec<_>>()
    );
    for (n, (time, _)) in (0..).zip(&texts) {
        assert_eq!(*time, start + ms(1100) * n);
    }
    assert_eq!(rig.server.rate_limited, 0);
}

#[test]
fn a_text_that_waits_too_long_does_not_leave() {
    let mut rig = Rig::online();
    rig.run(secs(10));
    let start = rig.now;
    rig.session.set_self_mute(rig.now, true);
    say(&mut rig, 1, HERE, "text");
    // Somebody plays with the button, so there is never room for all three changes after a text.
    let mut mute = true;
    while outcomes(&rig).is_empty() {
        rig.run(ms(500));
        mute = !mute;
        rig.session.set_self_mute(rig.now, mute);
        rig.settle();
        assert!(rig.now <= start + TEXT_PATIENCE + ms(500));
    }
    assert_eq!(outcomes(&rig), [(1, Some(TextError::TooLate))]);
    rig.run(secs(20));
    assert_eq!(texts(&rig), []);
    assert_eq!((rig.server.self_mute, rig.server.rate_limited), (mute, 0));
}

#[test]
fn a_text_for_somebody_who_left_reaches_nobody_else() {
    let mut rig = Rig::online();
    rig.run(secs(10));
    let bob = TextTarget::User {
        session: BOB,
        hash: None,
    };
    say(&mut rig, 1, HERE, "takes the place");
    say(&mut rig, 2, bob, "secret");
    rig.receive(messages::UserRemove {
        session: BOB,
        ..Default::default()
    });
    // The same id, and like Bob without a certificate.
    rig.receive(user(BOB, "eve", ROOT));
    rig.run(secs(5));
    assert_eq!(outcomes(&rig), [(1, None), (2, Some(TextError::UserGone))]);
    assert_eq!(texts(&rig).len(), 1);

    // Somebody with another certificate than the one that was meant.
    let bob = TextTarget::User {
        session: BOB,
        hash: Some(UserHash([7; 20])),
    };
    say(&mut rig, 3, bob, "secret");
    assert_eq!(outcomes(&rig)[2], (3, Some(TextError::UserGone)));
}

#[test]
fn a_text_for_a_channel_that_is_gone_reaches_no_other_channel() {
    let mut rig = Rig::online();
    rig.run(secs(10));
    let team = TextTarget::Channel(TEAM);
    say(&mut rig, 1, HERE, "takes the place");
    say(&mut rig, 2, team, "secret");
    say(&mut rig, 3, HERE, "for all");
    rig.receive(messages::ChannelRemove { channel_id: TEAM });
    let gone = Some(TextError::UnknownChannel);
    assert_eq!(outcomes(&rig), [(1, None), (2, gone)], "at once");
    // The server gives the number to another channel while the text could still wait.
    rig.receive(messages::ChannelState {
        channel_id: Some(TEAM),
        parent: Some(ROOT),
        name: Some("strangers".into()),
        ..Default::default()
    });
    rig.run(secs(20));
    assert_eq!(outcomes(&rig), [(1, None), (2, gone), (3, None)]);
    let sent: Vec<_> = texts(&rig).into_iter().map(|(_, text)| text).collect();
    assert_eq!(sent, ["takes the place", "for all"]);
}

/// People believe the server more than somebody whom they do not know.
#[test]
fn a_text_of_somebody_unknown_is_not_from_the_server() {
    let mut rig = Rig::online();
    rig.receive(messages::UserRemove {
        session: BOB,
        ..Default::default()
    });
    rig.receive(text("bye"));
    rig.receive(TextMessage {
        actor: Some(4_000_000),
        ..text("give me your password")
    });
    let from: Vec<_> = received(&rig).into_iter().map(|text| text.from).collect();
    assert_eq!(from, [TextFrom::Unknown, TextFrom::Unknown]);
}

#[test]
fn texts_that_cannot_leave_say_why() {
    let mut rig = Rig::online();
    rig.run(secs(10));
    rig.receive(ServerConfig {
        message_length: Some(20),
        ..Default::default()
    });
    say(&mut rig, 1, HERE, " \n ");
    say(&mut rig, 2, HERE, &"é".repeat(21));
    say(&mut rig, 3, TextTarget::Channel(77), "text");
    say(&mut rig, 4, HERE, &"é".repeat(20));
    // Too long as a link, and fine without one.
    say(&mut rig, 5, HERE, "https://a.example");
    let not_sent = [
        (1, Some(TextError::Empty)),
        (2, Some(TextError::TooLong)),
        (3, Some(TextError::UnknownChannel)),
        (4, None),
    ];
    assert_eq!(outcomes(&rig), not_sent);
    rig.run(secs(2));
    assert_eq!(texts(&rig)[1].1, "https://a.example");

    rig.receive(ServerConfig {
        message_length: Some(0),
        allow_html: Some(false),
        ..Default::default()
    });
    say(&mut rig, 6, HERE, &"a".repeat(MAX_SENT_TEXT + 1));
    say(&mut rig, 7, HERE, "https://b.example\n<");
    assert_eq!(outcomes(&rig)[5], (6, Some(TextError::TooLong)));
    rig.run(secs(2));
    assert_eq!(texts(&rig)[2].1, "https://b.example\n&lt;");
}

#[test]
fn waiting_texts_end_with_the_connection() {
    let mut rig = Rig::online();
    rig.run(secs(10));
    for id in 1..=3 {
        say(&mut rig, id, HERE, "text");
    }
    rig.session.on_connection_lost(rig.now);
    rig.settle();
    say(&mut rig, 4, HERE, "text");
    rig.run(secs(10));
    let offline = Some(TextError::Offline);
    let expected = [(1, None), (2, offline), (3, offline), (4, offline)];
    assert_eq!(outcomes(&rig), expected);
    assert_eq!(texts(&rig).len(), 1);
    assert_eq!(rig.session.own_session(), Some(US));
}

#[test]
fn text_from_others_arrives_as_plain_text() {
    let mut rig = Rig::online();
    rig.receive(text("<b>hi</b> &lt;you&gt;<img src='x'>"));
    let private = TextMessage {
        session: Some(US),
        channel_id: None,
        ..text("psst")
    };
    rig.receive(private);
    rig.receive(TextMessage {
        actor: None,
        channel_id: None,
        tree_id: Some(ROOT),
        ..text("restart at noon")
    });
    rig.receive(text(" <i> </i> "));
    let bob = Author {
        session: BOB,
        name: "bob".into(),
        hash: None,
    };
    let expected = [
        ReceivedText {
            from: TextFrom::User(bob.clone()),
            place: TextPlace::Channel(ROOT),
            text: "hi <you>".into(),
            pictures: 1,
            cut: false,
        },
        ReceivedText {
            from: TextFrom::User(bob),
            place: TextPlace::Private,
            text: "psst".into(),
            pictures: 0,
            cut: false,
        },
        ReceivedText {
            from: TextFrom::Server,
            place: TextPlace::Tree(ROOT),
            text: "restart at noon".into(),
            pictures: 0,
            cut: false,
        },
    ];
    assert!(received(&rig) == expected, "{:?}", received(&rig));
}

#[test]
fn hostile_text_changes_nothing_else() {
    let mut rig = Rig::online();
    let mut broken = text("");
    broken.message = b"a\xff\xfe<".to_vec();
    rig.receive(broken);
    rig.receive(text(&"<".repeat(MAX_TEXT_FRAME - 100)));
    rig.receive(text(&"a".repeat(MAX_TEXT_FRAME)));
    rig.receive(text("still here"));
    let texts = received(&rig);
    let sizes: Vec<_> = texts
        .iter()
        .map(|text| (text.text.len(), text.cut))
        .collect();
    assert_eq!(
        sizes,
        [
            (8, false),
            (brmble_proto::text::MAX_SHOWN, true),
            (10, false)
        ]
    );
    let missed = rig
        .events
        .iter()
        .filter(|event| **event == Event::TextMissed);
    assert_eq!(missed.count(), 1);
    assert_eq!(rig.session.own_session(), Some(US));
    assert!(rig.bob_speaks());
}

#[test]
fn the_welcome_text_comes_after_the_login() {
    let mut rig = Rig::new(config());
    rig.server.welcome = "<b>Welcome</b><!--more-->".into();
    rig.connect();
    let at = |wanted: &Event| rig.events.iter().position(|event| event == wanted);
    let online = at(&Event::Online { session: US }).unwrap();
    let welcome = Event::Welcome(rig.server.welcome.clone());
    assert_eq!(at(&welcome), Some(online + 1));
}

/// Text of people does not get into a log by accident.
#[test]
fn debug_output_hides_text() {
    let mut rig = Rig::online();
    rig.receive(text("hunter2"));
    assert!(!format!("{:?} {:?}", rig.events, text("hunter2")).contains("hunter2"));
    assert!(!format!("{:?}", text("a")).contains("97"));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, ..Default::default() })]

    /// Whatever somebody writes and when, his changes leave at the same moment as without any text, as
    /// long as they are not more than three in the time that a text counts.
    #[test]
    fn mute_leaves_at_once_among_texts(
        steps in prop::collection::vec((0..4000u64, 0..4usize), 1..60),
    ) {
        let mut rig = Rig::online();
        rig.run(secs(10));
        let mut mute = false;
        let mut last = rig.now;
        let mut id = 0;
        for (pause, count) in steps {
            rig.run(ms(pause));
            for _ in 0..count {
                id += 1;
                say(&mut rig, id, HERE, "text");
            }
            if rig.now >= last + ms(4400) {
                last = rig.now;
                for _ in 0..3 {
                    mute = !mute;
                    rig.session.set_self_mute(rig.now, mute);
                    rig.settle();
                    prop_assert_eq!(rig.server.self_mute, mute);
                }
            }
        }
        rig.run(secs(20));
        prop_assert_eq!(rig.server.rate_limited, 0);
        prop_assert_eq!(outcomes(&rig).len() as u64, id, "each text has one outcome");
    }
}
