//! The talk key in the window. The worker hears it; the window gets the same keys from the system.

use brmble_client::talk_key::{KeyKind, Why};
use gpui::NavigationDirection;

use super::*;
use crate::key::{
    CHOOSING, Choice, KeyNow, KeyTrouble, LIMIT, LIMIT_MOUSE, MOUSE, PRIVACY, PRIVACY_MOUSE,
    Unchosen,
};

const WAITS: &str = "Press a key or mouse button. Esc or a click here keeps the old one";

impl Bench<'_> {
    fn open_settings(&mut self) {
        // High enough for the whole page.
        self.resize(1280., 1300.);
        self.click("open-settings");
        self.intents();
    }

    /// The user clicked, and the worker waits for a key.
    fn start_to_choose(&mut self) {
        self.click("settings-key");
        assert_eq!(self.intents(), [Intent::ChooseKey(true)]);
        self.choice(Choice::Waiting);
        assert_eq!(self.says("settings-key"), WAITS);
    }

    fn choice(&mut self, choice: Choice) {
        self.model.settings.choice = choice;
        self.publish();
    }

    fn down(&mut self, key: &'static str) {
        self.cx.simulate_event(key_down(key, false));
    }

    fn repeat(&mut self, key: &'static str) {
        self.cx.simulate_event(key_down(key, true));
    }

    fn up(&mut self, key: &'static str) {
        self.cx.simulate_event(key_up(key));
    }

    /// Windows does nothing with a key that the window wanted for itself.
    fn is_swallowed(&mut self, key: &'static str, is_held: bool) -> bool {
        let event = gpui::PlatformInput::KeyDown(key_down(key, is_held));
        let result = self
            .cx
            .update(|window, cx| window.dispatch_event(event, cx));
        !result.propagate
    }

    /// Time passes, and the worker lives.
    fn live(&mut self, time: Duration) {
        let round = Duration::from_millis(100);
        for _ in 0..time.as_millis() / round.as_millis() {
            self.wait(round);
            self.publish();
        }
    }
}

#[gpui::test]
fn no_key_does_anything_else_while_the_user_chooses(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    assert_eq!(bench.says("settings-key"), "Talk key: Caps Lock");
    bench.click("settings-key");
    // The worker does not listen yet, so the window does not say it. But the keys are for it.
    assert_eq!(bench.says("settings-key"), "Talk key: Caps Lock");
    let keys = ["space", "enter", "tab", "a"];
    let press_all = |bench: &mut Bench| {
        for key in keys {
            bench.down(key);
            bench.up(key);
        }
        assert_eq!(bench.focus(), "settings-key");
    };
    press_all(&mut bench);
    assert_eq!(bench.intents(), [Intent::ChooseKey(true)]);
    bench.choice(Choice::Waiting);
    assert_eq!(bench.says("settings-key"), WAITS);
    press_all(&mut bench);
    assert_eq!(bench.intents(), []);

    // It is over, and nothing was pressed: the page has its keys again.
    bench.choice(Choice::Unchanged(Unchosen::TimeOver));
    assert_eq!(bench.says("settings-key"), "Talk key: Caps Lock");
    assert_eq!(
        bench.says("settings-key-result"),
        "Nothing changed: no key or mouse button in 10 seconds"
    );
    bench.down("enter");
    bench.up("enter");
    assert_eq!(bench.intents(), [Intent::ChooseKey(true)]);
}

/// The buttons of the mouse that can be a talk key, and the right one, which cannot.
const OTHERS: [MouseButton; 4] = [
    MouseButton::Middle,
    MouseButton::Navigate(NavigationDirection::Back),
    MouseButton::Navigate(NavigationDirection::Forward),
    MouseButton::Right,
];

/// The user presses the button beside the line of the choice. That takes the keyboard away from the line, and
/// without the keyboard there is no choice.
#[gpui::test]
fn a_button_of_the_mouse_does_not_end_its_own_choice(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    let places = [bench.middle("settings-key"), bench.middle("settings-title")];
    let click = |bench: &mut Bench, button, position| {
        bench.cx.simulate_event(MouseDownEvent {
            button,
            position,
            click_count: 1,
            ..MouseDownEvent::default()
        });
        bench.cx.simulate_event(MouseUpEvent {
            button,
            position,
            click_count: 1,
            ..MouseUpEvent::default()
        });
    };
    // From the click on, also before the worker listens.
    bench.click("settings-key");
    assert_eq!(bench.intents(), [Intent::ChooseKey(true)]);
    for waits in [false, true] {
        if waits {
            bench.choice(Choice::Waiting);
        }
        for button in OTHERS {
            for place in places {
                click(&mut bench, button, place);
                assert_eq!(bench.intents(), [], "{button:?} {place:?}");
                assert_eq!(bench.focus(), "settings-key", "{button:?} {place:?}");
            }
        }
    }
    // The left one is the way to end it, on the line and beside it.
    click(&mut bench, MouseButton::Left, places[0]);
    assert_eq!(bench.intents(), [Intent::ChooseKey(false)]);
    bench.choice(Choice::None);
    bench.start_to_choose();
    click(&mut bench, MouseButton::Left, places[1]);
    assert_eq!(bench.intents(), [Intent::ChooseKey(false)]);
    bench.choice(Choice::None);

    // Without a choice they do what they always did.
    bench.start_to_choose();
    bench.choice(Choice::None);
    assert_eq!(bench.focus(), "settings-key");
    click(&mut bench, OTHERS[0], places[1]);
    assert_ne!(bench.focus(), "settings-key");
}

/// The window waits for the new key to go up, but only if it is one.
#[gpui::test]
fn after_a_button_of_the_mouse_the_next_key_works(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    for (kind, works) in [(KeyKind::Button, true), (KeyKind::Types, false)] {
        bench.start_to_choose();
        bench.model.settings.kind = Some(kind);
        bench.choice(Choice::Taken);
        assert_eq!(!bench.is_swallowed("a", false), works, "{kind:?}");
        bench.up("a");
        bench.live(Duration::from_millis(2100));
    }
}

/// Without this, a click on the button would follow, and the next choice begin.
#[gpui::test]
fn the_new_key_does_nothing_until_it_went_up(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    for choice in [Choice::Taken, Choice::Unchanged(Unchosen::Cancelled)] {
        bench.start_to_choose();
        // The worker was faster than the window.
        bench.choice(choice);
        bench.down("space");
        // Windows repeats it, for longer than the window waits for an "up" that got lost.
        for _ in 0..50 {
            bench.live(Duration::from_millis(100));
            bench.repeat("space");
        }
        bench.up("space");
        assert_eq!(bench.intents(), []);
        assert_eq!(bench.focus(), "settings-key");
        bench.down("tab");
        assert_ne!(bench.focus(), "settings-key", "Tab works again");
    }
}

#[gpui::test]
fn a_short_press_gives_the_keys_back_at_once(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    bench.start_to_choose();
    bench.down("space");
    bench.up("space");
    bench.choice(Choice::Taken);
    bench.down("enter");
    bench.up("enter");
    assert_eq!(bench.intents(), [Intent::ChooseKey(true)]);

    // Ctrl has no "up" of its own. It goes up before the window hears of the choice, or after.
    bench.choice(Choice::None);
    for is_short in [true, false] {
        bench.start_to_choose();
        bench.cx.simulate_modifiers_change(Modifiers::control());
        if is_short {
            bench.cx.simulate_modifiers_change(Modifiers::none());
        }
        bench.choice(Choice::Taken);
        bench.cx.simulate_modifiers_change(Modifiers::none());
        bench.down("tab");
        assert_ne!(bench.focus(), "settings-key", "{is_short}");
        bench.up("tab");
    }
}

#[gpui::test]
fn an_up_that_got_lost_does_not_silence_the_keys(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    let (short, just) = (Duration::from_millis(1900), Duration::from_millis(200));
    // The window saw the new key.
    bench.start_to_choose();
    bench.down("space");
    bench.choice(Choice::Taken);
    for _ in 0..3 {
        bench.live(short);
        assert!(bench.is_swallowed("space", true));
    }
    bench.live(short + just);
    assert!(!bench.is_swallowed("space", true));
    // Windows says that this is no repeat, so the key was up.
    bench.start_to_choose();
    bench.down("space");
    bench.choice(Choice::Taken);
    assert!(bench.is_swallowed("space", true));
    assert!(!bench.is_swallowed("space", false));
    bench.up("space");
    bench.intents();

    // The window did not see it, so the next key could be it.
    for (time, same) in [(short, true), (short + just, false)] {
        bench.click("settings-close");
        bench.choice(Choice::None);
        bench.click("open-settings");
        bench.intents();
        bench.start_to_choose();
        bench.choice(Choice::Taken);
        bench.live(time);
        bench.down("tab");
        assert_eq!(bench.focus() == "settings-key", same, "{time:?}");
        bench.up("tab");
    }
}

/// The new key is still down, and the user presses others. They work, and change nothing about it.
#[gpui::test]
fn only_the_new_key_itself_ends_or_keeps_its_silence(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    bench.start_to_choose();
    bench.down("space");
    // Pressed together with it. The worker took the first one.
    bench.down("enter");
    bench.choice(Choice::Taken);
    assert!(bench.is_swallowed("enter", true));
    bench.up("enter");
    bench.down("a");
    bench.up("a");
    bench.cx.simulate_modifiers_change(Modifiers::shift());
    bench.cx.simulate_modifiers_change(Modifiers::none());
    assert!(bench.is_swallowed("space", true));
    bench.repeat("space");
    bench.up("space");
    assert_eq!(bench.intents(), [], "it clicked the button");
    assert_eq!(bench.focus(), "settings-key");

    // Its "up" gets lost, and another key stays down for long.
    bench.start_to_choose();
    bench.down("space");
    bench.choice(Choice::Taken);
    bench.down("a");
    for _ in 0..25 {
        bench.live(Duration::from_millis(100));
        bench.repeat("a");
    }
    assert!(!bench.is_swallowed("space", true));
    bench.down("tab");
    assert_ne!(bench.focus(), "settings-key");
}

/// The worker is faster than the message with the new key. What the window saw before is another key, and
/// the new one still does nothing here.
#[gpui::test]
fn an_older_key_does_not_hide_the_new_one(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    // The key of the choice before is still down, or goes up during this one.
    for goes_up in [false, true] {
        bench.start_to_choose();
        bench.down("space");
        bench.choice(Choice::Taken);
        bench.start_to_choose();
        assert!(bench.is_swallowed("space", true));
        if goes_up {
            bench.up("space");
        }
        bench.choice(Choice::Taken);
        assert!(bench.is_swallowed("enter", false), "{goes_up}");
        bench.up("enter");
        bench.up("space");
        assert!(!bench.is_swallowed("a", false), "only one");
        bench.up("a");
    }

    // Nobody can choose the Windows key.
    bench.start_to_choose();
    let windows = Modifiers {
        platform: true,
        ..Modifiers::none()
    };
    bench.cx.simulate_modifiers_change(windows);
    bench.cx.simulate_modifiers_change(Modifiers::none());
    bench.choice(Choice::Taken);
    assert!(bench.is_swallowed("enter", false));
    bench.up("enter");

    // Ctrl was down before this choice, and goes up now.
    bench.cx.simulate_modifiers_change(Modifiers::control());
    bench.start_to_choose();
    bench.cx.simulate_modifiers_change(Modifiers::none());
    bench.choice(Choice::Taken);
    assert!(bench.is_swallowed("enter", false));
    bench.up("enter");

    // Nobody listened yet when this one went down, or it cannot be a talk key.
    bench.start_to_choose();
    bench.down("a");
    bench.up("a");
    bench.live(PATIENCE + Duration::from_millis(100));
    bench.choice(Choice::Taken);
    assert!(bench.is_swallowed("enter", false));
    bench.up("enter");

    // Caps Lock comes in the same way as Ctrl, and is a talk key.
    bench.start_to_choose();
    bench.cx.simulate_capslock_change(true);
    bench.choice(Choice::Taken);
    assert!(!bench.is_swallowed("enter", false));
}

/// The worker took the key just before it stood still, and the window gets it now.
#[gpui::test]
fn a_key_that_was_taken_does_nothing_on_the_page(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    bench.start_to_choose();
    assert!(bench.worker.asked(bench.handled).take());
    bench.wait(PATIENCE + Duration::from_millis(200));
    assert!(bench.is_swallowed("enter", false));
    // The window has ended the choice by now, but the key is still down and repeats itself.
    for _ in 0..3 {
        bench.wait(Duration::from_millis(500));
        assert!(bench.is_swallowed("enter", true));
    }
    assert!(!bench.is_swallowed("a", false), "that is another key");
    bench.up("enter");
    assert!(!bench.is_swallowed("enter", false));

    // Whoever leaves the window now does not hear that nothing changed.
    bench.publish();
    bench.choice(Choice::None);
    bench.intents();
    bench.start_to_choose();
    assert!(bench.worker.asked(bench.handled).take());
    bench.cx.deactivate_window();
    assert_eq!(bench.intents(), []);
}

/// It takes no key, so the page has to work.
#[gpui::test]
fn a_worker_that_stands_still_does_not_silence_the_keys(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    bench.start_to_choose();
    bench.down("tab");
    assert_eq!(bench.focus(), "settings-key");
    bench.up("tab");
    bench.wait(PATIENCE + Duration::from_millis(200));
    bench.down("tab");
    assert_ne!(bench.focus(), "settings-key");

    // Also after the choice, with the key still down.
    bench.publish();
    bench.start_to_choose();
    bench.down("a");
    bench.choice(Choice::Taken);
    assert!(bench.is_swallowed("a", true));
    bench.wait(PATIENCE + Duration::from_millis(200));
    assert!(
        bench.is_swallowed("a", true),
        "it still belongs to the choice"
    );
    assert!(!bench.is_swallowed("b", false));
    bench.up("a");
    assert!(!bench.is_swallowed("a", false));
}

/// Windows closes a window with Alt+F4 only if the window did not want that key.
#[gpui::test]
fn the_window_can_always_be_closed_with_the_keyboard(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    assert!(!bench.is_swallowed("f4", false) && !bench.is_swallowed("alt-f4", false));
    bench.start_to_choose();
    // First while the worker waits, and then while F4 is the new key and still down.
    for (choice, is_held) in [(Choice::Waiting, false), (Choice::Taken, true)] {
        bench.choice(choice);
        assert!(bench.is_swallowed("f4", is_held));
        assert!(!bench.is_swallowed("alt-f4", is_held));
    }
}

/// Nobody would see any more that every key counts.
#[gpui::test]
fn whoever_does_something_else_does_not_choose(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    bench.start_to_choose();
    bench.click("settings-key");
    assert_eq!(
        bench.intents(),
        [Intent::ChooseKey(false)],
        "a second click"
    );
    bench.choice(Choice::None);

    bench.start_to_choose();
    bench.click("settings-loudspeaker-2");
    let device = Intent::Loudspeaker("2".into());
    let mut intents = bench.intents();
    intents.sort_by_key(|intent| *intent == device);
    assert_eq!(intents, [Intent::ChooseKey(false), device]);
    bench.choice(Choice::None);

    bench.start_to_choose();
    bench.click("settings-close");
    let ends = Intent::ChooseKey(false);
    assert!(bench.intents().contains(&ends));
    bench.choice(Choice::None);
    bench.click("open-settings");
    bench.intents();

    // The worker sees this too, but the window does not wait for that. The worker says why it is over.
    bench.start_to_choose();
    bench.cx.update(|window, _| window.activate_window());
    bench.cx.deactivate_window();
    assert_eq!(bench.intents(), [Intent::LeaveChoice]);
    bench.choice(Choice::Unchanged(Unchosen::FocusLost));
    assert_eq!(
        bench.says("settings-key-result"),
        "Nothing changed: you went to another program"
    );
    // The text is about this choice, so it is gone the next time.
    bench.click("settings-close");
    assert!(bench.intents().contains(&ends));
}

#[gpui::test]
fn the_page_says_what_a_key_costs(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    assert_eq!(bench.says("settings-key-privacy"), PRIVACY);
    assert_eq!(bench.says("settings-key-limit"), LIMIT);
    let remark = "This key also still switches its lock on and off.";
    assert_eq!(bench.says("settings-key-remark"), remark);
    bench.model.settings.kind = Some(KeyKind::Types);
    bench.publish();
    let remark = "This key also types in the program in front.";
    assert_eq!(bench.says("settings-key-remark"), remark);

    bench.click("settings-key-remove");
    assert_eq!(bench.intents(), [Intent::RemoveKey]);
    assert_eq!(bench.focus(), "settings-key");
    (bench.model.settings.talk, bench.model.settings.kind) = (Talk::Key(None), None);
    bench.publish();
    // What it costs has to be there before somebody chooses.
    assert_eq!(bench.says("settings-key-privacy"), PRIVACY);
    assert_eq!(bench.says("settings-key-mouse"), MOUSE);
    let gone = ["settings-key-remove", "settings-key-remark"];
    let nodes = bench.nodes();
    assert!(nodes.iter().all(|(id, _)| !gone.contains(&id.as_str())));
    assert_eq!(bench.says("settings-key"), "Talk key: none");
    bench.click("settings-key");
    bench.choice(Choice::Waiting);
    assert_eq!(
        bench.says("settings-key"),
        "Press a key or mouse button. Esc or a click here ends this"
    );
}

/// While it waits, Brmble gets keys and the mouse, also while the user is muted and outside a call. The text
/// about a call says the opposite.
#[gpui::test]
fn the_page_says_what_it_gets_while_the_user_chooses(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    for (kind, privacy) in [
        (KeyKind::Modifier, PRIVACY),
        (KeyKind::Button, PRIVACY_MOUSE),
    ] {
        bench.model.settings.kind = Some(kind);
        bench.choice(Choice::None);
        assert_eq!(bench.says("settings-key-privacy"), privacy);
        // The worker can listen before the model says so.
        bench.click("settings-key");
        assert_eq!(bench.says("settings-key-privacy"), CHOOSING);
        assert_eq!(bench.intents(), [Intent::ChooseKey(true)]);
        bench.choice(Choice::Waiting);
        assert_eq!(bench.says("settings-key-privacy"), CHOOSING);
        // The user takes it back, and the worker does not know that yet.
        bench.click("settings-key");
        assert_eq!(bench.says("settings-key-privacy"), CHOOSING);
        assert_eq!(bench.intents(), [Intent::ChooseKey(false)]);
        for choice in [
            Choice::Taken,
            Choice::Unchanged(Unchosen::TimeOver),
            Choice::None,
        ] {
            bench.choice(choice);
            assert_eq!(bench.says("settings-key-privacy"), privacy);
        }
    }
}

/// The texts of this line are longer than it is.
#[gpui::test]
fn the_line_of_the_choice_stays_on_the_page(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Mouse, cx);
    bench.open_settings();
    for (width, height) in [SMALLEST, (1024., 720.), (1280., 1300.)] {
        bench.resize(width, height);
        for choice in [Choice::None, Choice::Waiting] {
            bench.choice(choice);
            let page = bench.bounds("settings-talk-key".into());
            let line = bench.bounds("settings-key".into());
            let remove = bench.bounds("settings-key-remove".into());
            assert!(line.right() < remove.left(), "{width}: {line:?}");
            assert!(remove.right() <= page.right(), "{width}: {remove:?}");
        }
    }
}

/// With a button of the mouse, what it says about keys would be wrong.
#[gpui::test]
fn the_page_says_what_a_button_of_the_mouse_costs(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.open_settings();
    assert_eq!(bench.says("settings-key-mouse"), MOUSE);
    bench.model.settings.talk = Talk::Key(Some("Mouse: back button".into()));
    bench.model.settings.kind = Some(KeyKind::Button);
    bench.publish();
    assert_eq!(bench.says("settings-key"), "Talk key: Mouse: back button");
    assert_eq!(bench.says("settings-key-privacy"), PRIVACY_MOUSE);
    assert_eq!(bench.says("settings-key-limit"), LIMIT_MOUSE);
    let remark = "This button still does its normal work too, such as \"back\" in a browser.";
    assert_eq!(bench.says("settings-key-remark"), remark);
    let nodes = bench.nodes();
    assert!(nodes.iter().all(|(id, _)| id != "settings-key-mouse"));
}

#[gpui::test]
fn the_bar_says_what_the_key_does(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.resize(SMALLEST.0, SMALLEST.1);
    // The second one is the right Shift on a German keyboard.
    for name in ["F8", "UMSCHALT RECHTS", "Mouse: forward button"] {
        bench.model.settings.talk = Talk::Key(Some(name.into()));
        for (key, text) in [
            (KeyNow::Works, format!("Hold {name} to talk")),
            (KeyNow::Off, "Hold the button to talk".into()),
            (KeyNow::Starts, format!("{name} is not ready yet")),
            (
                KeyNow::InVain,
                format!("{name} is down, but nothing is sent"),
            ),
            (KeyNow::LetGo, format!("Let go of {name} first")),
        ] {
            bench.voice().key = key;
            bench.publish();
            assert_eq!(bench.says("voice-state"), text);
            assert_eq!(bench.says("voice-talk"), "Hold to talk");
            let state = bench.bounds("voice-state".into());
            let button = bench.bounds("voice-talk".into());
            assert!(state.right() < button.left(), "{text}: {state:?}");
            assert!(state.size.height <= px(40.), "{text}: {state:?}");
            let last = bench.bounds("voice-leave".into());
            assert!(last.right() <= px(SMALLEST.0), "{text}");
        }
    }
}

/// The letters here are imagined, and all have the same width. So the length of each reason has a test of
/// its own, and the pictures of the window test show the longest one.
#[gpui::test]
fn every_reason_fits_in_the_bar(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::KeyClosed, cx);
    for (width, height) in [SMALLEST, (1024., 720.), (1280., 800.)] {
        bench.resize(width, height);
        for why in [
            Why::Session,
            Why::Sleep,
            Why::KeyboardGone,
            Why::MouseGone,
            Why::NotDown,
            Why::Silence,
            Why::Late,
            Why::Interrupted,
            Why::Unreadable,
            Why::Failed,
        ] {
            for key in [KeyNow::Works, KeyNow::LetGo, KeyNow::InVain] {
                bench.voice().key = key;
                bench.voice().closed = Some(why);
                bench.publish();
                let text = bench.says("voice-closed");
                assert!(text.starts_with("Microphone closed: "), "{text}");
                let place = bench.bounds("voice-closed".into());
                let state = bench.bounds("voice-state".into());
                let next = bench.bounds("voice-talk".into());
                assert!(state.bottom() <= place.top(), "{width}: {text}: {place:?}");
                assert!(place.right() <= next.left(), "{width}: {text}: {place:?}");
                let bar = px(if height <= 700. { 56. } else { 64. });
                let both = place.bottom() - state.top();
                assert!(both <= bar, "{width}: {text}: {both:?}");
            }
        }
    }
    bench.voice().sending = true;
    bench.publish();
    let nodes = bench.nodes();
    assert!(nodes.iter().all(|(id, _)| id != "voice-closed"));
}

#[gpui::test]
fn a_message_about_the_key_says_what_to_do(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    let trouble = KeyTrouble::Broken("no keyboard".into());
    bench.model.other_notices = vec![Notice::TalkKey(trouble)];
    bench.publish();
    assert_eq!(
        bench.says("notice-talk-key"),
        "Your talk key does not work: no keyboard"
    );
    bench.click("notice-talk-key-act");
    assert_eq!(bench.intents(), [Intent::TryKey]);
    bench.model.other_notices = vec![Notice::KeyForgotten];
    bench.publish();
    bench.click("notice-key-forgotten-other");
    assert_eq!(bench.intents(), [Intent::Close(Notice::KeyForgotten)]);
    bench.click("notice-key-forgotten-act");
    assert_eq!(bench.intents(), [Intent::ShowLevel(true)]);
    assert_eq!(bench.says("settings-key"), "Talk key: Caps Lock");
}
