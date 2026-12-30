//! Text in the chat can be selected and copied, with the mouse and with the keyboard.

use std::ops::RangeInclusive;

use brmble_client::chat as service;
use brmble_client::{Author, ReceivedText, TextFrom, TextPlace};
use gpui::{ClipboardItem, MouseMoveEvent, Pixels, PlatformInput, Point};

use super::*;
use crate::chat::{Chat, Keeper};

/// The channel of the made-up server that we are in, and another one.
const HERE: u32 = 2;
const LOBBY: u32 = 1;

struct Desk<'a>(Bench<'a>);

impl<'a> Desk<'a> {
    /// The chat is open, with these texts of Fennel in it. Their numbers start at 1.
    fn new(texts: &[&str], cx: &'a mut TestAppContext) -> Self {
        let mut desk = Self(Bench::new(Scene::Ready, cx));
        desk.0
            .view
            .update(desk.0.cx, |view, _| view.when = |_| "10:15".into());
        desk.chat().enter(HERE);
        desk.0.click("show-chat");
        for text in texts {
            desk.hears(TextPlace::Channel(HERE), text);
        }
        desk.goes_on();
        desk.0
            .cx
            .write_to_clipboard(ClipboardItem::new_string("nothing".into()));
        desk
    }

    fn chat(&mut self) -> &mut Chat {
        Arc::make_mut(&mut self.0.model.chat)
    }

    fn hears(&mut self, place: TextPlace, text: &str) {
        self.hears_with(place, text, 0);
    }

    fn hears_with(&mut self, place: TextPlace, text: &str, pictures: u32) {
        self.chat().receive(ReceivedText {
            from: TextFrom::User(Author {
                session: 1,
                name: "Fennel".into(),
                hash: None,
            }),
            place,
            text: text.into(),
            pictures,
            cut: false,
        });
    }

    fn goes_on(&mut self) {
        for _ in 0..3 {
            self.0.intents();
            self.0.publish();
            self.0.wait(LOOK);
        }
    }

    /// The middle of the letter at this place in the text of a message.
    fn letter(&mut self, line: u64, at: usize) -> Point<Pixels> {
        let view = self.0.view.clone();
        let place = view.read_with(self.0.cx, |view, _| view.chat.drawn().place(line, at));
        place.unwrap_or_else(|| panic!("message {line} is not on the screen"))
    }

    fn down(&mut self, place: Point<Pixels>, button: MouseButton, clicks: usize, shift: bool) {
        self.0.cx.simulate_event(MouseDownEvent {
            position: place,
            button,
            modifiers: Modifiers {
                shift,
                ..Modifiers::default()
            },
            click_count: clicks,
            first_mouse: false,
        });
    }

    fn up(&mut self, place: Point<Pixels>, button: MouseButton) {
        self.0
            .cx
            .simulate_mouse_up(place, button, Modifiers::default());
    }

    fn click(&mut self, place: Point<Pixels>, clicks: usize) {
        self.down(place, MouseButton::Left, clicks, false);
        self.up(place, MouseButton::Left);
    }

    fn moves(&mut self, place: Point<Pixels>) {
        let button = MouseButton::Left;
        self.0
            .cx
            .simulate_mouse_move(place, button, Modifiers::default());
    }

    /// From the start of one letter to the start of another one.
    fn drag(&mut self, from: (u64, usize), to: (u64, usize)) {
        let left = point(px(3.), px(0.));
        let (from, to) = (self.letter(from.0, from.1), self.letter(to.0, to.1));
        self.down(from - left, MouseButton::Left, 1, false);
        self.moves(to - left);
        self.up(to - left, MouseButton::Left);
    }

    fn keys(&mut self, keys: &str) {
        self.0.cx.simulate_keystrokes(keys);
    }

    fn clipboard(&mut self) -> String {
        let item = self.0.cx.read_from_clipboard();
        item.and_then(|item| item.text()).unwrap_or_default()
    }

    /// What Ctrl+C gives now. `None` if it gives nothing.
    fn copied(&mut self) -> Option<String> {
        self.0
            .cx
            .write_to_clipboard(ClipboardItem::new_string("nothing".into()));
        self.keys("ctrl-c");
        Some(self.clipboard()).filter(|text| text != "nothing")
    }

    fn has(&mut self, id: &str) -> bool {
        self.0.nodes().iter().any(|(part, _)| part == id)
    }
}

/// What the server has, with these numbers in it.
fn history(numbers: RangeInclusive<i32>, word: &str) -> service::View {
    let newest = format!("${}", numbers.end());
    let line = |number: i32| service::Line {
        id: format!("${number}"),
        at: 0,
        user: None,
        name: Some("Juno".into()),
        is_ours: false,
        text: Some(format!("{word} {number}")),
        file: None,
        is_cut: false,
        is_edited: false,
        reply_to: None,
    };
    service::View {
        has_room: true,
        lines: numbers.map(line).collect(),
        newest: Some(newest),
        has_older: true,
        ..service::View::default()
    }
}

#[gpui::test]
fn a_piece_of_a_message_can_be_copied(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me at the old bridge", "Fine"], cx);
    assert_eq!(desk.copied(), None);
    desk.drag((1, 8), (1, 14));
    assert_eq!(desk.clipboard(), "nothing", "only when somebody asks");
    assert_eq!(desk.copied().unwrap(), "at the");
    // The other way round, and over a word that is selected already.
    desk.drag((1, 14), (1, 8));
    assert_eq!(desk.copied().unwrap(), "at the");
    // The mouse without its button does nothing more.
    let place = desk.letter(1, 20);
    desk.0
        .cx
        .simulate_mouse_move(place, None, Modifiers::default());
    assert_eq!(desk.copied().unwrap(), "at the");
    // With Shift it gets longer.
    let place = desk.letter(1, 18) - point(px(3.), px(0.));
    desk.down(place, MouseButton::Left, 1, true);
    desk.up(place, MouseButton::Left);
    assert_eq!(desk.copied().unwrap(), " old");
}

#[gpui::test]
fn more_messages_come_with_their_names(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["one two", "three", "four five"], cx);
    let whole = "Fennel: two\nFennel: three\nFennel: four";
    desk.drag((1, 4), (3, 4));
    assert_eq!(desk.copied().unwrap(), whole);
    desk.drag((3, 4), (1, 4));
    assert_eq!(desk.copied().unwrap(), whole);
}

#[gpui::test]
fn two_clicks_take_a_word_and_three_the_message(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me\nat the old bridge", "Fine"], cx);
    let place = desk.letter(1, 16);
    desk.click(place, 1);
    assert_eq!(desk.copied(), None);
    desk.click(place, 2);
    assert_eq!(desk.copied().unwrap(), "old");
    desk.click(place, 3);
    assert_eq!(desk.copied().unwrap(), "Meet me\nat the old bridge");
    // Who goes on with the button down gets whole words.
    let to = desk.letter(1, 20);
    desk.down(place, MouseButton::Left, 2, false);
    desk.moves(to);
    desk.up(to, MouseButton::Left);
    assert_eq!(desk.copied().unwrap(), "old bridge");
}

/// Also what is not on the screen, and what only we got.
#[gpui::test]
fn everything_can_be_taken(cx: &mut TestAppContext) {
    let texts: Vec<_> = (1..=60).map(|number| format!("line {number}")).collect();
    let texts: Vec<_> = texts.iter().map(String::as_str).collect();
    let mut desk = Desk::new(&texts, cx);
    desk.hears(TextPlace::Private, "only for you");
    desk.goes_on();
    let place = desk.letter(61, 2);
    desk.click(place, 1);
    desk.keys("ctrl-a");
    let all = desk.copied().unwrap();
    let lines: Vec<_> = all.lines().collect();
    assert_eq!(lines.len(), 61);
    assert_eq!((lines[0], lines[59]), ("Fennel: line 1", "Fennel: line 60"));
    assert_eq!(lines[60], "Fennel: only for you");
}

#[gpui::test]
fn escape_or_a_click_elsewhere_ends_it(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me at the old bridge", "Fine"], cx);
    let place = desk.letter(1, 1);
    desk.click(place, 3);
    desk.keys("escape");
    assert_eq!(desk.copied(), None);

    let other = desk.letter(2, 1);
    desk.click(place, 3);
    desk.click(other, 1);
    assert_eq!(desk.copied(), None);

    desk.click(place, 3);
    desk.0.click("chat-text");
    let view = desk.0.view.clone();
    assert!(!view.read_with(desk.0.cx, |view, _| view.chat.has_selection()));
}

/// Both have the same keys, and only one of them has the keyboard.
#[gpui::test]
fn the_field_and_the_list_do_not_take_from_each_other(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me at the old bridge"], cx);
    desk.0.click("chat-text");
    desk.0.cx.simulate_input("my answer");
    desk.keys("ctrl-a");
    assert_eq!(desk.copied().unwrap(), "my answer");

    let place = desk.letter(1, 1);
    desk.click(place, 2);
    assert_eq!(desk.copied().unwrap(), "Meet");
    desk.keys("ctrl-a");
    assert_eq!(desk.copied().unwrap(), "Meet me at the old bridge");
    let field = desk.0.node("chat-text");
    assert_eq!(field["value"].as_str().unwrap(), "my answer");
    // Back in the field, what was selected in the list does not count any more.
    desk.0.click("chat-text");
    assert_eq!(desk.copied(), None);
}

/// New ones below it, and the older ones of the server above it. Those have a time, and it is copied too.
#[gpui::test]
fn it_stays_with_its_text(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me at the old bridge", "Fine"], cx);
    desk.drag((1, 8), (1, 14));
    for number in 0..40 {
        desk.hears(TextPlace::Channel(HERE), &format!("line {number}"));
        desk.goes_on();
    }
    assert_eq!(desk.copied().unwrap(), "at the");

    // The history of the server comes in the middle of a selection over two messages.
    desk.chat().set_keeper(Keeper::Server { works: true });
    desk.chat()
        .set_history(HERE, Some(&history(1..=3, "older")));
    desk.goes_on();
    let number = |desk: &mut Desk, wanted: &str| {
        let chat = desk.chat().clone();
        let mut lines = chat.lines(HERE);
        let line = lines.find(
            |line| matches!(&line.what, crate::chat::What::Theirs { text, .. } if text == wanted),
        );
        line.unwrap().number
    };
    let (one, two) = (number(&mut desk, "older 1"), number(&mut desk, "older 2"));
    for _ in 0..40 {
        desk.scroll_up();
    }
    desk.drag((one, 0), (two, 5));
    let wanted = "Juno, 10:15: older 1\nJuno, 10:15: older";
    assert_eq!(desk.copied().unwrap(), wanted);
    desk.chat()
        .set_history(HERE, Some(&history(-40..=3, "older")));
    desk.goes_on();
    assert_eq!(desk.copied().unwrap(), wanted);
}

impl Desk<'_> {
    fn scroll_up(&mut self) {
        let position = self.0.middle("chat");
        self.0.cx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(200.))),
            ..gpui::ScrollEvent::default()
        });
        self.0.cx.run_until_parked();
    }
}

/// The one who wrote it changed it. What is there now is not what somebody selected.
#[gpui::test]
fn it_ends_when_its_message_says_something_else(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&[], cx);
    desk.chat().set_keeper(Keeper::Server { works: true });
    desk.chat()
        .set_history(HERE, Some(&history(1..=3, "older")));
    desk.goes_on();
    let number = desk.chat().lines(HERE).next().unwrap().number;
    let place = desk.letter(number, 1);
    desk.click(place, 3);
    assert_eq!(desk.copied().unwrap(), "older 1");
    desk.chat()
        .set_history(HERE, Some(&history(1..=3, "other")));
    desk.goes_on();
    assert_eq!(desk.copied(), None);
}

#[gpui::test]
fn it_ends_with_what_it_was_about(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me at the old bridge"], cx);
    let place = desk.letter(1, 1);
    desk.click(place, 3);
    assert!(desk.copied().is_some());
    let me = desk.0.model.me;
    desk.0.model.users.get_mut(&me).unwrap().channel = LOBBY;
    desk.chat().enter(LOBBY);
    desk.goes_on();
    assert_eq!(desk.copied(), None);
    desk.0.model.users.get_mut(&me).unwrap().channel = HERE;
    desk.chat().enter(HERE);
    desk.goes_on();
    assert_eq!(desk.copied(), None);
}

#[gpui::test]
fn a_right_click_offers_to_copy(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me at the old bridge", "Fine"], cx);
    let right = |desk: &mut Desk, line, at| {
        let place = desk.letter(line, at);
        desk.down(place, MouseButton::Right, 1, false);
        desk.up(place, MouseButton::Right);
    };
    desk.drag((1, 8), (1, 14));
    right(&mut desk, 1, 9);
    desk.0.click("chat-copy");
    assert_eq!(desk.clipboard(), "at the");
    assert!(!desk.has("chat-copy"));

    // Somewhere else it is about that message.
    right(&mut desk, 2, 1);
    desk.0.click("chat-copy");
    assert_eq!(desk.clipboard(), "Fine");

    right(&mut desk, 1, 1);
    assert!(desk.has("chat-copy"));
    desk.0.click("chat-text");
    assert!(!desk.has("chat-copy"));
    assert_eq!(desk.clipboard(), "Fine");

    right(&mut desk, 1, 1);
    desk.keys("escape");
    assert!(!desk.has("chat-copy"));
}

/// A picture has no text, and what stands above it is of somebody else.
#[gpui::test]
fn a_message_without_text_gives_nothing(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me at the old bridge"], cx);
    desk.hears_with(TextPlace::Channel(HERE), "", 1);
    desk.hears(TextPlace::Channel(HERE), "Fine");
    desk.goes_on();
    let (above, below) = (desk.letter(1, 3), desk.letter(3, 0));
    let between = point(above.x, above.y + (below.y - above.y) / 2.);
    desk.down(between, MouseButton::Right, 1, false);
    desk.up(between, MouseButton::Right);
    assert!(!desk.has("chat-copy"));
    assert_eq!(desk.copied(), None);
    for clicks in [2, 3] {
        desk.click(between, clicks);
        assert_eq!(desk.copied(), None, "{clicks} clicks");
    }
    // A drag can start there.
    desk.down(between, MouseButton::Left, 1, false);
    desk.moves(below + point(px(30.), px(0.)));
    desk.up(below, MouseButton::Left);
    assert!(desk.copied().unwrap().starts_with('F'));
}

/// The mouse can go down, move and go up before the next picture.
#[gpui::test]
fn a_fast_drag_selects_too(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me at the old bridge"], cx);
    let left = point(px(3.), px(0.));
    let (from, to) = (desk.letter(1, 8) - left, desk.letter(1, 14) - left);
    let button = MouseButton::Left;
    desk.0.cx.update(|window, cx| {
        let down = MouseDownEvent {
            position: from,
            button,
            click_count: 1,
            ..MouseDownEvent::default()
        };
        let moves = MouseMoveEvent {
            position: to,
            pressed_button: Some(button),
            ..MouseMoveEvent::default()
        };
        let up = MouseUpEvent {
            position: to,
            button,
            click_count: 1,
            ..MouseUpEvent::default()
        };
        window.dispatch_event(PlatformInput::MouseDown(down), cx);
        window.dispatch_event(PlatformInput::MouseMove(moves), cx);
        window.dispatch_event(PlatformInput::MouseUp(up), cx);
    });
    assert_eq!(desk.copied().unwrap(), "at the");
}

#[gpui::test]
fn two_clicks_beside_a_line_take_its_last_word(cx: &mut TestAppContext) {
    let text = "Meet me\n\nat the old bridge  \nsoon";
    let mut desk = Desk::new(&[text], cx);
    let right = point(px(60.), px(0.));
    let end = |desk: &mut Desk, word: &str| {
        let at = text.find(word).unwrap() + word.len() - 1;
        desk.letter(1, at) + right
    };
    for (line, word) in [("me", "me"), ("bridge", "bridge"), ("soon", "soon")] {
        let place = end(&mut desk, line);
        desk.click(place, 2);
        assert_eq!(desk.copied().unwrap(), word);
    }
    // The start of a line stays in that line.
    let place = desk.letter(1, text.find("at").unwrap());
    desk.click(place, 2);
    assert_eq!(desk.copied().unwrap(), "at");
}

/// The last pixel of a line belongs to that line.
#[gpui::test]
fn the_edge_of_a_line_is_not_its_start(cx: &mut TestAppContext) {
    let text = "Meet me\nat the old bridge";
    let mut desk = Desk::new(&[text], cx);
    let left = point(px(3.), px(0.));
    for (from, to, wanted) in [(0, 4, "Meet"), (8, 14, "at the")] {
        let (from, to) = (desk.letter(1, from) - left, desk.letter(1, to) - left);
        // A line has 22 pixels, and this is from its middle.
        for down in [10.9, 11.] {
            let to = to + point(px(0.), px(down));
            desk.down(from, MouseButton::Left, 1, false);
            desk.moves(to);
            desk.up(to, MouseButton::Left);
            let copied = desk.copied().unwrap_or_default();
            let is_end = down == 11. && wanted == "at the";
            let is_next = down == 11. && wanted == "Meet";
            // Exactly on the edge the next line or the end begins, and never the start of the same line.
            match (is_end, is_next) {
                (true, _) => assert_eq!(copied, "at the old bridge"),
                (_, true) => assert!(copied.starts_with("Meet me\nat"), "{copied}"),
                _ => assert_eq!(copied, wanted),
            }
        }
    }
}

/// Also when nobody told us that it went up.
#[gpui::test]
fn the_list_rests_once_the_button_is_up(cx: &mut TestAppContext) {
    let texts: Vec<_> = (1..=80).map(|number| format!("line {number}")).collect();
    let texts: Vec<_> = texts.iter().map(String::as_str).collect();
    for is_told in [true, false] {
        let mut desk = Desk::new(&texts, cx);
        let from = desk.letter(80, 6);
        let above = point(from.x, px(5.));
        desk.down(from, MouseButton::Left, 1, false);
        desk.moves(above);
        for _ in 0..10 {
            desk.0.wait(Duration::from_millis(30));
        }
        if is_told {
            desk.up(above, MouseButton::Left);
        } else {
            desk.0
                .cx
                .simulate_mouse_move(above, None, Modifiers::default());
        }
        let some = desk.copied().unwrap();
        assert!((2..80).contains(&some.lines().count()), "{some}");
        for _ in 0..100 {
            desk.0.wait(Duration::from_millis(30));
        }
        assert_eq!(desk.copied().unwrap(), some);
    }
}

/// The list goes on while the mouse waits above it, until the button is up.
#[gpui::test]
fn a_selection_can_be_longer_than_the_screen(cx: &mut TestAppContext) {
    let texts: Vec<_> = (1..=80).map(|number| format!("line {number}")).collect();
    let texts: Vec<_> = texts.iter().map(String::as_str).collect();
    let mut desk = Desk::new(&texts, cx);
    let from = desk.letter(80, 6);
    let above = point(from.x, px(5.));
    desk.down(from, MouseButton::Left, 1, false);
    desk.moves(above);
    for _ in 0..600 {
        desk.0.wait(Duration::from_millis(30));
    }
    desk.up(above, MouseButton::Left);
    let all = desk.copied().unwrap();
    assert_eq!(all.lines().count(), 80, "{all}");
    let lines = all.lines().collect::<Vec<_>>();
    assert_eq!(lines[1], "Fennel: line 2");
}

/// He lets go of the mouse in the other window.
#[gpui::test]
fn another_window_ends_the_dragging(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me at the old bridge"], cx);
    let left = point(px(3.), px(0.));
    let (from, to, later) = (desk.letter(1, 8), desk.letter(1, 14), desk.letter(1, 20));
    desk.down(from - left, MouseButton::Left, 1, false);
    desk.moves(to - left);
    desk.0.cx.deactivate_window();
    desk.moves(later);
    assert_eq!(desk.copied().unwrap(), "at the");
}

/// The worker hears the talk key from the system. While somebody drags, the window asks it for nothing that could end a
/// sentence.
#[gpui::test]
fn talking_goes_on_while_somebody_selects(cx: &mut TestAppContext) {
    let mut desk = Desk::new(&["Meet me at the old bridge", "Fine"], cx);
    desk.0.intents();
    let (from, to) = (desk.letter(1, 3), desk.letter(2, 2));
    desk.down(from, MouseButton::Left, 1, false);
    desk.moves(to);
    desk.0.cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("f13").unwrap(),
        is_held: false,
        prefer_character_input: false,
    });
    desk.0.cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("f13").unwrap(),
    });
    desk.moves(to);
    desk.up(to, MouseButton::Left);
    let asked = desk.0.intents();
    let is_reading = |intent: &Intent| {
        matches!(
            intent,
            Intent::Read { .. } | Intent::LookAt(_) | Intent::Older(_)
        )
    };
    assert!(asked.iter().all(is_reading), "{asked:?}");
    assert!(desk.copied().is_some());
}
