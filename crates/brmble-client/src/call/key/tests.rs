//! A whole call by hand with a talk key, on a computer whose clock only moves when the test says so.
//! The keyboard, the microphone and the loudspeaker are imagined. The first test has a row for each row
//! of the table in section 5.2 of `docs/research/05-talk-key.md`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;

use brmble_device::fake::{Fake, Spec};
use brmble_device::{DeviceId, Direction, Driver};
use brmble_testkit::fake_server::FakeServer;

use super::super::sending::Sending;
use super::super::{Call, CallConfig};
use super::*;
use crate::network::tests::{self as network, MUTE, TO_LOBBY, TO_TEAM, UNMUTE};
use crate::talk_key::tests::{Imagined, key};
use crate::talk_key::{Bell, Button};
use crate::{ClientConfig, Credentials, Identity, ServerAddress, TransmitMode, VoiceSettings};

const F8: u16 = 0x42;
/// The letter.
const F: u16 = 0x21;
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
    /// The system gives keys, and it goes on with that when it should stop.
    is_open: bool,
    goes_on: bool,
    /// A window of this program is in front.
    in_front: bool,
    /// The next wait is a panic.
    breaks: bool,
    /// How often the system was asked about the key.
    asked: u64,
    /// When the thread wants to go on, if nothing happens.
    due: Option<Time>,
    rang: Arc<AtomicBool>,
    /// Happens after the thread took the next event, and before it does anything with it.
    meanwhile: Option<Box<dyn FnOnce()>>,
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
        if to.is_some() {
            desk.events.clear();
        }
        desk.listening = to.filter(|_| !desk.refuses);
        if to.is_none() && desk.is_open && desk.goes_on {
            return Err(io::Error::other("it goes on"));
        }
        desk.is_open = desk.listening.is_some();
        if desk.listening == to {
            Ok(())
        } else {
            Err(io::Error::other("refused"))
        }
    }

    fn is_open(&self) -> bool {
        self.0.borrow().is_open
    }

    fn is_in_front(&self) -> bool {
        self.0.borrow().in_front
    }

    fn is_down(&mut self) -> bool {
        let mut desk = self.0.borrow_mut();
        desk.asked += 1;
        desk.down
    }

    fn next(&mut self, wait: Option<Duration>) -> KeyEvent {
        let mut desk = self.0.borrow_mut();
        assert!(!desk.breaks, "on purpose");
        desk.due = wait.map(|wait| desk.fake.now() + wait);
        let event = desk.events.pop_front();
        // After an event the thread comes back at once, and only then it says how long it waits.
        desk.rang.store(event.is_some(), Ordering::SeqCst);
        let meanwhile = desk.meanwhile.take_if(|_| event.is_some());
        drop(desk);
        if let Some(meanwhile) = meanwhile {
            meanwhile();
        }
        event.unwrap_or(KeyEvent::Nothing)
    }
}

/// Anna speaks with push-to-talk.
struct Anna {
    fake: Arc<Fake>,
    call: Call,
    /// The key thread, until it ends.
    watch: Option<Watch>,
    keyboard: Keyboard,
    /// What she talks with.
    talk: Key,
    writes: Arc<AtomicBool>,
    server: FakeServer,
    /// The network thread that is connected to it.
    network: Option<network::ByHand>,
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
    let writes = config.writes.clone();
    let assembled = Call::assemble(fake.clone(), client, config).unwrap();
    let call = assembled.started.call;
    let desk = Desk {
        fake: fake.clone(),
        events: VecDeque::new(),
        down: false,
        refuses: false,
        listening: None,
        is_open: false,
        goes_on: false,
        in_front: false,
        breaks: false,
        asked: 0,
        due: None,
        rang: Arc::new(AtomicBool::new(true)),
        meanwhile: None,
    };
    let keyboard = Keyboard(Rc::new(RefCell::new(desk)));
    Anna {
        fake,
        watch: Some(call.talk_key.watch(Box::new(keyboard.clone()))),
        call,
        keyboard,
        talk: key(F8),
        writes,
        server: FakeServer::start("").unwrap(),
        network: None,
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
    /// The server lets her speak. The thread of the call itself has no server, so another one does its
    /// work.
    fn connect(&mut self) {
        let standing = self.call.standing.clone();
        self.network = Some(network::ByHand::online_as(&self.server, standing));
    }

    /// With a server and a key.
    fn online() -> Self {
        Self::online_with(key(F8))
    }

    fn online_with(talk: Key) -> Self {
        let mut this = assemble(None);
        this.talk = talk;
        this.connect();
        this.choose(Some(talk));
        assert_eq!(this.run(200), 0);
        assert_eq!(this.state(), KeyState::Up);
        this
    }

    /// As `Call::set_talk_key`, without a thread.
    fn choose(&self, talk: Option<Key>) {
        self.call.talk_key.wish(|wish| wish.key = talk);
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
                let Some(watch) = &mut self.watch else { break };
                if !watch.round() {
                    self.watch = None;
                    assert!(self.keyboard.0.borrow().goes_on, "it ended");
                }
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

    /// The key is still down, and repeats itself as every key does. A button of the mouse says nothing.
    fn repeat(&mut self, time: u64) -> u64 {
        (0..time / 30)
            .map(|_| {
                if self.talk.button().is_none() {
                    self.event(KeyEvent::Down);
                }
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
    /// What the user sees about it.
    why: Option<Why>,
    /// He hears it. Who ended it himself does not.
    sounds: bool,
    /// The key is still down after it.
    down: bool,
}

const NOTHING: fn(&mut Anna) = |_| {};

const ROWS: [Row; 21] = [
    row("up", Anna::up, NOTHING, 1, None).without_key(),
    row("up is lost", |anna| anna.system(false), NOTHING, 50, LOST).without_key(),
    row("rights", Anna::rights, NOTHING, 1, LOST).without_key(),
    row("lock", end::<0>, NOTHING, 1, Some(Why::Session)),
    row("sleep", end::<1>, NOTHING, 1, Some(Why::Sleep)),
    row("unplugged", end::<2>, NOTHING, 1, Some(Why::KeyboardGone)),
    row("no mouse", end::<4>, NOTHING, 1, Some(Why::MouseGone)),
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
        |anna| anna.choose(Some(key(0x43))),
        Anna::choose_again,
        1,
        None,
    ),
    // Both before the key thread looks.
    row("no key and back", Anna::change_mind, NOTHING, 1, None),
    row("mute and back", Anna::mute_shortly, NOTHING, 1, None),
    row(
        "server mute",
        |anna| anna.server(false),
        |anna| anna.server(true),
        10,
        SERVER,
    )
    .cut(),
    // Both in one round of the network thread, so nobody saw that it was not allowed.
    row("short server mute", Anna::blink, NOTHING, 10, SERVER).cut(),
    row("another channel", Anna::moved, NOTHING, 10, SERVER).cut(),
    row("there and back", Anna::shown_around, NOTHING, 10, SERVER).cut(),
    // The thread that knows why is not there.
    row(
        "key thread hangs",
        |anna| anna.key_hangs = true,
        Anna::wake,
        330,
        None,
    )
    .with_sound(),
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
        sounds: why.is_some(),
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

    const fn with_sound(self) -> Self {
        Self {
            sounds: true,
            ..self
        }
    }

    /// Those who are not to hear the rest do not get a last word either.
    const fn cut(self) -> Self {
        Self { tail: 0, ..self }
    }
}

fn end<const WHY: usize>(anna: &mut Anna) {
    let all = [
        Why::Session,
        Why::Sleep,
        Why::KeyboardGone,
        Why::Unreadable,
        Why::MouseGone,
    ];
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
        self.choose(Some(self.talk));
    }

    fn change_mind(&mut self) {
        self.choose(None);
        self.choose_again();
    }

    fn mute_shortly(&mut self) {
        self.call.set_muted(true);
        self.call.set_muted(false);
    }

    fn server_says(&mut self, changes: &[network::Change]) {
        let network = self.network.as_mut().unwrap();
        network.server_says(&self.server, changes);
    }

    fn server(&mut self, allows: bool) {
        self.server_says(&[if allows { UNMUTE } else { MUTE }]);
    }

    fn blink(&mut self) {
        self.server_says(&[MUTE, UNMUTE]);
    }

    fn moved(&mut self) {
        self.server_says(&[TO_TEAM]);
    }

    fn shown_around(&mut self) {
        self.server_says(&[TO_TEAM, TO_LOBBY]);
    }

    fn wake(&mut self) {
        self.key_hangs = false;
    }
}

#[test]
fn everything_that_ends_a_hold_closes_the_microphone() {
    everything_ends_a_hold(key(F8));
}

/// It says nothing while it is held.
#[test]
fn everything_that_ends_a_hold_also_ends_one_of_the_mouse() {
    everything_ends_a_hold(Button::Back.into());
}

fn everything_ends_a_hold(talk: Key) {
    for row in ROWS {
        let name = row.name;
        let mut anna = Anna::online_with(talk);
        anna.press();
        // So long that the engine knows the noise of the room, or nobody would have a last word. She is in
        // the middle of one now.
        assert!(anna.run(600) > 55, "{name}");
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
        // Once, and to its end.
        let notes = if row.sounds { 190..=200 } else { 0..=0 };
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
        assert_eq!(anna.heard(), 0, "{name}: it sounds again");
    }
}

type Act = fn(&mut Anna);

/// What takes the permission to speak away, and what gives it back.
const WAYS: [(&str, Act, Act); 6] = [
    ("mute", |anna| anna.call.set_muted(true), Anna::unmute),
    (
        "deafen",
        |anna| anna.call.set_deafened(true),
        Anna::undeafen,
    ),
    ("key", |anna| anna.choose(None), Anna::choose_again),
    (
        "mode",
        |anna| {
            anna.call.set_transmit(Transmit::VoiceActivation);
        },
        Anna::push_to_talk,
    ),
    (
        "server",
        |anna| anna.server(false),
        |anna| anna.server(true),
    ),
    ("channel", |_| {}, Anna::moved),
];

/// The key thread stands still just after it took a press, and before it does anything with it. In that time
/// the user is muted and unmuted, for example.
#[test]
fn a_press_that_was_taken_before_a_change_never_opens() {
    for talk in [key(F8), Button::Back.into()] {
        for (name, forbid, allow) in WAYS {
            let case = format!("{name}, {}", talk.name());
            let anna = Rc::new(RefCell::new(Anna::online_with(talk)));
            anna.borrow_mut().run(600);
            anna.borrow().press();
            let other = anna.clone();
            let meanwhile = move || {
                let anna = &mut *other.borrow_mut();
                forbid(anna);
                allow(anna);
            };
            let keyboard = anna.borrow().keyboard.clone();
            keyboard.0.borrow_mut().meanwhile = Some(Box::new(meanwhile));
            let mut watch = anna.borrow_mut().watch.take().unwrap();
            assert!(watch.round(), "{case}");
            let mut anna = Rc::into_inner(anna).expect(&case).into_inner();
            anna.watch = Some(watch);
            assert_eq!(anna.repeat(600), 0, "{case}: it opens");
            assert_eq!(anna.state(), KeyState::Blocked, "{case}");
            anna.let_go();
            assert_eq!(anna.run(100), 0, "{case}");
            anna.press();
            assert!(anna.run(100) > 5, "{case}: it does not open again");
        }
    }
}

/// The key thread hangs, and in that time the user is muted, presses, and is unmuted. So the thread finds
/// everything as it was, and a press that waits. No permission reaches back past that.
#[test]
fn a_press_from_while_it_was_not_allowed_never_opens() {
    // How often the key goes down and up in that time. The last one is still down if this is odd.
    for (moves, talk) in [1, 2, 3]
        .into_iter()
        .flat_map(|moves| [key(F8), Button::Back.into()].map(|talk| (moves, talk)))
    {
        for (name, forbid, allow) in WAYS {
            // A key that the system does not know, or a button that a game hides.
            for is_known in [true, false] {
                let case = format!("{name}, {moves}, {is_known}, {}", talk.name());
                let mut anna = Anna::online_with(talk);
                anna.run(600);
                forbid(&mut anna);
                for step in 0..moves {
                    if step % 2 == 0 {
                        anna.press()
                    } else {
                        anna.let_go()
                    }
                }
                if !is_known {
                    anna.system(false);
                }
                allow(&mut anna);
                assert_eq!(anna.keyboard.0.borrow().events.len(), moves, "{case}");
                let is_down = moves % 2 == 1;
                let sent = if is_down {
                    anna.repeat(600)
                } else {
                    anna.run(600)
                };
                assert_eq!(sent, 0, "{case}: it opens");
                if is_down && is_known {
                    assert_eq!(anna.state(), KeyState::Blocked, "{case}");
                }
                assert_eq!(anna.call.talk_key().ended, 0, "{case}: there was no hold");
                anna.let_go();
                assert_eq!(anna.run(100), 0, "{case}");
                anna.press();
                assert!(anna.run(100) > 5, "{case}: it does not open again");
            }
        }
    }
}

/// Windows does not say that the button is down, for example because a game hides it. Then nobody could find
/// an "up" that gets lost, so the microphone closes. The user hears that, and the window says it.
#[test]
fn a_button_that_windows_hides_closes_the_microphone() {
    for button in Button::ALL {
        let mut anna = Anna::online_with(button.into());
        anna.run(500);
        for press in 1..=2 {
            anna.event(KeyEvent::Down);
            let most = (50 + TAIL + LAST) / 10;
            let sent = anna.run(50 + TAIL + LAST);
            assert!(sent <= most, "{press}: {sent} packets");
            assert_eq!(anna.run(900), 0, "{press}");
            let status = anna.call.talk_key();
            assert_eq!((status.ended, status.why), (press, LOST));
            assert!((190..=200).contains(&anna.heard().div_ceil(48)), "{press}");
            anna.event(KeyEvent::Up);
            assert_eq!(anna.run(100), 0, "{press}");
        }
        // There it is not hidden.
        anna.press();
        anna.run(500);
        assert_eq!(anna.state(), KeyState::Held);
    }
}

/// The user hears that a hold is over without the thread that hangs. If that comes back, it says why, and
/// nobody hears it twice.
#[test]
fn a_key_thread_that_comes_back_does_not_go_on() {
    // What the user did in the meantime does not count: the hold was over.
    let acts: [fn(&mut Anna); 4] = [NOTHING, Anna::up, |anna| anna.choose(None), Anna::blink];
    for (number, act) in acts.into_iter().enumerate() {
        let mut anna = Anna::online();
        anna.press();
        anna.run(100);
        anna.key_hangs = true;
        anna.run(330 + TAIL + LAST);
        assert_eq!(anna.run(300), 0, "{number}");
        assert_eq!(anna.call.talk_key().ended, 0);
        assert!((190..=200).contains(&anna.heard().div_ceil(48)), "{number}");
        act(&mut anna);
        anna.key_hangs = false;
        assert_eq!(anna.run(500), 0, "{number}");
        let status = anna.call.talk_key();
        assert_eq!(status.ended, 1, "{number}");
        let why = if number == 3 { SERVER } else { Some(Why::Late) };
        assert_eq!(status.why, why, "{number}");
        assert_eq!(anna.heard(), 0, "{number}");
    }
}

/// The key went down and up, and then she is somewhere else, all while the thread of the microphone stands
/// still. It never knew of that hold, so it had nothing to end.
#[test]
fn a_hold_that_is_over_already_does_not_open_later() {
    let acts: [fn(&mut Anna); 4] = [NOTHING, Anna::blink, Anna::moved, Anna::shown_around];
    for (number, act) in acts.into_iter().enumerate() {
        for lets_go in [true, false] {
            let mut anna = Anna::online();
            // So long that the engine knows the noise of the room, and with that a word.
            anna.run(500);
            anna.sending_hangs = true;
            anna.press();
            anna.run(40);
            if lets_go {
                anna.let_go();
                anna.run(10);
            }
            act(&mut anna);
            anna.run(10);
            anna.sending_hangs = false;
            let sent = anna.run(300);
            if number == 0 {
                assert!(sent > 10, "{lets_go}: {sent}");
                continue;
            }
            assert_eq!(sent, 0, "{number} {lets_go}");
            anna.let_go();
            anna.run(10);
            anna.press();
            assert!(anna.run(100) > 5, "{number} {lets_go}");
        }
    }
}

/// The user let go, and the thread of the microphone finds that out later. That is no reason for a sound.
#[test]
fn an_up_without_an_order_is_an_up() {
    let mut anna = Anna::online();
    anna.press();
    anna.run(100);
    anna.sending_hangs = true;
    let order = || Order::Key(brmble_engine::capture::KeyConfig::default());
    while anna.call.sending.give(order()).is_some() {}
    anna.let_go();
    anna.run(100);
    anna.sending_hangs = false;
    anna.run(LAST);
    assert_eq!(anna.run(500), 0);
    assert_eq!(anna.call.talk_key().ended, 0);
    assert_eq!(anna.heard(), 0);
}

/// The engine knows one key. The talk button goes up while the key is still down, so the hold of that key is
/// over too. The user let go himself, but he has to see that the key does nothing until he presses it again.
#[test]
fn a_talk_button_that_goes_up_ends_the_hold_of_the_key() {
    let presses: [fn(&mut Anna); 2] = [|anna| anna.press(), |anna| anna.call.press()];
    for key_first in [true, false] {
        let mut anna = Anna::online();
        anna.run(500);
        for press in [usize::from(!key_first), usize::from(key_first)] {
            presses[press](&mut anna);
            assert!(anna.run(100) > 5, "{key_first}");
        }
        assert_eq!(anna.state(), KeyState::Held, "{key_first}");
        anna.call.release();
        assert!(anna.run(TAIL + LAST) <= (TAIL + LAST) / 10, "{key_first}");
        assert_eq!(anna.repeat(900), 0, "{key_first}");
        assert_eq!(anna.state(), KeyState::Blocked, "{key_first}");
        assert_eq!(anna.call.talk_key().ended, 0, "{key_first}");
        assert_eq!(anna.heard(), 0, "{key_first}");
        anna.let_go();
        assert_eq!(anna.run(100), 0, "{key_first}");
        anna.press();
        assert!(anna.run(100) > 5, "{key_first}: it does not open again");
        assert_eq!(anna.state(), KeyState::Held, "{key_first}");
    }
}

/// Something ended every press until a moment after the key went down, and its order comes first. So the
/// engine throws the press away. Nobody may go on believing in it.
#[test]
fn a_press_that_does_not_count_is_no_hold() {
    let mut anna = Anna::online();
    anna.run(500);
    anna.sending_hangs = true;
    let later = anna.fake.now() + ms(20);
    assert!(anna.call.sending.give(Order::Release(later)).is_some());
    anna.press();
    anna.run(40);
    assert_eq!(anna.state(), KeyState::Held);
    anna.sending_hangs = false;
    assert_eq!(anna.repeat(900), 0);
    assert_eq!(anna.state(), KeyState::Blocked);
    let status = anna.call.talk_key();
    assert_eq!((status.ended, status.why), (1, Some(Why::Late)));
    assert!((190..=200).contains(&anna.heard().div_ceil(48)));
    anna.let_go();
    assert_eq!(anna.run(100), 0);
    anna.press();
    assert!(anna.run(100) > 5);
    assert_eq!(anna.state(), KeyState::Held);
}

/// The thread of the microphone only gets to a press that does not count when the user has let go and pressed
/// again. That is another hold.
#[test]
fn a_press_that_does_not_count_leaves_the_next_one_alone() {
    let mut anna = Anna::online();
    anna.run(500);
    anna.sending_hangs = true;
    let later = anna.fake.now() + ms(20);
    assert!(anna.call.sending.give(Order::Release(later)).is_some());
    anna.press();
    anna.run(5);
    anna.let_go();
    anna.run(25);
    anna.press();
    anna.run(10);
    anna.sending_hangs = false;
    assert!(anna.run(200) > 15);
    assert_eq!(anna.state(), KeyState::Held);
    assert_eq!(anna.call.talk_key().ended, 0);
}

/// The key goes down just after the button went up, and the key thread only hears about the button after
/// that. The order in which the engine gets them decides.
#[test]
fn a_press_from_after_the_button_went_up_counts() {
    for key_first in [false, true] {
        let mut anna = Anna::online();
        anna.run(500);
        anna.call.press();
        assert!(anna.run(100) > 5, "{key_first}");
        if key_first {
            anna.press();
            anna.run(10);
        }
        let order = Order::Release(anna.fake.now());
        let number = anna.call.sending.give(order).unwrap();
        if !key_first {
            anna.press();
            anna.run(10);
        }
        anna.call.talk_key.button_up(number);
        anna.run(TAIL + LAST);
        let state = [KeyState::Held, KeyState::Blocked][usize::from(key_first)];
        assert_eq!(anna.state(), state, "{key_first}");
        assert_eq!(anna.run(200) > 15, !key_first, "{key_first}");
    }
}

/// The button goes up and down again before the key thread hears about it. The end of its own hold is not the
/// end of that.
#[test]
fn the_end_of_the_hold_does_not_end_the_next_press_of_the_button() {
    for lets_go in [false, true] {
        let mut anna = Anna::online();
        anna.run(500);
        anna.press();
        assert!(anna.run(100) > 5, "{lets_go}");
        anna.key_hangs = true;
        anna.call.press();
        anna.run(10);
        anna.call.release();
        anna.run(10);
        anna.call.press();
        if lets_go {
            anna.let_go();
        }
        anna.run(10);
        anna.key_hangs = false;
        anna.run(TAIL + LAST);
        assert!(anna.run(300) > 25, "{lets_go}");
        let state = [KeyState::Blocked, KeyState::Up][usize::from(lets_go)];
        assert_eq!(anna.state(), state, "{lets_go}");
        anna.call.release();
        anna.run(TAIL + LAST);
        assert_eq!(anna.run(300), 0, "{lets_go}");
    }
}

/// It cannot say anything any more, so its end does that.
impl Anna {
    fn writes(&self, writes: bool, in_front: bool) {
        self.writes.store(writes, Ordering::Release);
        self.keyboard.0.borrow_mut().in_front = in_front;
    }

    /// Whether a press opens the microphone. The key is up again after it.
    fn can_talk(&mut self) -> bool {
        self.press();
        let packets = self.repeat(300);
        self.let_go();
        self.run(TAIL + LAST);
        assert_eq!((self.state(), self.run(100)), (KeyState::Up, 0));
        packets > 0
    }
}

/// `F` as a talk key is also a letter.
#[test]
fn a_key_that_types_does_not_open_while_the_user_writes() {
    let mut anna = Anna::online_with(key(F));
    assert!(anna.can_talk());
    anna.writes(true, true);
    assert!(!anna.can_talk());
    anna.writes(false, true);
    assert!(anna.can_talk(), "he looks at something else in our window");
    anna.writes(true, false);
    assert!(anna.can_talk(), "another program is in front");
    let status = anna.call.talk_key();
    assert_eq!((status.ended, status.why), (0, None));
    assert_eq!(anna.heard(), 0, "nothing has to be told");
}

#[test]
fn other_keys_and_buttons_open_while_the_user_writes() {
    // F8, Caps Lock, the right Shift and Ctrl.
    let keys = [F8, 0x3A, 0x36, 0xE01D].map(key);
    for talk in keys.into_iter().chain(Button::ALL.map(Key::from)) {
        let mut anna = Anna::online_with(talk);
        anna.writes(true, true);
        assert!(anna.can_talk(), "{}", talk.name());
    }
}

#[test]
fn a_key_that_types_never_gets_stuck() {
    let mut anna = Anna::online_with(key(F));
    // He holds it already and goes to the text. That is the end of nothing.
    anna.press();
    assert!(anna.repeat(300) > 0);
    anna.writes(true, true);
    anna.event(KeyEvent::Look);
    assert!(anna.repeat(300) >= 28);
    assert_eq!(anna.state(), KeyState::Held);
    anna.let_go();
    anna.run(TAIL + LAST);
    assert_eq!((anna.state(), anna.run(100)), (KeyState::Up, 0));

    // It goes down in the text, and he leaves that before he lets go. It counts from the next press on.
    for (writes, in_front) in [(false, true), (true, false)] {
        anna.writes(true, true);
        anna.press();
        anna.repeat(300);
        anna.writes(writes, in_front);
        anna.event(KeyEvent::Look);
        assert_eq!(anna.repeat(600), 0);
        assert_eq!(anna.state(), KeyState::Blocked);
        anna.let_go();
        anna.run(1);
        assert!(anna.can_talk());
    }
    assert_eq!(anna.call.talk_key().ended, 0);
}

#[test]
fn a_panic_of_the_key_thread_closes_the_microphone() {
    let mut anna = Anna::online();
    anna.press();
    anna.run(600);
    anna.keyboard.0.borrow_mut().breaks = true;
    let mut watch = anna.watch.take().unwrap();
    let ended = catch_unwind(AssertUnwindSafe(move || while watch.round() {}));
    assert!(ended.is_err());
    assert!(anna.run(TAIL + LAST) <= (TAIL + LAST) / 10);
    assert_eq!(anna.run(900), 0);
    let status = anna.call.talk_key();
    assert_eq!((status.ended, status.why), (1, Some(Why::Failed)));
    assert_eq!(status.state, KeyState::Off);
    assert!(status.problem.is_some());
    assert!((190..=200).contains(&anna.heard().div_ceil(48)));
}

/// The key went up, and the end of the last word is still on its way. It is not for the others.
#[test]
fn a_last_word_does_not_reach_another_channel() {
    let acts: [fn(&mut Anna); 4] = [NOTHING, Anna::blink, Anna::moved, Anna::shown_around];
    for (number, act) in acts.into_iter().enumerate() {
        let mut anna = Anna::online();
        anna.press();
        anna.run(600);
        anna.let_go();
        assert!(anna.run(30) > 1, "{number}");
        act(&mut anna);
        let rest = anna.run(TAIL);
        if number == 0 {
            assert!(rest > 10, "there is no last word: {rest}");
        } else {
            assert!(rest <= LAST / 10, "{number}: {rest} packets");
        }
        assert_eq!(anna.run(500), 0, "{number}");
        assert_eq!(anna.call.talk_key().ended, 0, "{number}");
    }
}

/// The server is obeyed without the key thread.
#[test]
fn a_mute_by_the_server_does_not_need_the_key_thread() {
    let mut anna = Anna::online();
    anna.press();
    anna.run(100);
    anna.key_hangs = true;
    anna.server(false);
    assert!(anna.run(LAST) <= 2);
    anna.server(true);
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

    // Something lies on the key, and then somebody speaks again.
    anna.fake.set_room(&anna.devices[0], talking);
    assert_eq!(anna.repeat(600), 0);
    assert_eq!(anna.state(), KeyState::Blocked);
    anna.let_go();
    anna.run(10);
    anna.press();
    assert!(anna.run(100) > 5);
}

/// To let go does not help then, so the user has to hear something else.
#[test]
fn a_keyboard_that_cannot_be_read_says_so_until_the_key_is_free() {
    let is_unreadable = |anna: &Anna| anna.call.talk_key().is_unreadable;
    for is_held in [true, false] {
        let mut anna = Anna::online();
        if is_held {
            anna.press();
            anna.run(100);
        }
        assert!(!is_unreadable(&anna));
        anna.system(true);
        anna.event(KeyEvent::End(Why::Unreadable));
        anna.run(300);
        assert_eq!(anna.state(), KeyState::Blocked);
        assert!(is_unreadable(&anna), "held: {is_held}");

        // Another reason after it, also with no moment in between.
        anna.event(KeyEvent::End(Why::Session));
        anna.run(10);
        assert_eq!(anna.state(), KeyState::Blocked);
        assert!(!is_unreadable(&anna));
        anna.event(KeyEvent::End(Why::Unreadable));
        anna.run(10);
        assert!(is_unreadable(&anna));
        anna.let_go();
        anna.run(10);
        assert_eq!(anna.state(), KeyState::Up);
        assert!(!is_unreadable(&anna));
        anna.system(true);
        anna.event(KeyEvent::End(Why::Session));
        anna.run(10);
        assert_eq!(anna.state(), KeyState::Blocked);
        assert!(!is_unreadable(&anna));
    }
}

/// On the lock screen the system says "up" for a key that is still held. After unlocking it may say that
/// a moment longer, and the key repeats itself.
#[test]
fn a_key_that_is_held_through_the_lock_screen_does_not_open() {
    for held_before in [true, false] {
        for (other_window, late) in [(false, 0), (true, 0), (false, 1000), (true, 1000)] {
            let name =
                format!("held before {held_before}, other window {other_window}, late {late}");
            let mut anna = Anna::online();
            if held_before {
                anna.press();
                assert!(anna.run(100) > 5, "{name}");
            }
            anna.event(KeyEvent::End(Why::Session));
            anna.system(false);
            anna.run(TAIL + LAST);
            assert_eq!(anna.run(1000), 0, "{name}");
            assert_eq!(anna.state(), KeyState::Up, "{name}");

            anna.event(KeyEvent::End(Why::Session));
            if other_window {
                anna.event(KeyEvent::Look);
            }
            // The first repeat, before the first look.
            assert_eq!(anna.run(40), 0, "{name}");
            // For so long the system still says "up".
            assert_eq!(anna.repeat(late), 0, "{name}");
            anna.system(true);
            assert_eq!(anna.repeat(600), 0, "{name}");
            assert_eq!(anna.state(), KeyState::Blocked, "{name}");
            anna.let_go();
            anna.run(10);
            anna.press();
            assert!(anna.run(100) > 5, "{name}");
        }
    }
}

/// Another window came in front, and the user presses the key at once.
#[test]
fn the_first_press_after_another_window_opens() {
    let mut anna = Anna::online();
    anna.event(KeyEvent::Look);
    anna.run(10);
    anna.press();
    assert!(anna.run(100) > 5);
}

/// The list in section 3.3 of the plan.
#[test]
fn the_keyboard_is_only_read_while_the_key_can_do_something() {
    let mut anna = assemble(None);
    anna.connect();
    anna.run(100);
    assert!(!anna.listening(), "no key");
    anna.choose(Some(key(F8)));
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

/// Nobody wants the keys any more, and the system goes on giving them.
#[test]
fn a_keyboard_that_does_not_stop_is_no_secret() {
    let goes_on = |anna: &Anna, goes_on| anna.keyboard.0.borrow_mut().goes_on = goes_on;
    let is_open = |anna: &Anna| anna.keyboard.0.borrow().is_open;
    let seen = |anna: &Anna| {
        let status = anna.call.talk_key();
        (status.state, status.problem)
    };
    let stuck = (KeyState::Stuck, Some("it goes on".to_string()));
    let mut anna = Anna::online();
    goes_on(&anna, true);
    anna.choose(None);
    anna.run(100);
    assert_eq!(seen(&anna), stuck);
    // Whatever comes, it opens nothing.
    anna.press();
    assert_eq!(anna.run(200), 0);
    anna.let_go();
    // It stops when it is asked again.
    goes_on(&anna, false);
    anna.run(1000);
    assert_eq!(seen(&anna), (KeyState::Off, None));
    assert!(!is_open(&anna));

    // The user wants it back before that.
    anna.choose_again();
    anna.run(10);
    goes_on(&anna, true);
    anna.call.set_muted(true);
    anna.run(100);
    assert_eq!(seen(&anna), stuck);
    anna.call.set_muted(false);
    anna.run(1000);
    assert_eq!(seen(&anna), (KeyState::Up, None));
    anna.press();
    assert!(anna.run(100) > 5);
    anna.let_go();
    anna.run(300);

    // It never stops, so the thread ends, and takes the keyboard with it. That can be seen.
    anna.call.set_muted(true);
    anna.run(1900);
    assert_eq!(seen(&anna), stuck);
    assert!(anna.watch.is_some());
    anna.run(200);
    assert!(anna.watch.is_none());
    assert_eq!(seen(&anna), (KeyState::Off, stuck.1));

    // The user sets the key again, and a new thread starts.
    goes_on(&anna, false);
    anna.keyboard.0.borrow_mut().is_open = false;
    let watch = anna.call.talk_key.watch(Box::new(anna.keyboard.clone()));
    anna.watch = Some(watch);
    assert_eq!(seen(&anna), (KeyState::Off, None));
    anna.call.set_muted(false);
    anna.run(10);
    anna.press();
    assert!(anna.run(100) > 5);
}

/// The "up" was lost while she was muted, and a repeat that waited comes after that. The system knows this
/// key, so it is not believed for long.
#[test]
fn a_repeat_after_a_mute_does_not_stay_open() {
    let mut anna = Anna::online();
    anna.press();
    anna.run(600);
    anna.call.set_muted(true);
    anna.run(10);
    anna.system(false);
    anna.run(10);
    anna.call.set_muted(false);
    anna.run(10);
    anna.event(KeyEvent::Down);
    assert!(anna.run(50 + TAIL + LAST) <= (50 + TAIL + LAST) / 10);
    assert_eq!(anna.run(500), 0);
    let status = anna.call.talk_key();
    assert_eq!((status.ended, status.why), (1, LOST));
}

/// The loudspeaker goes away in the middle of the sound. When there is one again, nobody wants the rest.
#[test]
fn half_a_sound_is_not_finished_much_later() {
    let mut anna = Anna::online();
    let end = |anna: &mut Anna| {
        anna.press();
        assert!(anna.run(300) > 25);
        anna.event(KeyEvent::End(Why::Session));
        while anna.heard() == 0 {
            anna.run(10);
        }
        anna.let_go();
    };
    end(&mut anna);
    let speaker = anna.devices[1].clone();
    anna.fake.unplug(&speaker);
    anna.run(5000);
    anna.heard();
    anna.fake.plug_in(&speaker);
    anna.run(2000);
    assert_eq!(anna.heard(), 0);
    // The next one can be heard again.
    end(&mut anna);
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
