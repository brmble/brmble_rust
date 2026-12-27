//! These open no window: GPUI draws for its test platform. The test itself plays the worker.

use gpui::{
    KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext,
    VisualTestContext, point,
};
use serde_json::Value;

use super::*;
use crate::demo::Scene;
use crate::link::{Back, PATIENCE, link};
use crate::model::Voice;

struct Bench<'a> {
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
        let (front, worker, changes) = link(model.clone());
        let (_, cx) = cx.add_window_view(|window, cx| View::new(front, changes, window, cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_accessibility_activation();
        let mut bench = Self {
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
        self.worker.publish(&self.model, self.handled);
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

#[gpui::test]
fn everything_has_an_id_and_a_name(cx: &mut TestAppContext) {
    for (scene, model) in Scene::ALL.map(|(name, scene)| (name, scene.model())) {
        let mut bench = Bench::with(model, cx);
        let nodes = bench.nodes();
        assert!(nodes.len() > 30, "{scene}: {}", nodes.len());
        let mut ids = BTreeSet::new();
        for (id, node) in &nodes {
            assert!(!id.is_empty(), "{scene}: no id: {node}");
            assert!(ids.insert(id.clone()), "{scene}: {id} is there twice");
            assert!(
                node["label"].as_str().is_some_and(|name| !name.is_empty()),
                "{scene}: {id}"
            );
        }
        for id in [
            "window-minimize",
            "window-maximize",
            "window-close",
            "server",
            "channels",
        ] {
            assert!(ids.contains(id), "{scene}: {id}");
        }
        for id in [
            "voice-state",
            "voice-mute",
            "voice-deafen",
            "voice-leave",
            "people",
        ] {
            assert!(ids.contains(id), "{scene}: {id}");
        }
        assert_eq!(ids.contains("voice-talk"), scene == "key", "{scene}");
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
    let held = [Intent::Press, Intent::Release];

    bench.cx.simulate_event(down.clone());
    assert_eq!(bench.intents(), [Intent::Press]);
    bench.cx.simulate_event(up(place));
    assert_eq!(bench.intents(), [Intent::Release]);

    bench.cx.simulate_event(down.clone());
    bench.cx.simulate_event(up(point(px(-50.), px(9000.))));
    assert_eq!(bench.intents(), held, "let go outside of the window");

    bench.cx.simulate_event(down.clone());
    bench.cx.simulate_keystrokes("tab");
    assert_eq!(bench.intents(), held, "another part has the keyboard");

    bench.cx.simulate_event(up(place));
    bench.cx.simulate_event(down.clone());
    bench.cx.deactivate_window();
    assert_eq!(bench.intents(), held, "another window has the keyboard");
    bench.cx.update(|window, _| window.activate_window());

    bench.cx.simulate_event(up(place));
    bench.cx.simulate_event(down.clone());
    bench.voice().key = None;
    bench.publish();
    assert_eq!(bench.intents(), held, "the button is gone");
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
