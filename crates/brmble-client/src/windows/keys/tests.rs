//! **No test here asks Windows for keys or for the mouse.** The functions that would do that are imagined,
//! and the messages come from the test itself, to its own window.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize};
use std::sync::mpsc;
use std::thread;

use windows_sys::Win32::System::Threading::GetCurrentThread;
use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;
use windows_sys::Win32::UI::Accessibility::NotifyWinEvent;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_F8, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
};
use windows_sys::Win32::UI::Input::{RIDEV_NOLEGACY, RIM_TYPEHID};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EVENT_OEM_DEFINED_START, OBJID_WINDOW, PBT_APMRESUMEAUTOMATIC, PostMessageW,
};

use super::*;
use crate::Time;
use crate::call::whole::allocations;
use crate::talk_key::tests::{Dice, key};
use crate::talk_key::{Key, Rules};

/// Usages of the page "generic desktop".
const KEYS: u16 = 6;
const MOUSE: u16 = 2;
/// Usage, flags, and whether there was a window.
type Registered = (u16, RAWINPUTDEVICE_FLAGS, bool);

const F8: u16 = 0x42;
const RIGHT_CTRL: u16 = 0xE01D;
/// `RIM_INPUTSINK`: another program is in front. Windows itself does nothing with such a message.
const BEHIND: WPARAM = 1;

/// What a test has instead of Windows.
#[derive(Default)]
struct Imagined {
    registered: Mutex<Vec<Registered>>,
    /// This one cannot be had.
    refuses: AtomicU16,
    /// It goes on giving keys, whatever anybody says.
    goes_on: AtomicBool,
    /// So many keys come one after the other, always the next one before this one was looked at. The
    /// window gets them.
    typed: AtomicU64,
    window: AtomicUsize,
    /// A message has the number of its event.
    events: Mutex<Vec<Vec<u8>>>,
    read: AtomicU64,
    /// Somebody rings when so many keys were looked at.
    rings: Mutex<Option<(u64, Bell)>>,
    down: Mutex<Vec<VIRTUAL_KEY>>,
    asked: Mutex<Vec<VIRTUAL_KEY>>,
}

impl Windows for Imagined {
    fn register(&self, device: &RAWINPUTDEVICE) -> bool {
        assert_eq!(device.usUsagePage, 1);
        assert!([KEYS, MOUSE].contains(&device.usUsage));
        let has_window = !device.hwndTarget.is_null();
        let mut registered = self.registered.lock().unwrap();
        registered.push((device.usUsage, device.dwFlags, has_window));
        if device.dwFlags == RIDEV_REMOVE {
            !self.goes_on.load(Ordering::SeqCst)
        } else {
            self.refuses.load(Ordering::SeqCst) != device.usUsage
        }
    }

    fn read(&self, input: HRAWINPUT, buffer: &mut Buffer) -> u32 {
        let read = self.read.fetch_add(1, Ordering::SeqCst);
        if read < self.typed.load(Ordering::SeqCst) {
            let window = self.window.load(Ordering::SeqCst) as HWND;
            post(window, WM_INPUT, BEHIND, input as usize);
        }
        if let Some((_, bell)) = self.rings.lock().unwrap().take_if(|(at, _)| *at == read) {
            bell();
        }
        let events = self.events.lock().unwrap();
        let Some(event) = events.get(input as usize) else {
            return u32::MAX;
        };
        buffer.0[..event.len()].copy_from_slice(event);
        event.len() as u32
    }

    fn is_down(&self, key: VIRTUAL_KEY) -> bool {
        self.asked.lock().unwrap().push(key);
        self.down.lock().unwrap().contains(&key)
    }

    fn is_in_front(&self) -> bool {
        true
    }

    fn watch(&self, _: &Window) -> Option<Alarms> {
        None
    }
}

fn event(make: u16, flags: u32, virtual_key: VIRTUAL_KEY) -> Vec<u8> {
    const HEADER: usize = size_of::<RAWINPUTHEADER>();
    let size = HEADER + size_of::<RAWKEYBOARD>();
    let mut bytes = vec![0xAA; size];
    bytes[..4].copy_from_slice(&RIM_TYPEKEYBOARD.to_ne_bytes());
    bytes[4..8].copy_from_slice(&(size as u32).to_ne_bytes());
    for (index, word) in [make, flags as u16, 0, virtual_key].into_iter().enumerate() {
        bytes[HEADER + 2 * index..][..2].copy_from_slice(&word.to_ne_bytes());
    }
    bytes
}

/// What a mouse says. All but the buttons is something that nobody may care about.
fn mouse(changes: u16) -> Vec<u8> {
    let mut bytes = vec![0xAA; 48];
    bytes[..4].copy_from_slice(&RIM_TYPEMOUSE.to_ne_bytes());
    bytes[4..8].copy_from_slice(&48_u32.to_ne_bytes());
    // The header has 24 bytes, and `usButtonFlags` comes after the flags and two bytes of nothing.
    bytes[28..30].copy_from_slice(&changes.to_ne_bytes());
    bytes
}

/// Each button with its "down", its "up" and its virtual key, as Microsoft writes them.
const BUTTONS: [(Button, u16, u16, VIRTUAL_KEY); 3] = [
    (Button::Wheel, 0x0010, 0x0020, 4),
    (Button::Back, 0x0040, 0x0080, 5),
    (Button::Forward, 0x0100, 0x0200, 6),
];
const BACK_DOWN: u16 = 0x40;
const BACK_UP: u16 = 0x80;

/// Gives the bytes to the decoder, and checks that nothing is left of them.
fn hear(bytes: &[u8], size: u32, to: Listen) -> Heard {
    let mut buffer = Buffer::new();
    let length = bytes.len().min(Buffer::SIZE);
    buffer.0[..length].copy_from_slice(&bytes[..length]);
    let heard = decode(&mut buffer, size, to);
    assert!(buffer.0 == [0; Buffer::SIZE], "it was not wiped");
    heard
}

#[test]
fn only_the_chosen_key_is_heard() {
    let hear = |make, flags, virtual_key, to| {
        let bytes = event(make, flags, virtual_key);
        hear(&bytes, bytes.len() as u32, to)
    };
    let f8 = Listen::To(key(F8));
    assert!(hear(F8, 0, VK_F8, f8) == Heard::Down(VK_F8));
    assert!(hear(F8, RI_KEY_BREAK, VK_F8, f8) == Heard::Up(VK_F8));
    assert!(hear(F8, RI_KEY_E0, VK_F8, f8) == Heard::Other);
    // A program that makes keys and does not say where they are.
    assert!(hear(0, 0, VK_F8, f8) == Heard::Down(VK_F8));

    // Left and right.
    let right = Listen::To(key(RIGHT_CTRL));
    let left = Listen::To(key(0x1D));
    assert!(hear(0x1D, RI_KEY_E0, VK_CONTROL, right) == Heard::Down(VK_CONTROL));
    assert!(hear(0x1D, 0, VK_CONTROL, right) == Heard::Other);
    assert!(hear(0x1D, RI_KEY_E0, VK_CONTROL, left) == Heard::Other);
    // Pause begins like the left Ctrl.
    assert!(hear(0x1D, RI_KEY_E1, VK_CONTROL, left) == Heard::Other);

    for make in 0..=0xFF {
        for flags in [0, RI_KEY_E0, RI_KEY_E1] {
            let heard = hear(make, flags | RI_KEY_BREAK, 0x41, f8);
            assert!(make & 0x7F == F8 && flags == 0 || heard == Heard::Other);
        }
    }
    assert!(hear(OVERRUN, 0, VK_F8, f8) == Heard::Other);
    assert!(hear(F8, 0, NO_KEY, f8) == Heard::Other);

    assert!(hear(0x1E, 0, 0x41, Listen::Any) == Heard::Pressed(0x1E));
    assert!(hear(0x1D, RI_KEY_E0, VK_CONTROL, Listen::Any) == Heard::Pressed(RIGHT_CTRL));
    assert!(hear(0x1E, RI_KEY_BREAK, 0x41, Listen::Any) == Heard::Other);
}

#[test]
fn whatever_windows_gives_is_wiped_and_never_panics() {
    let f8 = Listen::To(key(F8));
    let good = event(F8, 0, VK_F8);
    let size = good.len() as u32;
    for wrong in [0, 1, size - 1, 65, u32::MAX] {
        assert!(hear(&good, wrong, f8) == Heard::Broken, "{wrong}");
    }

    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let all = [f8, Listen::Any, Listen::To(Button::Back.into())];
    for _ in 0..200_000 {
        let mut bytes = [0; Buffer::SIZE];
        bytes.fill_with(|| dice.roll(256) as u8);
        // Usually a keyboard or a mouse, or it would end at the first check.
        let kind = [RIM_TYPEKEYBOARD, RIM_TYPEMOUSE].get(dice.roll(3) as usize);
        if let Some(kind) = kind {
            bytes[..4].copy_from_slice(&kind.to_ne_bytes());
        }
        hear(&bytes, dice.roll(80) as u32, all[dice.roll(3) as usize]);
    }
}

/// One event can have several changes, and that is normal: somebody talks, shoots and turns the wheel. In
/// Mumble such an "up" was lost once, and the microphone stayed open.
#[test]
fn a_button_is_heard_whatever_else_the_mouse_does() {
    let hear = |changes, to| hear(&mouse(changes), 48, to);
    let f8 = Listen::To(key(F8));
    for changes in 0..=u16::MAX {
        for (button, down, up, virtual_key) in BUTTONS {
            let expected = match (changes & down != 0, changes & up != 0) {
                // Nobody knows which was last.
                (_, true) => Heard::Up(virtual_key),
                (true, false) => Heard::Down(virtual_key),
                (false, false) => Heard::Other,
            };
            assert!(
                hear(changes, Listen::To(button.into())) == expected,
                "{changes:x}"
            );
        }
        assert!(hear(changes, f8) == Heard::Other, "{changes:x}");
        let first = BUTTONS.iter().find(|button| changes & button.1 != 0);
        let expected = first.map_or(Heard::Other, |button| Heard::Clicked(button.0));
        assert!(hear(changes, Listen::Any) == expected, "{changes:x}");
    }
}

/// Every other byte is the same as in a good event.
#[test]
fn only_a_whole_event_of_a_mouse_is_a_button() {
    let back = Listen::To(Button::Back.into());
    let good = mouse(BACK_DOWN);
    for to in [back, Listen::Any] {
        assert!(hear(&good, 48, to) != Heard::Other);
        for size in (0..48).chain([65, u32::MAX]) {
            assert!(hear(&good, size, to) == Heard::Broken, "{size}");
        }
        // Another device, and a number that begins like that of the mouse.
        for kind in [RIM_TYPEHID, 3, 0x1_0000, u32::MAX] {
            let mut other = good.clone();
            other[..4].copy_from_slice(&kind.to_ne_bytes());
            assert!(hear(&other, 48, to) == Heard::Other, "{kind:x}");
        }
    }
    // A keyboard has other things in that place.
    for flags in 0..=0xFF {
        let bytes = event(F8, flags, BACK_DOWN);
        assert!(hear(&bytes, bytes.len() as u32, back) == Heard::Other);
    }
}

#[test]
fn the_left_one_does_not_stand_for_the_right_one() {
    let both = [
        (VK_CONTROL, 0x1D, VK_LCONTROL),
        (VK_CONTROL, RIGHT_CTRL, VK_RCONTROL),
        (VK_SHIFT, 0x2A, VK_LSHIFT),
        (VK_SHIFT, 0x36, VK_RSHIFT),
        (VK_MENU, 0x38, VK_LMENU),
        (VK_MENU, 0xE038, VK_RMENU),
        (VK_F8, F8, VK_F8),
    ];
    for (generic, code, exact) in both {
        assert_eq!(left_or_right(generic, code), exact, "{code:x}");
        assert_eq!(meanings(code), [exact; 2], "{code:x}");
    }
    // Num Lock decides which of the two it is.
    assert_eq!(meanings(0x47)[1], VK_NUMPAD7);
    assert_ne!(meanings(0x47)[0], VK_NUMPAD7);
}

type Test = (Arc<Imagined>, Ear<Imagined>);

fn listening(to: Listen) -> Test {
    let reader = Reader::new(Imagined::default());
    let mut ear = reader.ear().unwrap();
    ear.listen(Some(to)).unwrap();
    (reader.windows, ear)
}

fn post(window: HWND, message: u32, first: WPARAM, second: usize) {
    // SAFETY: a message with two numbers for a window of this test.
    let posted = unsafe { PostMessageW(window, message, first, second as LPARAM) };
    assert_ne!(posted, 0, "{}", io::Error::last_os_error());
}

/// As if a key moves.
fn moves(test: &Test, bytes: Vec<u8>) {
    let mut events = test.0.events.lock().unwrap();
    events.push(bytes);
    post(test.1.window.0, WM_INPUT, BEHIND, events.len() - 1);
}

fn next(ear: &mut Ear<Imagined>) -> KeyEvent {
    ear.next(Some(Duration::from_millis(500)))
}

/// Nothing is left to say.
fn is_quiet(ear: &mut Ear<Imagined>) -> bool {
    ear.next(Some(Duration::from_millis(20))) == KeyEvent::Nothing
}

#[test]
fn the_window_hears_the_key() {
    let mut test = listening(Listen::To(key(F8)));
    moves(&test, event(F8, 0, VK_F8));
    moves(&test, event(F8, RI_KEY_BREAK, VK_F8));
    assert!(next(&mut test.1) == KeyEvent::Down);
    assert!(next(&mut test.1) == KeyEvent::Up);
    assert!(is_quiet(&mut test.1));
    // An event that cannot be read may have been the "up".
    post(test.1.window.0, WM_INPUT, BEHIND, 99);
    assert!(next(&mut test.1) == KeyEvent::End(Why::Unreadable));
}

#[test]
fn the_window_hears_the_button() {
    let mut test = listening(Listen::To(Button::Back.into()));
    // It moves, the wheel turns, and the left button goes down and up, also together with ours.
    for changes in [
        0,
        0x0400,
        0x0001,
        BACK_DOWN | 0x0002,
        0,
        BACK_UP | 0x0001 | 0x0400,
    ] {
        moves(&test, mouse(changes));
    }
    assert!(next(&mut test.1) == KeyEvent::Down);
    assert!(next(&mut test.1) == KeyEvent::Up);
    // The other side button and the wheel button are not ours, and a short click counts as "up".
    for changes in [0x0100, 0x0200, 0x0010, 0x0020, BACK_DOWN | BACK_UP] {
        moves(&test, mouse(changes));
    }
    assert!(next(&mut test.1) == KeyEvent::Up);
    assert!(is_quiet(&mut test.1));

    // Windows is asked about this button only, and not about what the left one is now.
    *test.0.down.lock().unwrap() = vec![1, 2, 4, 6];
    assert!(!test.1.is_down());
    test.0.down.lock().unwrap().push(5);
    assert!(test.1.is_down());
    assert!(test.0.asked.lock().unwrap().iter().all(|key| *key == 5));

    // Windows only gives the mouse, so that is what is gone.
    let removal = GIDC_REMOVAL as WPARAM;
    post(test.1.window.0, WM_INPUT_DEVICE_CHANGE, removal, 0);
    assert!(next(&mut test.1) == KeyEvent::End(Why::MouseGone));
    post(test.1.window.0, WM_WTSSESSION_CHANGE, 7, 0);
    assert!(next(&mut test.1) == KeyEvent::End(Why::Session));
    post(test.1.window.0, WM_INPUT, BEHIND, 99);
    assert!(next(&mut test.1) == KeyEvent::End(Why::Unreadable));
}

/// Everything that a reader is and did, after 400 presses of the talk key with this many other events
/// around each: other keys, or what else a mouse does. The last number is how often its thread asked for
/// memory or gave it back.
fn typed_around(others: u64, talk: Key) -> (Vec<KeyEvent>, impl PartialEq, u64) {
    const TALK: [usize; 2] = [0, 1];
    let mut test = listening(Listen::To(talk));
    let mut events = vec![];
    if talk.button().is_some() {
        events.extend([mouse(BACK_DOWN), mouse(BACK_UP)]);
        // Movements, all changes of the other buttons, and both wheels.
        events.extend((0..0x1000).filter(|changes| changes & 0xC0 == 0).map(mouse));
    } else {
        events.extend([event(F8, 0, VK_F8), event(F8, RI_KEY_BREAK, VK_F8)]);
        for code in (1..0x7F).filter(|code| *code != F8) {
            events.push(event(code, 0, code + 0x20));
            events.push(event(code, RI_KEY_BREAK | RI_KEY_E0, code + 0x20));
        }
    }
    let count = events.len() as u64;
    *test.0.events.lock().unwrap() = events;
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    let windows = test.0.clone();
    let read = || windows.read.load(Ordering::SeqCst);
    let mut heard = Vec::new();
    let (mut allocated, mut all) = (0, 0);
    for _ in 0..400 {
        for talk in TALK {
            for part in 0..2 {
                for _ in 0..others / 4 {
                    let other = 2 + dice.roll(count - 2) as usize;
                    post(test.1.window.0, WM_INPUT, BEHIND, other);
                }
                if part == 0 {
                    post(test.1.window.0, WM_INPUT, BEHIND, talk);
                }
            }
            all += 1 + others / 4 * 2;
            let before = allocations();
            let mut event = next(&mut test.1);
            // On a busy computer the time can be over before the key was reached.
            while event == KeyEvent::Nothing && read() < all {
                event = next(&mut test.1);
            }
            while read() < all {
                assert!(test.1.next(Some(Duration::ZERO)) == KeyEvent::Nothing);
            }
            allocated += allocations() - before;
            heard.push(event);
        }
    }
    assert_eq!(read(), 800 + 400 * others);
    assert!(is_quiet(&mut test.1));
    let ear = &test.1;
    let state = (ear.open, ear.to, ear.meanings, ear.alarms.is_none());
    let registered = windows.registered.lock().unwrap().clone();
    let asked = windows.asked.lock().unwrap().clone();
    (heard, (state, registered, asked), allocated)
}

/// A million of them make no difference to a run without any.
#[test]
fn other_keys_leave_no_trace() {
    leaves_no_trace(key(F8));
}

/// Neither do a million movements and clicks.
#[test]
fn what_the_mouse_does_leaves_no_trace() {
    leaves_no_trace(Button::Back.into());
}

fn leaves_no_trace(talk: Key) {
    let (heard, state, allocated) = typed_around(2500, talk);
    let (alone, untouched, nothing) = typed_around(0, talk);
    assert_eq!(heard.len(), 800);
    assert!(
        heard
            .chunks(2)
            .all(|press| press == [KeyEvent::Down, KeyEvent::Up])
    );
    assert!(heard == alone);
    assert!(state == untouched);
    assert_eq!((allocated, nothing), (0, 0));
}

/// Somebody types without end. The thread still does its other work, and the call can still end.
#[test]
fn other_keys_do_not_hold_the_thread() {
    const ALL: u64 = 20_000;
    let mut test = listening(Listen::To(key(F8)));
    let window = test.1.window.0;
    test.0.window.store(window as usize, Ordering::SeqCst);
    test.0.typed.store(ALL, Ordering::SeqCst);
    moves(&test, event(0x1E, 0, 0x41));
    let windows = test.0.clone();
    let read = || windows.read.load(Ordering::SeqCst);
    // It is late already, so it comes back after the first one.
    assert!(test.1.next(Some(Duration::ZERO)) == KeyEvent::Nothing);
    assert_eq!(read(), 1);
    // Somebody rings before the wait, and then during it.
    let bell = test.1.bell();
    bell();
    assert!(test.1.next(None) == KeyEvent::Nothing);
    assert_eq!(read(), 1);
    *test.0.rings.lock().unwrap() = Some((1000, bell));
    assert!(test.1.next(None) == KeyEvent::Nothing);
    assert_eq!(read(), 1001);
}

/// Windows says no when it is asked to stop.
#[test]
fn a_stop_that_failed_is_no_stop() {
    const CALL: Registered = (KEYS, RIDEV_INPUTSINK | RIDEV_DEVNOTIFY, true);
    const END: Registered = (KEYS, RIDEV_REMOVE, false);
    let reader = Reader::new(Imagined::default());
    let windows = reader.windows.clone();
    let mut ear = reader.ear().unwrap();
    assert!(!ear.is_open());
    let f8 = Some(Listen::To(key(F8)));
    ear.listen(f8).unwrap();
    assert!(ear.is_open());
    windows.goes_on.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        assert!(ear.listen(None).is_err());
        assert!(ear.is_open());
    }
    // Nobody looks at what still comes, also not at the talk key.
    let mut test = (windows.clone(), ear);
    moves(&test, event(F8, 0, VK_F8));
    assert!(is_quiet(&mut test.1));
    assert_eq!(windows.read.load(Ordering::SeqCst), 0);
    // And nobody else gets the keyboard.
    let mut other = reader.ear().unwrap();
    let error = other.listen(f8).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
    assert!(!other.is_open());

    // The user wants the key back in the meantime.
    test.1.listen(f8).unwrap();
    moves(&test, event(F8, 0, VK_F8));
    assert!(next(&mut test.1) == KeyEvent::Down);
    let registered = || windows.registered.lock().unwrap().split_off(0);
    assert_eq!(registered(), [CALL, END, END, END, CALL]);
    assert!(other.listen(f8).is_err());

    windows.goes_on.store(false, Ordering::SeqCst);
    test.1.listen(None).unwrap();
    assert!(!test.1.is_open());
    test.1.listen(None).unwrap();
    assert_eq!(registered(), [END]);

    // The window goes, and that is the end in any case.
    test.1.listen(f8).unwrap();
    windows.goes_on.store(true, Ordering::SeqCst);
    drop(test);
    assert_eq!(registered(), [CALL, END, END, END]);
    other.listen(f8).unwrap();
}

/// A mouse does not take the place of a keyboard. If that goes on, nobody may believe that it stopped.
#[test]
fn a_keyboard_that_goes_on_is_not_forgotten_for_the_mouse() {
    const CALL: RAWINPUTDEVICE_FLAGS = RIDEV_INPUTSINK | RIDEV_DEVNOTIFY;
    let back = Some(Listen::To(Button::Back.into()));
    let f8 = Some(Listen::To(key(F8)));
    for (from, to, first, second) in [(f8, back, KEYS, MOUSE), (back, f8, MOUSE, KEYS)] {
        let reader = Reader::new(Imagined::default());
        let windows = reader.windows.clone();
        let registered = || windows.registered.lock().unwrap().split_off(0);
        let mut ear = reader.ear().unwrap();
        ear.listen(from).unwrap();
        windows.goes_on.store(true, Ordering::SeqCst);
        for _ in 0..2 {
            assert!(ear.listen(to).is_err());
            assert!(ear.is_open());
        }
        let end = (first, RIDEV_REMOVE, false);
        assert_eq!(registered(), [(first, CALL, true), end, end]);
        // Nobody looks at what comes, whichever of the two it is.
        let mut test = (windows.clone(), ear);
        moves(&test, event(F8, 0, VK_F8));
        moves(&test, mouse(BACK_DOWN));
        assert!(is_quiet(&mut test.1));
        assert_eq!(windows.read.load(Ordering::SeqCst), 0);
        assert!(reader.ear().unwrap().listen(to).is_err(), "it is not free");

        windows.goes_on.store(false, Ordering::SeqCst);
        test.1.listen(to).unwrap();
        assert_eq!(registered(), [end, (second, CALL, true)]);
        // One of the two is ours.
        moves(&test, event(F8, 0, VK_F8));
        moves(&test, mouse(BACK_DOWN));
        assert!(next(&mut test.1) == KeyEvent::Down);
    }
}

/// The thread was busy while the user was muted, and what he pressed then still waits.
#[test]
fn what_waits_from_before_does_not_count() {
    for talk in [key(F8), Button::Back.into()] {
        let mut test = listening(Listen::To(talk));
        let (down, up) = if talk.button().is_some() {
            (mouse(BACK_DOWN), mouse(BACK_UP))
        } else {
            (event(F8, 0, VK_F8), event(F8, RI_KEY_BREAK, VK_F8))
        };
        for bytes in [&down, &up, &down] {
            moves(&test, bytes.clone());
        }
        test.1.listen(None).unwrap();
        test.1.listen(Some(Listen::To(talk))).unwrap();
        assert!(is_quiet(&mut test.1));
        // Nobody looked at them.
        assert_eq!(test.0.read.load(Ordering::SeqCst), 0);
        moves(&test, up);
        assert!(next(&mut test.1) == KeyEvent::Up);
    }
}

/// Choosing needs both. If one of them cannot be had, the other one does not go on.
#[test]
fn half_a_choice_is_none() {
    const CHOICE: RAWINPUTDEVICE_FLAGS = RIDEV_DEVNOTIFY;
    let reader = Reader::new(Imagined::default());
    let mut ear = reader.ear().unwrap();
    let registered = || reader.windows.registered.lock().unwrap().split_off(0);
    reader.windows.refuses.store(MOUSE, Ordering::SeqCst);
    assert!(ear.listen(Some(Listen::Any)).is_err());
    assert!(!ear.is_open());
    let (keys, mouse) = ((KEYS, CHOICE, true), (MOUSE, CHOICE, true));
    assert_eq!(registered(), [keys, mouse, (KEYS, RIDEV_REMOVE, false)]);
    // Somebody else can have the keyboard now.
    let mut other = reader.ear().unwrap();
    other.listen(Some(Listen::To(key(F8)))).unwrap();
    drop(other);

    // It does not even stop. Then nobody may say that it did.
    reader.windows.goes_on.store(true, Ordering::SeqCst);
    assert!(ear.listen(Some(Listen::Any)).is_err());
    assert!(ear.is_open());
    assert!(reader.ear().unwrap().listen(Some(Listen::Any)).is_err());
}

#[test]
fn windows_is_asked_for_keys_only_while_somebody_listens() {
    const CALL: Registered = (KEYS, RIDEV_INPUTSINK | RIDEV_DEVNOTIFY, true);
    const CHOICE: [Registered; 2] = [
        (KEYS, RIDEV_DEVNOTIFY, true),
        (MOUSE, RIDEV_DEVNOTIFY, true),
    ];
    const END: Registered = (KEYS, RIDEV_REMOVE, false);
    const MOUSE_END: Registered = (MOUSE, RIDEV_REMOVE, false);
    let reader = Reader::new(Imagined::default());
    let windows = reader.windows.clone();
    let registered = || windows.registered.lock().unwrap().clone();
    let mut ear = reader.ear().unwrap();
    ear.listen(None).unwrap();
    assert!(registered().is_empty());

    ear.listen(Some(Listen::To(key(F8)))).unwrap();
    ear.listen(Some(Listen::To(key(F8)))).unwrap();
    assert_eq!(registered(), [CALL]);
    ear.listen(None).unwrap();
    assert_eq!(registered(), [CALL, END]);
    ear.listen(Some(Listen::Any)).unwrap();
    ear.listen(Some(Listen::To(key(RIGHT_CTRL)))).unwrap();
    drop(ear);
    let [keys, mouse] = CHOICE;
    let all = [CALL, END, keys, mouse, END, MOUSE_END, CALL, END];
    assert_eq!(registered(), all);

    // With a button it is the mouse, and never the keyboard.
    let mut ear = reader.ear().unwrap();
    ear.listen(Some(Listen::To(Button::Wheel.into()))).unwrap();
    ear.listen(Some(Listen::To(Button::Back.into()))).unwrap();
    drop(ear);
    let call = (MOUSE, CALL.1, true);
    let more = registered().split_off(all.len());
    assert_eq!(more, [call, MOUSE_END, call, MOUSE_END]);
    // Our own window would not get its keys and clicks any more.
    let without = |call: &Registered| call.1 & RIDEV_NOLEGACY == 0;
    assert!(registered().iter().all(without));

    // A message that was already on its way is not even read.
    let mut test = listening(Listen::To(key(F8)));
    moves(&test, event(F8, 0, VK_F8));
    test.1.listen(None).unwrap();
    assert!(is_quiet(&mut test.1));
    assert_eq!(test.0.read.load(Ordering::SeqCst), 0);
}

/// Windows gives the keys to the last window that asks, and the one before would never hear an "up".
#[test]
fn there_is_one_reader_at_a_time() {
    let reader = Reader::new(Imagined::default());
    let mut call = reader.ear().unwrap();
    let mut choice = reader.ear().unwrap();
    call.listen(Some(Listen::To(key(F8)))).unwrap();
    let error = choice.listen(Some(Listen::Any)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
    drop(choice);
    let mut choice = reader.ear().unwrap();
    call.listen(None).unwrap();
    choice.listen(Some(Listen::Any)).unwrap();
    drop(choice);

    // Who was refused does not keep it.
    reader.windows.refuses.store(KEYS, Ordering::SeqCst);
    assert!(call.listen(Some(Listen::To(key(F8)))).is_err());
    assert!(call.next(Some(Duration::ZERO)) == KeyEvent::Nothing);
    reader.windows.refuses.store(0, Ordering::SeqCst);
    call.listen(Some(Listen::To(key(F8)))).unwrap();
}

/// The "up" of the right Ctrl was lost, and the left one is down.
#[test]
fn windows_is_only_asked_about_the_chosen_key() {
    let mut test = listening(Listen::To(key(RIGHT_CTRL)));
    *test.0.down.lock().unwrap() = vec![VK_CONTROL, VK_LCONTROL];
    assert!(!test.1.is_down());
    moves(&test, event(0x1D, RI_KEY_E0, VK_CONTROL));
    assert!(next(&mut test.1) == KeyEvent::Down);
    assert!(!test.1.is_down());
    test.0.down.lock().unwrap().push(VK_RCONTROL);
    assert!(test.1.is_down());
    let asked = test.0.asked.lock().unwrap().clone();
    assert!(asked.iter().all(|key| *key == VK_RCONTROL), "{asked:?}");

    // While somebody chooses there is no such key.
    test.1.listen(Some(Listen::Any)).unwrap();
    assert!(!test.1.is_down());
    assert_eq!(test.0.asked.lock().unwrap().len(), asked.len());
}

#[test]
fn what_happens_to_the_computer_ends_a_hold() {
    let mut test = listening(Listen::To(key(F8)));
    let removal = GIDC_REMOVAL as WPARAM;
    let (suspend, resume) = (PBT_APMSUSPEND, PBT_APMRESUMEAUTOMATIC);
    for (message, first, expected) in [
        (
            WM_INPUT_DEVICE_CHANGE,
            removal,
            KeyEvent::End(Why::KeyboardGone),
        ),
        (WM_WTSSESSION_CHANGE, 7, KeyEvent::End(Why::Session)),
        (
            WM_POWERBROADCAST,
            suspend as WPARAM,
            KeyEvent::End(Why::Sleep),
        ),
        (WM_POWERBROADCAST, resume as WPARAM, KeyEvent::Look),
    ] {
        post(test.1.window.0, message, first, 0);
        assert!(next(&mut test.1) == expected, "{message} {first}");
    }
    // A keyboard that comes ends nothing.
    post(test.1.window.0, WM_INPUT_DEVICE_CHANGE, 1, 0);
    assert!(is_quiet(&mut test.1));

    let happens = |event| {
        let nobody = ptr::null_mut();
        // SAFETY: it only looks at the number of the event.
        unsafe { on_event(nobody, event, nobody, 0, 0, 0, 0) };
    };
    happens(EVENT_SYSTEM_FOREGROUND);
    assert!(next(&mut test.1) == KeyEvent::Look);
    // Both happen together, and the more important one counts.
    happens(EVENT_SYSTEM_DESKTOPSWITCH);
    happens(EVENT_SYSTEM_FOREGROUND);
    assert!(next(&mut test.1) == KeyEvent::End(Why::Session));
    assert!(is_quiet(&mut test.1));
}

/// The same way that Windows tells about another window in front, with an event that no program uses, and
/// only from this process.
struct Front(HWINEVENTHOOK);

impl Front {
    const EVENT: u32 = EVENT_OEM_DEFINED_START;

    fn new() -> Self {
        // SAFETY: the function is there for ever, and Windows calls it on this thread.
        let hook = unsafe {
            SetWinEventHook(
                Self::EVENT,
                Self::EVENT,
                ptr::null_mut(),
                Some(on_event),
                GetCurrentProcessId(),
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        assert!(!hook.is_null());
        Self(hook)
    }

    fn changes(window: HWND) {
        // SAFETY: takes numbers only, and it is a window of this test.
        unsafe { NotifyWinEvent(Self::EVENT, window, OBJID_WINDOW, 0) };
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        // SAFETY: made on this thread.
        unsafe { UnhookWinEvent(self.0) };
    }
}

/// The user goes to another window and presses the key there, some time later. Windows tells about the
/// window while the reader waits, and gives no message with that. If it is looked at only when the key
/// comes, that key is down already, and it seems to belong to something else.
#[test]
fn the_first_press_in_another_window_counts() {
    let mut test = listening(Listen::To(key(F8)));
    let _front = Front::new();
    let start = Instant::now();
    let now = || start.elapsed();
    let mut rules = Rules::new(Time::ZERO, false);
    let window = test.1.window.0 as usize;
    let windows = test.0.clone();
    windows.events.lock().unwrap().push(event(F8, 0, VK_F8));
    let (tell, looked) = mpsc::channel();
    let user = thread::spawn(move || {
        for _ in 0..3 {
            Front::changes(window as HWND);
            // Nothing else happens until it looked, so that it cannot be the key that wakes it.
            let looked = looked.recv_timeout(Duration::from_secs(4));
            looked.expect("it does not look before the next key");
        }
        windows.down.lock().unwrap().push(VK_F8);
        post(window as HWND, WM_INPUT, BEHIND, 0);
    });
    let mut looks = 0;
    loop {
        match test.1.next(Some(Duration::from_secs(5))) {
            KeyEvent::Look => {
                looks += 1;
                rules.look(now(), test.1.is_down(), Time::ZERO);
                tell.send(()).unwrap();
            }
            KeyEvent::Down => break,
            _ => panic!("something else"),
        }
    }
    user.join().unwrap();
    assert_eq!(looks, 3);
    assert!(rules.down(now()));
}

/// The thread was busy, and all of it waits: the other window, some other key, and the press. A look
/// before the press is heard would find that the key is down.
#[test]
fn a_press_that_waits_comes_before_the_look() {
    let mut test = listening(Listen::To(key(F8)));
    see(KeyEvent::Look);
    for _ in 0..3 {
        moves(&test, event(0x1E, 0, 0x41));
    }
    moves(&test, event(F8, 0, VK_F8));
    assert!(next(&mut test.1) == KeyEvent::Down);
    assert!(next(&mut test.1) == KeyEvent::Look);
    // What ends a hold does not wait for keys.
    moves(&test, event(0x1E, 0, 0x41));
    moves(&test, event(F8, RI_KEY_BREAK, VK_F8));
    post(test.1.window.0, WM_WTSSESSION_CHANGE, 7, 0);
    moves(&test, event(F8, 0, VK_F8));
    see(KeyEvent::End(Why::Session));
    assert!(next(&mut test.1) == KeyEvent::End(Why::Session));
    assert!(next(&mut test.1) == KeyEvent::Up);
}

#[test]
fn the_bell_wakes_the_thread() {
    let mut test = listening(Listen::To(key(F8)));
    let bell = test.1.bell();
    // Also if it rang before.
    bell();
    assert!(test.1.next(None) == KeyEvent::Nothing);
    let ringer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        bell();
    });
    assert!(test.1.next(None) == KeyEvent::Nothing);
    ringer.join().unwrap();

    let start = Instant::now();
    assert!(test.1.next(Some(Duration::from_millis(50))) == KeyEvent::Nothing);
    assert!(start.elapsed() >= Duration::from_millis(49));
}

/// It hears no keys, but it asks Windows for real messages. So it only runs on a build server and not on
/// a computer that somebody uses.
#[test]
fn the_alarms_start_and_stop() {
    if std::env::var_os("CI").is_none() {
        println!("not on this computer");
        return;
    }
    let window = Window::new().unwrap();
    for _ in 0..3 {
        let alarms = Alarms::new(&window);
        assert!(alarms.windows.iter().all(|hook| !hook.is_null()));
        assert_ne!(alarms.sleep, 0);
        println!("session: {}", alarms.session);
    }
}

/// From the message to the key thread, 10,000 times. The way from the keyboard to the message is the
/// part of Windows, and no test can measure it without a key.
///
/// `cargo test --release -p brmble-client --lib from_the_message -- --ignored --nocapture`
#[test]
#[ignore = "takes half a minute, and is a measurement"]
fn the_time_from_the_message_to_the_thread() {
    measure_the_delay(key(F8), event(F8, 0, VK_F8), 0);
}

/// The same for a button, while the mouse moves 8,000 times per second.
#[test]
#[ignore = "takes half a minute, and is a measurement"]
fn the_time_from_the_message_to_the_thread_with_a_mouse() {
    measure_the_delay(Button::Back.into(), mouse(BACK_DOWN), 16);
}

/// Waits without sleep, because a sleep is longer than the time between two movements.
fn spin_until(time: Instant) {
    while Instant::now() < time {
        std::hint::spin_loop();
    }
}

/// Before each press come so many `movements`, in 2 ms.
fn measure_the_delay(talk: Key, down: Vec<u8>, movements: u32) {
    const COUNT: usize = 10_000;
    const PAUSE: Duration = Duration::from_millis(2);
    crate::windows::raise_thread_priority();
    let mut test = listening(Listen::To(talk));
    *test.0.events.lock().unwrap() = vec![down, mouse(0)];
    let window = test.1.window.0 as usize;
    let start = Instant::now();
    let posted: Arc<Vec<AtomicU64>> = Arc::new((0..COUNT).map(|_| AtomicU64::new(0)).collect());
    let times = posted.clone();
    let sender = thread::spawn(move || {
        for time in &*times {
            if movements == 0 {
                thread::sleep(PAUSE);
            }
            let begin = Instant::now();
            for movement in 1..=movements {
                spin_until(begin + PAUSE * movement / movements);
                post(window as HWND, WM_INPUT, BEHIND, 1);
            }
            time.store(start.elapsed().as_nanos() as u64, Ordering::SeqCst);
            post(window as HWND, WM_INPUT, BEHIND, 0);
        }
    });
    let mut delays = Vec::with_capacity(COUNT);
    for time in &*posted {
        assert!(test.1.next(None) == KeyEvent::Down);
        let now = start.elapsed().as_nanos() as u64;
        delays.push((now - time.load(Ordering::SeqCst)) as f64 / 1e6);
    }
    sender.join().unwrap();
    delays.sort_by(f64::total_cmp);
    let at = |share: f64| delays[((COUNT - 1) as f64 * share) as usize];
    println!(
        "p50 {:.3} ms, p95 {:.3}, p99 {:.3}, p99.9 {:.3}, most {:.3}",
        at(0.5),
        at(0.95),
        at(0.99),
        at(0.999),
        at(1.0)
    );
    // The plan: 2 ms on a quiet computer, and 10 ms on a busy one.
    assert!(at(0.99) <= 10.0);
}

/// How much the processor worked for this thread, in a unit of its own.
fn cycles() -> u64 {
    let mut cycles = 0;
    // SAFETY: the number is valid during the call, and a thread always has a handle of itself.
    let known = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
    assert_ne!(known, 0, "{}", io::Error::last_os_error());
    cycles
}

/// So many of them are a second of work. Another program can only take some away, so the most counts.
fn cycles_per_second() -> f64 {
    let once = |_| {
        let (start, before) = (Instant::now(), cycles());
        spin_until(start + Duration::from_millis(50));
        (cycles() - before) as f64 / start.elapsed().as_secs_f64()
    };
    (0..5).map(once).fold(1.0, f64::max)
}

/// What a mouse costs that moves all the time, with one click per second: the work of our thread. **Not in
/// it:** what Windows does to make an event and to bring it here, and the real call that reads it. The
/// events are made up and go to the window of this test only.
///
/// `cargo test --release -p brmble-client --lib a_moving_mouse -- --ignored --nocapture`
#[test]
#[ignore = "takes half a minute, and is a measurement"]
fn what_a_moving_mouse_costs() {
    const SECONDS: u32 = 5;
    /// No more than this for one event, in microseconds.
    const EACH: f64 = 5.0;
    /// A thread can have 10,000 messages that wait.
    const WAITING: u32 = 5000;
    let per_second = cycles_per_second();
    let mut too_much = Vec::new();
    // Movements per second, and the most that is allowed, in percent of one processor.
    for (rate, most) in [(0, 0.5), (125, 0.5), (1000, 0.5), (4000, 3.0), (8000, 3.0)] {
        let mut test = listening(Listen::To(Button::Back.into()));
        *test.0.events.lock().unwrap() = vec![mouse(0), mouse(BACK_DOWN), mouse(BACK_UP)];
        let window = test.1.window.0 as usize;
        let start = Instant::now();
        let sender = thread::spawn(move || {
            let send = |event| post(window as HWND, WM_INPUT, BEHIND, event);
            for second in 0..SECONDS {
                let begin = start + Duration::from_secs(second.into());
                for movement in 1..=rate {
                    spin_until(begin + Duration::from_secs(1) * movement / rate);
                    send(0);
                }
                spin_until(begin + Duration::from_secs(1));
                send(1);
                send(2);
            }
        });
        // A new thread asks for memory, so this comes after it.
        let before = (cycles(), allocations());
        for _ in 0..SECONDS {
            assert!(test.1.next(None) == KeyEvent::Down);
            assert!(test.1.next(None) == KeyEvent::Up);
        }
        let worked = (cycles() - before.0) as f64 / per_second;
        let (time, allocated) = (start.elapsed().as_secs_f64(), allocations() - before.1);
        sender.join().unwrap();
        assert_eq!(allocated, 0);
        let share = 100.0 * worked / time;
        let each = 1e6 * worked / f64::from((rate + 2) * SECONDS);
        println!("{rate:5} per second: {share:.3}% of one processor, {each:.2} us for each");
        if share > most || (rate > 0 && each > EACH) {
            too_much.push(rate);
        }
    }
    // How much of that is waking up: here all of them wait already.
    let mut test = listening(Listen::To(Button::Back.into()));
    *test.0.events.lock().unwrap() = vec![mouse(0), mouse(BACK_DOWN)];
    for _ in 0..WAITING {
        post(test.1.window.0, WM_INPUT, BEHIND, 0);
    }
    post(test.1.window.0, WM_INPUT, BEHIND, 1);
    let before = cycles();
    assert!(test.1.next(None) == KeyEvent::Down);
    let worked = (cycles() - before) as f64 / per_second;
    let each = 1e6 * worked / f64::from(WAITING + 1);
    println!("without waking up: {each:.2} us for each");
    assert!(too_much.is_empty(), "too much work at {too_much:?}");
}
