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
    pub broken: AtomicBool,
    /// Refuses to listen this often.
    pub busy: AtomicU32,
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
        Choice::default().run(self, limit)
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
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, fewer)
            .is_ok()
        {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
        *self.0.listening.lock().unwrap() = to;
        Ok(())
    }

    fn is_down(&mut self) -> bool {
        false
    }

    fn next(&mut self, wait: Option<Duration>) -> KeyEvent {
        let any = *self.0.listening.lock().unwrap() == Some(Listen::Any);
        if let Some(code) = self.0.presses.lock().unwrap().pop_front_if(|_| any) {
            return KeyEvent::Pressed(code);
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
    let no_setting = ["", "key:", "key:1d", "key:+01d", "key:001dd", "key:00zz"];
    let other_kinds = ["e01d", "mouse:0004"];
    // Escape, the Windows keys, Pause, no key, an "up", and other prefixes.
    let refused = ["key:0001", "key:e05b", "key:e05c", "key:e11d", "key:e02a"];
    let no_key = ["key:0000", "key:009d", "key:f01d"];
    let all = no_setting.iter().chain(&other_kinds);
    for setting in all.chain(&refused).chain(&no_key) {
        assert!(Key::parse(setting).is_none(), "{setting}");
    }
}

/// It would be in a log or an error text one day.
#[test]
fn a_key_does_not_show_itself() {
    let text = format!("{:?} {:?}", key(0x42), Listen::To(key(0xE01D)));
    assert!(!text.contains(char::is_numeric), "{text}");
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

#[test]
fn choosing_stops_when_it_is_dropped() {
    let keyboard = Imagined::default();
    let choosing = Choosing::start(Arc::new(keyboard.clone())).unwrap();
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
/// lost or come twice, a system that sometimes cannot look, and a thread that sometimes comes late.
#[test]
fn a_million_random_steps_never_leave_the_microphone_open() {
    const STEP: u64 = 20;
    let mut dice = Dice(0x2545_F491_4F6C_DD1D);
    let mut now = ms(1000);
    let mut rules = Rules::new(now, false);
    // What the finger does, and since when.
    let (mut down, mut since) = (false, now);
    // The number of the press, and of the one that opened the microphone last.
    let (mut press, mut used) = (0_u64, 0);
    // On the lock screen: no events, and every key is "up".
    let mut blind = false;
    let mut spoke = now;
    let (mut opened, mut not_down, mut late) = (0_u32, 0_u32, 0_u32);
    for _ in 0..1_000_000 {
        let hangs = dice.roll(5000) == 0;
        now += ms(if hangs { 400 } else { 1 + dice.roll(STEP) });
        if dice.roll(3) == 0 {
            spoke = now;
        }
        if rules.next_look().is_some_and(|next| next <= now) {
            match rules.look(now, down && !blind, spoke) {
                Some(Why::NotDown) => not_down += 1,
                Some(Why::Late) => late += 1,
                _ => {}
            }
        }

        let mut events = [None; 2];
        match dice.roll(12) {
            0 => {
                (down, since) = (!down, now);
                press += u64::from(down);
                // One of eight is lost, and one of eight comes twice.
                events = [dice.roll(8) > 0, dice.roll(8) == 0].map(|comes| comes.then_some(down));
            }
            // It repeats itself.
            1..=4 if down => events[0] = Some(true),
            5 if dice.roll(20) == 0 => {
                blind = !blind;
                if !blind {
                    // Another window comes in front, so we ask again.
                    rules.look(now, down, spoke);
                }
            }
            _ => {}
        }
        for event in events.into_iter().flatten().filter(|_| !blind) {
            if !event {
                rules.up();
            } else if rules.down(now) {
                assert!(down, "nobody pressed it");
                assert_ne!(press, used, "one press opened it twice");
                used = press;
                opened += 1;
                rules.look(now, true, spoke);
            }
        }
        if rules.is_held() && !down {
            let open = now - since;
            assert!(open <= LOOK + ms(STEP), "open for {open:?} without a key");
        }
    }
    println!("{opened} holds. Ended by looking: {not_down}, too late: {late}");
    assert!(opened > 5000 && not_down > 500 && late > 10);
}
