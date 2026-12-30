//! The chat of a server that keeps it: older messages, and what is new in every channel.

use brmble_client::chat::{self as service, NotSent, Number};
use brmble_client::{Author, ReceivedText, TextFrom, TextPlace};

use super::*;
use crate::chat::{Chat, Keeper};

/// The channel of the made-up server that we are in, and others.
const HERE: u32 = 2;
const LOBBY: u32 = 1;

/// The server of these tests, with what it has of our channel and of the lobby.
struct Kept<'a> {
    bench: Bench<'a>,
    /// The number of the first and of the last message.
    here: (i32, i32),
    /// The first one that is new.
    new: Option<i32>,
    has_older: bool,
}

fn view((first, last): (i32, i32), new: Option<i32>, has_older: bool) -> service::View {
    let line = |number: i32| service::Line {
        id: format!("${number}"),
        at: 0,
        user: None,
        name: Some("Juno".into()),
        is_ours: false,
        text: Some(format!("line {number}")),
        file: None,
        is_cut: false,
        is_edited: false,
        reply_to: None,
    };
    service::View {
        has_room: true,
        lines: (first..=last).map(line).collect(),
        newest: Some(format!("${last}")),
        unread: service::Unread {
            count: new.map_or(0, |new| (last - new + 1).try_into().unwrap()),
            more: false,
            first: new.map(|new| format!("${new}")),
        },
        has_older,
        is_start: !has_older,
        ..service::View::default()
    }
}

/// The same without its lines, because nobody looks.
fn closed(view: service::View) -> service::View {
    service::View {
        lines: Vec::new(),
        ..view
    }
}

impl<'a> Kept<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let bench = Bench::new(Scene::Ready, cx);
        bench
            .view
            .update(bench.cx, |view, _| view.when = |at| format!("at {at}"));
        let mut kept = Self {
            bench,
            here: (1, 3),
            new: None,
            has_older: false,
        };
        kept.chat().enter(HERE);
        kept.chat().set_keeper(Keeper::Server { works: true });
        kept.goes_on();
        kept
    }

    fn chat(&mut self) -> &mut Chat {
        Arc::make_mut(&mut self.bench.model.chat)
    }

    /// The worker and the server do what the window asks for, as often as they need. Gives what it asked.
    fn goes_on(&mut self) -> Vec<Intent> {
        let mut all = Vec::new();
        for _ in 0..4 {
            for intent in self.bench.intents() {
                match &intent {
                    Intent::Read { channel, seen } => {
                        let seen = self.chat().read(*channel, seen.clone());
                        if *channel == HERE && seen == Some(format!("${}", self.here.1)) {
                            self.new = None;
                        }
                    }
                    Intent::Older(HERE) if self.has_older => {
                        self.here.0 -= 50;
                        self.has_older = self.here.0 > -100;
                    }
                    _ => {}
                }
                all.push(intent);
            }
            let now = view(self.here, self.new, self.has_older);
            self.chat().set_history(HERE, Some(&now));
            self.bench.publish();
            self.bench.wait(LOOK);
        }
        all
    }

    fn says(&mut self, id: &str) -> String {
        self.bench.says(id)
    }

    fn has(&mut self, id: &str) -> bool {
        self.bench.nodes().iter().any(|(part, _)| part == id)
    }

    /// What is on the screen, from top to bottom: the numbers of the messages, "new" and "start".
    fn shown(&mut self) -> Vec<String> {
        let area = self.bench.bounds("chat".into());
        let nodes = self.bench.nodes().into_iter();
        let nodes = nodes.filter_map(|(id, node)| {
            let what = match id.as_str() {
                "chat-new" => "new".into(),
                "chat-start" => "start".into(),
                id if id.starts_with("message-") && id.matches('-').count() == 1 => {
                    let text = node["label"].as_str()?.to_owned();
                    text.rsplit("line ").next()?.to_owned()
                }
                _ => return None,
            };
            Some((id, what))
        });
        let nodes: Vec<_> = nodes.collect();
        let mut shown: Vec<_> = nodes
            .into_iter()
            .map(|(id, what)| (self.bench.bounds(id), what))
            .filter(|(bounds, _)| bounds.top() < area.bottom() && bounds.bottom() > area.top())
            .collect();
        shown.sort_by(|one, other| one.0.top().partial_cmp(&other.0.top()).unwrap());
        shown.into_iter().map(|(_, what)| what).collect()
    }

    fn scroll(&mut self, up: f32) {
        let position = self.bench.middle("chat");
        self.bench.cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(up))),
            ..gpui::ScrollEvent::default()
        });
    }
}

#[gpui::test]
fn older_messages_come_when_somebody_goes_there(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    kept.has_older = true;
    kept.here = (1, 60);
    kept.goes_on();
    kept.bench.click("show-chat");
    let asked = kept.goes_on();
    let is_older = |intent: &Intent| matches!(intent, Intent::Older(_));
    assert!(!asked.iter().any(is_older), "nobody went there");
    assert_eq!(kept.shown().last().unwrap(), "60");
    assert!(!kept.shown().contains(&"1".into()));

    // To the first one that is there. What the user looks at stays where it is.
    for _ in 0..40 {
        kept.scroll(100.);
        kept.bench.cx.run_until_parked();
        if kept.shown().contains(&"3".into()) {
            break;
        }
    }
    let before = kept.shown();
    let line = |kept: &mut Kept| {
        let chat = kept.chat().clone();
        let mut lines = chat.lines(HERE);
        let is_it = |text: &str| text == "line 5";
        let line = lines.find(
            |line| matches!(&line.what, crate::chat::What::Theirs { text, .. } if is_it(text)),
        );
        let id = format!("message-{}", line.unwrap().number);
        kept.bench.bounds(id).top()
    };
    let top = line(&mut kept);
    let asked = kept.goes_on();
    assert!(asked.iter().any(is_older), "{asked:?}");
    assert_eq!((kept.shown(), line(&mut kept)), (before, top));

    // Also for somebody who goes up as far as he can.
    kept.scroll(9999.);
    kept.bench.cx.run_until_parked();
    let first = kept.shown()[1].clone();
    assert_eq!((kept.shown()[0].as_str(), first.as_str()), ("start", "-49"));
    // It does not ask again at once.
    kept.bench.wait(Duration::from_secs(3));
    kept.goes_on();
    assert_eq!(kept.here.0, -99);
    assert!(kept.shown().contains(&first), "{:?}", kept.shown());

    // And so on, until the start.
    for _ in 0..200 {
        kept.scroll(300.);
        kept.goes_on();
    }
    assert_eq!(kept.here.0, -99 - 50);
    assert_eq!(kept.shown()[..2], ["start", "-149"]);
    assert_eq!(kept.says("chat-start"), "This is the start of this channel");
}

#[gpui::test]
fn what_is_new_starts_at_the_top_and_counts_until_it_is_read(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    kept.here = (1, 80);
    kept.new = Some(21);
    kept.goes_on();
    assert_eq!(kept.says("show-chat"), "Chat, 60 new");
    assert_eq!(kept.bench.cx.window_title().unwrap(), "Brmble (60 new)");
    kept.bench.click("show-chat");
    let asked = kept.goes_on();
    assert_eq!(kept.shown()[..2], ["new", "21"]);
    assert!(!asked.iter().any(|it| matches!(it, Intent::Read { .. })));

    kept.bench.click("chat-below");
    kept.goes_on();
    assert_eq!(kept.new, None);
    assert_eq!(kept.says("show-chat"), "Chat");
    // The next one comes before his eyes.
    kept.here = (1, 81);
    kept.new = Some(81);
    kept.goes_on();
    assert_eq!(
        (kept.new, kept.shown().last().unwrap().as_str()),
        (None, "81")
    );
    // Once he was away, it is an old one.
    kept.bench.click("show-people");
    kept.goes_on();
    kept.bench.click("show-chat");
    kept.goes_on();
    assert!(!kept.shown().contains(&"new".into()));
}

/// He answers from far above the end. That brings him to the end, and so it is read.
#[gpui::test]
fn whoever_answers_sees_the_end_and_has_read_it(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    kept.here = (1, 80);
    kept.new = Some(21);
    kept.goes_on();
    kept.bench.click("show-chat");
    kept.goes_on();
    assert_eq!((kept.new, kept.shown()[0].as_str()), (Some(21), "new"));

    kept.bench.cx.simulate_input("hello");
    kept.bench.cx.simulate_keystrokes("enter");
    let asked = kept.goes_on();
    let is_said = |intent: &Intent| matches!(intent, Intent::Say { .. });
    assert!(asked.iter().any(is_said), "{asked:?}");
    assert_eq!(
        (kept.new, kept.shown().last().unwrap().as_str()),
        (None, "80")
    );
}

/// Its messages come only when somebody looks, a moment after the number.
#[gpui::test]
fn another_channel_can_be_read_without_going_there(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    let lobby = || view((1, 80), Some(31), false);
    kept.chat().set_history(LOBBY, Some(&closed(lobby())));
    kept.goes_on();
    let name = kept.bench.model.channel_name(LOBBY);
    let own = kept.bench.model.channel_name(HERE);
    assert_eq!(kept.says("show-chat"), "Chat", "that is about our own");
    assert_eq!(kept.bench.cx.window_title().unwrap(), "Brmble (50 new)");
    assert!(kept.says("channel-1").ends_with(", 50 new"));
    assert_eq!(
        kept.says("channel-1-new"),
        format!("50 new in {name}, go there")
    );

    kept.bench.click("channel-1-new");
    assert!(
        kept.goes_on().contains(&Intent::LookAt(Some(LOBBY))),
        "the worker has to get its messages"
    );
    assert_eq!(
        kept.says("chat-start"),
        "The messages of this channel are on their way"
    );
    kept.chat().set_history(LOBBY, Some(&lobby()));
    let asked = kept.goes_on();
    assert_eq!(kept.shown()[..2], ["new", "31"]);
    assert!(!asked.iter().any(|it| matches!(it, Intent::Read { .. })));
    assert_eq!(
        kept.says("chat-elsewhere"),
        format!("This is the chat of {name}. You are in {own}")
    );

    // A message goes to the channel that he looks at.
    assert_eq!(kept.says("chat-text"), format!("Message to {name}"));
    kept.bench.cx.simulate_input("hello");
    kept.bench.cx.simulate_keystrokes("enter");
    let said = kept.goes_on();
    let is_there = |intent: &Intent| matches!(intent, Intent::Say { channel: LOBBY, .. });
    assert!(said.iter().any(is_there), "{said:?}");

    kept.bench.click("chat-back");
    assert!(kept.goes_on().contains(&Intent::LookAt(None)));
    assert!(!kept.has("chat-elsewhere"));
    assert_eq!(kept.shown(), ["start", "1", "2", "3"]);
}

#[gpui::test]
fn whoever_goes_somewhere_sees_the_chat_of_that_channel(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    kept.chat()
        .set_history(LOBBY, Some(&view((1, 2), None, false)));
    kept.goes_on();
    kept.bench.click("show-chat");
    // With the chat open one click is enough, also without anything new.
    kept.bench.click("channel-1");
    kept.goes_on();
    assert!(kept.has("chat-elsewhere"));
    let raid = 3;
    let me = kept.bench.model.me;
    kept.bench.model.users.get_mut(&me).unwrap().channel = raid;
    kept.chat().enter(raid);
    assert!(kept.goes_on().contains(&Intent::LookAt(None)));
    assert!(!kept.has("chat-elsewhere"));
    let name = kept.bench.model.channel_name(raid);
    assert_eq!(kept.says("chat-text"), format!("Message to {name}"));
}

/// The arrows go to a channel, and Space opens its chat.
#[gpui::test]
fn the_keyboard_gets_to_another_chat_too(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    kept.chat()
        .set_history(LOBBY, Some(&closed(view((1, 2), Some(1), false))));
    kept.goes_on();
    kept.bench.click("channel-1");
    kept.bench.cx.simulate_keystrokes("space");
    assert!(kept.goes_on().contains(&Intent::LookAt(Some(LOBBY))));
    assert_eq!(kept.bench.focus(), "chat-text");
}

/// Nobody would know of what is new in a channel that is not in the list now.
#[gpui::test]
fn a_folded_channel_counts_for_those_in_it(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    // "Practice" is in "Ranked".
    let practice = 4;
    kept.chat()
        .set_history(practice, Some(&closed(view((1, 2), Some(1), false))));
    kept.goes_on();
    assert!(!kept.has("channel-3-new") && kept.has("channel-4-new"));
    kept.bench.click("channel-3-fold");
    kept.goes_on();
    assert!(!kept.has("channel-4"));
    let name = kept.bench.model.channel_name(practice);
    assert_eq!(
        kept.says("channel-3-new"),
        format!("2 new in {name}, go there")
    );
    kept.bench.click("channel-3-new");
    let asked = kept.goes_on();
    assert!(asked.contains(&Intent::LookAt(Some(practice))), "{asked:?}");
}

#[gpui::test]
fn a_message_says_when_it_was_and_what_became_of_it(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    kept.bench.click("show-chat");
    let mut now = view((1, 3), None, false);
    now.lines[0].is_edited = true;
    now.lines[1].text = None;
    now.lines[2].is_ours = true;
    let failed = [NotSent::Refused, NotSent::TooLong, NotSent::TooLate];
    for (number, error) in (1..).zip(failed) {
        kept.chat().give(HERE, Number(number));
        now.unsent.push(service::Unsent {
            number: Number(number),
            text: format!("words {number}"),
            sending: service::Sending::Failed(error),
        });
    }
    kept.chat().set_history(HERE, Some(&now));
    kept.bench.publish();
    kept.bench.wait(LOOK);
    let says: Vec<_> = kept
        .bench
        .nodes()
        .into_iter()
        .filter(|(id, _)| id.starts_with("message-"))
        .filter_map(|(_, node)| Some(node["label"].as_str()?.to_owned()))
        .collect();
    for text in [
        "Juno, at 0: line 1. Changed later",
        "Juno deleted a message",
        "You, at 0: line 3",
        "You: words 1. Not sent: the server refused it",
    ] {
        assert!(says.iter().any(|said| said == text), "{text}: {says:?}");
    }
    let buttons = |name: &str| says.iter().filter(|said| *said == name).count();
    assert_eq!((buttons("Send again"), buttons("Change")), (2, 3));
}

/// Its name is behind our words, and not in the place of a text.
#[gpui::test]
fn a_picture_is_not_a_text(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    let mut now = view((1, 3), None, false);
    for (line, is_ours) in now.lines.iter_mut().zip([false, true]) {
        line.text = Some(String::new());
        line.is_ours = is_ours;
        line.file = Some(service::Attachment {
            kind: service::Attached::Picture,
            name: Some("image.png".into()),
        });
    }
    kept.chat().set_history(HERE, Some(&now));
    kept.bench.publish();
    kept.bench.click("show-chat");
    kept.bench.wait(LOOK);
    let says = kept.bench.nodes().into_iter();
    let says: Vec<_> = says
        .filter_map(|(_, node)| Some(node["label"].as_str()?.to_owned()))
        .collect();
    let sent = "Sent a picture, which this version does not show. Its name: image.png";
    for who in ["Juno", "You"] {
        let wanted = format!("{who}, at 0: {sent}");
        assert!(says.contains(&wanted), "{wanted}: {says:?}");
    }
}

/// It is there from the start, and the server says a moment later what it has. The window hears of that before it draws
/// it.
#[gpui::test]
fn what_was_not_drawn_is_not_read(cx: &mut TestAppContext) {
    comes_later(Keeper::Server { works: false }, cx);
}

/// The chat works, and this channel comes in later.
#[gpui::test]
fn what_was_not_drawn_of_a_new_room_is_not_read(cx: &mut TestAppContext) {
    comes_later(Keeper::Server { works: true }, cx);
}

fn comes_later(before: Keeper, cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    kept.chat().set_history(HERE, None);
    kept.chat().set_keeper(before);
    kept.chat().receive(ReceivedText {
        from: TextFrom::User(Author {
            session: 1,
            name: "Fennel".into(),
            hash: None,
        }),
        place: TextPlace::Private,
        text: "psst".into(),
        pictures: 0,
        cut: false,
    });
    kept.bench.publish();
    kept.bench.click("show-chat");
    kept.bench.wait(LOOK);
    let read = |kept: &mut Kept| {
        let asked = kept.bench.intents().into_iter();
        let read = asked.filter_map(|intent| match intent {
            Intent::Read { seen, .. } => Some(seen),
            _ => None,
        });
        read.collect::<Vec<_>>()
    };
    let before = read(&mut kept);
    assert!(
        before
            .iter()
            .all(|seen| seen.id.is_none() && seen.local.is_some())
    );
    assert!(!before.is_empty());

    // More than fits, and all of it is new.
    let now = view((1, 60), Some(1), false);
    kept.chat().set_keeper(Keeper::Server { works: true });
    kept.chat().set_history(HERE, Some(&now));
    kept.bench.wait(Duration::from_secs(3));
    kept.bench.publish();
    for _ in 0..5 {
        kept.bench.wait(LOOK);
    }
    let after = read(&mut kept);
    assert!(after.iter().all(|seen| seen.id.is_none()), "{after:?}");
    assert_eq!(kept.shown()[0], "new");
}

/// All that is loaded is ours, and what is new stands above it.
#[gpui::test]
fn older_new_messages_can_be_reached(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    let mut now = view((1, 3), Some(1), true);
    for line in &mut now.lines {
        line.is_ours = true;
    }
    now.unread.first = None;
    kept.chat().set_history(HERE, Some(&now));
    kept.bench.publish();
    kept.bench.wait(LOOK);
    kept.bench.click("show-chat");
    kept.bench.wait(LOOK);
    kept.bench.publish();
    kept.bench.wait(LOOK);
    let asked = kept.bench.intents();
    assert!(asked.contains(&Intent::Older(HERE)), "{asked:?}");
    assert_eq!(kept.shown().last().unwrap(), "3");
}

/// A private message and one in the channel come in at the same time, while a message of ours is on its way.
#[gpui::test]
fn nothing_is_read_that_came_in_above_our_own_message(cx: &mut TestAppContext) {
    let mut kept = Kept::new(cx);
    kept.bench.click("show-chat");
    kept.goes_on();
    let mut now = view((1, 3), None, false);
    kept.chat().give(HERE, Number(1));
    now.unsent.push(service::Unsent {
        number: Number(1),
        text: "ours".into(),
        sending: service::Sending::Waits,
    });
    kept.chat().set_history(HERE, Some(&now));
    kept.chat().receive(ReceivedText {
        from: TextFrom::User(Author {
            session: 1,
            name: "Fennel".into(),
            hash: None,
        }),
        place: TextPlace::Private,
        text: "psst".into(),
        pictures: 0,
        cut: false,
    });
    let last = kept.chat().lines(HERE).next_back().unwrap().number;
    kept.bench.intents();
    kept.bench.publish();
    kept.bench.wait(LOOK);
    let read = kept
        .bench
        .intents()
        .into_iter()
        .find_map(|intent| match intent {
            Intent::Read { seen, .. } => Some(seen),
            _ => None,
        });
    let read = read.unwrap();
    assert!(read.local != Some(last), "{read:?}");
}
