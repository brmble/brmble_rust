//! The chat: what is new, what counts as read, and what leaves when somebody writes.

use brmble_client::talk_key::KeyKind;
use brmble_client::{Author, ReceivedText, TextError, TextFrom, TextId, TextPlace, UserHash};
use std::sync::atomic::Ordering;

use super::*;
use crate::chat::{Chat, Person, Sending};
use crate::key::KeyNow;
use crate::link::Words;

/// The channel of the made-up server that we are in.
const HERE: u32 = 2;
const LOBBY: u32 = 1;
const FENNEL: u32 = 1;

fn text(place: TextPlace, text: &str) -> ReceivedText {
    ReceivedText {
        from: TextFrom::User(Author {
            session: 1,
            name: "Fennel".into(),
            hash: None,
        }),
        place,
        text: text.into(),
        pictures: 0,
        cut: false,
    }
}

impl Bench<'_> {
    fn chat(&mut self) -> &mut Chat {
        Arc::make_mut(&mut self.model.chat)
    }

    /// Somebody writes, and the window gets time to show it.
    fn hears(&mut self, words: &str) {
        self.chat().receive(text(TextPlace::Channel(HERE), words));
        self.goes_on();
    }

    /// The worker does what the window asked, as often as they need.
    fn goes_on(&mut self) {
        for _ in 0..3 {
            for intent in self.intents() {
                if let Intent::Read { channel, seen } = intent {
                    self.chat().read(channel, seen);
                }
            }
            self.publish();
            self.wait(LOOK);
        }
    }

    fn message_to(&self, channel: u32) -> String {
        format!("Message to {}", self.model.channel_name(channel))
    }

    /// What is in the field.
    fn written(&mut self) -> String {
        let field = self.node("chat-text");
        field["value"].as_str().unwrap_or_default().to_owned()
    }

    /// What the window wants to send since the last time.
    fn said(&mut self) -> Vec<(u32, String)> {
        let said = self
            .intents()
            .into_iter()
            .filter_map(|intent| match intent {
                Intent::Say { channel, words, .. } => Some((channel, words.0)),
                _ => None,
            });
        said.collect()
    }

    /// The same with the one who gets it alone.
    fn said_to(&mut self) -> Vec<(Option<u32>, String)> {
        let said = self
            .intents()
            .into_iter()
            .filter_map(|intent| match intent {
                Intent::Say { to, words, .. } => Some((to.map(|to| to.session), words.0)),
                _ => None,
            });
        said.collect()
    }

    /// Fennel writes something only for us.
    fn whispers(&mut self, words: &str, hash: Option<UserHash>) {
        let from = TextFrom::User(Author {
            session: FENNEL,
            name: "Fennel".into(),
            hash,
        });
        self.chat().receive(ReceivedText {
            from,
            ..text(TextPlace::Private, words)
        });
        self.goes_on();
    }

    /// The window does not know it yet.
    fn model_moves_to(&mut self, channel: u32) {
        let me = self.model.me;
        self.model.users.get_mut(&me).unwrap().channel = channel;
        self.chat().enter(channel);
    }

    fn moves_to(&mut self, channel: u32) {
        self.model_moves_to(channel);
        self.goes_on();
    }

    fn parts(&mut self) -> Vec<String> {
        let nodes = self.nodes().into_iter().map(|(id, _)| id);
        nodes
            .filter(|id| id.starts_with("message-") || id.starts_with("chat-"))
            .collect()
    }

    fn has(&mut self, id: &str) -> bool {
        self.parts().iter().any(|part| part == id)
    }

    fn title(&mut self) -> String {
        self.cx.window_title().unwrap_or_default()
    }

    /// The lines of the chat from top to bottom, with the line "new".
    fn order(&mut self) -> Vec<String> {
        let mut lines: Vec<_> = self
            .parts()
            .into_iter()
            .filter(|id| id == "chat-new" || id.matches('-').count() == 1 && id != "chat-text")
            .filter(|id| {
                !["chat-send", "chat-start", "chat-below", "chat-to"].contains(&id.as_str())
            })
            .map(|id| (self.bounds(id.clone()).top(), id))
            .collect();
        lines.sort_by(|one, other| one.0.partial_cmp(&other.0).unwrap());
        lines.into_iter().map(|(_, id)| id).collect()
    }
}

fn bench(cx: &mut TestAppContext) -> Bench<'_> {
    let mut bench = Bench::new(Scene::Ready, cx);
    bench.chat().enter(HERE);
    bench.goes_on();
    bench
}

#[gpui::test]
fn an_empty_chat_says_what_it_does_not_have(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.click("show-chat");
    bench.goes_on();
    let says = bench.says("chat-start");
    assert!(says.contains("Older messages are not here"), "{says}");
    assert_eq!(
        bench.focus(),
        "chat-text",
        "nobody has to click before he types"
    );
}

/// Somebody else can move us, also in the middle of a word.
#[gpui::test]
fn a_text_stays_in_the_channel_in_which_it_was_written(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    let (here, lobby) = (bench.message_to(HERE), bench.message_to(LOBBY));
    bench.click("show-chat");
    assert_eq!(bench.says("chat-text"), here);
    bench.cx.simulate_input("only for here");

    bench.moves_to(LOBBY);
    assert_eq!(
        (bench.says("chat-text"), bench.written()),
        (lobby, "".into())
    );
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.said(), []);
    bench.cx.simulate_input("for the lobby");
    // Enter comes before the window hears of the move.
    bench.model_moves_to(HERE);
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.said(), [(LOBBY, "for the lobby".to_owned())]);

    bench.goes_on();
    assert_eq!(bench.written(), "only for here");
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.said(), [(HERE, "only for here".to_owned())]);
    bench.moves_to(LOBBY);
    assert_eq!(bench.written(), "");
    bench.moves_to(HERE);
    assert_eq!(bench.written(), "");
}

#[gpui::test]
fn a_text_that_comes_back_stays_in_its_channel(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.click("show-chat");
    // Without a connection it is not sent.
    bench.chat().say(HERE, "again".into(), None);
    bench.goes_on();
    bench.click("message-1-change");
    assert_eq!(bench.written(), "again");
    bench.moves_to(LOBBY);
    assert_eq!(bench.written(), "");
    bench.moves_to(HERE);
    assert_eq!(bench.written(), "again");
}

/// The server can give the number of a channel to another one later.
#[gpui::test]
fn a_channel_that_is_gone_takes_what_was_written_along(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.click("show-chat");
    bench.cx.simulate_input("only for here");
    bench.moves_to(LOBBY);
    let gone = bench.model.channels.remove(&HERE).unwrap();
    bench.goes_on();
    bench.model.channels.insert(HERE, gone);
    bench.moves_to(HERE);
    assert_eq!(bench.written(), "");
}

/// The window sees only that the number is there, before and after.
#[gpui::test]
fn another_channel_with_the_same_number_gets_no_draft(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.click("show-chat");
    bench.cx.simulate_input("only for here");
    bench.moves_to(LOBBY);
    bench.cx.simulate_input("for the lobby");
    // One draft is put away, and the other one is in the field.
    bench.chat().replace(&[HERE, LOBBY].into());
    bench.goes_on();
    assert_eq!(bench.written(), "");
    bench.moves_to(HERE);
    assert_eq!(bench.written(), "");
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.said(), []);
}

#[gpui::test]
fn an_answer_goes_only_to_the_one_who_asked(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    let here = bench.message_to(HERE);
    let hash = bench.model.users[&FENNEL].hash;
    bench.whispers("are you there?", hash);
    bench.click("show-chat");
    bench.cx.simulate_input("for all");
    assert!(!bench.has("chat-to"));

    bench.click("message-1-answer");
    bench.goes_on();
    assert_eq!(bench.says("chat-to"), "Only Fennel gets this");
    assert_eq!(bench.says("chat-text"), "Message only to Fennel");
    assert_eq!(bench.written(), "", "that was for the channel");
    bench.cx.simulate_input("only for you");
    bench.goes_on();
    assert_eq!(bench.says("chat-send"), "Send only to Fennel");
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.said_to(), [(Some(FENNEL), "only for you".to_owned())]);

    // He stays the one until the user says something else, also in another channel.
    bench.cx.simulate_input("more");
    bench.moves_to(LOBBY);
    assert_eq!(
        (bench.says("chat-text"), bench.written()),
        ("Message only to Fennel".into(), "more".into())
    );
    bench.moves_to(HERE);
    bench.click("chat-to-channel");
    bench.goes_on();
    assert_eq!(
        (bench.says("chat-text"), bench.written()),
        (here, "for all".into())
    );
    assert!(!bench.has("chat-to"));
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.said_to(), [(None, "for all".to_owned())]);
    // And his draft is still for him.
    bench.click("message-1-answer");
    bench.goes_on();
    assert_eq!(bench.written(), "more");
}

/// In the middle of a sentence. The rest of it must not go to the channel.
#[gpui::test]
fn nobody_gets_an_answer_to_somebody_who_left(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    let hash = bench.model.users[&FENNEL].hash;
    bench.whispers("are you there?", hash);
    bench.click("show-chat");
    bench.click("message-1-answer");
    bench.goes_on();
    bench.cx.simulate_input("only ");
    let fennel = bench.model.users.remove(&FENNEL).unwrap();
    // The window may know it or not.
    bench.cx.simulate_input("for ");
    bench.goes_on();
    bench.cx.simulate_input("you");
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.said_to(), []);
    let gone = "Fennel is not here any more, so this cannot be sent";
    assert_eq!(
        (bench.says("chat-to"), bench.written()),
        (gone.into(), "only for you".into())
    );
    assert_eq!(bench.says("chat-text"), "Fennel is gone");
    assert!(!bench.has("chat-send") && !bench.has("message-1-answer"));

    // Somebody else has his session and his name.
    let mut other = fennel.clone();
    other.hash = Some(UserHash([99; 20]));
    bench.model.users.insert(FENNEL, other);
    bench.goes_on();
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(
        (bench.said_to(), bench.says("chat-to")),
        (
            vec![],
            "This Fennel is not here any more, and the Fennel who is here is somebody else, so this cannot be sent".into()
        )
    );

    // It is him again, with another session.
    bench.model.users.insert(40, fennel);
    bench.goes_on();
    bench.cx.simulate_keystrokes("enter");
    let only = bench.says("chat-to");
    assert!(
        only.starts_with("Only Fennel in ") && only.contains("certificate"),
        "{only}"
    );
    assert_eq!(bench.said_to().len(), 1);
    bench.cx.simulate_input("private");
    bench.model.users.remove(&40);
    bench.goes_on();
    bench.click("chat-to-channel");
    bench.goes_on();
    assert_eq!(bench.written(), "", "the channel does not get it either");
}

/// He has another name now, and somebody else took the old one.
#[gpui::test]
fn the_field_names_who_gets_it_now(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    let hash = bench.model.users[&FENNEL].hash;
    bench.whispers("are you there?", hash);
    bench.click("show-chat");
    bench.click("message-1-answer");
    bench.goes_on();
    let mut other = bench.model.users[&FENNEL].clone();
    other.hash = Some(UserHash([99; 20]));
    bench.model.users.get_mut(&FENNEL).unwrap().name = "Basil".into();
    bench.model.users.insert(40, other);
    bench.goes_on();
    bench.cx.simulate_input("only for you");
    bench.goes_on();
    let shown = |bench: &mut Bench| ["chat-text", "chat-to", "chat-send"].map(|id| bench.says(id));
    let with = |name: &str| {
        [
            format!("Message only to {name}"),
            format!("Only {name} gets this"),
            format!("Send only to {name}"),
        ]
    };
    assert_eq!(shown(&mut bench), with("Basil"));
    // The line of a text for him too.
    let to = Person {
        session: FENNEL,
        hash: hash.unwrap(),
        name: "Fennel".into(),
    };
    bench.chat().say_to(HERE, Some(to), "yes".into(), None);
    bench.goes_on();
    let says = bench.says("message-2");
    assert!(says.starts_with("You, only to Basil: yes"), "{says}");

    // Two of them, in two channels, and then in the same one.
    let other = bench.model.users.get_mut(&40).unwrap();
    (other.name, other.channel) = ("basil".into(), LOBBY);
    let place = bench.model.users[&FENNEL].channel;
    assert_ne!(place, LOBBY);
    let place = bench.model.channel_name(place);
    bench.goes_on();
    assert_eq!(shown(&mut bench), with(&format!("Basil in {place}")));
    bench.model.users.get_mut(&40).unwrap().channel = bench.model.users[&FENNEL].channel;
    bench.goes_on();
    let digits: String = hash.unwrap().0[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let name = format!("Basil in {place}, with certificate {digits}");
    assert_eq!(shown(&mut bench), with(&name));
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.said_to(), [(Some(FENNEL), "only for you".to_owned())]);
}

#[gpui::test]
fn who_cannot_be_told_apart_gets_no_answer(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.whispers("who am I?", None);
    bench.click("show-chat");
    bench.goes_on();
    let says = bench.says("message-1");
    assert!(
        says.ends_with("Private message. You cannot answer: who wrote this has no certificate, so Brmble cannot be sure who would get it"),
        "{says}"
    );
    assert!(!bench.has("message-1-answer"));
}

/// "Change" brings a text back to the one it was for.
#[gpui::test]
fn a_private_text_that_comes_back_stays_private(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    let to = Person {
        session: FENNEL,
        hash: bench.model.users[&FENNEL].hash.unwrap(),
        name: "Fennel".into(),
    };
    bench
        .chat()
        .say_to(HERE, Some(to), "only for you".into(), None);
    bench.chat().say(HERE, "for all".into(), None);
    bench.click("show-chat");
    bench.goes_on();
    assert_eq!(
        bench.says("message-1"),
        "You, only to Fennel: only for you. Not sent: there was no connection"
    );
    bench.click("message-1-change");
    bench.goes_on();
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.said_to(), [(Some(FENNEL), "only for you".to_owned())]);
    bench.click("message-2-change");
    bench.goes_on();
    assert!(!bench.has("chat-to"));
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.said_to(), [(None, "for all".to_owned())]);
}

/// A letter as a talk key, and he writes.
#[gpui::test]
fn it_says_that_a_key_that_types_does_not_talk_now(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.model.settings.talk = Talk::Key(Some("F".into()));
    bench.model.settings.kind = Some(KeyKind::Types);
    bench.voice().key = KeyNow::Works;
    bench.goes_on();
    let writes = bench.worker.writes();
    let now = |bench: &mut Bench| (bench.says("voice-state"), writes.load(Ordering::Acquire));
    let talks = || ("Hold F to talk".to_owned(), false);
    let types = || {
        (
            "F only types now. Click outside the text to talk".to_owned(),
            true,
        )
    };
    assert_eq!(now(&mut bench), talks());
    bench.click("show-chat");
    bench.goes_on();
    assert_eq!(now(&mut bench), types());
    // The key that he types with has to go up first, and nobody has to know.
    bench.voice().key = KeyNow::LetGo;
    bench.goes_on();
    assert_eq!(now(&mut bench), types());
    bench.voice().key = KeyNow::Works;
    bench.click("chat");
    bench.goes_on();
    assert_eq!(now(&mut bench), talks());
    bench.click("chat-text");
    bench.goes_on();
    assert_eq!(now(&mut bench), types());

    // Another program is in front. The call looks at that itself.
    bench.cx.deactivate_window();
    bench.goes_on();
    assert_eq!(bench.says("voice-state"), "Hold F to talk");
    bench.cx.update(|window, _| window.activate_window());
    bench.goes_on();
    assert_eq!(now(&mut bench), types());
    // The field is not there any more.
    bench.click("show-people");
    bench.goes_on();
    assert_eq!(now(&mut bench), talks());
    bench.click("show-chat");
    bench.click("open-settings");
    bench.goes_on();
    assert_eq!(now(&mut bench), talks());
    bench.click("settings-close");

    // This one types nothing.
    bench.model.settings.kind = Some(KeyKind::Other);
    bench.click("chat-text");
    bench.goes_on();
    assert_eq!(bench.says("voice-state"), "Hold F to talk");
}

#[gpui::test]
fn new_messages_are_counted_until_somebody_sees_them(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.hears("one");
    bench.hears("two");
    assert_eq!(bench.says("show-chat"), "Chat, 2 new");
    assert_eq!(bench.title(), "Brmble (2 new)");

    bench.click("show-chat");
    bench.goes_on();
    assert_eq!(bench.order(), ["chat-new", "message-1", "message-2"]);
    assert_eq!(bench.says("show-chat"), "Chat");
    assert_eq!(bench.title(), "Brmble");

    // What comes in now, comes in before his eyes. The line stays where he started to read.
    bench.hears("three");
    assert_eq!(
        bench.order(),
        ["chat-new", "message-1", "message-2", "message-3"]
    );
    assert_eq!(bench.says("show-chat"), "Chat");

    // Once read, it is gone.
    bench.click("show-people");
    bench.goes_on();
    bench.click("show-chat");
    bench.goes_on();
    assert_eq!(bench.order(), ["message-1", "message-2", "message-3"]);
}

#[gpui::test]
fn nothing_counts_as_read_behind_another_window(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.click("show-chat");
    bench.hears("one");
    assert_eq!(bench.order(), ["message-1"], "he saw it come");

    bench.cx.deactivate_window();
    bench.hears("two");
    bench.hears("three");
    assert_eq!(bench.says("show-chat"), "Chat, 2 new");
    assert_eq!(
        bench.order(),
        ["message-1", "chat-new", "message-2", "message-3"]
    );

    bench.cx.update(|window, _| window.activate_window());
    bench.goes_on();
    assert_eq!(bench.says("show-chat"), "Chat");
    assert_eq!(
        bench.order(),
        ["message-1", "chat-new", "message-2", "message-3"]
    );
}

#[gpui::test]
fn nothing_counts_as_read_on_the_settings_page(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.click("show-chat");
    bench.click("open-settings");
    bench.hears("one");
    assert_eq!(bench.title(), "Brmble (1 new)");
}

#[gpui::test]
fn what_does_not_fit_is_not_read_before_somebody_gets_there(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.resize(960., 600.);
    bench.hears("the first");
    bench.click("show-chat");
    bench.goes_on();
    bench.click("show-people");
    for number in 0..60 {
        bench
            .chat()
            .receive(text(TextPlace::Channel(HERE), &format!("line {number}")));
    }
    bench.goes_on();
    bench.click("show-chat");
    bench.goes_on();
    // It starts at the first new one.
    assert!(bench.has("chat-new") && bench.has("message-2"));
    assert!(!bench.has("message-61"));
    assert_eq!(bench.says("show-chat"), "Chat, 60 new");
    assert_eq!(bench.says("chat-below"), "60 new, go there");

    bench.click("chat-below");
    bench.goes_on();
    assert!(bench.has("message-61") && !bench.has("chat-below"));
    assert_eq!(bench.says("show-chat"), "Chat");
}

#[gpui::test]
fn a_message_just_below_the_edge_is_not_read(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.click("show-chat");
    for number in 0..60 {
        bench
            .chat()
            .receive(text(TextPlace::Channel(HERE), &format!("line {number}")));
    }
    bench.goes_on();
    assert_eq!(bench.says("show-chat"), "Chat");

    // Somebody reads back a little, so the list still draws the next one, and he cannot see it.
    let position = bench.middle("chat");
    bench.cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(60.))),
        ..gpui::ScrollEvent::default()
    });
    bench.hears("the last");
    assert_eq!(bench.says("show-chat"), "Chat, 1 new");
    assert!(bench.has("chat-below"));
}

#[gpui::test]
fn another_channel_has_its_own_chat(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.hears("here");
    bench.click("show-chat");
    bench.goes_on();
    let me = bench.model.me;
    bench.model.users.get_mut(&me).unwrap().channel = 1;
    bench.chat().enter(1);
    bench.goes_on();
    assert!(bench.order().is_empty());
    bench.chat().receive(text(TextPlace::Channel(1), "there"));
    bench.goes_on();
    assert_eq!(bench.order(), ["message-2"]);
}

#[gpui::test]
fn after_another_login_the_first_message_is_read_too(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    let online = bench.model.clone();
    for _ in 0..2 {
        bench.click("show-chat");
        bench.hears("hello");
        assert_eq!(bench.order(), ["message-1"]);
        assert_eq!(bench.says("show-chat"), "Chat");

        bench.model = Model {
            stage: Stage::Connect,
            ..Model::default()
        };
        bench.publish();
        bench.model = online.clone();
        bench.goes_on();
    }
}

#[gpui::test]
fn enter_sends_what_is_in_the_field(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.click("show-chat");
    bench.cx.simulate_keystrokes("enter");
    assert!(!bench.has("chat-send"), "it would do nothing");
    bench.cx.simulate_input("  hello all ");
    assert!(bench.has("chat-send"));
    bench.intents();
    bench.cx.simulate_keystrokes("enter");
    bench.cx.simulate_input("and again");
    bench.click("chat-send");
    let say = |number, words: &str| Intent::Say {
        number,
        channel: HERE,
        owner: 0,
        to: None,
        words: Words(words.into()),
    };
    // Both are there, and in this order: a later one does not replace the first.
    assert_eq!(bench.intents(), [say(1, "hello all"), say(2, "and again")]);
    assert_eq!(bench.node("chat-text")["value"], "");
    assert_eq!(bench.focus(), "chat-text");
}

#[gpui::test]
fn lines_of_the_clipboard_stay_apart(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.click("show-chat");
    let text = "one\r\ntwo\nthree\tfour";
    let item = gpui::ClipboardItem::new_string(text.into());
    bench.cx.write_to_clipboard(item);
    bench.cx.simulate_keystrokes("ctrl-v");
    assert_eq!(bench.node("chat-text")["value"], "one two three four");
    assert!(!bench.has("chat-full"));

    let item = gpui::ClipboardItem::new_string("x".repeat(10_000));
    bench.cx.write_to_clipboard(item);
    bench.cx.simulate_keystrokes("ctrl-v");
    bench.cx.run_until_parked();
    assert!(bench.has("chat-full"));
}

#[gpui::test]
fn what_was_not_sent_can_be_sent_again_or_changed(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    for (id, error) in [(1, TextError::Offline), (2, TextError::TooLong)] {
        bench
            .chat()
            .say(HERE, format!("words {id}"), Some(TextId(id)));
        bench.chat().answer(TextId(id), Sending::Failed(error));
    }
    bench.chat().say(HERE, "waits".into(), Some(TextId(3)));
    bench.click("show-chat");
    bench.goes_on();
    let says = bench.says("message-1");
    assert_eq!(says, "You: words 1. Not sent: there was no connection");
    assert_eq!(bench.says("message-3"), "You: waits. Waits to be sent");
    assert!(!bench.has("message-2-again"), "it would be too long again");
    assert!(!bench.has("message-3-change"));

    bench.intents();
    bench.click("message-1-again");
    bench.click("message-2-change");
    assert_eq!(bench.intents(), [Intent::SayAgain(1), Intent::TakeBack(2)]);
    assert_eq!(bench.node("chat-text")["value"], "words 2");
}

#[gpui::test]
fn a_link_opens_and_says_where(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.hears("see https://a.example/b?c=1, or https://b\u{430}nk.example/");
    bench.click("show-chat");
    bench.goes_on();
    assert_eq!(bench.says("message-1-link-0"), "Open a.example");
    assert!(
        !bench.has("message-1-link-1"),
        "it is not what it looks like"
    );
    bench.click("message-1-link-0");
    assert_eq!(
        bench.cx.opened_url().as_deref(),
        Some("https://a.example/b?c=1")
    );
}

#[gpui::test]
fn a_text_without_end_stays_in_its_place(cx: &mut TestAppContext) {
    let mut bench = bench(cx);
    bench.resize(960., 600.);
    bench.hears(&"x".repeat(brmble_client::text::MAX_SHOWN));
    bench.hears(&"\n".repeat(2_000));
    bench.click("show-chat");
    bench.goes_on();
    let (chat, field) = (
        bench.bounds("chat".into()),
        bench.bounds("chat-text".into()),
    );
    assert!(chat.bottom() <= field.top() && field.bottom() < px(600.));
    assert!(chat.right() <= px(960.));
}
