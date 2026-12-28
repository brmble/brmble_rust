//! Whoever lets go of the talk button in an unusual way is not on the air any more. The window and the
//! worker are the real ones here, with a server in this process and imagined devices. The state comes
//! from the engine, and what others hear from the server.
//!
//! GPUI sends "up" to whatever has the keyboard at that moment, so the button often hears nothing.

use std::cell::Cell;
use std::thread;

use brmble_client::call::KeyConfig;
use brmble_client::talk_key::Listen;
use gpui::WindowVisibility;

use super::*;
use crate::key::{Choice, Unchosen};
use crate::keyboard::Imagined;
use crate::model::VoiceState;
use crate::worker::tests::sound::Speaker;

const SOON: Duration = Duration::from_secs(20);
const STEP: Duration = Duration::from_millis(10);

thread_local! {
    /// What the system says about the key or the button.
    static DOWN: Cell<Option<bool>> = const { Cell::new(None) };
}

struct Program<'a> {
    view: Entity<View>,
    speaker: Speaker,
    /// The worker wakes the window from another thread, and the test platform refuses that. So this
    /// bell never rings, and [`Program::step`] does what it would do.
    _bell: Back,
    /// Until when the time went on for the window.
    looked: Instant,
    cx: &'a mut VisualTestContext,
}

impl<'a> Program<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let (front, speaker) = Speaker::new();
        cx.update(prepare);
        let (_, bell, changes) = link(Scene::Key.model(), cx.executor().now());
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = View::new(front, changes, window, cx);
            view.is_down = |_| DOWN.get();
            view
        });
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(1280.), px(800.)));
        let mut program = Self {
            view,
            speaker,
            _bell: bell,
            looked: Instant::now(),
            cx,
        };
        program.wait_for_silence("the call");
        program
    }

    /// Lets the time go on for the window too.
    fn step(&mut self) {
        thread::sleep(STEP);
        // As much as really went by: a busy computer sleeps longer.
        let now = Instant::now();
        self.cx.executor().advance_clock(now - self.looked);
        self.looked = now;
        let view = self.view.clone();
        self.cx
            .update(|window, cx| view.update(cx, |view, cx| view.look(window, cx)));
        self.cx.run_until_parked();
    }

    fn wait(&mut self, what: &str, done: impl Fn(&Model, &Speaker) -> bool) {
        let start = Instant::now();
        loop {
            self.step();
            let model = self.view.read_with(self.cx, |view, _| view.model.clone());
            if done(&model, &self.speaker) {
                return;
            }
            let held = self.is_held();
            assert!(
                start.elapsed() < SOON,
                "{what}: not in time, held {held}: {model:?}"
            );
        }
    }

    /// Nobody holds the button, and the engine sends nothing.
    fn wait_for_silence(&mut self, case: &str) {
        self.wait(case, |model, _| {
            model.voice_state(true) == Some(VoiceState::HoldKey(None))
        });
    }

    fn middle(&mut self, id: &'static str) -> gpui::Point<gpui::Pixels> {
        self.cx.debug_bounds(id).expect(id).center()
    }

    fn click(&mut self, id: &'static str) {
        let place = self.middle(id);
        self.cx.simulate_click(place, Modifiers::default());
    }

    fn send(&mut self, intent: Intent) {
        self.view.update(self.cx, |view, cx| view.send(intent, cx));
    }

    fn see(&mut self, visibility: WindowVisibility) {
        let window = self.cx.update(|window, _| window.window_handle());
        self.cx
            .simulate_window_visibility_change(window, visibility);
        self.cx.run_until_parked();
    }

    fn is_held(&self) -> bool {
        self.view.read_with(self.cx, |view, _| view.held.is_some())
    }

    fn go_to_the_button(&mut self) {
        let view = self.view.clone();
        self.cx.update(|window, cx| {
            let talk = view.read(cx).talk.clone();
            window.focus(&talk, cx);
        });
        self.cx.run_until_parked();
    }

    /// Holds the button until the others hear it. The system says that it is down from the start.
    fn hold(&mut self, input: Input) {
        let before = self.speaker.sent().len();
        DOWN.set(Some(true));
        if input == Input::MouseButton {
            let place = self.middle("voice-talk");
            self.cx.simulate_event(mouse_down(place));
        } else {
            self.go_to_the_button();
            self.cx.simulate_event(key_down("space", false));
        }
        self.wait("voice", |model, speaker| {
            model.voice_state(true) == Some(VoiceState::Sending) && speaker.sent().len() > before
        });
    }

    /// The others heard an end, and nothing after it.
    fn assert_over(&mut self, case: &str) {
        self.wait_for_silence(case);
        let silent = Instant::now();
        // Who still speaks is heard for this much longer, and that needs a moment to arrive.
        let longest = KeyConfig::default().tail + Duration::from_millis(200);
        while silent.elapsed() < longest * 2 {
            self.step();
        }
        // An end alone proves nothing: there is also one if a busy computer keeps the sound of the
        // microphone for a moment.
        let late = self.speaker.sent_since(silent);
        assert!(
            late.iter().all(|(time, _)| *time < longest),
            "{case}: {late:?}"
        );
        assert_eq!(self.speaker.sent().last(), Some(&true), "{case}");
        assert!(!self.is_held(), "{case}");
    }
}

/// What the test calls it, what holds the button, what happens, and how it gets back to normal.
type Case = (&'static str, Input, fn(&mut Program), fn(&mut Program));

const NOTHING: fn(&mut Program) = |_| ();

fn assert_all_end(cases: &[Case], cx: &mut TestAppContext) {
    let mut program = Program::new(cx);
    for (case, input, end, back) in cases {
        program.hold(*input);
        end(&mut program);
        program.assert_over(case);
        // The hand lets go only now.
        DOWN.set(None);
        back(&mut program);
        program.cx.simulate_event(key_up("space"));
        program.cx.simulate_event(mouse_up(point(px(5.), px(400.))));
        program.assert_over(case);
    }
}

#[gpui::test]
fn whatever_takes_the_keyboard_away_ends_the_talking(cx: &mut TestAppContext) {
    let activate: fn(&mut Program) = |it| it.cx.update(|window, _| window.activate_window());
    let cases: [Case; 8] = [
        (
            "Tab, with a key",
            Input::Space,
            |it| it.cx.simulate_keystrokes("tab"),
            NOTHING,
        ),
        (
            "Tab, with the mouse",
            Input::MouseButton,
            |it| it.cx.simulate_keystrokes("tab"),
            NOTHING,
        ),
        (
            "a click that opens a page",
            Input::Space,
            |it| it.click("open-settings"),
            |it| it.click("settings-close"),
        ),
        (
            "a click on a channel",
            Input::Space,
            |it| it.click("channel-1"),
            NOTHING,
        ),
        (
            "another program, with a key",
            Input::Space,
            |it| it.cx.deactivate_window(),
            activate,
        ),
        (
            "another program, with the mouse",
            Input::MouseButton,
            |it| it.cx.deactivate_window(),
            activate,
        ),
        (
            "minimized or hidden, with a key",
            Input::Space,
            |it| it.see(WindowVisibility::Hidden),
            |it| it.see(WindowVisibility::Visible),
        ),
        (
            "minimized or hidden, with the mouse",
            Input::MouseButton,
            |it| it.see(WindowVisibility::Hidden),
            |it| it.see(WindowVisibility::Visible),
        ),
    ];
    assert_all_end(&cases, cx);
}

/// GPUI does not tell who loses the keyboard there. The windows of the driver are like this.
#[gpui::test]
fn a_window_that_is_not_active_lets_go_too(cx: &mut TestAppContext) {
    let mut program = Program::new(cx);
    program.cx.deactivate_window();
    program.hold(Input::MouseButton);
    program.cx.update(|window, cx| window.focus_next(cx));
    program.assert_over("not active");
}

#[gpui::test]
fn a_button_that_goes_up_somewhere_else_ends_the_talking(cx: &mut TestAppContext) {
    let cases: [Case; 6] = [
        (
            "next to the button",
            Input::MouseButton,
            |it| it.cx.simulate_event(mouse_up(point(px(5.), px(400.)))),
            NOTHING,
        ),
        (
            "outside of the window",
            Input::MouseButton,
            |it| it.cx.simulate_event(mouse_up(point(px(-50.), px(9000.)))),
            NOTHING,
        ),
        (
            "where the button was before",
            Input::MouseButton,
            |it| {
                let place = it.middle("voice-talk");
                it.cx.simulate_resize(size(px(960.), px(600.)));
                it.step();
                assert_ne!(it.middle("voice-talk"), place);
                it.cx.simulate_event(mouse_up(place));
            },
            |it| it.cx.simulate_resize(size(px(1280.), px(800.))),
        ),
        (
            "without a message, with a key",
            Input::Space,
            |_| DOWN.set(Some(false)),
            NOTHING,
        ),
        (
            "without a message, with the mouse",
            Input::MouseButton,
            |_| DOWN.set(Some(false)),
            NOTHING,
        ),
        (
            "while there is no button",
            Input::MouseButton,
            |it| {
                it.send(Intent::PushToTalk(false));
                it.wait("other way to talk", |model, _| {
                    model.settings.talk == Talk::Voice
                });
                it.send(Intent::PushToTalk(true));
            },
            NOTHING,
        ),
    ];
    assert_all_end(&cases, cx);
}

#[gpui::test]
fn a_hold_does_not_survive_the_question_about_a_certificate(cx: &mut TestAppContext) {
    let mut program = Program::new(cx);
    program.hold(Input::Space);
    program.speaker.change_certificate();
    program.wait("question", |model, speaker| {
        matches!(model.stage, Stage::Certificate { .. }) && !speaker.is_recording()
    });
    assert!(!program.is_held());
    // The key is still down when the user is back in the call.
    let new = program.speaker.certificate();
    program.send(Intent::TrustCertificate(new));
    program.wait_for_silence("the call after the question");
    program.go_to_the_button();
    for _ in 0..30 {
        program.cx.simulate_event(key_down("space", true));
        program.step();
    }
    assert!(program.speaker.sent().is_empty(), "nobody pressed again");
}

const TAB: u16 = 0x0F;
const F8: u16 = 0x42;

fn wait_until_it_listens(keyboard: &Imagined, to: Option<Listen>) {
    let start = Instant::now();
    while keyboard.listens_to() != to {
        assert!(start.elapsed() < SOON, "it does not listen to {to:?}");
        thread::sleep(Duration::from_millis(1));
    }
}

/// The worker stands still, so it sees nothing of this, and the user is back before it goes on. The key
/// after that is for something else.
#[gpui::test]
fn whoever_went_to_another_program_does_not_choose(cx: &mut TestAppContext) {
    let mut program = Program::new(cx);
    let (computer, keyboard) = (program.speaker.computer(), program.speaker.keyboard());
    program.cx.simulate_resize(size(px(1280.), px(1300.)));
    program.click("open-settings");
    type Leave = fn(&mut Program);
    let inactive: Leave = |program| {
        program.cx.deactivate_window();
        program.cx.update(|window, _| window.activate_window());
        program.cx.run_until_parked();
    };
    let hidden: Leave = |program| {
        program.see(WindowVisibility::Hidden);
        program.see(WindowVisibility::Visible);
    };
    let ways = [("inactive", inactive), ("hidden", hidden)];
    // The worker heard of the choice and somebody listens for it, or it did not.
    for (way, leave) in ways {
        for listens in [true, false] {
            let case = format!("{way}, {listens}");
            if listens {
                program.click("settings-key");
                program.wait("choice", |model, _| {
                    model.settings.choice == Choice::Waiting
                });
                wait_until_it_listens(&keyboard, Some(Listen::Any));
            }
            let hang = computer.hang_worker();
            program.send(Intent::Press);
            hang.wait();
            if !listens {
                program.click("settings-key");
            }
            leave(&mut program);
            keyboard.down(F8);
            if listens {
                wait_until_it_listens(&keyboard, None);
            }
            program.send(Intent::Release);
            drop(hang);
            let left = Choice::Unchanged(Unchosen::FocusLost);
            program.wait(&case, |model, _| model.settings.choice == left);
            keyboard.up(F8);
            keyboard.down(F8);
            keyboard.up(F8);
            for _ in 0..10 {
                program.step();
            }
            let settings = program.view.read_with(program.cx, |view, _| {
                (
                    view.model.settings.talk.clone(),
                    view.model.settings.choice.clone(),
                )
            });
            assert_eq!(settings, (Talk::Key(None), left), "{case}");
            assert_eq!(keyboard.listens_to(), None, "{case}");
        }
    }
}

/// The worker stands still for so long that the page gets the keys again. Somebody still listens for the
/// choice, and has the same key.
#[gpui::test]
fn a_key_that_the_page_gets_is_no_talk_key(cx: &mut TestAppContext) {
    let mut program = Program::new(cx);
    let (computer, keyboard) = (program.speaker.computer(), program.speaker.keyboard());
    program.cx.simulate_resize(size(px(1280.), px(1300.)));
    program.click("open-settings");
    program.click("settings-key");
    program.wait("choice", |model, _| {
        model.settings.choice == Choice::Waiting
    });
    wait_until_it_listens(&keyboard, Some(Listen::Any));
    let hang = computer.hang_worker();
    program.send(Intent::Press);
    hang.wait();
    let start = Instant::now();
    while program.view.read_with(program.cx, |view, _| view.known) {
        assert!(start.elapsed() < SOON);
        program.step();
    }

    keyboard.down(TAB);
    wait_until_it_listens(&keyboard, None);
    let has_focus = |program: &mut Program| {
        let key = program
            .view
            .read_with(program.cx, |view, _| view.key.clone());
        program.cx.update(|window, _| key.is_focused(window))
    };
    assert!(has_focus(&mut program));
    program.cx.simulate_event(key_down("tab", false));
    assert!(!has_focus(&mut program), "the page works");
    program.send(Intent::Release);
    drop(hang);
    program.wait("end of the choice", |model, _| {
        model.settings.choice == Choice::None
    });
    let talk = |view: &View, _: &gpui::App| view.model.settings.talk.clone();
    assert_eq!(program.view.read_with(program.cx, talk), Talk::Key(None));
}

#[gpui::test]
fn a_window_that_stands_still_ends_the_talking(cx: &mut TestAppContext) {
    let mut program = Program::new(cx);
    for input in [Input::Space, Input::MouseButton] {
        program.hold(input);
        // Nothing ends it while the window works.
        let start = Instant::now();
        while start.elapsed() < HOLD * 2 {
            program.step();
        }
        assert!(program.is_held());

        // The last sign of life comes in this step, because a tenth of a second went by before it. And
        // from here on the window does nothing.
        thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        program.step();
        thread::sleep(HOLD * 4);
        let sent = program.speaker.sent_since(start);
        let (took, last) = *sent.last().unwrap();
        assert!(last, "the others hear an end");
        assert!(took > HOLD / 2, "that is only a slow picture: {took:?}");
        assert!(took < HOLD * 2, "still on the air: {took:?}");

        // It works again, and the hand never let go. That is not enough.
        program.assert_over("the window works again");
        program.cx.simulate_event(key_down("space", true));
        program.assert_over("the key repeats");
        DOWN.set(None);
        program.cx.simulate_event(key_up("space"));
        let place = program.middle("voice-talk");
        program.cx.simulate_event(mouse_up(place));
    }
    program.hold(Input::Space);
    program.cx.simulate_event(key_up("space"));
    program.assert_over("a hold like any other");
}

#[gpui::test]
fn a_window_that_closes_ends_the_talking(cx: &mut TestAppContext) {
    let mut program = Program::new(cx);
    program.hold(Input::MouseButton);
    program.wait("voice over UDP", |_, speaker| speaker.is_over_udp());
    let Program {
        view, speaker, cx, ..
    } = program;
    let me = speaker.session();
    let page = view.downgrade();
    drop(view);
    let closed = Instant::now();
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(page.upgrade().is_none(), "nothing keeps the page");
    speaker.finish(me, closed);
}
