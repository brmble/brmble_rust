//! These open no window: GPUI draws for its test platform. The test itself plays the worker.

#[path = "tests/chat.rs"]
mod chat;
#[path = "tests/kept.rs"]
mod kept;
#[path = "tests/key.rs"]
mod key;
#[path = "tests/select.rs"]
mod select;
#[path = "tests/talk.rs"]
mod talk;
#[path = "tests/update.rs"]
mod update;

use std::collections::BTreeMap;

use brmble_client::OfflineReason;
use gpui::{
    Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, TestAppContext, VisualTestContext, point,
};
use serde_json::Value;

use super::scroll::SHORT;
use super::*;
use crate::demo::Scene;
use crate::link::{Back, HOLD, PATIENCE, Password, link};
use crate::model::{Login, Refusal, Strictness, Voice};
use crate::notice::{Notice, Trouble};
use crate::sound::{MOST, from_percent};
use crate::words::Offline;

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

    /// Where a part is. GPUI wants names that stay, and a test is short.
    fn bounds(&mut self, id: String) -> Bounds<gpui::Pixels> {
        let id = id.leak();
        let bounds = self.cx.debug_bounds(id);
        bounds.unwrap_or_else(|| panic!("no part {id}"))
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

/// GPUI writes an id as `Name("id")`, or as `NamedInteger("id", 5)`.
fn plain(id: &Value) -> String {
    let id = id.as_str().unwrap_or_default();
    let inside = id.split_once('"').and_then(|(_, id)| id.rsplit_once('"'));
    inside.map_or(id, |(id, _)| id).to_owned()
}

/// Everything that has to be there, with its role and a text that has to be in its name. This comes
/// from the scene and not from the window, so that a part without a role is missed: GPUI shows it to
/// nobody.
fn expected(model: &Model, settings: bool) -> BTreeMap<String, (Role, String)> {
    let mut parts = BTreeMap::new();
    let mut add = |id: &str, role, name: &str| {
        let double = parts.insert(id.to_owned(), (role, name.to_owned()));
        assert_eq!(double, None, "{id}");
    };
    add("app", Role::Main, "Brmble");
    add("window-title", Role::Label, "Brmble");
    if !matches!(model.stage, Stage::Refused(_)) {
        add("open-settings", Role::Button, "Settings");
    }
    add("window-minimize", Role::Button, "Minimize");
    add("window-maximize", Role::Button, "Maximize");
    add("window-close", Role::Button, "Close");
    for notice in model.notices(true) {
        let id = format!("notice-{}", notice.kind());
        let text = words::clean(&notice.text());
        add(&id, Role::Status, &words::start(&text, SHORT));
        expect_text(&id, &text, &mut add);
        for (act, place) in notice.acts().iter().zip(["act", "other"]) {
            add(&format!("{id}-{place}"), Role::Button, act.text());
        }
    }
    let online = matches!(model.stage, Stage::Online | Stage::Reconnecting(..));
    if online {
        expect_side_and_bar(model, &mut add);
    }
    if settings {
        expect_settings(model, &mut add);
        return parts;
    }
    match &model.stage {
        Stage::Refused(refusal) => {
            add("refused", Role::Group, "Not started");
            add("refused-reason", Role::Alert, refusal.title());
            expect_text("refused-reason", &refusal.text(), &mut add);
            add("refused-close", Role::Button, "Close");
        }
        Stage::Starting => {
            add("starting", Role::Group, "Starting");
            add("starting-state", Role::Status, "One moment");
        }
        Stage::OldAccount(problem) => {
            add("old-account", Role::Group, "Old account");
            add("old-account-title", Role::Heading, "before");
            if let Some(problem) = problem {
                add("old-account-problem", Role::Alert, "did not come along");
                expect_text("old-account-problem", problem, &mut add);
            }
            add("old-account-text", Role::Label, "certificate");
            add("old-account-otherwise", Role::Label, "somebody new");
            add("old-account-take", Role::Button, "Take it along");
            add("old-account-new", Role::Button, "somebody new");
        }
        Stage::Connect | Stage::Failed(_) => {
            add("connect", Role::Group, "Connect");
            add("connect-title", Role::Heading, "Connect");
            if let Stage::Failed(offline) = &model.stage {
                add("connect-problem", Role::Alert, offline.title());
                let detail = offline.detail().unwrap_or_default();
                expect_text("connect-problem", &detail, &mut add);
            }
            add("connect-address", Role::TextInput, "Address");
            add("connect-name", Role::TextInput, "Your name");
            add("connect-password", Role::PasswordInput, "Password");
            add("connect-go", Role::Button, "Connect");
            if !model.recent.is_empty() {
                add("connect-recent", Role::Heading, "Servers");
            }
            for login in &model.recent {
                let name = format!("{} as {}", words::shown(&login.server), login.name);
                add(
                    &format!("connect-recent-{}", login.key()),
                    Role::Button,
                    &name,
                );
            }
        }
        Stage::Account { server, accounts } => {
            add("account", Role::Group, "account");
            add("account-title", Role::Heading, "Who are you");
            add("account-text", Role::Label, &words::shown(server));
            for account in accounts {
                let name = words::clean(&account.name);
                let name = format!("Be {name}. {}", account.known_on());
                add(&format!("account-{}", account.id), Role::Button, &name);
            }
            add("account-cancel", Role::Button, "Do not connect");
        }
        Stage::Connecting(server) => {
            add("connecting", Role::Group, "Connecting");
            add("connecting-state", Role::Status, &words::shown(server));
            if let Some(name) = &model.microphone {
                add("connecting-microphone", Role::Label, name);
            }
            add("connecting-cancel", Role::Button, "Cancel");
        }
        Stage::Certificate { server, old, new } => {
            let sum = |sum: &brmble_client::Fingerprint| words::fingerprint(&sum.0);
            add("certificate", Role::Group, "certificate");
            add("certificate-title", Role::Heading, "another server");
            add("certificate-text", Role::Alert, &words::shown(server));
            add("certificate-old", Role::Label, &sum(old));
            add("certificate-new", Role::Label, &sum(new));
            add("certificate-refuse", Role::Button, "Do not connect");
            add("certificate-trust", Role::Button, "Trust");
        }
        Stage::Ended(offline) => {
            add("ended", Role::Group, "Disconnected");
            add("ended-reason", Role::Alert, offline.title());
            let detail = offline.detail().unwrap_or_default();
            expect_text("ended-reason", &detail, &mut add);
            add("ended-retry", Role::Button, "Connect again");
            add("ended-change", Role::Button, "Another");
        }
        Stage::Online | Stage::Reconnecting(..) => {
            let own = model.users[&model.me].channel;
            add("people-title", Role::Heading, &model.channels[&own].name);
            add("people", Role::List, &model.channels[&own].name);
            add("show-people", Role::Tab, "People");
            add("show-chat", Role::Tab, "Chat");
            for (session, user) in &model.users {
                if user.channel == own {
                    let id = format!("person-{session}");
                    add(&id, Role::ListItem, &user.name);
                    if *session != model.me && model.stage == Stage::Online {
                        add(&format!("{id}-sound"), Role::Button, "Volume of");
                    }
                }
            }
        }
    }
    parts
}

/// The whole of a text that is too long to show at once.
fn expect_text(id: &str, text: &str, add: &mut impl FnMut(&str, Role, &str)) {
    if text.chars().count() > SHORT {
        add(&format!("{id}-text"), Role::Document, text);
    }
}

fn expect_side_and_bar(model: &Model, add: &mut impl FnMut(&str, Role, &str)) {
    add("server", Role::Label, &model.server);
    add("channels", Role::Tree, "Channels");
    for (id, channel) in &model.channels {
        add(&format!("channel-{id}"), Role::TreeItem, &channel.name);
        let people = model.users.values().any(|user| user.channel == *id);
        let below = |other: &brmble_client::Channel| other.parent == Some(*id);
        // The root channel hides only people: its channels are always there.
        if people || (model.channels.values().any(below) && *id != ROOT_CHANNEL) {
            add(&format!("channel-{id}-fold"), Role::Button, &channel.name);
        }
        let new = model.chat.new_in(*id);
        if new.is_some() {
            add(
                &format!("channel-{id}-new"),
                Role::Button,
                new.text().as_str(),
            );
        }
    }
    for (session, user) in &model.users {
        add(&format!("user-{session}"), Role::TreeItem, &user.name);
    }
    add("voice-state", Role::Status, "");
    add("voice-mute", Role::Button, "Mute");
    add("voice-deafen", Role::Button, "Deafen");
    add("voice-leave", Role::Button, "Leave");
    if let Some(reason) = model.closed(true) {
        add("voice-closed", Role::Status, &reason);
    }
    if model.settings.talk != Talk::Voice {
        add("voice-talk", Role::Button, "Hold to talk");
    }
}

fn expect_settings(model: &Model, add: &mut impl FnMut(&str, Role, &str)) {
    let settings = &model.settings;
    add("settings", Role::Group, "Settings");
    add("settings-title", Role::Heading, "Settings");
    add("settings-close", Role::Button, "Done");
    let version = env!("CARGO_PKG_VERSION");
    add("settings-build", Role::Label, version);
    if settings.updates.is_some() {
        add("settings-updates", Role::RadioGroup, "New versions");
        add("settings-updates-look", Role::RadioButton, "Look");
        add("settings-updates-not", Role::RadioButton, "Do not");
        let who = "GitHub then sees your network address";
        add("settings-updates-note", Role::Label, who);
    }
    for (kind, name, devices) in [
        ("microphone", "Microphone", &settings.microphones),
        ("loudspeaker", "Loudspeaker", &settings.loudspeakers),
    ] {
        if !devices.is_empty() {
            add(&format!("settings-{kind}"), Role::RadioGroup, name);
        }
        for device in devices {
            add(
                &format!("settings-{kind}-{}", device.key()),
                Role::RadioButton,
                &device.name,
            );
        }
    }
    if settings.level.is_some() {
        add("settings-level", Role::Meter, "Level");
    }
    add("settings-steady", Role::RadioGroup, "Steady noise");
    add("settings-steady-keep", Role::RadioButton, "as it is");
    add("settings-steady-soften", Role::RadioButton, "softer");
    add(
        "settings-steady-note",
        Role::Label,
        "Clicks of keys and buttons stay",
    );
    add("settings-mode", Role::RadioGroup, "hear you");
    add("settings-mode-voice", Role::RadioButton, "speak");
    let hold = if settings.hears_keys {
        "hold a key"
    } else {
        "hold the talk button"
    };
    add("settings-mode-key", Role::RadioButton, hold);
    if settings.talk == Talk::Voice {
        add("settings-noise", Role::RadioGroup, "opens the microphone");
        for strictness in Strictness::ALL {
            let id = format!("settings-noise-{}", strictness.key());
            add(&id, Role::RadioButton, strictness.name());
        }
        if settings.speech.is_some() {
            add("settings-noise-now", Role::Label, "Now: counts as");
        }
    }
    if let (Talk::Key(key), true) = (&settings.talk, settings.hears_keys) {
        let name = key.as_deref().unwrap_or("none");
        add("settings-talk-key", Role::Group, "Talk key");
        add("settings-key", Role::Button, name);
        let ids = [
            "settings-key-limit",
            "settings-key-privacy",
            "settings-key-mouse",
        ];
        let waits = settings.choice == crate::key::Choice::Waiting;
        let notes = crate::key::notes(settings.kind, waits);
        for (id, text) in ids.into_iter().zip(notes) {
            if let Some(text) = text {
                add(id, Role::Label, text);
            }
        }
        if let (Some(_), Some(kind)) = (key, settings.kind) {
            add("settings-key-remove", Role::Button, "Remove");
            add("settings-key-remark", Role::Label, crate::key::remark(kind));
        }
    }
}

fn check_parts(bench: &mut Bench, scene: &str, settings: bool) {
    let mut expected = expected(&bench.model, settings);
    for (id, node) in bench.nodes() {
        let Some((role, name)) = expected.remove(&id) else {
            panic!("{scene}: nobody expects {id:?}, or it is there twice: {node}");
        };
        assert_eq!(node["role"], format!("{role:?}"), "{scene}: {id}");
        let label = node["label"].as_str().unwrap_or_default();
        assert!(
            !label.is_empty() && label.contains(&name),
            "{scene}: {id} says {label:?} and not {name:?}"
        );
    }
    let missing: Vec<_> = expected.keys().collect();
    assert!(missing.is_empty(), "{scene}: not there: {missing:?}");
}

#[gpui::test]
fn everything_has_an_id_a_role_and_a_name(cx: &mut TestAppContext) {
    for (name, scene) in Scene::ALL {
        let mut bench = Bench::new(scene, cx);
        check_parts(&mut bench, name, false);
        if scene == Scene::Twice {
            continue;
        }
        bench.click("open-settings");
        assert_eq!(bench.intents(), [Intent::ShowLevel(true)]);
        bench.model.settings.level = Some(0.4);
        bench.publish();
        check_parts(&mut bench, name, true);
    }
}

#[gpui::test]
fn tab_goes_to_every_control_and_around(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    let order = [
        "open-settings",
        "show-people",
        "show-chat",
        "person-1-sound",
        "person-4-sound",
        "person-5-sound",
        "person-3-sound",
        "channels",
        "voice-talk",
        "voice-mute",
        "voice-deafen",
        "voice-leave",
        "open-settings",
    ];
    for id in order {
        bench.cx.simulate_keystrokes("tab");
        assert_eq!(bench.focus(), id);
    }
    bench.cx.simulate_keystrokes("shift-tab");
    assert_eq!(bench.focus(), "voice-leave");
}

#[gpui::test]
fn a_volume_goes_step_by_step(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    let hash = bench.model.users[&1].hash;
    let ask = |volume, muted| {
        [Intent::Level {
            session: 1,
            hash,
            level: from_percent(volume, muted),
        }]
    };
    assert_eq!(bench.node("person-1-sound")["expanded"], false);
    bench.click("person-1-sound");
    assert_eq!(bench.intents(), []);
    assert_eq!(bench.node("person-1-sound")["expanded"], true);
    assert_eq!(bench.says("person-1-volume"), "Volume: 100 %");

    // Two clicks before the worker looks. What is on the screen comes from the engine.
    bench.click("person-1-louder");
    bench.click("person-1-louder");
    assert_eq!(bench.intents(), ask(120, false));
    assert_eq!(bench.says("person-1-volume"), "Volume: 100 %");
    for (volume, click, asked) in [
        (120, "person-1-quieter", 110),
        (MOST - 5, "person-1-louder", MOST),
        (MOST, "person-1-louder", MOST),
        (5, "person-1-quieter", 0),
        (0, "person-1-quieter", 0),
    ] {
        bench.model.levels.insert(1, from_percent(volume, false));
        bench.publish();
        let shown = format!("Volume: {volume} %");
        assert_eq!(bench.says("person-1-volume"), shown);
        bench.click(click);
        assert_eq!(bench.intents(), ask(asked, false));
    }

    bench.model.levels.insert(1, from_percent(120, false));
    bench.publish();
    assert_eq!(bench.says("person-1"), "Fennel, Speaking, 120 %");
    bench.click("person-1-mute");
    assert_eq!(bench.intents(), ask(120, true));
    assert_eq!(bench.node("person-1-mute")["toggled"], "False");
    bench.model.levels.insert(1, from_percent(120, true));
    bench.publish();
    assert_eq!(bench.says("person-1"), "Fennel, Muted by you, 120 %");
    assert_eq!(bench.node("person-1-mute")["toggled"], "True");
    bench.click("person-1-mute");
    assert_eq!(bench.intents(), ask(120, false));

    // Each part says who it is about, and only one person is open.
    for what in ["mute", "quieter", "louder", "level"] {
        let name = bench.says(&format!("person-1-{what}"));
        assert!(name.contains("Fennel"), "{what}: {name}");
    }
    bench.click("person-3-sound");
    assert_eq!(bench.says("person-3-volume"), "Volume: 50 %");
    assert!(bench.cx.debug_bounds("person-1-level").is_none());
    bench.publish();
    bench.wait(PATIENCE + LOOK);
    assert_eq!(bench.says("person-3-volume"), "Volume: unknown");
    assert_eq!(bench.node("person-3-mute")["toggled"], "Mixed");
}

#[gpui::test]
fn tab_brings_people_into_view(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    let example = bench.model.users[&1].clone();
    for session in 100..140 {
        let user = brmble_client::User {
            name: format!("Zed {session}"),
            ..example.clone()
        };
        bench.model.users.insert(session, user);
    }
    bench.publish();
    let bar = bench.bounds("voice-state".into()).top();
    assert!(bench.bounds("person-139-sound".into()).top() > bar);
    bench.go_to("person-139-sound");
    bench.cx.run_until_parked();
    assert!(bench.bounds("person-139-sound".into()).bottom() < bar);
}

#[gpui::test]
fn the_window_names_the_microphone_that_is_open(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Connecting, cx);
    let text = bench.says("connecting-microphone");
    assert!(text.contains("open already (Desk microphone)"), "{text}");
    bench.model.microphone = None;
    bench.publish();
    assert!(bench.cx.debug_bounds("connecting-microphone").is_none());

    let mut bench = Bench::new(Scene::Ready, cx);
    bench.click("open-settings");
    let desk = "settings-microphone-1";
    assert_eq!(bench.says(desk), "Desk microphone, in use");
    assert_eq!(bench.says("settings-microphone-2"), "Headset of Rook");
    bench.publish();
    bench.wait(PATIENCE + LOOK);
    assert_eq!(bench.says(desk), "Desk microphone", "nobody knows that now");
}

#[gpui::test]
fn a_yes_is_for_the_headset_that_was_visible(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Notices, cx);
    bench.click("notice-bluetooth-act");
    assert_eq!(bench.intents(), [Intent::UseHeadset("2".into())]);
    // Another one with the same name.
    let other = click_around(&mut bench, "notice-bluetooth-act", |model| {
        for notice in &mut model.other_notices {
            if let Notice::Bluetooth { id, .. } = notice {
                *id = "5".into();
            }
        }
    });
    assert_eq!(other, []);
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
    // Also while the thread that sends hangs, and what it said last is still there.
    for is_old in [true, false] {
        bench.voice().sending = is_old;
        bench.publish();
        assert_eq!(bench.says("voice-state"), "You are muted");
        assert_eq!(bench.node("voice-mute")["toggled"], "True");
    }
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
    bench.model.settings.talk = Talk::Voice;
    bench.publish();
    assert_eq!(bench.intents(), [Intent::Release], "the button is gone");
}

#[gpui::test]
fn the_talk_button_works_with_the_keyboard(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.go_to("voice-talk");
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
        let line = |node: &Value| node["selected"] == true && node["role"] == "TreeItem";
        let mut marked = nodes.iter().filter(|(_, node)| line(node));
        let id = marked.next().unwrap().0.clone();
        assert_eq!(marked.next().map(|(id, _)| id), None, "two marked lines");
        id
    };
    bench.go_to("channels");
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

/// Makes every text from outside as long as somebody could make it.
fn stretch(model: &mut Model) {
    let long = |text: &str| text.repeat(20);
    for user in model.users.values_mut() {
        user.name = long("A name that somebody made as long as the server allows ");
    }
    for channel in model.channels.values_mut() {
        channel.name = long("A channel that needs no such name at all ");
    }
    model.server = long("Server ");
    for login in &mut model.recent {
        login.server.host = long("voice.");
        login.name = long("A long name ");
    }
    if let Stage::Account { accounts, .. } = &mut model.stage {
        for account in accounts {
            account.name = long("A long name ");
            for server in &mut account.used_on {
                *server = long("voice.");
            }
        }
    }
    let settings = &mut model.settings;
    for device in settings
        .microphones
        .iter_mut()
        .chain(&mut settings.loudspeakers)
    {
        device.name = long("A device with a long name ");
    }
}

#[gpui::test]
fn everything_fits_in_the_smallest_window(cx: &mut TestAppContext) {
    for (name, scene) in Scene::ALL {
        let mut model = scene.model();
        stretch(&mut model);
        let mut bench = Bench::with(model, cx);
        bench.resize(SMALLEST.0, SMALLEST.1);
        // Pages and lists scroll, so only the width of what is in them has to fit.
        let online = Page::from(&bench.model.stage) == Page::Main;
        let scrolls = ["channel-", "user-", "person-", "settings-"];
        if scene != Scene::Twice {
            bench.click("open-settings");
            let mut parts = expected(&bench.model, true);
            parts.retain(|id, _| id.starts_with("settings"));
            let widths: Vec<_> = parts.into_keys().map(|id| bench.bounds(id)).collect();
            for bounds in widths {
                let fits = bounds.left() >= px(0.) && bounds.right() <= px(SMALLEST.0);
                assert!(fits, "{name}: the settings at {bounds:?}");
            }
            bench.click("settings-close");
        }
        for id in expected(&bench.model, false).into_keys() {
            let bounds = bench.bounds(id.clone());
            let fits = bounds.left() >= px(0.) && bounds.right() <= px(SMALLEST.0);
            assert!(fits, "{name}: {id} at {bounds:?}");
            let inside = scrolls.iter().any(|start| id.starts_with(start));
            assert!(
                !online || inside || bounds.bottom() <= px(SMALLEST.1),
                "{name}: {id} at {bounds:?}"
            );
        }
        if online {
            let state = bench.cx.debug_bounds("voice-state").unwrap();
            let next = if bench.model.settings.talk == Talk::Voice {
                "voice-mute"
            } else {
                "voice-talk"
            };
            let next = bench.cx.debug_bounds(next).unwrap();
            assert!(state.right() < next.left(), "{name}");
        }
    }
}

#[gpui::test]
fn leaving_shows_that_we_left(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    bench.click("voice-leave");
    assert_eq!(bench.intents(), [Intent::Leave]);
    assert_eq!(bench.says("voice-state"), "Speak to send");
    bench.model = Scene::Connect.model();
    bench.publish();
    assert_eq!(bench.focus(), "connect-address");
    // Without a call there is nothing to hear, so nobody has to answer.
    bench.wait(PATIENCE * 4);
    assert!(bench.nodes().iter().all(|(id, _)| id != "voice-state"));
}

#[gpui::test]
fn the_page_and_not_the_mouse_gets_the_keyboard(cx: &mut TestAppContext) {
    for (scene, first, then) in [
        (Scene::Connect, "connect-address", "connect-name"),
        (Scene::Failed, "connect-address", "connect-name"),
        (Scene::Connecting, "connecting-cancel", "open-settings"),
        // The safe choice comes first.
        (
            Scene::Certificate,
            "certificate-refuse",
            "certificate-trust",
        ),
        (Scene::Kicked, "ended-retry", "ended-change"),
    ] {
        let mut bench = Bench::new(scene, cx);
        assert_eq!(bench.focus(), first);
        bench.cx.simulate_keystrokes("tab");
        assert_eq!(bench.focus(), then);
    }
}

#[gpui::test]
fn somebody_can_connect_with_the_keyboard_alone(cx: &mut TestAppContext) {
    let mut bench = Bench::with(Model::default(), cx);
    bench.cx.simulate_keystrokes("enter");
    let problem = bench.says("connect-problem");
    assert_eq!(problem, "Fill in the address of the server");
    bench.cx.simulate_input("localhost:1234");
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.says("connect-problem"), "Fill in your name");
    bench.cx.simulate_keystrokes("tab");
    bench.cx.simulate_input("Róók 🎧");
    bench.cx.simulate_keystrokes("tab");
    bench.cx.simulate_input("swordfish");
    assert_eq!(bench.intents(), []);
    // No part of the window tells the password to other programs.
    for (id, node) in bench.nodes() {
        assert!(!node.to_string().contains("swordfish"), "{id}");
    }
    assert_eq!(bench.node("connect-name")["value"], "Róók 🎧");
    bench.cx.simulate_keystrokes("enter");
    let server = crate::words::address("localhost:1234").unwrap();
    let login = Login {
        server,
        name: "Róók 🎧".into(),
    };
    let password = |text: &str| Password(text.into());
    assert_eq!(
        bench.intents(),
        [Intent::Connect(login.clone(), password("swordfish"))]
    );
    assert!(bench.nodes().iter().all(|(id, _)| id != "connect-problem"));

    // The window forgets the password, and keeps the rest for another try.
    bench.cx.simulate_keystrokes("enter");
    assert_eq!(bench.intents(), [Intent::Connect(login, password(""))]);
}

#[gpui::test]
fn the_text_field_edits_whole_letters(cx: &mut TestAppContext) {
    let mut bench = Bench::with(Model::default(), cx);
    let text = |bench: &mut Bench| {
        let value = bench.node("connect-address")["value"].clone();
        value.as_str().unwrap_or_default().to_owned()
    };
    bench.cx.simulate_input("ab👩‍🚀c");
    bench.cx.simulate_keystrokes("left backspace");
    assert_eq!(
        text(&mut bench),
        "abc",
        "the picture is one letter of three characters"
    );
    bench.cx.simulate_keystrokes("home delete shift-right");
    bench.cx.simulate_input("X");
    assert_eq!(text(&mut bench), "Xc");
    bench.cx.simulate_keystrokes("ctrl-a ctrl-x");
    assert_eq!(text(&mut bench), "");
    bench.cx.simulate_keystrokes("ctrl-v ctrl-v");
    assert_eq!(text(&mut bench), "XcXc");
    let lines = gpui::ClipboardItem::new_string("one\r\ntwo\0".into());
    bench.cx.write_to_clipboard(lines);
    bench.cx.simulate_keystrokes("ctrl-a ctrl-v");
    assert_eq!(text(&mut bench), "onetwo");
    let long = gpui::ClipboardItem::new_string("é".repeat(5000));
    bench.cx.write_to_clipboard(long);
    bench.cx.simulate_keystrokes("ctrl-a ctrl-v end left");
    assert_eq!(text(&mut bench), "é".repeat(128));

    // A password does not get to the clipboard.
    bench.cx.simulate_keystrokes("tab tab");
    assert_eq!(bench.focus(), "connect-password");
    bench.cx.simulate_input("swordfish");
    let before = bench.cx.read_from_clipboard().and_then(|item| item.text());
    bench.cx.simulate_keystrokes("ctrl-a ctrl-c ctrl-x");
    let after = bench.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(before, after);
}

#[gpui::test]
fn only_the_certificate_that_was_shown_is_trusted(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Certificate, cx);
    let Stage::Certificate { new, .. } = bench.model.stage.clone() else {
        panic!("no certificate");
    };
    bench.cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    assert_eq!(
        bench.intents(),
        [],
        "a key that was down before is no answer"
    );
    bench.click("certificate-trust");
    assert_eq!(bench.intents(), [Intent::TrustCertificate(new)]);
    bench.click("certificate-refuse");
    assert_eq!(bench.intents(), [Intent::RefuseCertificate]);
}

#[gpui::test]
fn without_a_connection_nobody_speaks(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Reconnecting, cx);
    assert_eq!(bench.says("person-1"), "Fennel, State unknown");
    assert_eq!(bench.says("voice-state"), "Nobody hears you: not connected");
    let text = bench.says("notice-reconnecting");
    assert_eq!(text, "The connection was lost. Trying again in 4 s");
    bench.click("notice-reconnecting-act");
    assert_eq!(bench.intents(), [Intent::Retry]);

    let full = Bench::new(Scene::Full, cx).says("notice-reconnecting");
    assert_eq!(full, "The server is full. Trying again in 30 s");
}

#[gpui::test]
fn a_message_does_not_take_the_keyboard_along(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    let notice = Notice::Channel("You may not enter Raid Planning".into());
    bench.model.other_notices = vec![notice.clone()];
    bench.publish();
    bench.cx.simulate_keystrokes("tab tab");
    assert_eq!(bench.focus(), "notice-channel-act");
    bench.cx.simulate_keystrokes("enter");
    bench.cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    assert_eq!(bench.intents(), [Intent::Close(notice)]);
    bench.model.other_notices.clear();
    bench.publish();
    bench.cx.simulate_keystrokes("tab");
    assert_eq!(bench.focus(), "open-settings");
}

#[gpui::test]
fn text_of_the_server_stays_harmless(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    let bad = "gone\r\n\u{202e}away".to_owned();
    let user = bench.model.users.get_mut(&1).unwrap();
    user.name = bad.clone();
    bench.model.server = bad.clone();
    let trouble = Trouble::Other(bad.clone());
    bench.model.other_notices = vec![Notice::Channel(bad.clone()), Notice::Loudspeaker(trouble)];
    bench.publish();
    let odd = |text: &str| text.contains(['\r', '\n', '\u{202e}']);
    for (id, node) in bench.nodes() {
        assert!(!node["label"].as_str().is_some_and(odd), "{id}: {node}");
    }
    let reason = OfflineReason::Kicked {
        by: Some(bad.clone()),
        reason: bad,
        banned: true,
    };
    bench.model.stage = Stage::Ended(Offline {
        reason,
        error: None,
    });
    bench.publish();
    let text = bench.says("ended-reason");
    assert_eq!(
        text,
        "You were banned from the server. By gone  away: \"gone  away\""
    );
}

#[gpui::test]
fn the_settings_say_what_the_worker_says(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    // The whole page is visible.
    bench.resize(1280., 1400.);
    bench.click("open-settings");
    assert_eq!(bench.focus(), "settings-close");
    bench.click("settings-microphone-1");
    bench.click("settings-loudspeaker-2");
    bench.click("settings-mode-key");
    let device = |id: &str| id.to_owned();
    assert_eq!(
        bench.intents(),
        [
            Intent::ShowLevel(true),
            Intent::Microphone(device("1")),
            Intent::Loudspeaker(device("2")),
            Intent::PushToTalk(true),
        ]
    );
    let default = bench.node("settings-microphone-default");
    assert_eq!(default["toggled"], "True");
    assert_eq!(bench.node("settings-mode-key")["toggled"], "False");
    bench.model.settings.talk = Talk::Key(None);
    bench.publish();
    assert_eq!(bench.node("settings-mode-key")["toggled"], "True");
    assert_eq!(bench.says("settings-key"), "Talk key: none");
    assert_eq!(bench.says("voice-state"), "Hold the button to talk");

    bench.click("settings-close");
    assert_eq!(bench.intents(), [Intent::ShowLevel(false)]);
    assert_eq!(bench.focus(), "open-settings");
}

/// How the sound of now counts must never look like others hear it.
#[gpui::test]
fn the_settings_say_how_the_sound_of_now_counts(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    // The whole page is visible.
    bench.resize(1280., 1400.);
    bench.click("open-settings");
    bench.click("settings-noise-high");
    let expected = [
        Intent::ShowLevel(true),
        Intent::Strictness(Strictness::High),
    ];
    assert_eq!(bench.intents(), expected);
    let chosen = |bench: &mut Bench| {
        let id = |it: &Strictness| format!("settings-noise-{}", it.key());
        let is_on = |it: &Strictness| bench.node(&id(it))["toggled"] == "True";
        Strictness::ALL
            .into_iter()
            .filter(is_on)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        chosen(&mut bench),
        [Strictness::Normal],
        "the worker decides"
    );
    bench.model.settings.strictness = Strictness::High;
    bench.publish();
    assert_eq!(chosen(&mut bench), [Strictness::High]);

    let has = |bench: &mut Bench, id: &str| bench.nodes().iter().any(|(known, _)| known == id);
    assert!(
        !has(&mut bench, "settings-noise-now"),
        "nobody measures yet"
    );
    let mut says = |speech, change: &dyn Fn(&mut Voice)| {
        bench.model.settings.speech = Some(speech);
        change(bench.model.voice.as_mut().unwrap());
        bench.publish();
        bench.says("settings-noise-now")
    };
    assert_eq!(says(true, &|_| ()), "Now: counts as speech");
    assert_eq!(says(false, &|_| ()), "Now: counts as noise");
    let mute = |voice: &mut Voice| (voice.silent, voice.muted) = (true, true);
    assert_eq!(
        says(true, &mute),
        "Now: counts as speech. Nobody hears you."
    );
    assert_eq!(
        says(false, &mute),
        "Now: counts as noise. Nobody hears you."
    );
    assert_eq!(bench.says("voice-state"), "You are muted");
    bench.model.voice = None;
    bench.publish();
    let says = bench.says("settings-noise-now");
    assert_eq!(says, "Now: counts as noise. Nobody hears you.");

    // With a key it does nothing, so it is not there.
    bench.model.settings.talk = Talk::Key(None);
    bench.publish();
    for id in ["settings-noise", "settings-noise-now"] {
        assert!(!has(&mut bench, id), "{id}");
    }
}

/// People turn this on for what it can do, so the page may not promise more.
#[gpui::test]
fn the_choice_for_steady_noise_says_what_it_does_not_do(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    bench.resize(1280., 1400.);
    bench.click("open-settings");
    bench.intents();
    let on = |bench: &mut Bench| {
        let ids = ["settings-steady-keep", "settings-steady-soften"];
        ids.map(|id| bench.node(id)["toggled"] == "True")
    };
    assert_eq!(on(&mut bench), [true, false], "off at first");
    bench.click("settings-steady-soften");
    assert_eq!(bench.intents(), [Intent::SuppressNoise(true)]);
    assert_eq!(on(&mut bench), [true, false], "the worker decides");
    bench.model.settings.suppresses_noise = true;
    bench.publish();
    assert_eq!(on(&mut bench), [false, true]);
    // With the keyboard alone.
    bench.go_to("settings-steady-keep");
    bench.cx.simulate_event(key_down("space", false));
    bench.cx.simulate_event(key_up("space"));
    assert_eq!(bench.intents(), [Intent::SuppressNoise(false)]);

    let text = bench.says("settings-steady-note");
    for part in [
        "such as a fan",
        "Clicks of keys and buttons stay",
        "0.01 seconds later",
        "or after 2 seconds",
    ] {
        assert!(text.contains(part), "{text}");
    }
    // With a key nothing is broken off, so it says nothing about that.
    bench.model.settings.talk = Talk::Key(None);
    bench.publish();
    let text = bench.says("settings-steady-note");
    assert!(text.ends_with("the next time you speak."), "{text}");
}

/// A key that nobody listens to must not look like one that works.
#[gpui::test]
fn without_ears_for_keys_there_is_only_the_button(cx: &mut TestAppContext) {
    let mut model = Scene::Key.model();
    (model.settings.talk, model.settings.kind) = (Talk::Key(None), None);
    model.settings.hears_keys = false;
    let mut bench = Bench::with(model, cx);
    assert_eq!(bench.says("voice-state"), "Hold the button to talk");
    bench.click("open-settings");
    check_parts(&mut bench, "without keys", true);
}

#[gpui::test]
fn a_page_follows_the_keyboard(cx: &mut TestAppContext) {
    let mut model = Scene::Key.model();
    let device = model.settings.microphones[1].clone();
    let numbered = |number: u32| crate::model::Device {
        id: number.to_string(),
        ..device.clone()
    };
    model.settings.microphones = (0..12).map(numbered).collect();
    let mut bench = Bench::with(model, cx);
    bench.resize(SMALLEST.0, SMALLEST.1);
    bench.click("open-settings");
    let seen = |bench: &mut Bench, id: &'static str| {
        let bar = bench.cx.debug_bounds("voice-state").unwrap();
        let part = bench.cx.debug_bounds(id).unwrap();
        part.top() > px(44.) && part.bottom() < bar.top()
    };
    assert!(seen(&mut bench, "settings-microphone-0"));
    assert!(!seen(&mut bench, "settings-key"));

    let mut stops = 0;
    while bench.focus() != "settings-key" {
        bench.cx.simulate_keystrokes("tab");
        bench.wait(LOOK);
        stops += 1;
        assert!(stops < 40, "Tab does not get to the talk key");
    }
    assert_eq!(stops, 12 + 2 + 3 + 2 + 1);
    assert!(seen(&mut bench, "settings-key"));
    assert!(!seen(&mut bench, "settings-microphone-0"));
    for _ in 0..stops {
        bench.cx.simulate_keystrokes("shift-tab");
        bench.wait(LOOK);
    }
    assert_eq!(bench.focus(), "settings-close");
    assert!(seen(&mut bench, "settings-close"));

    // The next page starts at the top.
    bench
        .cx
        .simulate_keystrokes("shift-tab shift-tab shift-tab");
    bench.click("settings-close");
    bench.click("open-settings");
    assert!(seen(&mut bench, "settings-close"));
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

fn mouse_up(position: gpui::Point<gpui::Pixels>) -> MouseUpEvent {
    MouseUpEvent {
        button: MouseButton::Left,
        position,
        click_count: 1,
        ..MouseUpEvent::default()
    }
}

/// Presses on a part, lets the worker change something, and lets go at the same place.
fn click_around(
    bench: &mut Bench,
    id: &'static str,
    change: impl FnOnce(&mut Model),
) -> Vec<Intent> {
    let place = bench.middle(id);
    bench.cx.simulate_event(mouse_down(place));
    change(&mut bench.model);
    bench.publish();
    bench.cx.simulate_event(mouse_up(place));
    bench.intents()
}

#[gpui::test]
fn a_click_counts_only_for_what_it_started_on(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Ready, cx);
    bench.click("open-settings");
    assert_eq!(bench.intents(), [Intent::ShowLevel(true)]);
    let desk = "settings-microphone-1";
    let same = click_around(&mut bench, desk, |_| {});
    assert_eq!(same, [Intent::Microphone("1".into())]);
    // The server gave the session to somebody else.
    bench.click("settings-close");
    bench.click("person-1-sound");
    bench.intents();
    let other = click_around(&mut bench, "person-1-mute", |model| {
        model.users.get_mut(&1).unwrap().hash = None;
    });
    assert_eq!(other, []);
    bench.click("open-settings");
    bench.intents();
    // The desk microphone is unplugged, and the headset takes its place.
    let gone = click_around(&mut bench, desk, |model| {
        model.settings.microphones.remove(1);
    });
    assert_eq!(gone, []);

    let mut bench = Bench::new(Scene::Connect, cx);
    let first = "connect-recent-Rook@voice.example.com";
    let turned = click_around(&mut bench, first, |model| model.recent.reverse());
    assert_eq!(turned, []);
    let same = click_around(&mut bench, first, |_| {});
    assert_eq!(same, [Intent::Again(bench.model.recent[1].clone())]);

    let mut bench = Bench::new(Scene::Certificate, cx);
    let trust = "certificate-trust";
    let third = brmble_client::Fingerprint([9; 32]);
    let other = click_around(&mut bench, trust, |model| {
        if let Stage::Certificate { new, .. } = &mut model.stage {
            *new = third;
        }
    });
    assert_eq!(other, [], "nobody saw that one");
    let same = click_around(&mut bench, trust, |_| {});
    assert_eq!(same, [Intent::TrustCertificate(third)]);

    let mut bench = Bench::new(Scene::Notices, cx);
    let refused = |text: &str| Notice::Channel(text.into());
    let newer = click_around(&mut bench, "notice-channel-act", |model| {
        *model.other_notices.last_mut().unwrap() = refused("You may not enter Lobby");
    });
    assert_eq!(newer, []);
    let same = click_around(&mut bench, "notice-channel-act", |_| {});
    assert_eq!(same, [Intent::Close(refused("You may not enter Lobby"))]);
}

fn typed_password(bench: &mut Bench) -> String {
    let view = bench.view.clone();
    view.read_with(bench.cx, |view, cx| {
        view.password.read(cx).text().to_owned()
    })
}

fn type_password(bench: &mut Bench) {
    bench.click("connect-password");
    bench.cx.simulate_input("swordfish");
    assert_eq!(typed_password(bench), "swordfish");
}

#[gpui::test]
fn a_password_does_not_wait_for_another_server(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Connect, cx);
    type_password(&mut bench);
    bench.click("connect-recent-Rook the tester@127.0.0.1:50000");
    let again = Intent::Again(bench.model.recent[1].clone());
    assert_eq!(bench.intents(), [again]);
    assert_eq!(typed_password(&mut bench), "", "a server from the list");

    type_password(&mut bench);
    bench.click("open-settings");
    bench.click("settings-close");
    assert_eq!(typed_password(&mut bench), "", "the settings");
    bench.intents();

    type_password(&mut bench);
    let connect = bench.model.clone();
    bench.model = Scene::Ready.model();
    bench.publish();
    bench.model = connect;
    bench.publish();
    assert_eq!(typed_password(&mut bench), "", "a connection");

    type_password(&mut bench);
    bench.click("connect-name");
    bench.cx.simulate_input("x");
    assert_eq!(typed_password(&mut bench), "swordfish", "another name");
    bench.click("connect-address");
    let same = gpui::ClipboardItem::new_string("voice.example.com:64738".into());
    bench.cx.write_to_clipboard(same);
    bench.cx.simulate_keystrokes("ctrl-a ctrl-v home end");
    let kept = typed_password(&mut bench);
    assert_eq!(kept, "swordfish", "the same server, written in full");
    bench.cx.simulate_keystrokes("backspace");
    assert_eq!(typed_password(&mut bench), "", "another address");
}

#[gpui::test]
fn somebody_can_start_with_the_password(cx: &mut TestAppContext) {
    let mut bench = Bench::with(Model::default(), cx);
    type_password(&mut bench);
    bench.click("connect-address");
    bench.cx.simulate_input("localhost");
    bench.click("connect-name");
    bench.cx.simulate_input("Rook");
    bench.cx.simulate_keystrokes("enter");
    let login = Login {
        server: words::address("localhost").unwrap(),
        name: "Rook".into(),
    };
    let password = Password("swordfish".into());
    assert_eq!(bench.intents(), [Intent::Connect(login, password)]);
}

#[gpui::test]
fn no_message_promises_silence_without_signs_of_life(cx: &mut TestAppContext) {
    for (name, scene) in Scene::ALL {
        let mut bench = Bench::new(scene, cx);
        if Page::from(&bench.model.stage) != Page::Main {
            continue;
        }
        bench.publish();
        let promise = |(_, node): &(String, Value)| {
            let text = node["label"].as_str().unwrap_or_default();
            [
                "obody hears",
                "only silence",
                "connection was lost",
                "server is full",
            ]
            .iter()
            .any(|words| text.contains(words))
        };
        if [Scene::NoMicrophone, Scene::Reconnecting, Scene::Notices].contains(&scene) {
            assert!(bench.nodes().iter().any(promise), "{name}: nothing to test");
        }
        bench.wait(PATIENCE + LOOK);
        assert_eq!(
            bench.says("voice-state"),
            "State unknown. Others may hear you",
            "{name}"
        );
        let found = bench.nodes().into_iter().find(promise);
        assert_eq!(found, None, "{name}");
    }
}

#[gpui::test]
fn a_message_stays_while_the_worker_lives(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Reconnecting, cx);
    // Without a voice, as long as there is no engine.
    bench.model.voice = None;
    for _ in 0..10 {
        bench.publish();
        bench.wait(LOOK);
    }
    bench.resize(1200., 800.);
    let text = bench.says("notice-reconnecting");
    assert_eq!(text, "The connection was lost. Trying again in 4 s");
}

#[gpui::test]
fn a_long_message_leaves_room_for_the_rest(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Key, cx);
    bench.resize(SMALLEST.0, SMALLEST.1);
    let long = "Read the rules of this server first. ".repeat(10_000);
    let refused = Notice::Channel(long.clone());
    bench.model.other_notices = vec![refused.clone(), Notice::Storage(long.clone())];
    bench.publish();
    for id in ["notice-channel", "notice-storage"] {
        let height = bench.bounds(id.into()).size.height;
        assert!(height <= px(100.), "{id}: {height:?}");
        assert!(bench.says(id).chars().count() <= SHORT + 1);
    }
    let bar = bench.bounds("voice-talk".into());
    assert!(bar.bottom() <= px(SMALLEST.1));
    assert!(bench.bounds("person-1".into()).bottom() < bar.top());

    fn at_the_end(bench: &mut Bench, id: &str) -> bool {
        let view = bench.view.clone();
        view.read_with(bench.cx, |view, _| view.texts.is_at_the_end(id))
    }
    let text = "notice-channel-text";
    bench.go_to(text);
    assert!(!at_the_end(&mut bench, text));
    bench.cx.simulate_keystrokes("end");
    assert!(at_the_end(&mut bench, text));
    bench.cx.simulate_keystrokes("up");
    assert!(!at_the_end(&mut bench, text));
    bench.cx.simulate_keystrokes("pagedown");
    assert!(at_the_end(&mut bench, text));
    bench.click("notice-channel-act");
    assert_eq!(bench.intents(), [Intent::Close(refused)]);

    let reason = OfflineReason::Kicked {
        by: Some(long.clone()),
        reason: long,
        banned: false,
    };
    bench.model.other_notices.clear();
    bench.model.stage = Stage::Ended(Offline {
        reason,
        error: None,
    });
    bench.publish();
    let button = bench.bounds("ended-retry".into());
    assert!(button.bottom() <= px(SMALLEST.1), "{button:?}");
    bench.go_to("ended-reason-text");
    bench.cx.simulate_keystrokes("end");
    assert!(at_the_end(&mut bench, "ended-reason-text"));
}

#[gpui::test]
fn the_question_about_the_old_account_gets_one_answer(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::OldAccount, cx);
    assert_eq!(bench.focus(), "old-account-take");
    bench.click("old-account-new");
    assert_eq!(bench.intents(), [Intent::OldAccount(false)]);
    bench.click("old-account-take");
    assert_eq!(bench.intents(), [Intent::OldAccount(true)]);
    let problem = "The certificate cannot be read. ".repeat(20);
    bench.model.stage = Stage::OldAccount(Some(problem.trim().into()));
    bench.publish();
    check_parts(&mut bench, "problem", false);
}

#[gpui::test]
fn an_account_is_only_chosen_on_purpose(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Account, cx);
    assert_eq!(bench.focus(), "account-cancel");
    bench.cx.simulate_keystrokes("enter");
    bench.cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    assert_eq!(bench.intents(), [Intent::Cancel]);
    bench.click("account-2");
    assert_eq!(bench.intents(), [Intent::UseAccount("2".into())]);
}

#[gpui::test]
fn a_program_that_does_not_start_only_says_why(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Twice, cx);
    assert_eq!(bench.focus(), "refused-close");
    let reason = "read-only filesystem or storage medium".to_owned();
    bench.model.stage = Stage::Refused(Refusal::Folder(reason));
    bench.publish();
    check_parts(&mut bench, "folder", false);
    assert_eq!(bench.intents(), []);
}

#[gpui::test]
fn the_fields_are_filled_in_when_the_settings_are_there(cx: &mut TestAppContext) {
    let model = Model {
        stage: Stage::Starting,
        ..Model::default()
    };
    let mut bench = Bench::with(model, cx);
    let text = |bench: &mut Bench, field: fn(&View) -> &Entity<Field>| {
        let view = bench.view.clone();
        bench
            .cx
            .update(|_, cx| field(view.read(cx)).read(cx).text().to_owned())
    };
    assert_eq!(text(&mut bench, |view| &view.address), "");
    bench.model = Scene::Connect.model();
    bench.publish();
    assert_eq!(text(&mut bench, |view| &view.address), "voice.example.com");
    assert_eq!(text(&mut bench, |view| &view.name), "Rook");
    assert_eq!(bench.focus(), "connect-address");

    // What somebody typed stays.
    bench.view.clone().update(bench.cx, |view, cx| {
        view.address
            .update(cx, |field, cx| field.set("localhost", cx));
    });
    bench.model.stage = Stage::Connecting(bench.model.recent[0].server.clone());
    bench.publish();
    bench.model.stage = Stage::Connect;
    bench.publish();
    assert_eq!(text(&mut bench, |view| &view.address), "localhost");
}

#[gpui::test]
fn without_a_list_of_devices_there_is_nothing_to_choose(cx: &mut TestAppContext) {
    let mut bench = Bench::new(Scene::Connect, cx);
    bench.model.settings.microphones.clear();
    bench.model.settings.loudspeakers.clear();
    bench.publish();
    bench.click("open-settings");
    check_parts(&mut bench, "no devices", true);
}
