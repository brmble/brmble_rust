use super::*;

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

/// A key that should work, in a call that lets the user speak.
struct Test {
    watch: KeyWatch,
    start: Instant,
    status: TalkKeyStatus,
    wanted: bool,
    can_talk: bool,
    sending: bool,
}

impl Test {
    fn new(state: KeyState) -> Self {
        Self {
            watch: KeyWatch::default(),
            start: Instant::now(),
            status: TalkKeyStatus {
                state,
                ..TalkKeyStatus::default()
            },
            wanted: true,
            can_talk: true,
            sending: false,
        }
    }

    /// What is seen at this time.
    fn at(&mut self, time: u64) -> Seen {
        self.watch.look(
            self.status.clone(),
            self.wanted,
            self.can_talk,
            self.sending,
            self.start + ms(time),
        )
    }

    fn ends(&mut self, state: KeyState, why: Why) {
        self.status.ended += 1;
        self.status.why = Some(why);
        self.is(state);
        self.status.is_unreadable = state == KeyState::Blocked && why == Why::Unreadable;
    }

    /// The client only calls it unreadable as long as it is blocked for that.
    fn is(&mut self, state: KeyState) {
        self.status.state = state;
        self.status.is_unreadable = false;
    }
}

#[test]
fn a_press_does_not_flash() {
    let mut test = Test::new(KeyState::Up);
    assert_eq!(test.at(0).now, KeyNow::Works);
    // The microphone needs a moment to open, and to close after the button in the window.
    test.status.state = KeyState::Held;
    assert_eq!(test.at(10).now, KeyNow::Works);
    assert_eq!(test.at(309).now, KeyNow::Works);
    assert_eq!(test.at(310).now, KeyNow::InVain);
    test.sending = true;
    assert_eq!(test.at(311).now, KeyNow::Works);
    // Each time again.
    test.sending = false;
    assert_eq!(test.at(400).now, KeyNow::Works);
    assert_eq!(test.at(699).now, KeyNow::Works);
    assert_eq!(test.at(700).now, KeyNow::InVain);
    test.status.state = KeyState::Up;
    assert_eq!(test.at(701).now, KeyNow::Works);
}

#[test]
fn a_key_that_has_to_go_up_first_says_so_at_once() {
    let mut test = Test::new(KeyState::Up);
    test.at(0);
    test.status.state = KeyState::Blocked;
    assert_eq!(test.at(1).now, KeyNow::LetGo);
    test.status.state = KeyState::Up;
    assert_eq!(test.at(2).now, KeyNow::Works);
}

/// Nobody may believe in a key that nobody hears.
#[test]
fn a_key_that_nobody_listens_to_does_not_work() {
    let mut test = Test::new(KeyState::Off);
    // It can still come, but a press before that does not count.
    assert_eq!(test.at(0).now, KeyNow::Starts);
    assert_eq!(test.at(299).now, KeyNow::Starts);
    assert_eq!(test.at(300).now, KeyNow::Off);
    test.status.state = KeyState::Up;
    assert_eq!(test.at(1000).now, KeyNow::Works);
    test.status.state = KeyState::Off;
    assert_eq!(test.at(1001).now, KeyNow::Starts);
    assert_eq!(test.at(1301).now, KeyNow::Off);
    test.status.state = KeyState::Up;
    test.at(1302);
    // With a reason it does not wait.
    test.status.state = KeyState::Off;
    test.status.problem = Some("no keyboard".into());
    assert_eq!(test.at(1303).now, KeyNow::Off);
}

/// Muted, nobody listens. The keyboard starts again after it. Nobody hears a press in between, so the bar
/// may not promise the key before that.
#[test]
fn after_an_unmute_the_key_is_ready_when_somebody_listens() {
    let mut test = Test::new(KeyState::Up);
    test.at(0);
    (test.can_talk, test.status.state) = (false, KeyState::Off);
    for time in [10, 1000, 5000] {
        assert_eq!(test.at(time).now, KeyNow::Starts);
    }
    test.can_talk = true;
    assert_eq!(test.at(5020).now, KeyNow::Starts);
    assert_eq!(test.at(5319).now, KeyNow::Starts);
    assert_eq!(test.at(5320).now, KeyNow::Off, "it did not start");
    test.status.state = KeyState::Up;
    assert_eq!(test.at(5321).now, KeyNow::Works);
}

#[test]
fn the_reason_stays_for_a_while() {
    let mut test = Test::new(KeyState::Up);
    assert_eq!(test.at(0).closed, None);
    test.ends(KeyState::Up, Why::NotDown);
    assert_eq!(test.at(10).closed, Some(Why::NotDown));
    assert_eq!(test.at(10_009).closed, Some(Why::NotDown));
    assert_eq!(test.at(10_010).closed, None);
    assert_eq!(test.at(10_020).closed, None);

    // As long as the key is down, however long that is.
    test.ends(KeyState::Blocked, Why::Silence);
    assert_eq!(test.at(20_000).closed, Some(Why::Silence));
    assert_eq!(test.at(90_000).closed, Some(Why::Silence));
    test.status.state = KeyState::Up;
    assert_eq!(test.at(90_001).closed, None);
}

/// The same reason twice is said twice.
#[test]
fn each_end_counts() {
    let mut test = Test::new(KeyState::Up);
    test.at(0);
    test.ends(KeyState::Up, Why::Late);
    assert_eq!(test.at(10).closed, Some(Why::Late));
    test.status.state = KeyState::Held;
    test.sending = true;
    assert_eq!(test.at(500).closed, None, "the user speaks again");
    test.status.state = KeyState::Up;
    assert_eq!(test.at(900).closed, None, "he let go by himself");
    test.ends(KeyState::Up, Why::Late);
    assert_eq!(test.at(1000).closed, Some(Why::Late));
}

#[test]
fn only_trouble_that_stays_is_told() {
    let mut test = Test::new(KeyState::Off);
    test.status.problem = Some("busy".into());
    let broken = |text: &str| Some(KeyTrouble::Broken(text.into()));
    assert_eq!(test.at(0).trouble, None);
    assert_eq!(test.at(1499).trouble, None);
    assert_eq!(test.at(1500).trouble, broken("busy"));
    // The user tries again.
    test.watch.set(None);
    assert_eq!(test.at(1600).trouble, None);
    assert_eq!(test.at(3100).trouble, broken("busy"));
    (test.status.state, test.status.problem) = (KeyState::Up, None);
    assert_eq!(test.at(3200).trouble, None);
    // Each trouble has its own time.
    test.status = TalkKeyStatus::default();
    test.watch.set(Some("no thread".into()));
    assert_eq!(test.at(4000).trouble, None);
    assert_eq!(test.at(5500).trouble, broken("no thread"));
}

/// The keyboard ends the hold again and again, so it stays blocked and nobody holds it any more.
#[test]
fn a_keyboard_that_cannot_be_read_is_told() {
    let trouble = || Some(KeyTrouble::Broken("the talk key could not be read".into()));
    let mut test = Test::new(KeyState::Held);
    test.sending = true;
    test.at(0);
    test.sending = false;
    test.ends(KeyState::Blocked, Why::Unreadable);
    // Whoever still holds it first hears that he has to let go.
    for time in [1000, 3000, 5000, 6000] {
        let seen = test.at(time);
        assert_eq!((seen.now, seen.trouble), (KeyNow::LetGo, None), "{time}");
        assert_eq!(seen.closed, Some(Why::Unreadable));
    }
    let time = 1000 + (UNREADABLE + STAYS).as_millis() as u64;
    assert_eq!(test.at(time - 1).trouble, None);
    assert_eq!(test.at(time).trouble, trouble());
    // It helps to let go after all, or the user wants no key now.
    test.is(KeyState::Up);
    assert_eq!(test.at(9000).trouble, None);
    test.ends(KeyState::Blocked, Why::Unreadable);
    test.wanted = false;
    test.at(9100);
    assert_eq!(test.at(20_000).trouble, None);

    // It could be read again. A block after that has another reason, however soon it comes.
    for between in [KeyState::Up, KeyState::Held, KeyState::Off] {
        let mut test = Test::new(KeyState::Held);
        test.at(0);
        test.ends(KeyState::Blocked, Why::Unreadable);
        test.at(1000);
        test.is(between);
        test.at(2000);
        test.is(KeyState::Blocked);
        for time in [2100, 7000, 9000, 20_000] {
            assert_eq!(test.at(time).trouble, None, "{between:?} {time}");
        }
    }
    // Also if nobody looked in between.
    let mut test = Test::new(KeyState::Held);
    test.at(0);
    test.ends(KeyState::Blocked, Why::Unreadable);
    test.at(1000);
    test.is(KeyState::Blocked);
    for time in [2100, 7000, 9000, 20_000] {
        assert_eq!(test.at(time).trouble, None, "{time}");
    }
    // Two that follow each other have their time each.
    let mut test = Test::new(KeyState::Held);
    test.at(0);
    for start in [1000, 5000] {
        test.ends(KeyState::Blocked, Why::Unreadable);
        test.at(start);
        assert_eq!(test.at(start + 3900).trouble, None);
    }
    test.at(10_000);
    assert_eq!(test.at(11_499).trouble, None);
    assert_eq!(test.at(11_500).trouble, trouble());
    // Nobody held the key.
    let mut test = Test::new(KeyState::Up);
    test.at(0);
    test.is(KeyState::Blocked);
    test.status.is_unreadable = true;
    test.at(1000);
    test.at(6000);
    assert_eq!(test.at(7499).trouble, None);
    assert_eq!(test.at(7500).trouble, trouble());
    let mut test = Test::new(KeyState::Held);
    test.at(0);
    test.ends(KeyState::Blocked, Why::Unreadable);
    test.at(1000);
    test.ends(KeyState::Blocked, Why::Silence);
    for time in [2100, 7000, 9000, 20_000] {
        assert_eq!(test.at(time).trouble, None, "{time}");
    }
    // The reason can be here a moment before the state.
    let mut test = Test::new(KeyState::Held);
    test.at(0);
    test.ends(KeyState::Held, Why::Unreadable);
    test.at(1000);
    test.is(KeyState::Blocked);
    test.status.is_unreadable = true;
    test.at(1020);
    test.at(6020);
    assert_eq!(test.at(7520).trouble, trouble());

    // After another end the key is down for as long as the user wants.
    let mut test = Test::new(KeyState::Held);
    test.at(0);
    test.ends(KeyState::Blocked, Why::Silence);
    test.at(1000);
    test.at(20_000);
    assert_eq!(test.at(60_000).trouble, None);
}

/// The thread that hears the key can be over, and its last words are still there.
#[test]
fn a_key_that_nobody_wants_gives_no_trouble() {
    let mut test = Test::new(KeyState::Off);
    test.wanted = false;
    test.status.problem = Some("old".into());
    test.at(0);
    assert_eq!(test.at(9000).trouble, None);
    // But this is about the keys of the user, so he knows it at once.
    test.status.state = KeyState::Stuck;
    assert_eq!(test.at(9001).trouble, Some(KeyTrouble::Stuck));
    test.status.state = KeyState::Off;
    assert_eq!(test.at(9002).trouble, None);
}

#[test]
fn every_reason_has_its_own_words() {
    let all = [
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
    ];
    let texts: std::collections::BTreeSet<_> = all.map(reason).into();
    assert_eq!(texts.len(), all.len());
    for text in &texts {
        assert!(text.starts_with("Microphone closed: "), "{text}");
        assert!(!text.contains("cannot say"), "{text}");
        assert!(text.len() <= LONGEST_REASON, "{}: {text}", text.len());
    }
}

#[test]
fn every_end_of_the_choice_has_its_own_words() {
    let error = std::io::Error::other("no keyboard");
    let texts = [
        NotChosen::Cancelled,
        NotChosen::TimeOver,
        NotChosen::FocusLost,
        NotChosen::Failed(error),
    ]
    .map(|why| Unchosen::from(why).text());
    assert_eq!(
        texts,
        [
            "Nothing changed: you pressed Esc",
            "Nothing changed: no key or mouse button in 10 seconds",
            "Nothing changed: you went to another program",
            "Brmble cannot listen for a key: no keyboard",
        ]
    );
}

/// Nobody changes a promise to the users by accident.
#[test]
fn the_text_about_privacy_is_the_one_of_the_document() {
    let document = include_str!("../../../../docs/research/05-talk-key.md");
    for text in [PRIVACY, PRIVACY_MOUSE, MOUSE, CHOOSING] {
        assert!(document.contains(&format!("*\"{text}\"*")), "{text}");
    }
}

/// Who has a button of the mouse gets the mouse, and nobody else does.
#[test]
fn the_notes_are_about_what_the_user_has() {
    let button = Some(KeyKind::Button);
    let all = [Some(LIMIT_MOUSE), Some(PRIVACY_MOUSE), None];
    assert_eq!(notes(button, false), all);
    assert_eq!(notes(button, true), [all[0], Some(CHOOSING), None]);
    for kind in [None, Some(KeyKind::Types), Some(KeyKind::Other)] {
        let all = [Some(LIMIT), Some(PRIVACY), Some(MOUSE)];
        assert_eq!(notes(kind, false), all);
        assert_eq!(notes(kind, true), [all[0], Some(CHOOSING), all[2]]);
    }
}

#[test]
fn every_kind_of_key_has_a_remark() {
    let kinds = [
        KeyKind::Types,
        KeyKind::Lock,
        KeyKind::Shift,
        KeyKind::Modifier,
        KeyKind::Button,
        KeyKind::Other,
    ];
    let texts: std::collections::BTreeSet<_> = kinds.map(remark).into();
    assert_eq!(texts.len(), kinds.len());
    assert!(remark(KeyKind::Shift).contains("Sticky Keys"));
}
