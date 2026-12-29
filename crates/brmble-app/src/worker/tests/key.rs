//! The talk key of the program, on an imagined keyboard. **Nothing here may ever open the real one.**

use brmble_client::talk_key::{Button, Key, KeyKind, Listen, Listener, Why};

use super::hang::WORKS;
use super::sound::{Friend, wait_until};
use super::*;
use crate::key::KeyTrouble;

const ESC: u16 = 0x01;
const SPACE: u16 = 0x39;
const F8: u16 = 0x42;
const F13: u16 = 0x64;

fn key(code: u16) -> Key {
    Key::parse(&format!("key:{code:04x}")).unwrap()
}

fn name(code: u16) -> String {
    key(code).name()
}

fn hold(code: u16) -> VoiceState {
    VoiceState::HoldKey(Some(name(code)))
}

impl Desk {
    fn wait_until_it_listens(&self, to: Option<Listen>) {
        let start = Instant::now();
        while self.keyboard.listens_to() != to {
            assert!(start.elapsed() < SOON, "it does not listen to {to:?}");
            thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Program {
    fn start_to_choose(&mut self) {
        self.send(Intent::ChooseKey(true));
        self.wait("choice", |model| model.settings.choice == Choice::Waiting);
        self.desk.clone().wait_until_it_listens(Some(Listen::Any));
    }

    /// The key is still down after this.
    fn choose(&mut self, code: u16) -> Arc<Model> {
        self.start_to_choose();
        self.desk.keyboard.down(code);
        self.wait("key", |model| model.settings.choice == Choice::Taken)
    }

    /// The user presses his talk key as soon as the bar promises it, and the microphone opens. That has
    /// to work the first time.
    fn talk(&mut self, code: u16) -> Arc<Model> {
        self.wait_for_voice(hold(code));
        self.desk.keyboard.down(code);
        self.wait_for_voice(VoiceState::Sending)
    }

    /// With push-to-talk, on a server where somebody listens, and with a user who speaks all the time.
    fn talk_with(&mut self, server: &FakeServer, code: u16) -> u32 {
        self.choose(code);
        self.desk.keyboard.up(code);
        self.send(Intent::PushToTalk(true));
        self.connect(&place(server.address()), "");
        self.wait_for(Stage::Online);
        let me = self.wait_for_voice(hold(code)).me;
        self.desk.speak();
        me
    }
}

/// A server with somebody who can hear the program.
fn room() -> (FakeServer, Friend) {
    let server = FakeServer::start("").unwrap();
    let ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
    (server, ben)
}

fn kept_key(data: &Folder) -> serde_json::Value {
    let settings = fs::read_to_string(data.0.join("settings.json")).unwrap();
    let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
    settings["key"].clone()
}

fn trouble(model: &Model) -> Option<KeyTrouble> {
    model.other_notices.iter().find_map(|notice| match notice {
        Notice::TalkKey(trouble) => Some(trouble.clone()),
        _ => None,
    })
}

fn closed(model: &Model) -> Option<Why> {
    model.voice.as_ref().and_then(|voice| voice.closed)
}

/// Only the program itself may ask for the real keyboard, and not if it has the driver. The window test has
/// the driver (`required-features` in `Cargo.toml`), and all other tests get [`Imagined`] from [`Desk`].
///
/// `clippy.toml` of this crate forbids the function itself, whatever name somebody gives it. So this only looks
/// after the one exception. It does not stop a test that nobody ran clippy for.
#[test]
fn only_the_program_has_leave_to_ask_for_the_real_keyboard() {
    fn sources(folder: &Path, found: &mut Vec<(PathBuf, String)>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|kind| kind == "rs") {
                let text = fs::read_to_string(&path).unwrap();
                found.push((path, text));
            }
        }
    }
    let home = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for folder in ["src", "tests"] {
        sources(&home.join(folder), &mut found);
    }
    // In two pieces, or this file has it too.
    let real = ["disallowed", "_methods"].concat();
    let rules = fs::read_to_string(home.join("clippy.toml")).unwrap();
    assert!(rules.contains("path = \"brmble_client::talk_key::keyboard\""));
    let has_it = |(_, text): &&(PathBuf, String)| text.contains(&real);
    let users: Vec<_> = found.iter().filter(has_it).collect();
    let [(path, text)] = users[..] else {
        panic!(
            "only the program itself: {:?}",
            users.iter().map(|user| &user.0)
        );
    };
    assert_eq!(path, &home.join("src").join("main.rs"));
    let lines: Vec<_> = text.lines().map(str::trim).collect();
    let at: Vec<_> = (0..lines.len())
        .filter(|line| lines[*line].contains(&real))
        .collect();
    assert_eq!(at.len(), 1, "{at:?}");
    assert_eq!(lines[at[0] - 1], r#"#[cfg(not(feature = "driver"))]"#);

    let manifest = fs::read_to_string(home.join("Cargo.toml")).unwrap();
    let manifest: String = manifest
        .lines()
        .map(|line| line.trim().to_owned() + "\n")
        .collect();
    let window = "[[test]]\nname = \"window\"\nrequired-features = [\"driver\"]\n";
    assert!(manifest.contains(window), "the window test has the driver");
}

/// Not even a thread for it exists.
#[test]
fn nobody_listens_before_the_user_has_chosen_a_key() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let model = program.enter(&server);
    assert!(model.settings.hears_keys);
    program.send(Intent::PushToTalk(true));
    program.wait_for_voice(VoiceState::HoldKey(None));
    program.send(Intent::Press);
    program.send(Intent::TryKey);
    program.send(Intent::Release);
    program.send(Intent::ChooseKey(false));
    program.send(Intent::Mute(true));
    program.settle();
    assert_eq!(
        (desk.keyboard.opened(), desk.keyboard.listens_to()),
        (0, None)
    );
    program.close();
}

#[test]
fn the_key_opens_the_microphone_also_after_a_new_start() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let me = program.talk_with(&server, F8);
    sound::assert_silent(&server, me);
    for _ in 0..2 {
        program.talk(F8);
        desk.keyboard.up(F8);
        program.wait_for_voice(hold(F8));
        sound::assert_silent(&server, me);
    }
    assert!(!sound::voice(&server, me).is_empty());
    program.close();
    assert_eq!(kept_key(&data), "key:0042");
    assert_eq!(desk.keyboard.listens_to(), None);

    let mut program = Program::on(&desk, &data);
    let before = desk.keyboard.opened();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(desk.keyboard.opened(), before, "without a call");
    program.connect(&place(server.address()), "");
    let model = program.wait_for_voice(hold(F8));
    assert_eq!(model.settings.talk, Talk::Key(Some(name(F8))));
    program.talk(F8);
    // Muted, nobody listens.
    program.send(Intent::Mute(true));
    program.wait_for_voice(VoiceState::Muted);
    desk.wait_until_it_listens(None);
    program.close();
}

#[test]
fn a_letter_does_not_open_the_microphone_while_the_user_writes() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let me = program.talk_with(&server, SPACE);
    program.front.writes(true);
    for _ in 0..5 {
        desk.keyboard.down(SPACE);
        thread::sleep(Duration::from_millis(50));
        desk.keyboard.up(SPACE);
    }
    sound::assert_silent(&server, me);
    assert_eq!(sound::voice(&server, me).len(), 0, "not one packet");
    program.front.writes(false);
    program.talk(SPACE);
    program.close();
}

#[test]
fn a_button_of_the_mouse_opens_the_microphone_also_after_a_new_start() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let me = program.talk_with(&server, F8);
    let back = Key::from(Button::Back);
    let ready = || VoiceState::HoldKey(Some(back.name()));
    program.start_to_choose();
    desk.keyboard.click(Button::Back);
    let model = program.wait("button", |model| model.settings.choice == Choice::Taken);
    assert_eq!(model.settings.talk, Talk::Key(Some(back.name())));
    assert_eq!(model.settings.kind, Some(KeyKind::Button));
    // It is still down since the choice, and that does not count.
    program.wait_for_voice(VoiceState::LetGo(back.name()));
    sound::assert_silent(&server, me);
    desk.keyboard.unclick();
    for start in 0..2 {
        program.wait_for_voice(ready());
        desk.wait_until_it_listens(Some(Listen::To(back)));
        // The key from before and another button do nothing.
        desk.keyboard.down(F8);
        desk.keyboard.click(Button::Forward);
        thread::sleep(Duration::from_millis(100));
        if start == 0 {
            sound::assert_silent(&server, me);
        }
        desk.keyboard.unclick();
        desk.keyboard.click(Button::Back);
        program.wait_for_voice(VoiceState::Sending);
        desk.keyboard.unclick();
        program.wait_for_voice(ready());
        program.close();
        assert_eq!(kept_key(&data), "mouse:4");
        if start == 0 {
            program = Program::on(&desk, &data);
            program.connect(&place(server.address()), "");
        } else {
            return;
        }
    }
}

/// While the user speaks without a key, the one that he has is not read either.
#[test]
fn with_voice_activation_nobody_listens() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    program.talk_with(&server, F8);
    program.send(Intent::PushToTalk(false));
    program.wait_for_voice(VoiceState::Sending);
    desk.wait_until_it_listens(None);
    // A choice that still goes on would listen without anybody who sees it.
    program.send(Intent::PushToTalk(true));
    program.start_to_choose();
    program.send(Intent::PushToTalk(false));
    let model = program.wait("end", |model| model.settings.choice == Choice::None);
    assert_eq!(trouble(&model), None);
    desk.wait_until_it_listens(None);
    program.close();
}

#[test]
fn each_end_of_the_choice_keeps_the_old_key() {
    let data = Folder::new();
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    program.send(Intent::PushToTalk(true));
    program.choose(F8);
    desk.keyboard.up(F8);
    let ends = |program: &mut Program, why: Unchosen| {
        let end = Choice::Unchanged(why);
        let model = program.wait("end", |model| model.settings.choice == end);
        assert_eq!(model.settings.talk, Talk::Key(Some(name(F8))));
        assert_eq!(program.desk.keyboard.listens_to(), None);
    };
    program.start_to_choose();
    desk.keyboard.down(ESC);
    ends(&mut program, Unchosen::Cancelled);

    program.start_to_choose();
    desk.keyboard.leave_window(true);
    ends(&mut program, Unchosen::FocusLost);
    desk.keyboard.leave_window(false);

    desk.keyboard.break_down(Some("no keyboard"));
    program.send(Intent::ChooseKey(true));
    ends(&mut program, Unchosen::Failed("no keyboard".into()));
    desk.keyboard.break_down(None);

    // The user takes it back, and what he presses then is no key.
    program.start_to_choose();
    program.send(Intent::ChooseKey(false));
    program.wait("end", |model| model.settings.choice == Choice::None);
    desk.keyboard.down(F13);

    // This is the real time of the client.
    program.start_to_choose();
    let start = Instant::now();
    ends(&mut program, Unchosen::TimeOver);
    let time = start.elapsed();
    assert!(time > Duration::from_secs(9), "{time:?}");
    program.close();
    assert_eq!(kept_key(&data), "key:0042");
}

/// Also when it starts in the middle of a word: that ends without a message, because the user did it.
#[test]
fn while_the_user_chooses_the_old_key_does_nothing() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let me = program.talk_with(&server, F8);
    program.talk(F8);
    program.start_to_choose();
    desk.keyboard.up(F8);
    let model = program.wait("end of the hold", |model| {
        !model.voice.as_ref().unwrap().sending
    });
    assert_eq!(closed(&model), None);
    sound::assert_silent(&server, me);

    // Space is a key like the others. It is still down, so it does not open the microphone.
    desk.keyboard.down(SPACE);
    let model = program.wait_for_voice(VoiceState::LetGo(name(SPACE)));
    assert_eq!(model.settings.choice, Choice::Taken);
    assert_eq!(closed(&model), None);
    sound::assert_silent(&server, me);
    desk.keyboard.up(SPACE);
    program.wait_for_voice(hold(SPACE));
    desk.keyboard.down(F8);
    thread::sleep(Duration::from_millis(100));
    sound::assert_silent(&server, me);
    program.talk(SPACE);
    program.close();
}

/// The call starts, and later it ends, while the user still thinks about a key.
#[test]
fn a_choice_can_be_longer_than_a_call() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    program.send(Intent::PushToTalk(true));
    program.start_to_choose();
    program.connect(&place(server.address()), "");
    program.wait_for(Stage::Online);
    program.wait_for_voice(VoiceState::HoldKey(None));
    desk.keyboard.down(F8);
    program.wait_for_voice(VoiceState::LetGo(name(F8)));
    desk.keyboard.up(F8);
    program.wait_for_voice(hold(F8));

    program.start_to_choose();
    program.send(Intent::Leave);
    program.wait_for(Stage::Connect);
    desk.keyboard.down(F13);
    let new = Talk::Key(Some(name(F13)));
    program.wait("new key", |model| model.settings.talk == new);
    desk.wait_until_it_listens(None);

    // The program ends in the middle of one.
    program.start_to_choose();
    let start = Instant::now();
    program.close();
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(desk.keyboard.listens_to(), None);
}

#[test]
fn the_user_can_take_the_key_away() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let me = program.talk_with(&server, F8);
    program.send(Intent::RemoveKey);
    let model = program.wait_for_voice(VoiceState::HoldKey(None));
    assert_eq!(model.settings.kind, None);
    desk.wait_until_it_listens(None);
    desk.keyboard.down(F8);
    sound::assert_silent(&server, me);
    program.close();
    assert_eq!(kept_key(&data), serde_json::Value::Null);
}

/// A call with the key F8, and a user who chooses another one. Then the worker stands still, and
/// `meanwhile` happens. The choice itself goes on: it has a thread of its own.
fn while_the_worker_stands_still(
    meanwhile: impl FnOnce(&mut Program),
    after: impl FnOnce(&mut Program),
) -> serde_json::Value {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    program.talk_with(&server, F8);
    program.start_to_choose();
    let hang = desk.computer.hang(WORKS);
    program.send(Intent::Press);
    hang.wait();
    meanwhile(&mut program);
    program.send(Intent::Release);
    drop(hang);
    // Until the button is up for the call too, or that would end the next hold of the key.
    sound::wait_until("an answer to everything", || {
        program.model();
        program.front.is_handled()
    });
    after(&mut program);
    program.close();
    kept_key(&data)
}

impl Desk {
    /// The user presses this key, and the choice has it. The worker does not know that yet.
    fn choose_unnoticed(&self, code: u16) {
        self.keyboard.down(code);
        self.wait_until_it_listens(None);
    }
}

/// Whoever says "Done" or leaves the window is sure that nobody reads his keys any more, whatever the worker
/// does.
#[test]
fn nobody_listens_after_the_end_of_the_choice() {
    for end in [
        Intent::ChooseKey(false),
        Intent::LeaveChoice,
        Intent::RemoveKey,
        Intent::PushToTalk(false),
    ] {
        let meanwhile = |program: &mut Program| {
            let desk = program.desk.clone();
            assert_eq!(desk.keyboard.listens_to(), Some(Listen::Any));
            let start = Instant::now();
            program.send(end);
            desk.wait_until_it_listens(None);
            // The choice itself ends after ten seconds.
            assert!(start.elapsed() < Duration::from_secs(5));
        };
        while_the_worker_stands_still(meanwhile, |program| {
            let is_over = |model: &Model| model.settings.choice != Choice::Waiting;
            program.wait("end", is_over);
        });
    }
}

/// "Done", and then the first letter of a message to somebody.
#[test]
fn a_key_after_the_end_of_the_choice_is_no_talk_key() {
    let meanwhile = |program: &mut Program| {
        program.send(Intent::ChooseKey(false));
        program.desk.clone().choose_unnoticed(F13);
    };
    let kept = while_the_worker_stands_still(meanwhile, |program| {
        let model = program.wait("end", |model| model.settings.choice == Choice::None);
        assert_eq!(model.settings.talk, Talk::Key(Some(name(F8))));
        // The call has it too.
        let desk = program.desk.clone();
        desk.wait_until_it_listens(Some(Listen::To(key(F8))));
        program.wait_for_voice(hold(F8));
        program.talk(F8);
    });
    assert_eq!(kept, "key:0042");
}

/// The key belongs to the choice that ended, and not to the next one.
#[test]
fn an_old_end_does_not_stop_the_next_choice() {
    let meanwhile = |program: &mut Program| {
        program.send(Intent::ChooseKey(false));
        program.desk.clone().choose_unnoticed(F13);
        program.send(Intent::ChooseKey(true));
    };
    let kept = while_the_worker_stands_still(meanwhile, |program| {
        let desk = program.desk.clone();
        desk.wait_until_it_listens(Some(Listen::Any));
        let model = program.wait("choice", |model| model.settings.choice == Choice::Waiting);
        assert_eq!(model.settings.talk, Talk::Key(Some(name(F8))));
        desk.keyboard.down(SPACE);
        let model = program.wait("key", |model| model.settings.choice == Choice::Taken);
        assert_eq!(model.settings.talk, Talk::Key(Some(name(SPACE))));
    });
    assert_eq!(kept, "key:0039");
}

/// Whichever of the two came first, the user wants no key.
#[test]
fn a_key_that_is_removed_during_a_choice_is_gone() {
    for removes_first in [true, false] {
        let meanwhile = |program: &mut Program| {
            let desk = program.desk.clone();
            if removes_first {
                program.send(Intent::RemoveKey);
            }
            desk.choose_unnoticed(F13);
            if !removes_first {
                program.send(Intent::RemoveKey);
            }
        };
        let kept = while_the_worker_stands_still(meanwhile, |program| {
            let model = program.wait("no key", |model| {
                model.settings.talk == Talk::Key(None) && model.settings.choice == Choice::None
            });
            assert_eq!(model.settings.kind, None);
            program.wait_for_voice(VoiceState::HoldKey(None));
            thread::sleep(Duration::from_millis(100));
            assert_eq!(program.desk.keyboard.listens_to(), None);
        });
        assert_eq!(kept, serde_json::Value::Null, "{removes_first}");
    }
}

#[test]
fn a_hold_that_ends_by_itself_says_why() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let me = program.talk_with(&server, F8);
    program.talk(F8);
    desk.keyboard.end(Why::Session);
    let model = program.wait_for_voice(VoiceState::LetGo(name(F8)));
    assert_eq!(closed(&model), Some(Why::Session));
    sound::assert_silent(&server, me);
    desk.keyboard.up(F8);
    let model = program.wait_for_voice(hold(F8));
    assert_eq!(closed(&model), Some(Why::Session));
    let model = program.talk(F8);
    assert_eq!(closed(&model), None);
    desk.keyboard.up(F8);
    let model = program.wait_for_voice(hold(F8));
    assert_eq!(closed(&model), None);
    program.close();
}

/// Whichever is let go first ends both. If that is the button, the key has to go up before it counts again,
/// and the window says so.
#[test]
fn the_button_in_the_window_works_next_to_the_key() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let me = program.talk_with(&server, F8);
    program.send(Intent::Press);
    program.wait_for_voice(VoiceState::Sending);
    program.send(Intent::Release);
    program.wait_for_voice(hold(F8));

    program.talk(F8);
    program.send(Intent::Press);
    program.send(Intent::Release);
    let model = program.wait_for_voice(VoiceState::LetGo(name(F8)));
    assert_eq!(closed(&model), None, "the user let go");
    sound::assert_silent(&server, me);
    desk.keyboard.up(F8);
    program.wait_for_voice(hold(F8));
    program.close();
}

#[test]
fn a_keyboard_that_does_not_open_is_told_and_tried_again() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    program.choose(F8);
    desk.keyboard.up(F8);
    desk.keyboard.break_down(Some("no keyboard"));
    program.send(Intent::PushToTalk(true));
    program.connect(&place(server.address()), "");
    let model = program.wait("message", |model| trouble(model).is_some());
    let broken = KeyTrouble::Broken("no keyboard".into());
    assert_eq!(trouble(&model), Some(broken.clone()));
    // The thread that sends has nothing to do with it, and can open later than the message comes.
    let model = program.wait_for_voice(VoiceState::HoldKey(None));
    let state = model.voice_state(true);
    assert_eq!(state, Some(VoiceState::HoldKey(None)), "the button works");

    // It goes away with the click, and comes back as long as it is true.
    program.send(Intent::TryKey);
    program.wait("end of the message", |model| trouble(model).is_none());
    program.wait("message", |model| trouble(model) == Some(broken.clone()));
    desk.keyboard.break_down(None);
    program.send(Intent::TryKey);
    let model = program.wait_for_voice(hold(F8));
    assert_eq!(trouble(&model), None);
    program.close();
}

/// Nobody needs the keys, and they still come. The user has to know that, whatever he does now.
#[test]
fn a_keyboard_that_does_not_stop_is_told() {
    let (data, (server, _ben)) = (Folder::new(), room());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    program.talk_with(&server, F8);
    desk.keyboard.refuse_to_stop(true);
    program.send(Intent::PushToTalk(false));
    let stuck = Some(KeyTrouble::Stuck);
    program.wait("message", |model| trouble(model) == stuck);
    desk.keyboard.refuse_to_stop(false);
    program.wait("end of the message", |model| trouble(model).is_none());
    assert_eq!(desk.keyboard.listens_to(), None);
    program.close();
}

/// Such as the left button of the mouse, or the name of a key in the settings of an older version.
#[test]
fn a_key_that_is_none_is_forgotten_and_told_once() {
    for old in ["Mouse 4", "mouse:1", "F13", "key:0001", ""] {
        let data = Folder::new();
        let settings = json!({"key": old, "push_to_talk": true}).to_string();
        fs::write(data.0.join("settings.json"), settings).unwrap();
        let desk = Desk::new();
        let mut program = Program::on(&desk, &data);
        let forgotten = |model: &Model| model.other_notices.contains(&Notice::KeyForgotten);
        let model = program.wait("message", forgotten);
        assert_eq!(model.settings.talk, Talk::Key(None), "{old}");
        program.close();
        assert_eq!(kept_key(&data), serde_json::Value::Null);

        let mut program = Program::on(&desk, &data);
        let model = program.wait_for(Stage::Connect);
        assert!(!forgotten(&model));
        assert_eq!(model.settings.talk, Talk::Key(None));
        assert_eq!(desk.keyboard.opened(), 0);
        program.close();
    }
}

/// A keyboard that breaks down in the thread of the choice, so that nobody ever answers.
#[derive(Debug)]
struct Falls;

impl Keyboard for Falls {
    fn open(&self) -> io::Result<Box<dyn Listener>> {
        panic!("this belongs to the test")
    }
}

/// A worker without a thread of its own, just after the user began to choose a key.
fn choosing(data: &Folder, keyboard: Arc<dyn Keyboard>, push_to_talk: bool) -> (State, Front) {
    let folders = Folders {
        data: data.0.clone(),
        old: None,
    };
    let place = folders.claim(Duration::ZERO).unwrap();
    let files = Files::start(place, Arc::new(Hidden)).unwrap();
    let lister = Lister::start(Devices::default).unwrap();
    let mut state = State::new(files, Fake::new(1), lister, false);
    state.keys.keyboard = Some(keyboard);
    let start = Instant::now();
    while state.model.stage == Stage::Starting {
        assert!(start.elapsed() < SOON);
        state.pass(Instant::now());
    }
    state.handle(Intent::PushToTalk(push_to_talk));
    let (mut front, back, _changes) = link(Model::default(), start);
    front.send(Intent::ChooseKey(true), start);
    state.keys.asked = Some(back.asked(1));
    state.handle(Intent::ChooseKey(true));
    (state, front)
}

/// The window ends it too, and faster. Here it has not said so, and the worker does not rely on that.
#[test]
fn the_worker_ends_the_choice_by_itself() {
    for (push_to_talk, end) in [
        (true, Intent::ChooseKey(false)),
        (true, Intent::LeaveChoice),
        (true, Intent::RemoveKey),
        (true, Intent::PushToTalk(false)),
        // Also if that changes nothing.
        (false, Intent::PushToTalk(false)),
    ] {
        let (data, keyboard) = (Folder::new(), Imagined::default());
        let (mut state, _front) = choosing(&data, Arc::new(keyboard.clone()), push_to_talk);
        assert_eq!(state.kept.push_to_talk, push_to_talk);
        wait_until("a reader", || keyboard.listens_to() == Some(Listen::Any));
        let name = format!("{end:?} after {push_to_talk}");
        state.handle(end);
        assert_ne!(state.keys.choice, Choice::Waiting, "{name}");
        assert!(state.keys.choosing.is_none(), "{name}");
        wait_until("no reader", || keyboard.listens_to().is_none());
        state.files.finish();
    }
}

/// The window swallows its keys as long as the choice goes on.
#[test]
fn a_choice_that_broke_down_has_an_end() {
    let data = Folder::new();
    let (mut state, _front) = choosing(&data, Arc::new(Falls), false);
    // The client has 10 seconds for it.
    state.pass(Instant::now() + Duration::from_secs(11));
    assert_eq!(state.model.settings.choice, Choice::Waiting);
    state.pass(Instant::now() + Duration::from_secs(13));
    let choice = &state.model.settings.choice;
    assert!(
        matches!(choice, Choice::Unchanged(Unchosen::Failed(_))),
        "{choice:?}"
    );
    state.files.finish();
}

/// Such as on a system without a way to hear a key in another program. Then a key is nothing to speak of.
#[test]
fn without_a_keyboard_there_is_no_talk_key() {
    for old in ["Mouse 4", "key:0042"] {
        let data = Folder::new();
        let settings = json!({"key": old, "push_to_talk": true}).to_string();
        fs::write(data.0.join("settings.json"), settings).unwrap();
        let folders = Folders {
            data: data.0.clone(),
            old: None,
        };
        let place = folders.claim(Duration::ZERO).unwrap();
        let files = Files::start(place, Arc::new(Hidden)).unwrap();
        let lister = Lister::start(Devices::default).unwrap();
        let mut state = State::new(files, Fake::new(1), lister, false);
        let start = Instant::now();
        while state.model.stage == Stage::Starting {
            assert!(start.elapsed() < SOON);
            state.pass(Instant::now());
        }
        let (mut front, back, _changes) = link(Model::default(), start);
        front.send(Intent::ChooseKey(true), start);
        state.keys.asked = Some(back.asked(1));
        state.handle(Intent::ChooseKey(true));
        state.handle(Intent::PushToTalk(true));
        state.pass(Instant::now());
        let settings = &state.model.settings;
        assert_eq!(
            (&settings.talk, settings.hears_keys),
            (&Talk::Key(None), false)
        );
        assert_eq!((&settings.choice, settings.kind), (&Choice::None, None));
        assert_eq!(state.model.other_notices, []);
        state.files.finish();
        assert_eq!(kept_key(&data), old, "a later version can hear it");
    }
}
