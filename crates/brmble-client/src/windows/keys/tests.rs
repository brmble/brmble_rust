//! **No test here asks Windows for keys.** The functions that would do that are imagined, and the
//! messages come from the test itself, to its own window.

use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::thread;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_F8, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
};
use windows_sys::Win32::UI::Input::{RIDEV_NOLEGACY, RIM_TYPEMOUSE};
use windows_sys::Win32::UI::WindowsAndMessaging::{PBT_APMRESUMEAUTOMATIC, PostMessageW};

use super::*;
use crate::talk_key::tests::{Dice, key};

const F8: u16 = 0x42;
const RIGHT_CTRL: u16 = 0xE01D;
/// `RIM_INPUTSINK`: another program is in front. Windows itself does nothing with such a message.
const BEHIND: WPARAM = 1;

/// What a test has instead of Windows.
#[derive(Default)]
struct Imagined {
    /// Flags, and whether there was a window.
    registered: Mutex<Vec<(RAWINPUTDEVICE_FLAGS, bool)>>,
    refuses: AtomicBool,
    /// A message has the number of its event.
    events: Mutex<Vec<Vec<u8>>>,
    read: AtomicU64,
    down: Mutex<Vec<VIRTUAL_KEY>>,
    asked: Mutex<Vec<VIRTUAL_KEY>>,
}

impl Windows for Imagined {
    fn register(&self, device: &RAWINPUTDEVICE) -> bool {
        // Generic desktop, keyboard.
        assert_eq!((device.usUsagePage, device.usUsage), (1, 6));
        let mut registered = self.registered.lock().unwrap();
        registered.push((device.dwFlags, !device.hwndTarget.is_null()));
        !self.refuses.load(Ordering::SeqCst)
    }

    fn read(&self, input: HRAWINPUT, buffer: &mut Buffer) -> u32 {
        self.read.fetch_add(1, Ordering::SeqCst);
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
    let mut mouse = good;
    mouse[..4].copy_from_slice(&RIM_TYPEMOUSE.to_ne_bytes());
    mouse.resize(48, 0xAA);
    assert!(hear(&mouse, 48, f8) == Heard::Other);

    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    for _ in 0..100_000 {
        let mut bytes = [0; Buffer::SIZE];
        bytes.fill_with(|| dice.roll(256) as u8);
        // Usually a keyboard, or it would end at the first check.
        if dice.roll(4) > 0 {
            bytes[..4].copy_from_slice(&RIM_TYPEKEYBOARD.to_ne_bytes());
        }
        let to = if dice.roll(2) == 0 { f8 } else { Listen::Any };
        hear(&bytes, dice.roll(80) as u32, to);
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

/// They leave nothing behind, and they cannot keep the thread from its other work.
#[test]
fn other_keys_leave_no_trace() {
    let mut test = listening(Listen::To(key(F8)));
    let before = (test.1.to, test.1.meanings);
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    for round in 1..=50 {
        for _ in 0..2000 {
            let code = 1 + dice.roll(0x40) as u16;
            moves(&test, event(code, dice.roll(2) as u32, code + 0x20));
        }
        let read = || test.0.read.load(Ordering::SeqCst);
        // It is late already, so it comes back after the first one.
        assert!(test.1.next(Some(Duration::ZERO)) == KeyEvent::Nothing);
        assert_eq!(read(), 2000 * (round - 1) + 1);
        while read() < 2000 * round {
            assert!(is_quiet(&mut test.1));
        }
        test.0.events.lock().unwrap().clear();
    }
    assert!((test.1.to, test.1.meanings) == before);
    assert!(test.0.asked.lock().unwrap().is_empty());
    moves(&test, event(F8, 0, VK_F8));
    assert!(next(&mut test.1) == KeyEvent::Down);
}

#[test]
fn windows_is_asked_for_keys_only_while_somebody_listens() {
    const CALL: (RAWINPUTDEVICE_FLAGS, bool) = (RIDEV_INPUTSINK | RIDEV_DEVNOTIFY, true);
    const CHOICE: (RAWINPUTDEVICE_FLAGS, bool) = (RIDEV_DEVNOTIFY, true);
    const END: (RAWINPUTDEVICE_FLAGS, bool) = (RIDEV_REMOVE, false);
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
    assert_eq!(registered(), [CALL, END, CHOICE, END, CALL, END]);
    // Our own window would not get its keys any more.
    let without = |call: &(RAWINPUTDEVICE_FLAGS, bool)| call.0 & RIDEV_NOLEGACY == 0;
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
    reader.windows.refuses.store(true, Ordering::SeqCst);
    assert!(call.listen(Some(Listen::To(key(F8)))).is_err());
    assert!(call.next(Some(Duration::ZERO)) == KeyEvent::Nothing);
    reader.windows.refuses.store(false, Ordering::SeqCst);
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
    const COUNT: usize = 10_000;
    crate::windows::raise_thread_priority();
    let mut test = listening(Listen::To(key(F8)));
    *test.0.events.lock().unwrap() = vec![event(F8, 0, VK_F8)];
    let window = test.1.window.0 as usize;
    let start = Instant::now();
    let posted: Arc<Vec<AtomicU64>> = Arc::new((0..COUNT).map(|_| AtomicU64::new(0)).collect());
    let times = posted.clone();
    let sender = thread::spawn(move || {
        for time in &*times {
            thread::sleep(Duration::from_millis(2));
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
