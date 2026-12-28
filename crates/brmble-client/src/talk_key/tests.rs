//! All keys here are imagined. No test listens to a real keyboard.

use std::collections::VecDeque;
use std::sync::atomic::AtomicU32;
use std::sync::mpsc;

use super::*;

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

pub(crate) fn key(code: u16) -> Key {
    Key::from_code(code).unwrap()
}

/// What a test wants from an [`Imagined`] keyboard, and what happened with it.
#[derive(Debug, Default)]
pub(crate) struct Script {
    /// Keys that are pressed one after the other, for who listens to all.
    presses: Mutex<VecDeque<u16>>,
    /// This one goes down after them.
    click: Mutex<Option<Button>>,
    pub broken: AtomicBool,
    /// Refuses to listen this often.
    pub busy: AtomicU32,
    /// The user is in another program.
    away: AtomicBool,
    /// What happens while the next key is on its way: the user goes away, or this much time.
    leaves: AtomicBool,
    takes: Mutex<Duration>,
    pub opened: AtomicU32,
    listening: Mutex<Option<Listen>>,
}

/// A keyboard on the thread that listens, in real time.
#[derive(Debug, Clone, Default)]
pub(crate) struct Imagined(pub Arc<Script>);

impl Imagined {
    fn presses(codes: &[u16]) -> Self {
        let this = Self::default();
        this.0.presses.lock().unwrap().extend(codes);
        this
    }

    fn choose(&self, limit: Duration) -> Option<Result<Key, NotChosen>> {
        Choice::new(|| true).run(self, limit)
    }

    pub fn listening(&self) -> Option<Listen> {
        *self.0.listening.lock().unwrap()
    }

    /// Waits until it listens to this.
    pub fn expect(&self, to: Option<Listen>) {
        let start = Instant::now();
        while self.listening() != to {
            assert!(start.elapsed() < ms(5000), "{:?}", self.listening());
            thread::sleep(ms(1));
        }
    }
}

impl Keyboard for Imagined {
    fn open(&self) -> io::Result<Box<dyn Listener>> {
        self.0.opened.fetch_add(1, Ordering::SeqCst);
        if self.0.broken.load(Ordering::SeqCst) {
            return Err(io::Error::other("no keyboard"));
        }
        Ok(Box::new(Reading(self.0.clone())))
    }
}

struct Reading(Arc<Script>);

impl Listener for Reading {
    fn bell(&self) -> Bell {
        let thread = thread::current();
        Arc::new(move || thread.unpark())
    }

    fn listen(&mut self, to: Option<Listen>) -> io::Result<()> {
        let busy = &self.0.busy;
        let fewer = |left: u32| left.checked_sub(1);
        if busy
            .try_update(Ordering::SeqCst, Ordering::SeqCst, fewer)
            .is_ok()
        {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
        *self.0.listening.lock().unwrap() = to;
        Ok(())
    }

    fn is_open(&self) -> bool {
        self.0.listening.lock().unwrap().is_some()
    }

    fn is_in_front(&self) -> bool {
        !self.0.away.load(Ordering::SeqCst)
    }

    fn is_down(&mut self) -> bool {
        false
    }

    fn next(&mut self, wait: Option<Duration>) -> KeyEvent {
        let any = *self.0.listening.lock().unwrap() == Some(Listen::Any);
        if let Some(code) = self.0.presses.lock().unwrap().pop_front_if(|_| any) {
            thread::sleep(*self.0.takes.lock().unwrap());
            if self.0.leaves.load(Ordering::SeqCst) {
                self.0.away.store(true, Ordering::SeqCst);
            }
            return KeyEvent::Pressed(code);
        }
        if let Some(button) = self.0.click.lock().unwrap().take_if(|_| any) {
            return KeyEvent::Clicked(button);
        }
        match wait {
            Some(wait) => thread::park_timeout(wait),
            None => thread::park(),
        }
        KeyEvent::Nothing
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        *self.0.listening.lock().unwrap() = None;
    }
}

#[test]
fn a_key_survives_the_settings() {
    for code in [0x02, 0x1D, 0xE01D, 0x42, 0x64, 0xE05D, 0x7F] {
        let key = key(code);
        assert!(Key::parse(&key.to_setting()) == Some(key), "{code:x}");
        assert!(!key.name().is_empty());
    }
    assert_eq!(key(0xE01D).to_setting(), "key:e01d");
    let settings = ["mouse:3", "mouse:4", "mouse:5"];
    for (button, setting) in Button::ALL.into_iter().zip(settings) {
        assert_eq!(Key::from(button).to_setting(), setting);
        assert!(Key::parse(setting) == Some(button.into()), "{setting}");
        assert!(Key::from(button).name().starts_with("Mouse: "), "{setting}");
    }
    // Left, right, and buttons that there are not. Also not in another way of writing.
    let no_button = ["mouse:1", "mouse:2", "mouse:6", "mouse:04", "mouse:"];
    let no_setting = ["", "key:", "key:1d", "key:+01d", "key:001dd", "key:00zz"];
    let other_kinds = ["e01d", "mouse:0004"];
    // Escape, the Windows keys, Pause, no key, an "up", and other prefixes.
    let refused = ["key:0001", "key:e05b", "key:e05c", "key:e11d", "key:e02a"];
    let no_key = ["key:0000", "key:009d", "key:f01d"];
    let all = no_setting.iter().chain(&other_kinds);
    for setting in all.chain(&refused).chain(&no_key).chain(&no_button) {
        assert!(Key::parse(setting).is_none(), "{setting}");
    }
}

#[test]
fn a_key_says_what_else_it_does() {
    let kinds = [
        // 1, Q, the key next to the left Shift, Enter, Space, 5 and Enter of the number block.
        (
            KeyKind::Types,
            &[0x02, 0x10, 0x56, 0x1C, 0x39, 0x4C, 0xE01C][..],
        ),
        (KeyKind::Lock, &[0x3A, 0x45, 0x46]),
        (KeyKind::Shift, &[0x2A, 0x36]),
        (KeyKind::Modifier, &[0x1D, 0xE01D, 0x38, 0xE038]),
        // Backspace, Tab, F1, F12, F13, F24, the arrow up, Delete, Menu.
        (
            KeyKind::Other,
            &[0x0E, 0x0F, 0x3B, 0x58, 0x64, 0x76, 0xE048, 0xE053, 0xE05D],
        ),
    ];
    for (kind, codes) in kinds {
        for &code in codes {
            assert_eq!(key(code).kind(), kind, "{code:x}");
        }
    }
    for button in Button::ALL {
        assert_eq!(Key::from(button).kind(), KeyKind::Button);
    }
}

/// It would be in a log or an error text one day.
#[test]
fn a_key_does_not_show_itself() {
    let text = format!("{:?} {:?}", key(0x42), Listen::To(key(0xE01D)));
    assert!(!text.contains(char::is_numeric), "{text}");
    // Not even that it is one of the mouse.
    let texts = Button::ALL.map(|button| format!("{:?}", Listen::To(button.into())));
    assert_eq!(texts, ["To(Key(..))"; 3]);
    assert_eq!(format!("{:?}", Button::Back), "Button(..)");
}

#[test]
fn choosing_leaves_out_keys_that_cannot_be_one() {
    let keyboard = Imagined::presses(&[0xE05B, 0xE02A, 0xE11D, 0xE04D, 0x1E]);
    let chosen = keyboard.choose(CHOICE).unwrap().unwrap();
    assert!(chosen == key(0xE04D));
    // Nobody read what came after it.
    assert_eq!(keyboard.0.presses.lock().unwrap().len(), 1);
    assert_eq!(keyboard.listening(), None);
}

#[test]
fn a_button_of_the_mouse_can_be_chosen() {
    for button in Button::ALL {
        // This key cannot be one.
        let desk = Imagined::presses(&[0xE05B]);
        *desk.0.click.lock().unwrap() = Some(button);
        assert!(desk.choose(CHOICE).unwrap().unwrap() == button.into());
        assert_eq!(desk.listening(), None);
    }
}

#[test]
fn choosing_ends_without_a_key() {
    let cancelled = Imagined::presses(&[ESCAPE, 0x1E]).choose(CHOICE);
    assert!(matches!(cancelled, Some(Err(NotChosen::Cancelled))));
    let nobody = Imagined::default().choose(ms(30));
    assert!(matches!(nobody, Some(Err(NotChosen::TimeOver))));
    let broken = Imagined::default();
    broken.0.broken.store(true, Ordering::SeqCst);
    let failed = broken.choose(CHOICE);
    assert!(matches!(failed, Some(Err(NotChosen::Failed(_)))));
}

#[test]
fn choosing_waits_a_moment_for_the_call() {
    let keyboard = Imagined::presses(&[0x1E]);
    keyboard.0.busy.store(3, Ordering::SeqCst);
    assert!(keyboard.choose(CHOICE).unwrap().is_ok());
    // For ever is too long.
    keyboard.0.busy.store(u32::MAX, Ordering::SeqCst);
    let start = Instant::now();
    let failed = keyboard.choose(CHOICE);
    assert!(matches!(failed, Some(Err(NotChosen::Failed(_)))));
    assert!(start.elapsed() < CHOICE / 2);
}

/// Whoever goes to another program does not choose any more, whatever he types there.
#[test]
fn choosing_ends_when_the_focus_goes() {
    let gone = Imagined::presses(&[0x1E]);
    gone.0.away.store(true, Ordering::SeqCst);
    let chosen = gone.choose(CHOICE);
    assert!(matches!(chosen, Some(Err(NotChosen::FocusLost))));
    assert_eq!(gone.0.presses.lock().unwrap().len(), 1, "it was read");

    // Just when a key was pressed, also the one that would cancel it.
    for code in [0x1E, ESCAPE] {
        let leaves = Imagined::presses(&[code]);
        leaves.0.leaves.store(true, Ordering::SeqCst);
        let chosen = leaves.choose(CHOICE);
        assert!(matches!(chosen, Some(Err(NotChosen::FocusLost))));
        assert_eq!(leaves.listening(), None);
    }

    // While it waits.
    let keyboard = Imagined::default();
    let choosing = Choosing::start(Arc::new(keyboard.clone()), || true).unwrap();
    keyboard.expect(Some(Listen::Any));
    keyboard.0.away.store(true, Ordering::SeqCst);
    keyboard.expect(None);
    let start = Instant::now();
    while start.elapsed() < CHOICE / 2 {
        if let Some(chosen) = choosing.take() {
            assert!(matches!(chosen, Err(NotChosen::FocusLost)));
            return;
        }
        thread::sleep(ms(1));
    }
    panic!("it still waits");
}

#[test]
fn a_key_after_the_end_of_the_time_does_not_count() {
    let slow = Imagined::presses(&[0x1E]);
    *slow.0.takes.lock().unwrap() = ms(60);
    let chosen = slow.choose(ms(30));
    assert!(matches!(chosen, Some(Err(NotChosen::TimeOver))));
}

/// Whoever has the choice can be busy with something else, and so cannot drop it.
#[test]
fn choosing_stops_when_nobody_wants_a_key_any_more() {
    let keyboard = Imagined::default();
    let wanted = Arc::new(AtomicBool::new(true));
    let ours = wanted.clone();
    let wanted_now = move || ours.load(Ordering::SeqCst);
    let choosing = Choosing::start(Arc::new(keyboard.clone()), wanted_now).unwrap();
    keyboard.expect(Some(Listen::Any));
    wanted.store(false, Ordering::SeqCst);
    let start = Instant::now();
    keyboard.expect(None);
    assert!(
        start.elapsed() < CHOICE / 2,
        "it was not the end of the time"
    );
    assert!(choosing.take().is_none());

    // A key that comes with the "no" is not kept.
    let pressed = Imagined::presses(&[0x1E]);
    assert!(Choice::new(|| false).run(&pressed, CHOICE).is_none());
    assert_eq!(pressed.listening(), None);
    let asked = AtomicU32::new(0);
    let until_the_key = move || asked.fetch_add(1, Ordering::SeqCst) == 0;
    let pressed = Imagined::presses(&[0x1E]);
    assert!(Choice::new(until_the_key).run(&pressed, CHOICE).is_none());
    assert_eq!(pressed.listening(), None);
}

#[test]
fn choosing_stops_when_it_is_dropped() {
    let keyboard = Imagined::default();
    let choosing = Choosing::start(Arc::new(keyboard.clone()), || true).unwrap();
    keyboard.expect(Some(Listen::Any));
    assert!(choosing.take().is_none());
    let (tell, dropped) = mpsc::channel();
    thread::spawn(move || {
        drop(choosing);
        tell.send(()).unwrap();
    });
    dropped.recv_timeout(CHOICE / 2).expect("it still waits");
    assert_eq!(keyboard.listening(), None);
}

/// Looks at the key as often as the key thread does.
fn go_on(rules: &mut Rules, until: Time, down: bool, heard: Time) -> Option<(Time, Why)> {
    while let Some(now) = rules.next_look().filter(|next| *next <= until) {
        if let Some(why) = rules.look(now, down, heard) {
            return Some((now, why));
        }
    }
    None
}

#[test]
fn a_hold_lasts_from_down_to_up() {
    let mut rules = Rules::new(ms(0), false);
    assert_eq!(rules.next_look(), None, "nothing to do while the key is up");
    assert!(!rules.up());
    assert!(rules.down(ms(10)));
    // A key that is held repeats itself.
    assert!(!rules.down(ms(500)));
    assert!(rules.is_held());
    assert!(rules.up());
    assert!(!rules.up() && !rules.is_held());
    assert!(rules.down(ms(510)));
}

#[test]
fn an_up_that_was_lost_is_found_by_looking() {
    let mut rules = Rules::new(ms(0), false);
    rules.down(ms(10));
    assert_eq!(rules.look(ms(10), true, ms(0)), None);
    let end = go_on(&mut rules, ms(1000), false, ms(0));
    assert_eq!(end, Some((ms(60), Why::NotDown)));
    // It was up, so the next press counts.
    assert!(rules.down(ms(70)));
}

/// The finger is up and that was found by looking. Then a repeat comes that waited somewhere, and nothing
/// ever says "up" again.
#[test]
fn a_repeat_after_a_lost_up_does_not_stay_open() {
    let mut rules = Rules::new(ms(0), false);
    rules.down(ms(0));
    rules.look(ms(0), true, ms(0));
    assert_eq!(rules.look(ms(50), false, ms(0)), Some(Why::NotDown));
    assert!(rules.down(ms(55)));
    // Just after a real press the system may not know it yet.
    assert_eq!(rules.look(ms(55), false, ms(55)), None);
    // Another window comes in front, and that does not make it longer.
    assert_eq!(rules.look(ms(90), false, ms(90)), None);
    let end = go_on(&mut rules, ms(60_000), false, ms(60_000));
    assert_eq!(end, Some((ms(105), Why::NotDown)));

    // The user was muted for a moment. It is still the same key.
    rules.restart(ms(200), false);
    assert!(rules.down(ms(210)));
    let end = go_on(&mut rules, ms(60_000), false, ms(60_000));
    assert_eq!(end, Some((ms(260), Why::NotDown)));

    // A real press is confirmed, and goes on.
    assert!(rules.down(ms(300)));
    assert_eq!(rules.look(ms(300), false, ms(300)), None);
    assert_eq!(go_on(&mut rules, ms(5000), true, ms(5000)), None);
    assert!(rules.is_held());

    // Known from the start: it was down when Brmble began to listen.
    let mut rules = Rules::new(ms(0), true);
    rules.look(ms(50), false, ms(0));
    assert!(rules.down(ms(60)));
    let end = go_on(&mut rules, ms(60_000), false, ms(60_000));
    assert_eq!(end, Some((ms(110), Why::NotDown)));
}

/// The system does not know of some keys, and their users have to be able to talk.
#[test]
fn a_key_that_the_system_does_not_know_works() {
    let mut rules = Rules::new(ms(0), false);
    rules.down(ms(0));
    let spoke = ms(5000);
    assert_eq!(go_on(&mut rules, ms(20_000), false, spoke), None);
    assert!(rules.up());
    // If its "up" is lost, only silence ends it.
    rules.down(ms(20_000));
    let end = go_on(&mut rules, ms(60_000), false, spoke);
    assert_eq!(end, Some((ms(50_000), Why::Silence)));
}

/// A button of the mouse it has to know, also at the first press. Otherwise nobody would find a lost "up".
#[test]
fn a_button_that_the_system_does_not_confirm_ends() {
    for button in Button::ALL {
        let mut rules = Rules::of(button.into(), ms(0), false);
        for start in [ms(0), ms(10_000)] {
            assert!(rules.down(start));
            // Just after the press the system may not know it yet.
            assert_eq!(rules.look(start, false, start), None);
            let end = go_on(&mut rules, ms(60_000), false, ms(60_000));
            assert_eq!(end, Some((start + LOOK, Why::NotDown)));
            // The user was muted for a moment.
            rules.restart(start + ms(500), false);
        }
        // One that is confirmed goes on, until the system says "up".
        assert!(rules.down(ms(20_000)));
        assert_eq!(go_on(&mut rules, ms(25_000), true, ms(25_000)), None);
        assert!(rules.is_held());
        let end = go_on(&mut rules, ms(60_000), false, ms(60_000));
        assert_eq!(end.map(|end| end.1), Some(Why::NotDown));
    }
    // For keys this stays as it was.
    let mut rules = Rules::of(key(0x42), ms(0), false);
    assert!(rules.down(ms(0)));
    assert_eq!(go_on(&mut rules, ms(5000), false, ms(5000)), None);
}

/// Windows can say "down" for a button that is up. That never opens the microphone, and the button works
/// again after it went up once.
#[test]
fn a_system_that_wrongly_says_down_never_opens() {
    let mut rules = Rules::of(Button::Back.into(), ms(0), true);
    for now in (0..10_000).step_by(50) {
        rules.look(ms(now), true, ms(now));
        assert!(!rules.is_held());
    }
    assert!(!rules.down(ms(10_000)), "it could be an old one");
    rules.up();
    assert!(rules.down(ms(10_100)));
}

#[test]
fn silence_ends_a_hold_after_thirty_seconds() {
    let mut rules = Rules::new(ms(0), false);
    rules.down(ms(1000));
    let end = go_on(&mut rules, ms(100_000), true, ms(0));
    assert_eq!(end, Some((ms(31_000), Why::Silence)));
    assert!(rules.is_blocked());
    // The key is still down, and says so.
    assert!(!rules.down(ms(31_010)));
    assert_eq!(go_on(&mut rules, ms(40_000), true, ms(0)), None);
    assert!(!rules.down(ms(40_000)));
    assert_eq!(rules.look(ms(40_050), false, ms(0)), None);
    assert!(rules.down(ms(40_060)));
}

/// There is no limit on the whole time.
#[test]
fn an_hour_of_talking_is_one_hold() {
    let mut rules = Rules::new(ms(0), false);
    rules.down(ms(0));
    let mut now = ms(0);
    while now < Duration::from_secs(3600) {
        // Speech after 29 seconds starts them again.
        let pause = now + ms(29_000);
        assert_eq!(go_on(&mut rules, pause, true, now), None);
        now = pause;
    }
    assert!(rules.is_held());
    let end = go_on(&mut rules, now + 2 * SILENCE, true, now);
    assert_eq!(end, Some((now + SILENCE, Why::Silence)));
}

#[test]
fn whoever_looks_too_late_ends_the_hold() {
    let mut rules = Rules::new(ms(0), false);
    rules.down(ms(0));
    assert_eq!(rules.look(ms(300), true, ms(0)), None);
    assert_eq!(rules.look(ms(601), true, ms(600)), Some(Why::Late));
    // The key never went up, so it does not open again by itself.
    assert!(!rules.down(ms(610)));
    assert!(rules.is_blocked());
    assert!(!rules.up(), "it was closed already");
    assert!(rules.down(ms(620)));
}

#[test]
fn a_key_that_is_down_from_the_start_does_not_count() {
    let mut rules = Rules::new(ms(0), true);
    assert!(!rules.down(ms(10)) && !rules.is_held());
    rules.up();
    assert!(rules.down(ms(20)));
}

/// Windows also says "up" on the lock screen. After that we ask again, before the first repeat.
#[test]
fn an_up_that_was_a_mistake_is_taken_back() {
    let mut rules = Rules::new(ms(0), false);
    rules.down(ms(0));
    assert!(rules.end(ms(10)));
    assert!(!rules.end(ms(10)));
    rules.look(ms(60), false, ms(0));
    assert!(!rules.is_blocked());
    rules.look(ms(100), true, ms(0));
    assert!(rules.is_blocked());
    assert!(!rules.down(ms(110)));
}

/// After unlocking nobody knows whether the system already says "down" for a key that is held.
#[test]
fn an_end_blocks_the_key_until_the_first_regular_look() {
    for other_window in [false, true] {
        let mut rules = Rules::new(ms(0), false);
        rules.block(ms(1000));
        if other_window {
            // That makes it no shorter.
            rules.look(ms(1010), false, ms(0));
        }
        assert_eq!(rules.next_look(), Some(ms(1050)));
        assert!(!rules.down(ms(1049)), "a repeat of a key that is held");
        // By now the system knows it.
        assert_eq!(rules.next_look(), Some(ms(1099)));
        rules.look(ms(1099), true, ms(0));
        assert!(!rules.down(ms(1115)));
        rules.up();
        assert!(rules.down(ms(1130)));

        // Nobody held it.
        rules.block(ms(2000));
        assert_eq!(go_on(&mut rules, ms(2050), false, ms(0)), None);
        assert!(rules.down(ms(2051)));
    }
}

/// The repeats say that the key is held, and the system goes on saying that it is not.
#[test]
fn a_blocked_key_that_repeats_itself_stays_blocked() {
    for last in [65, 1065] {
        let mut rules = Rules::new(ms(0), false);
        rules.block(ms(1000));
        // The first one comes before the first look, and the next one after it.
        for repeat in (40..=last).step_by(25) {
            let now = ms(1000 + repeat);
            assert_eq!(go_on(&mut rules, now, false, ms(0)), None);
            assert!(!rules.down(now), "{repeat} of {last}");
        }
        // No more of them come, so now the system is believed.
        let end = ms(1000 + last) + LOOK;
        assert_eq!(rules.next_look(), Some(end));
        rules.look(end, false, ms(0));
        assert!(rules.down(end));

        // Or it goes up.
        rules.block(ms(3000));
        assert!(!rules.down(ms(3040)));
        assert!(!rules.up());
        assert!(rules.down(ms(3050)));
    }
}

/// Or the first press after each change of window would be lost.
#[test]
fn another_window_does_not_block_a_key_that_is_up() {
    let mut rules = Rules::new(ms(0), false);
    rules.look(ms(1000), false, ms(0));
    assert_eq!(rules.next_look(), None);
    assert!(rules.down(ms(1000)));
}

/// Always the same "random" numbers.
pub(crate) struct Dice(pub u64);

impl Dice {
    /// Below `sides`.
    pub fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

/// The promise of the plan: **the microphone never stays open.** A million steps with events that are
/// lost, come twice or come when the finger is up already, a system that sometimes cannot look, and a
/// thread that sometimes comes late.
#[test]
fn a_million_random_steps_never_leave_the_microphone_open() {
    random_steps(key(0x42));
    random_steps(Button::Back.into());
}

/// A button of the mouse does not repeat itself. And while it is up, the system sometimes says that it is
/// down.
///
/// The worst is both at once, for a key too: the "up" is lost, and then the system says "down" for up to a
/// minute. Nobody can see that, so only 30 seconds without speech end it.
fn random_steps(talk: Key) {
    const STEP: u64 = 20;
    let is_button = talk.button().is_some();
    let mut dice = Dice(0x2545_F491_4F6C_DD1D);
    let mut now = ms(1000);
    let mut rules = Rules::of(talk, now, false);
    // What the finger does, and since when.
    let (mut down, mut since) = (false, now);
    // The number of the press, and of the one that opened the microphone last.
    let (mut press, mut used) = (0_u64, 0);
    // On the lock screen: no events, and every key is "up".
    let mut blind = false;
    // The system says "down" for a button that is up, and how often that blocked it.
    let (mut lies, mut lied) = (false, 0_u32);
    let mut spoke = now;
    // The worst goes on until then, and the finger rests. Until then nobody speaks.
    let (mut worst, mut quiet) = (now, now);
    // When the system said "down" last although the key is up, and when the microphone opened.
    let (mut fooled, mut began) = (now, now);
    let mut longest = Time::ZERO;
    let (mut opened, mut not_down, mut late, mut silent) = (0_u32, 0_u32, 0_u32, 0_u32);
    // When a repeat comes that waited somewhere, and how often one opened the microphone.
    let mut waits: Option<Time> = None;
    let mut mistakes = 0_u32;
    for _ in 0..1_000_000 {
        let hangs = dice.roll(5000) == 0;
        now += ms(if hangs { 400 } else { 1 + dice.roll(STEP) });
        if now >= quiet && dice.roll(3) == 0 {
            spoke = now;
        }
        let says = (down || lies || now < worst) && !blind;
        if says && !down {
            fooled = now;
        }
        if rules.next_look().is_some_and(|next| next <= now) {
            match rules.look(now, says, spoke) {
                Some(Why::NotDown) => not_down += 1,
                Some(Why::Late) => late += 1,
                Some(Why::Silence) => silent += 1,
                _ => {}
            }
        }

        let mut events = [None; 3];
        events[2] = waits.take_if(|time| *time <= now).map(|_| true);
        match dice.roll(12) {
            // Nothing else happens then, or it would be over soon.
            _ if now < worst => {}
            0 => {
                (down, since) = (!down, now);
                press += u64::from(down);
                // One of eight is lost, and one of eight comes twice.
                events[0] = (dice.roll(8) > 0).then_some(down);
                events[1] = (dice.roll(8) == 0).then_some(down);
                if !down && dice.roll(2) == 0 {
                    waits = Some(now + ms(dice.roll(150)));
                }
                if !down && !blind && rules.is_held() && dice.roll(300) == 0 {
                    events = [None; 3];
                    worst = now + ms(dice.roll(60_000));
                    quiet = if dice.roll(2) == 0 { worst } else { now };
                }
            }
            // It repeats itself.
            1..=4 if down && !is_button => events[0] = Some(true),
            6 if is_button && dice.roll(20) == 0 => lies = !lies,
            // Another window comes in front.
            7 if is_button && dice.roll(20) == 0 && !rules.is_held() => {
                rules.look(now, says, spoke);
                lied += u32::from(says && !down && rules.is_blocked());
            }
            5 if dice.roll(20) == 0 => {
                blind = !blind;
                if !blind {
                    rules.block(now);
                }
            }
            _ => {}
        }
        for event in events.into_iter().flatten().filter(|_| !blind) {
            if !event {
                rules.up();
            } else if rules.down(now) {
                if down {
                    assert_ne!(press, used, "one press opened it twice");
                    used = press;
                    opened += 1;
                } else {
                    // Nobody can know that yet.
                    mistakes += 1;
                    since = now;
                }
                began = now;
                rules.look(now, down || lies || now < worst, spoke);
            }
        }
        if rules.is_held() && !down {
            longest = longest.max(now - since);
            // Since the system could know it.
            let open = now - since.max(fooled);
            assert!(open <= LOOK + ms(STEP), "open for {open:?} without a key");
            let silence = now - spoke.max(began);
            let most = SILENCE + LOOK + ms(STEP);
            assert!(silence <= most, "open for {silence:?} without speech");
        }
    }
    println!("{opened} holds, and {mistakes} by mistake");
    println!("Ended by looking: {not_down}, too late: {late}, blocked by a wrong \"down\": {lied}");
    println!("Ended by silence: {silent}, the longest without a key: {longest:?}");
    assert!(opened > 5000 && mistakes > 500 && not_down > 500 && late > 10);
    assert!(silent > 5 && longest > SILENCE);
    assert_eq!(lied > 100, is_button);
}
