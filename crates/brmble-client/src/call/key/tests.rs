//! A whole call by hand with a talk key, on a computer whose clock only moves when the test says so.
//! The keyboard, the microphone and the loudspeaker are imagined. The first test has a row for each row
//! of the table in section 5.2 of `docs/research/05-talk-key.md`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use brmble_device::fake::{Fake, Spec};
use brmble_device::{DeviceId, Direction, Driver};

use super::super::sending::Sending;
use super::super::{Call, CallConfig};
use super::*;
use crate::talk_key::Bell;
use crate::talk_key::tests::{Imagined, key};
use crate::{ClientConfig, Credentials, Identity, ServerAddress, TransmitMode, VoiceSettings};

const F8: u16 = 0x42;
/// How long a word may go on after the key, see `KeyConfig::tail`.
const TAIL: u64 = 200;
/// The one packet that is being made, and one that waited.
const LAST: u64 = 20;

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

/// Somebody who says "aaa" for a second, and breathes for half a second.
fn talking(time: f64) -> f32 {
    let phase = (time * 140.0).fract();
    let wave = |n: f64| (std::f64::consts::TAU * phase * n).sin() / n;
    let voice = 0.12 * (1..12).map(|n| wave(f64::from(n))).sum::<f64>();
    if time % 1.5 < 1.0 { voice as f32 } else { 0.0 }
}

/// What the test does with the keyboard, and what the key thread did with it.
struct Desk {
    fake: Arc<Fake>,
    events: VecDeque<KeyEvent>,
    /// What the system says.
    down: bool,
    refuses: bool,
    listening: Option<Listen>,
    /// How often the system was asked about the key.
    asked: u64,
    /// When the thread wants to go on, if nothing happens.
    due: Option<Time>,
    rang: Arc<AtomicBool>,
}

#[derive(Clone)]
struct Keyboard(Rc<RefCell<Desk>>);

impl Listener for Keyboard {
    fn bell(&self) -> Bell {
        let rang = self.0.borrow().rang.clone();
        Arc::new(move || rang.store(true, Ordering::SeqCst))
    }

    fn listen(&mut self, to: Option<Listen>) -> io::Result<()> {
        let mut desk = self.0.borrow_mut();
        desk.listening = to.filter(|_| !desk.refuses);
        if desk.listening == to {
            Ok(())
        } else {
            Err(io::Error::other("refused"))
        }
    }

    fn is_down(&mut self) -> bool {
        let mut desk = self.0.borrow_mut();
        desk.asked += 1;
        desk.down
    }

    fn next(&mut self, wait: Option<Duration>) -> KeyEvent {
        let mut desk = self.0.borrow_mut();
        desk.due = wait.map(|wait| desk.fake.now() + wait);
        let event = desk.events.pop_front();
        // After an event the thread comes back at once, and only then it says how long it waits.
        desk.rang.store(event.is_some(), Ordering::SeqCst);
        event.unwrap_or(KeyEvent::Nothing)
    }
}

/// Anna speaks with push-to-talk.
struct Anna {
    fake: Arc<Fake>,
    call: Call,
    watch: Watch,
    keyboard: Keyboard,
    sending: Sending,
    playing: playing::Playing,
    microphone: Driver,
    loudspeaker: Driver,
    devices: [DeviceId; 2],
    /// These stand still.
    key_hangs: bool,
    sending_hangs: bool,
    microphone_hangs: bool,
}

fn assemble(keyboard: Option<Arc<dyn crate::talk_key::Keyboard>>) -> Anna {
    let fake = Fake::new(1);
    let microphone = fake.add(Direction::Capture, "microphone", Spec::default());
    let speaker = fake.add(Direction::Playback, "speaker", Spec::default());
    fake.set_default(Direction::Capture, Some(&microphone));
    fake.set_default(Direction::Playback, Some(&speaker));
    fake.set_room(&microphone, talking);
    let client = ClientConfig {
        server: ServerAddress {
            host: "127.0.0.1".into(),
            port: 1,
        },
        identity: Identity::create().unwrap(),
        credentials: Credentials {
            username: "anna".into(),
            password: None,
            tokens: vec![],
        },
        certificate: None,
        release: String::new(),
        voice: VoiceSettings {
            self_mute: false,
            self_deaf: false,
            transmit_mode: TransmitMode::PushToTalk,
            channel: None,
        },
    };
    let mut config = CallConfig {
        keyboard,
        ..CallConfig::default()
    };
    config.capture.transmit = Transmit::PushToTalk;
    let assembled = Call::assemble(fake.clone(), client, config).unwrap();
    let call = assembled.started.call;
    let desk = Desk {
        fake: fake.clone(),
        events: VecDeque::new(),
        down: false,
        refuses: false,
        listening: None,
        asked: 0,
        due: None,
        rang: Arc::new(AtomicBool::new(true)),
    };
    let keyboard = Keyboard(Rc::new(RefCell::new(desk)));
    Anna {
        fake,
        watch: call.talk_key.watch(Box::new(keyboard.clone())),
        call,
        keyboard,
        sending: assembled.sending,
        playing: assembled.playing,
        microphone: assembled.microphone.unwrap(),
        loudspeaker: assembled.loudspeaker.unwrap(),
        devices: [microphone, speaker],
        key_hangs: false,
        sending_hangs: false,
        microphone_hangs: false,
    }
}

impl Anna {
    /// As if the server lets her speak, and with a key.
    fn online() -> Self {
        let mut this = assemble(None);
        this.call.standing.set_open(true);
        this.choose(Some(F8));
        assert_eq!(this.run(200), 0);
        assert_eq!(this.state(), KeyState::Up);
        this
    }

    /// As `Call::set_talk_key`, without a thread.
    fn choose(&self, code: Option<u16>) {
        self.call.talk_key.wish(|wish| wish.key = code.map(key));
    }

    fn event(&self, event: KeyEvent) {
        self.keyboard.0.borrow_mut().events.push_back(event);
    }

    /// What the system says about the key.
    fn system(&self, down: bool) {
        self.keyboard.0.borrow_mut().down = down;
    }

    fn press(&self) {
        self.system(true);
        self.event(KeyEvent::Down);
    }

    fn let_go(&self) {
        self.system(false);
        self.event(KeyEvent::Up);
    }

    fn state(&self) -> KeyState {
        self.call.talk_key().state
    }

    fn listening(&self) -> bool {
        self.keyboard.0.borrow().listening.is_some()
    }

    /// Returns how many packets were made.
    fn run(&mut self, time: u64) -> u64 {
        let before = self.packets();
        for _ in 0..time {
            if !self.microphone_hangs {
                self.microphone.step(self.fake.now());
            }
            self.loudspeaker.step(self.fake.now());
            self.fake.advance(self.fake.now() + ms(1));
            while !self.key_hangs && self.key_is_awake() {
                assert!(self.watch.round());
            }
            if !self.sending_hangs {
                self.sending.round();
            }
            if self.playing.is_awake() {
                self.playing.round();
            }
        }
        self.packets() - before
    }

    fn key_is_awake(&self) -> bool {
        let desk = self.keyboard.0.borrow();
        let is_due = desk.due.is_some_and(|due| due <= self.fake.now());
        is_due || !desk.events.is_empty() || desk.rang.load(Ordering::SeqCst)
    }

    /// The key is still down, and repeats itself as every key does.
    fn repeat(&mut self, time: u64) -> u64 {
        (0..time / 30)
            .map(|_| {
                self.event(KeyEvent::Down);
                self.run(30)
            })
            .sum()
    }

    fn packets(&self) -> u64 {
        self.call.report().sending.counters.packets
    }

    /// How many samples of the loudspeaker were not silent since the last time.
    fn heard(&self) -> usize {
        let played = self.fake.take_heard(&self.devices[1]);
        let samples = played.iter().flat_map(|played| &played.samples);
        samples.filter(|sample| **sample != 0.0).count()
    }
}

/// A way to end a hold.
struct Row {
    name: &'static str,
    act: fn(&mut Anna),
    /// Undoes it, but for the key.
    undo: fn(&mut Anna),
    /// The microphone counts as released after this many milliseconds at most.
    limit: u64,
    /// A word may still end after that.
    tail: u64,
    /// What the user hears about it.
    why: Option<Why>,
    /// The key is still down after it.
    down: bool,
}

const NOTHING: fn(&mut Anna) = |_| {};

const ROWS: [Row; 17] = [
    row("up", Anna::up, NOTHING, 1, None).without_key(),
    row("up is lost", |anna| anna.system(false), NOTHING, 50, LOST).without_key(),
    row("rights", Anna::rights, NOTHING, 1, LOST).without_key(),
    row("lock", end::<0>, NOTHING, 1, Some(Why::Session)),
    row("sleep", end::<1>, NOTHING, 1, Some(Why::Sleep)),
    row("unplugged", end::<2>, NOTHING, 1, Some(Why::KeyboardGone)),
    row("unreadable", end::<3>, NOTHING, 1, Some(Why::Unreadable)),
    row(
        "mute",
        |anna| anna.call.set_muted(true),
        Anna::unmute,
        1,
        None,
    ),
    row(
        "deafen",
        |anna| anna.call.set_deafened(true),
        Anna::undeafen,
        1,
        None,
    ),
    row(
        "hang up",
        |anna| anna.call.disconnect(),
        Anna::call_again,
        1,
        None,
    ),
    row(
        "another mode",
        Anna::other_mode,
        Anna::push_to_talk,
        1,
        None,
    ),
    row(
        "no key",
        |anna| anna.choose(None),
        Anna::choose_again,
        1,
        None,
    ),
    row(
        "another key",
        |anna| anna.choose(Some(0x43)),
        Anna::choose_again,
        1,
        None,
    ),
    row(
        "server mute",
        |anna| anna.server(false),
        |anna| anna.server(true),
        10,
        SERVER,
    )
    .cut(),
    // Both in the same millisecond, so nobody saw that it was not allowed.
    row("short server mute", Anna::blink, NOTHING, 10, SERVER).cut(),
    row(
        "another channel",
        |anna| anna.call.standing.set_channel(7),
        NOTHING,
        10,
        SERVER,
    )
    .cut(),
    row(
        "key thread hangs",
        |anna| anna.key_hangs = true,
        Anna::wake,
        330,
        None,
    ),
];
const LOST: Option<Why> = Some(Why::NotDown);
const SERVER: Option<Why> = Some(Why::Interrupted);

const fn row(
    name: &'static str,
    act: fn(&mut Anna),
    undo: fn(&mut Anna),
    limit: u64,
    why: Option<Why>,
) -> Row {
    Row {
        name,
        act,
        undo,
        limit,
        tail: TAIL,
        why,
        down: true,
    }
}

impl Row {
    const fn without_key(self) -> Self {
        Self {
            down: false,
            ..self
        }
    }

    /// Those who are not to hear the rest do not get a last word either.
    const fn cut(self) -> Self {
        Self { tail: 0, ..self }
    }
}

fn end<const WHY: usize>(anna: &mut Anna) {
    let all = [Why::Session, Why::Sleep, Why::KeyboardGone, Why::Unreadable];
    anna.event(KeyEvent::End(all[WHY]));
}

impl Anna {
    fn up(&mut self) {
        self.let_go();
    }

    /// A program with administrator rights comes in front, and the system does not say more than "up".
    fn rights(&mut self) {
        self.system(false);
        self.event(KeyEvent::Look);
    }

    fn unmute(&mut self) {
        self.call.set_muted(false);
    }

    fn undeafen(&mut self) {
        self.call.set_deafened(false);
    }

    fn call_again(&mut self) {
        // `Call::connect` without the network.
        // The microphone thread is not a real one here, so it did not answer, and that mutes her.
        self.call
            .wish(|wishes| (wishes.hung_up, wishes.muted) = (false, false));
    }

    fn other_mode(&mut self) {
        // Nobody speaks, so only the end of the hold is left.
        self.fake.set_room(&self.devices[0], |_| 0.0);
        self.run(1000);
        self.call.set_transmit(Transmit::VoiceActivation);
    }

    fn push_to_talk(&mut self) {
        self.call.set_transmit(Transmit::PushToTalk);
    }

    fn choose_again(&mut self) {
        self.choose(Some(F8));
    }

    fn server(&mut self, allows: bool) {
        self.call.standing.set_open(allows);
    }

    fn blink(&mut self) {
        self.server(false);
        self.server(true);
    }

    fn wake(&mut self) {
        self.key_hangs = false;
    }
}

#[test]
fn everything_that_ends_a_hold_closes_the_microphone() {
    for row in ROWS {
        let name = row.name;
        let mut anna = Anna::online();
        anna.press();
        assert!(anna.run(300) > 25, "{name}");
        assert_eq!(anna.state(), KeyState::Held, "{name}");
        assert_eq!(anna.heard(), 0, "{name}");

        (row.act)(&mut anna);
        let most = (row.limit + row.tail + LAST) / 10;
        let rest = anna.run(row.limit + row.tail + LAST);
        assert!(rest <= most, "{name}: {rest} packets");
        let more = if row.down {
            anna.repeat(900)
        } else {
            anna.run(900)
        };
        assert_eq!(more, 0, "{name}: it goes on");
        let status = anna.call.talk_key();
        assert_eq!(status.ended, u64::from(row.why.is_some()), "{name}");
        assert_eq!(status.why, row.why, "{name}");
        // Who ended it himself hears nothing. The others hear it once.
        let notes = if row.why.is_some() { 190..=200 } else { 0..=0 };
        let heard = anna.heard().div_ceil(48);
        assert!(notes.contains(&heard), "{name}: {heard} ms");

        // Whatever comes back, a key that is still down does not open the microphone again.
        (row.undo)(&mut anna);
        if row.down {
            assert_eq!(anna.repeat(600), 0, "{name}: it opens by itself");
            assert_eq!(anna.state(), KeyState::Blocked, "{name}");
            anna.let_go();
        }
        assert_eq!(anna.run(100), 0, "{name}");
        anna.press();
        assert!(anna.run(100) > 5, "{name}: it does not open again");
        assert_eq!(anna.state(), KeyState::Held, "{name}");
    }
}

/// The thread that hangs finds out later that its hold is over, and then the user hears it.
#[test]
fn a_key_thread_that_comes_back_does_not_go_on() {
    let mut anna = Anna::online();
    anna.press();
    anna.run(100);
    anna.key_hangs = true;
    anna.run(330 + TAIL + LAST);
    assert_eq!(anna.run(100), 0);
    assert_eq!(anna.call.talk_key().ended, 0);
    anna.key_hangs = false;
    assert_eq!(anna.run(500), 0);
    let status = anna.call.talk_key();
    assert_eq!((status.ended, status.why), (1, Some(Why::Late)));
    assert!(anna.heard() > 0);
}

/// The server is obeyed without the key thread.
#[test]
fn a_mute_by_the_server_does_not_need_the_key_thread() {
    let mut anna = Anna::online();
    anna.press();
    anna.run(100);
    anna.key_hangs = true;
    anna.call.standing.set_open(false);
    assert!(anna.run(LAST) <= 2);
    anna.call.standing.set_open(true);
    assert_eq!(anna.run(200), 0);
}

/// What was recorded before the lease ran out may leave, and nothing after it.
#[test]
fn a_microphone_thread_that_comes_back_does_not_go_on() {
    let mut anna = Anna::online();
    anna.press();
    anna.run(100);
    anna.key_hangs = true;
    anna.sending_hangs = true;
    assert_eq!(anna.run(800), 0);
    anna.sending_hangs = false;
    assert!(anna.run(LAST) <= (300 + TAIL + LAST) / 10);
    assert_eq!(anna.run(300), 0);
}

/// Another microphone was chosen, or the stream had to start again. The user still wants to be heard.
#[test]
fn a_hold_goes_on_with_a_new_stream() {
    let mut anna = Anna::online();
    anna.press();
    assert!(anna.run(200) > 15);
    anna.microphone_hangs = true;
    anna.run(1000);
    assert_eq!(anna.state(), KeyState::Held);
    anna.microphone_hangs = false;
    anna.run(200);
    assert!(anna.run(200) > 15);
    assert_eq!(anna.call.talk_key().ended, 0);
    anna.let_go();
    anna.run(TAIL + LAST);
    assert_eq!(anna.run(200), 0);
}

/// The system knows it a moment before the event is here. That is no "up" that was lost.
#[test]
fn an_up_that_comes_a_moment_later_is_an_up() {
    let mut anna = Anna::online();
    anna.press();
    anna.run(100);
    anna.system(false);
    anna.run(60);
    assert_eq!(anna.state(), KeyState::Up, "closed already");
    anna.event(KeyEvent::Up);
    anna.run(1000);
    assert_eq!(anna.call.talk_key().ended, 0);
    assert_eq!(anna.heard(), 0);
}

#[test]
fn nobody_sends_the_sound_that_says_that_it_is_closed() {
    let mut anna = Anna::online();
    anna.press();
    // So long that the engine knows the noise of the room, and with that a word.
    anna.run(500);
    anna.event(KeyEvent::End(Why::Session));
    // The last word leaves first.
    assert!(anna.run(100) > 5);
    assert_eq!(anna.heard(), 0);
    anna.run(200);
    assert!(anna.heard() > 0, "it began");
    anna.let_go();
    anna.press();
    // What the loudspeaker already has can still be heard.
    assert!(anna.run(50) > 2);
    anna.heard();
    assert!(anna.run(500) > 45);
    assert_eq!(anna.heard(), 0, "it goes on while something is sent");
}

#[test]
fn nobody_speaks_for_half_a_minute() {
    let mut anna = Anna::online();
    // Thirty pauses of half a second are no silence.
    anna.press();
    assert!(anna.run(45_000) > 4400);
    assert_eq!(anna.state(), KeyState::Held);

    anna.fake.set_room(&anna.devices[0], |_| 0.0);
    assert!(anna.run(29_000) > 2800);
    assert_eq!(anna.state(), KeyState::Held);
    anna.run(2000);
    assert_eq!(anna.run(200), 0);
    assert_eq!(anna.call.talk_key().why, Some(Why::Silence));
}

/// The list in section 3.3 of the plan.
#[test]
fn the_keyboard_is_only_read_while_the_key_can_do_something() {
    let mut anna = assemble(None);
    anna.call.standing.set_open(true);
    anna.run(100);
    assert!(!anna.listening(), "no key");
    anna.choose(Some(F8));
    anna.run(2);
    assert!(anna.listening());
    type Act = fn(&mut Anna);
    let ways: [(Act, Act); 6] = [
        (|anna| anna.call.set_muted(true), Anna::unmute),
        (|anna| anna.call.set_deafened(true), Anna::undeafen),
        (|anna| anna.call.disconnect(), Anna::call_again),
        (Anna::other_mode, Anna::push_to_talk),
        (|anna| anna.server(false), |anna| anna.server(true)),
        (|anna| anna.choose(None), Anna::choose_again),
    ];
    for (number, (act, undo)) in ways.into_iter().enumerate() {
        act(&mut anna);
        anna.run(2);
        assert!(!anna.listening(), "{number}");
        assert_eq!(anna.state(), KeyState::Off, "{number}");
        undo(&mut anna);
        anna.run(2);
        assert!(anna.listening(), "{number}");
    }

    // While the key is up nobody asks the system about it.
    let asked = anna.keyboard.0.borrow().asked;
    anna.run(1000);
    assert_eq!(anna.keyboard.0.borrow().asked, asked);
}

#[test]
fn a_keyboard_that_refuses_is_asked_again() {
    let mut anna = Anna::online();
    anna.keyboard.0.borrow_mut().refuses = true;
    anna.call.set_muted(true);
    anna.run(2);
    anna.call.set_muted(false);
    anna.run(100);
    let status = anna.call.talk_key();
    assert_eq!(status.state, KeyState::Off);
    assert_eq!(status.problem.as_deref(), Some("refused"));
    anna.press();
    assert_eq!(anna.run(100), 0);
    anna.let_go();
    anna.keyboard.0.borrow_mut().refuses = false;
    anna.run(1000);
    assert_eq!(anna.call.talk_key().problem, None);
    anna.press();
    assert!(anna.run(100) > 5);
}

#[test]
fn the_thread_only_lives_with_a_key() {
    let keyboard = Imagined::default();
    let Anna { call, watch, .. } = assemble(Some(Arc::new(keyboard.clone())));
    drop(watch);
    call.standing.set_open(true);
    call.set_talk_key(None).unwrap();
    let opened = || keyboard.0.opened.load(Ordering::SeqCst);
    assert_eq!(opened(), 0);

    call.set_talk_key(Some(key(F8))).unwrap();
    keyboard.expect(Some(Listen::To(key(F8))));
    call.set_talk_key(Some(key(0x43))).unwrap();
    keyboard.expect(Some(Listen::To(key(0x43))));
    call.set_talk_key(None).unwrap();
    keyboard.expect(None);
    call.set_talk_key(Some(key(F8))).unwrap();
    keyboard.expect(Some(Listen::To(key(F8))));
    assert_eq!(opened(), 1);
    drop(call);
    assert_eq!(keyboard.listening(), None);
}

#[test]
fn a_keyboard_that_does_not_open_can_be_tried_again() {
    let anna = assemble(None);
    let error = anna.call.set_talk_key(Some(key(F8))).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    drop(anna);

    let keyboard = Imagined::default();
    keyboard.0.broken.store(true, Ordering::SeqCst);
    let Anna { call, watch, .. } = assemble(Some(Arc::new(keyboard.clone())));
    drop(watch);
    call.standing.set_open(true);
    call.set_talk_key(Some(key(F8))).unwrap();
    while call.talk_key().problem.is_none() {
        thread::sleep(ms(1));
    }
    keyboard.0.broken.store(false, Ordering::SeqCst);
    while keyboard.listening().is_none() {
        // The thread before may need a moment to end.
        call.set_talk_key(Some(key(F8))).unwrap();
        thread::sleep(ms(1));
    }
    call.set_talk_key(Some(key(F8))).unwrap();
    keyboard.expect(Some(Listen::To(key(F8))));
}
