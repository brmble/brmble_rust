//! These open no window: GPUI draws for its test platform. The test itself plays the worker.

use std::collections::BTreeMap;

use gpui::{
    Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, TestAppContext, VisualTestContext, point,
};
use serde_json::Value;

use super::*;
use crate::demo::Scene;
use crate::link::{Back, PATIENCE, link};
use crate::model::Voice;

struct Bench<'a> {
    view: Entity<View>,
    worker: Back,
    model: Model,
    handled: u64,
    cx: &'a mut VisualTestContext,
}

impl<'a> Bench<'a> {
    fn new(scene: Scene, cx: &'a mut TestAppContext) -> Self {
        Self::with(scene.model(), cx)
    }

    fn with(model: Model, cx: &'a mut TestAppContext) -> Self {
        cx.update(prepare);
        let now = cx.executor().now();
        let (front, worker, changes) = link(model.clone(), now);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = View::new(front, changes, window, cx);
            // Nobody knows what is down on the computer that runs this.
            view.is_down = |_| None;
            view
        });
        cx.update(|window, _| window.activate_window());
        cx.simulate_accessibility_activation();
        let mut bench = Self {
            view,
            worker,
            model,
            handled: 0,
            cx,
        };
        bench.resize(1280., 800.);
        bench
    }

    fn resize(&mut self, width: f32, height: f32) {
        self.cx.simulate_resize(size(px(width), px(height)));
        self.cx.run_until_parked();
    }

    /// What a screen reader gets, by id.
    fn nodes(&mut self) -> Vec<(String, Value)> {
        let tree = self
            .cx
            .update(|window, _| window.debug_a11y_tree_json())
            .unwrap();
        let tree: Value = serde_json::from_str(&tree).unwrap();
        let nodes = tree["nodes"].as_object().unwrap().values();
        let nodes = nodes.filter(|node| node["aria"]["role"] != "Window");
        nodes
            .map(|node| (plain(&node["element_id"]), node["aria"].clone()))
            .collect()
    }

    fn node(&mut self, id: &str) -> Value {
        let found = self.nodes().into_iter().find(|(known, _)| known == id);
        found.unwrap_or_else(|| panic!("no part {id}")).1
    }

    fn says(&mut self, id: &str) -> String {
        self.node(id)["label"].as_str().unwrap().to_owned()
    }

    /// The id of what has the keyboard.
    fn focus(&mut self) -> String {
        let tree = self
            .cx
            .update(|window, _| window.debug_a11y_tree_json())
            .unwrap();
        let tree: Value = serde_json::from_str(&tree).unwrap();
        let node = tree["gpui_focus"]
            .as_str()
            .expect("nothing has the keyboard");
        plain(&tree["nodes"][node]["element_id"])
    }

    /// Tab until a part has the keyboard.
    fn go_to(&mut self, id: &str) {
        for _ in 0..50 {
            self.cx.simulate_keystrokes("tab");
            if self.focus() == id {
                return;
            }
        }
        panic!("Tab does not get to {id}");
    }

    fn middle(&mut self, id: &'static str) -> gpui::Point<gpui::Pixels> {
        self.cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("no part {id}"))
            .center()
    }

    fn click(&mut self, id: &'static str) {
        let place = self.middle(id);
        self.cx.simulate_click(place, Modifiers::default());
    }

    fn intents(&mut self) -> Vec<Intent> {
        let mut intents = Vec::new();
        while let Ok(Some((number, intent))) = self.worker.wait(Duration::ZERO) {
            self.handled = number;
            intents.push(intent);
        }
        intents
    }

    /// The worker made a round and handled everything it was asked for.
    fn publish(&mut self) {
        let now = self.cx.executor().now();
        self.worker.publish(&self.model, self.handled, now);
        self.cx.run_until_parked();
    }

    fn voice(&mut self) -> &mut Voice {
        self.model.voice.as_mut().unwrap()
    }

    fn wait(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.cx.run_until_parked();
    }
}

/// GPUI writes an id as `Name("id")`.
fn plain(id: &Value) -> String {
    let id = id.as_str().unwrap_or_default();
    id.trim_start_matches("Name(\"")
        .trim_end_matches("\")")
        .to_owned()
}

/// Everything that has to be there, with its role and a text that has to be in its name. This comes
/// from the scene and not from the window, so that a part without a role is missed: GPUI shows it to
/// nobody.
fn expected(model: &Model) -> BTreeMap<String, (Role, String)> {
    let mut parts = BTreeMap::new();
    let mut add = |id: String, role, name: &str| {
        assert_eq!(parts.insert(id, (role, name.to_owned())), None);
    };
    add("app".into(), Role::Main, "Brmble");
    add("window-title".into(), Role::Label, "Brmble");
    add("window-minimize".into(), Role::Button, "Minimize");
    add("window-maximize".into(), Role::Button, "Maximize");
    add("window-close".into(), Role::Button, "Close");

    add("server".into(), Role::Label, &model.server);
    add("channels".into(), Role::Tree, "Channels");
    let own = model.users[&model.me].channel;
    let inside = |id| model.users.values().filter(move |user| user.channel == id);
    for (id, channel) in &model.channels {
        add(format!("channel-{id}"), Role::TreeItem, &channel.name);
        let below = model
            .channels
            .values()
            .any(|other| other.parent == Some(*id));
        // The root channel hides only people: its channels are always there.
        if inside(*id).next().is_some() || (below && *id != ROOT_CHANNEL) {
            add(format!("channel-{id}-fold"), Role::Button, &channel.name);
        }
    }
    for (session, user) in &model.users {
        add(format!("user-{session}"), Role::TreeItem, &user.name);
        if user.channel == own {
            add(format!("person-{session}"), Role::ListItem, &user.name);
        }
    }
    add(
        "people-title".into(),
        Role::Heading,
        &model.channels[&own].name,
    );
    add("people".into(), Role::List, &model.channels[&own].name);

    let voice = model.voice.as_ref().unwrap();
    add("voice-state".into(), Role::Status, "");
    add("voice-mute".into(), Role::Button, "Mute");
    add("voice-deafen".into(), Role::Button, "Deafen");
    add("voice-leave".into(), Role::Button, "Leave");
    if voice.key.is_some() {
        add("voice-talk".into(), Role::Button, "Hold to talk");
    }
    parts
}

#[gpui::test]
fn everything_has_an_id_a_role_and_a_name(cx: &mut TestAppContext) {
    for (scene, model) in Scene::ALL.map(|(name, scene)| (name, scene.model())) {
        let mut expected = expected(&model);
        let mut bench = Bench::with(model, cx);
        for (id, node) in bench.nodes() {
            let Some((role, name)) = expected.remove(&id) else {
                panic!("{scene}: nobody expects {id:?}, or it is there twice: {node}");
            };
            assert_eq!(node["role"], format!("{role:?}"), "{scene}: {id}");
            let label = node["label"].as_str().unwrap_or_default();
            assert!(
                !label.is_empty() && label.contains(&name),
                "{scene}: {id} says {label:?}"
            );
        }
        assert!(
            expected.is_empty(),
            "{scene}: not there: {:?}",
            expected.keys()
        );
    }
}

#[gpui::test]
fn tab_goes_to_every_control_and_around(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    let order = [
        "channels",
        "voice-talk",
        "voice-mute",
        "voice-deafen",
        "voice-leave",
        "channels",
    ];
    for id in order {
        bench.cx.simulate_keystrokes("tab");
        assert_eq!(bench.focus(), id);
    }
    bench.cx.simulate_keystrokes("shift-tab");
    assert_eq!(bench.focus(), "voice-leave");
}

#[gpui::test]
fn a_click_on_mute_does_not_say_muted(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Sending, cx);
    bench.click("voice-mute");
    assert_eq!(bench.intents(), [Intent::Mute(true)]);
    assert_eq!(bench.says("voice-state"), "Sending");
    assert_eq!(bench.says("voice-mute"), "Muting");
    assert_eq!(bench.node("voice-mute")["toggled"], "False");

    // The worker handled it, but the engine goes on.
    bench.publish();
    assert_eq!(bench.says("voice-state"), "Sending");
    assert_eq!(bench.says("voice-mute"), "Mute");
    assert_eq!(bench.node("voice-mute")["toggled"], "False");

    *bench.voice() = Voice {
        silent: true,
        muted: true,
        ..Voice::default()
    };
    bench.publish();
    assert_eq!(bench.says("voice-state"), "You are muted");
    assert_eq!(bench.node("voice-mute")["toggled"], "True");
    bench.click("voice-mute");
    assert_eq!(bench.intents(), [Intent::Mute(false)]);
    assert_eq!(bench.says("voice-state"), "You are muted");
}

#[gpui::test]
fn without_signs_of_life_the_state_is_unknown(cx: &mut TestAppContext) {
    for scene in [
        Scene::Ready,
        Scene::Sending,
        Scene::Muted,
        Scene::Deafened,
        Scene::Kept,
    ] {
        let mut bench = Bench::new(scene, cx);
        let before = bench.says("voice-state");
        for _ in 0..20 {
            bench.publish();
            bench.wait(LOOK);
            assert_eq!(bench.says("voice-state"), before);
        }
        bench.wait(PATIENCE + LOOK);
        assert_eq!(
            bench.says("voice-state"),
            "State unknown. Others may hear you",
            "{scene:?}"
        );
        assert_eq!(bench.node("voice-mute")["toggled"], "Mixed");
        assert_eq!(bench.says("person-2"), "Rook (you), State unknown");
        // Whoever presses now wants silence, whatever the last model said.
        bench.click("voice-mute");
        bench.click("voice-deafen");
        assert_eq!(bench.intents(), [Intent::Mute(true), Intent::Deafen(true)]);
        bench.publish();
        assert_eq!(bench.says("voice-state"), before);
    }
}

#[gpui::test]
fn the_state_is_unknown_if_a_mute_is_not_handled(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Sending, cx);
    bench.click("voice-mute");
    for _ in 0..4 {
        bench.wait(LOOK);
        bench.publish();
        assert_eq!(bench.says("voice-state"), "Sending");
    }
    bench.wait(LOOK);
    bench.publish();
    bench.wait(LOOK);
    assert_eq!(
        bench.says("voice-state"),
        "State unknown. Others may hear you"
    );
}

#[gpui::test]
fn the_talk_button_always_goes_up(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    let place = bench.middle("voice-talk");
    let down = MouseDownEvent {
        button: MouseButton::Left,
        position: place,
        click_count: 1,
        ..MouseDownEvent::default()
    };
    let up = |position| MouseUpEvent {
        button: MouseButton::Left,
        position,
        click_count: 1,
        ..MouseUpEvent::default()
    };

    bench.cx.simulate_event(down.clone());
    assert_eq!(bench.intents(), [Intent::Press]);
    bench.cx.simulate_event(up(place));
    assert_eq!(bench.intents(), [Intent::Release]);

    bench.cx.simulate_event(down.clone());
    assert_eq!(bench.intents(), [Intent::Press]);
    bench.cx.simulate_event(up(point(px(-50.), px(9000.))));
    assert_eq!(
        bench.intents(),
        [Intent::Release],
        "let go outside of the window"
    );

    bench.cx.simulate_event(down.clone());
    assert_eq!(bench.intents(), [Intent::Press]);
    bench.cx.simulate_keystrokes("tab");
    assert_eq!(
        bench.intents(),
        [Intent::Release],
        "another part has the keyboard"
    );

    bench.cx.simulate_event(up(place));
    bench.cx.simulate_event(down.clone());
    assert_eq!(bench.intents(), [Intent::Press]);
    bench.cx.deactivate_window();
    assert_eq!(
        bench.intents(),
        [Intent::Release],
        "another window has the keyboard"
    );
    bench.cx.update(|window, _| window.activate_window());

    bench.cx.simulate_event(up(place));
    bench.cx.simulate_event(down.clone());
    assert_eq!(bench.intents(), [Intent::Press]);
    bench.voice().key = None;
    bench.publish();
    assert_eq!(bench.intents(), [Intent::Release], "the button is gone");
}

#[gpui::test]
fn the_talk_button_works_with_the_keyboard(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.cx.simulate_keystrokes("tab tab");
    assert_eq!(bench.focus(), "voice-talk");
    // Windows repeats a key that is held.
    bench.cx.simulate_keystrokes("space space space");
    assert_eq!(bench.intents(), [Intent::Press]);
    bench.cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("space").unwrap(),
    });
    assert_eq!(bench.intents(), [Intent::Release]);
}

#[gpui::test]
fn the_arrow_keys_walk_through_the_channels(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    let at = |bench: &mut Bench| {
        let nodes = bench.nodes();
        let mut marked = nodes.iter().filter(|(_, node)| node["selected"] == true);
        let id = marked.next().unwrap().0.clone();
        assert_eq!(marked.next().map(|(id, _)| id), None, "two marked lines");
        id
    };
    bench.cx.simulate_keystrokes("tab");
    assert_eq!(at(&mut bench), "channel-2", "it starts at our own channel");
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.intents(), [], "we are there already");
    bench.cx.simulate_keystrokes("up");
    assert_eq!(at(&mut bench), "user-7");
    bench.cx.simulate_keystrokes("enter left");
    assert_eq!(at(&mut bench), "channel-1");
    bench.cx.simulate_keystrokes("left");
    assert_eq!(bench.node("channel-1")["expanded"], false);
    bench.cx.simulate_keystrokes("down");
    assert_eq!(
        at(&mut bench),
        "channel-2",
        "the people of a folded channel are not there"
    );
    bench.cx.simulate_keystrokes("up right right");
    assert_eq!(at(&mut bench), "user-6");
    bench.cx.simulate_keystrokes("end");
    assert_eq!(at(&mut bench), "channel-7");
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.intents(), [Intent::Join(7)]);
    assert_eq!(
        bench.says("people-title"),
        "Deep Dive, 5 people",
        "the server decides"
    );
}

#[gpui::test]
fn a_double_click_joins_and_a_click_does_not(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    bench.click("channel-3");
    assert_eq!(bench.intents(), []);
    let position = bench.middle("channel-3");
    let button = MouseButton::Left;
    let down = MouseDownEvent {
        button,
        position,
        click_count: 2,
        ..MouseDownEvent::default()
    };
    let up = MouseUpEvent {
        button,
        position,
        click_count: 2,
        ..MouseUpEvent::default()
    };
    bench.cx.simulate_event(down);
    bench.cx.simulate_event(up);
    assert_eq!(bench.intents(), [Intent::Join(3)]);

    // The arrow folds and does nothing else, also when somebody clicks fast.
    let row = bench.says("channel-1");
    bench.click("channel-1-fold");
    assert_eq!(bench.node("channel-1")["expanded"], false);
    assert_eq!(bench.says("channel-1"), row);
    assert_eq!(bench.intents(), []);
}

#[gpui::test]
fn everything_fits_in_the_smallest_window(cx: &mut TestAppContext) {
    for (name, scene) in Scene::ALL {
        let mut model = scene.model();
        for user in model.users.values_mut() {
            user.name = "A name that somebody made as long as the server allows ".repeat(20);
        }
        for channel in model.channels.values_mut() {
            channel.name = "A channel that needs no such name at all ".repeat(20);
        }
        model.server = "Server ".repeat(100);
        let mut bench = Bench::with(model, cx);
        bench.resize(SMALLEST.0, SMALLEST.1);
        let ids = [
            "window-close",
            "server",
            "channel-2",
            "person-2",
            "people-title",
        ];
        for id in ids
            .into_iter()
            .chain(["voice-state", "voice-mute", "voice-leave"])
        {
            let bounds = bench.cx.debug_bounds(id).unwrap();
            assert!(
                bounds.right() <= px(SMALLEST.0),
                "{name}: {id} at {bounds:?}"
            );
            assert!(
                bounds.bottom() <= px(SMALLEST.1),
                "{name}: {id} at {bounds:?}"
            );
        }
        let state = bench.cx.debug_bounds("voice-state").unwrap();
        let next = if scene == Scene::Key {
            "voice-talk"
        } else {
            "voice-mute"
        };
        assert!(
            state.right() < bench.cx.debug_bounds(next).unwrap().left(),
            "{name}"
        );
    }
}

#[gpui::test]
fn leaving_shows_that_we_left(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    bench.click("voice-leave");
    assert_eq!(bench.intents(), [Intent::Leave]);
    assert_eq!(bench.says("voice-state"), "Speak to send");
    bench.model.voice = None;
    bench.publish();
    assert_eq!(bench.says("not-connected"), "Not connected");
    // Without a call there is nothing to hear, so nobody has to answer.
    bench.wait(PATIENCE * 4);
    assert_eq!(bench.says("not-connected"), "Not connected");
}

fn key_down(key: &'static str, is_held: bool) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: Keystroke::parse(key).unwrap(),
        is_held,
        prefer_character_input: false,
    }
}

fn key_up(key: &'static str) -> KeyUpEvent {
    KeyUpEvent {
        keystroke: Keystroke::parse(key).unwrap(),
    }
}

fn mouse_down(position: gpui::Point<gpui::Pixels>) -> MouseDownEvent {
    MouseDownEvent {
        button: MouseButton::Left,
        position,
        click_count: 1,
        ..MouseDownEvent::default()
    }
}

#[gpui::test]
fn every_mouse_button_that_goes_up_ends_the_hold(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    let place = bench.middle("voice-talk");
    // Windows gives the mouse back to everybody when any button goes up. From then on nobody tells
    // us about the left one outside of the window.
    for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
        for position in [place, point(px(-50.), px(9000.))] {
            bench.cx.simulate_event(mouse_down(place));
            assert_eq!(bench.intents(), [Intent::Press]);
            let up = MouseUpEvent {
                button,
                position,
                click_count: 1,
                ..MouseUpEvent::default()
            };
            bench.cx.simulate_event(up);
            assert_eq!(
                bench.intents(),
                [Intent::Release],
                "{button:?} {position:?}"
            );
        }
    }
}

#[gpui::test]
fn a_key_that_repeats_does_not_start_again(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.go_to("voice-talk");
    bench.cx.simulate_event(key_down("space", false));
    bench.cx.simulate_event(key_down("space", true));
    assert_eq!(bench.intents(), [Intent::Press]);
    bench.cx.simulate_keystrokes("tab shift-tab");
    assert_eq!(bench.focus(), "voice-talk");
    assert_eq!(bench.intents(), [Intent::Release]);
    // The user never let go, and Windows goes on repeating.
    bench.cx.simulate_event(key_down("space", true));
    assert_eq!(bench.intents(), []);
    bench.cx.simulate_event(key_up("space"));
    bench.cx.simulate_event(key_down("space", false));
    assert_eq!(bench.intents(), [Intent::Press]);
}

#[gpui::test]
fn only_what_started_the_hold_ends_it(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    // The system confirms what is down.
    let view = bench.view.clone();
    view.update(bench.cx, |view, _| view.is_down = |_| Some(true));
    bench.go_to("voice-talk");
    let place = bench.middle("voice-talk");
    let up = MouseUpEvent {
        button: MouseButton::Left,
        position: place,
        click_count: 1,
        ..MouseUpEvent::default()
    };
    bench.cx.simulate_event(mouse_down(place));
    bench.cx.simulate_event(key_down("space", false));
    bench.cx.simulate_event(key_up("space"));
    assert_eq!(bench.intents(), [Intent::Press]);
    bench.cx.simulate_event(up.clone());
    assert_eq!(bench.intents(), [Intent::Release]);

    bench.cx.simulate_event(key_down("space", false));
    bench.cx.simulate_event(key_up("enter"));
    bench.cx.simulate_event(mouse_down(place));
    bench.cx.simulate_event(up);
    assert_eq!(bench.intents(), [Intent::Press]);
    bench.cx.simulate_event(key_up("space"));
    assert_eq!(bench.intents(), [Intent::Release]);
}

#[gpui::test]
fn a_button_that_goes_up_unseen_ends_the_hold(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    let place = bench.middle("voice-talk");
    let states: [fn(Input) -> Option<bool>; 3] = [|_| None, |_| Some(false), |_| Some(true)];
    for (index, state) in states.into_iter().enumerate() {
        bench.view.update(bench.cx, |view, _| view.is_down = state);
        bench.cx.simulate_event(mouse_down(place));
        for _ in 0..10 {
            bench.publish();
            bench.wait(LOOK);
        }
        // Someone who presses with a finger is up all the time, as far as the system knows.
        assert_eq!(bench.intents(), [Intent::Press], "{index}");
        bench
            .view
            .update(bench.cx, |view, _| view.is_down = |_| Some(false));
        bench.wait(LOOK);
        let seen = index == 2;
        assert_eq!(bench.intents().len(), usize::from(seen), "{index}");
        bench.cx.update(|window, cx| window.focus_next(cx));
        bench.cx.run_until_parked();
        assert_eq!(bench.intents().len(), usize::from(!seen), "{index}");
    }
}

#[gpui::test]
fn a_window_that_stood_still_does_not_show_an_old_state(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Muted, cx);
    bench.publish();
    assert_eq!(bench.says("voice-state"), "You are muted");
    bench.cx.executor().advance_clock(PATIENCE * 10);
    // Windows can ask for a picture before the window had its turn to look.
    let known = bench.cx.update(|window, cx| {
        let view = bench.view.clone();
        view.update(cx, |view, _| view.known = true);
        window.refresh();
        let _ = window.draw(cx);
        view.read(cx).known
    });
    assert!(!known);
}

/// A finger on the screen: the system never says that a button is down.
#[gpui::test]
fn a_hold_that_the_system_does_not_confirm_has_an_end(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    let place = bench.middle("voice-talk");
    let view = bench.view.clone();
    let states: [fn(Input) -> Option<bool>; 2] = [|_| None, |_| Some(false)];
    for state in states {
        view.update(bench.cx, |view, _| view.is_down = state);

        // Its own message got lost. Whatever goes up then is a sign that nobody holds it.
        bench.go_to("voice-talk");
        bench.cx.simulate_event(key_down("space", false));
        assert_eq!(bench.intents(), [Intent::Press]);
        bench.cx.simulate_event(MouseUpEvent {
            button: MouseButton::Right,
            position: point(px(5.), px(500.)),
            click_count: 1,
            ..MouseUpEvent::default()
        });
        assert_eq!(bench.intents(), [Intent::Release], "a mouse button");
        bench.cx.simulate_event(mouse_down(place));
        assert_eq!(bench.intents(), [Intent::Press]);
        bench.cx.simulate_event(key_up("x"));
        assert_eq!(bench.intents(), [Intent::Release], "another key");

        // And if nothing ever comes, it ends by itself.
        bench.cx.simulate_event(mouse_down(place));
        assert_eq!(bench.intents(), [Intent::Press]);
        bench.wait(LONGEST_UNSEEN - LOOK * 2);
        assert_eq!(bench.intents(), []);
        bench.wait(LOOK * 3);
        assert_eq!(bench.intents(), [Intent::Release], "after a minute");
    }
}

#[gpui::test]
fn a_hold_that_the_system_confirms_has_no_limit(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    let place = bench.middle("voice-talk");
    let view = bench.view.clone();
    // The message can be here before the system says it, too.
    view.update(bench.cx, |view, _| view.is_down = |_| Some(false));
    bench.cx.simulate_event(mouse_down(place));
    view.update(bench.cx, |view, _| view.is_down = |_| Some(true));
    for _ in 0..5 {
        bench.wait(LONGEST_UNSEEN);
    }
    assert_eq!(bench.intents(), [Intent::Press]);
    view.update(bench.cx, |view, _| view.is_down = |_| Some(false));
    bench.wait(LOOK);
    assert_eq!(bench.intents(), [Intent::Release]);
}
