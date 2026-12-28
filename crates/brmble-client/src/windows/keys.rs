//! The keyboard or the mouse, also while another program is in front, with Raw Input.
//!
//! **This is the only place that ever gets a key that is not the talk key**, and there it gets as far as
//! [`decode`]: one comparison in one buffer, which is then wiped. No other function knows that there was
//! one. Nothing here counts, stores, prints or logs keys, in no kind of build.
//!
//! The same goes for the mouse, and Windows only gives that if the talk key is one of its buttons. Of each
//! event one number is read, which says what buttons changed. Where the mouse is, or how it moves, nobody
//! looks at.
//!
//! Windows is asked for keys and for the mouse by [`Ear::listen`] and nowhere else.

use std::cell::Cell;
use std::mem::offset_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use std::{fmt, io, ptr};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT,
    WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Power::{
    HPOWERNOTIFY, RegisterSuspendResumeNotification, UnregisterSuspendResumeNotification,
};
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, INFINITE, SetEvent, WaitForSingleObject,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyNameTextW, MAPVK_VK_TO_VSC_EX, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW,
    VIRTUAL_KEY, VK_CONTROL, VK_DECIMAL, VK_MBUTTON, VK_MENU, VK_NUMPAD0, VK_NUMPAD1, VK_NUMPAD4,
    VK_NUMPAD7, VK_SHIFT, VK_XBUTTON1, VK_XBUTTON2,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER, RAWKEYBOARD,
    RAWMOUSE, RID_INPUT, RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD,
    RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND, GIDC_REMOVAL, GetForegroundWindow,
    GetWindowThreadProcessId, HWND_MESSAGE, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx,
    PBT_APMSUSPEND, PM_REMOVE, PeekMessageW, QS_ALLINPUT, RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1,
    RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_4_UP, RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_BUTTON_5_UP,
    RI_MOUSE_MIDDLE_BUTTON_DOWN, RI_MOUSE_MIDDLE_BUTTON_UP, RIM_INPUT, RegisterClassW,
    WINEVENT_OUTOFCONTEXT, WM_INPUT, WM_INPUT_DEVICE_CHANGE, WM_POWERBROADCAST,
    WM_WTSSESSION_CHANGE, WNDCLASSW,
};
use windows_sys::core::w;
use zeroize::Zeroize;

use crate::talk_key::{Bell, Button, KeyEvent, Keyboard, Listen, Listener, Why};

/// `KEYBOARD_OVERRUN_MAKE_CODE`: more keys at once than the keyboard can tell.
const OVERRUN: u16 = 0xFF;
/// From here on a virtual key is a part of a longer code, and no key.
const NO_KEY: u16 = 0xFF;
/// At the end Windows is asked this often to stop giving keys. After that the window is gone.
const LAST_TRIES: u32 = 3;

/// See [`crate::talk_key::keyboard`]. Windows gives the keys of a process to one window only, so there is
/// one reader for all.
pub fn keyboard() -> Arc<dyn Keyboard> {
    static KEYBOARD: OnceLock<Arc<Reader<System>>> = OnceLock::new();
    KEYBOARD
        .get_or_init(|| Arc::new(Reader::new(System)))
        .clone()
}

/// What the present layout calls the key with this scan code.
pub fn name(code: u16) -> Option<String> {
    // Num Lock has no prefix, but its name is in the table of those that do.
    let extended = code >> 8 == 0xE0 || code == 0x45;
    let place = i32::from(code & 0xFF) << 16 | i32::from(extended) << 24;
    let mut text = [0; 64];
    // SAFETY: the buffer is valid during the call, and its size is right.
    let length = unsafe { GetKeyNameTextW(place, text.as_mut_ptr(), text.len() as i32) };
    let text = text.get(..usize::try_from(length).ok()?)?;
    (!text.is_empty()).then(|| String::from_utf16_lossy(text))
}

/// What the reader needs from Windows. Tests have their own, so **no test ever gets a key**.
trait Windows: Send + Sync + 'static {
    /// Starts or stops the keys. `false` if Windows refuses.
    fn register(&self, device: &RAWINPUTDEVICE) -> bool;

    /// Puts an event in the buffer. Returns its size, or what is no size if there is none.
    fn read(&self, input: HRAWINPUT, buffer: &mut Buffer) -> u32;

    fn is_down(&self, key: VIRTUAL_KEY) -> bool;

    /// Whether the window that has the focus is one of this program.
    fn is_in_front(&self) -> bool;

    /// Everything that is no key.
    fn watch(&self, window: &Window) -> Option<Alarms>;
}

struct System;

impl Windows for System {
    fn register(&self, device: &RAWINPUTDEVICE) -> bool {
        // SAFETY: one device, and its size is right.
        unsafe { RegisterRawInputDevices(device, 1, size_of::<RAWINPUTDEVICE>() as u32) != 0 }
    }

    fn read(&self, input: HRAWINPUT, buffer: &mut Buffer) -> u32 {
        let mut size = size_of::<Buffer>() as u32;
        let header = size_of::<RAWINPUTHEADER>() as u32;
        let place = ptr::from_mut(buffer).cast();
        // SAFETY: the buffer is valid during the call, is aligned for this and has this size.
        unsafe { GetRawInputData(input, RID_INPUT, place, &mut size, header) }
    }

    fn is_down(&self, key: VIRTUAL_KEY) -> bool {
        // SAFETY: takes and gives numbers only.
        let state = unsafe { GetAsyncKeyState(key.into()) };
        // The highest bit. The lowest one says that it was pressed since somebody asked last.
        state < 0
    }

    fn is_in_front(&self) -> bool {
        let mut process = 0;
        // SAFETY: the number is valid during the call. No window gives no number.
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
        // SAFETY: only gives a number.
        process == unsafe { GetCurrentProcessId() }
    }

    fn watch(&self, window: &Window) -> Option<Alarms> {
        Some(Alarms::new(window))
    }
}

/// What Windows gives, each only if somebody asked for it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Device {
    Keyboard,
    Mouse,
}

impl Device {
    const ALL: [Self; 2] = [Self::Keyboard, Self::Mouse];

    /// What is needed to hear this, and nothing more.
    fn needed(to: Listen) -> &'static [Self] {
        match to {
            Listen::To(key) if key.button().is_some() => &[Self::Mouse],
            Listen::To(_) => &[Self::Keyboard],
            Listen::Any => &Self::ALL,
        }
    }

    /// On the usage page "generic desktop".
    fn usage(self) -> u16 {
        match self {
            Self::Keyboard => 6,
            Self::Mouse => 2,
        }
    }
}

/// One event of Raw Input: a header and the part of a keyboard, 40 bytes, or that of a mouse, 48.
#[repr(C, align(8))]
struct Buffer([u8; Buffer::SIZE]);

impl Buffer {
    const SIZE: usize = 64;

    fn new() -> Self {
        Self([0; Self::SIZE])
    }

    fn word(&self, place: usize) -> u16 {
        u16::from_ne_bytes([self.0[place], self.0[place + 1]])
    }
}

/// What an event says about the keys and buttons that we listen to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Heard {
    /// Nothing, and nobody can know more about it.
    Other,
    Down(VIRTUAL_KEY),
    Up(VIRTUAL_KEY),
    /// Only while the user chooses a key.
    Pressed(u16),
    /// The same for a button of the mouse.
    Clicked(Button),
    Broken,
}

const HEADER: usize = size_of::<RAWINPUTHEADER>();
const KEY_EVENT: usize = HEADER + size_of::<RAWKEYBOARD>();
const MOUSE_EVENT: usize = HEADER + size_of::<RAWMOUSE>();
const _: () = assert!(KEY_EVENT <= Buffer::SIZE && MOUSE_EVENT <= Buffer::SIZE);

/// Compares the event with the key, and wipes it.
fn decode(buffer: &mut Buffer, size: u32, to: Listen) -> Heard {
    let heard = compare(buffer, size, to);
    buffer.0.zeroize();
    heard
}

fn compare(buffer: &Buffer, size: u32, to: Listen) -> Heard {
    let size = size as usize;
    if !(HEADER..=Buffer::SIZE).contains(&size) {
        return Heard::Broken;
    }
    // The type is the first field of the header, and a small number.
    let kind = u32::from(buffer.word(0)) | u32::from(buffer.word(2)) << 16;
    match kind {
        RIM_TYPEKEYBOARD if size >= KEY_EVENT => compare_key(buffer, to),
        RIM_TYPEMOUSE if size >= MOUSE_EVENT => compare_buttons(buffer, to),
        RIM_TYPEKEYBOARD | RIM_TYPEMOUSE => Heard::Broken,
        _ => Heard::Other,
    }
}

/// One event can have several changes of buttons, together with the wheel and with a movement. So each
/// button is looked at by itself. If ours went down and up in one event, nobody knows which was last, and
/// it counts as "up".
fn compare_buttons(buffer: &Buffer, to: Listen) -> Heard {
    // `usButtonFlags`, the first part of the union.
    let changes = u32::from(buffer.word(HEADER + offset_of!(RAWMOUSE, Anonymous)));
    let went = |button| {
        let (down, up) = match button {
            Button::Wheel => (RI_MOUSE_MIDDLE_BUTTON_DOWN, RI_MOUSE_MIDDLE_BUTTON_UP),
            Button::Back => (RI_MOUSE_BUTTON_4_DOWN, RI_MOUSE_BUTTON_4_UP),
            Button::Forward => (RI_MOUSE_BUTTON_5_DOWN, RI_MOUSE_BUTTON_5_UP),
        };
        (changes & down != 0, changes & up != 0)
    };
    match to {
        Listen::To(key) => match key.button().map(|button| (button, went(button))) {
            Some((button, (_, true))) => Heard::Up(button_key(button)),
            Some((button, (true, false))) => Heard::Down(button_key(button)),
            _ => Heard::Other,
        },
        Listen::Any => {
            let clicked = Button::ALL.into_iter().find(|button| went(*button).0);
            clicked.map_or(Heard::Other, Heard::Clicked)
        }
    }
}

/// `GetAsyncKeyState` has these for the buttons of the device. Swapping left and right changes nothing
/// about them.
fn button_key(button: Button) -> VIRTUAL_KEY {
    match button {
        Button::Wheel => VK_MBUTTON,
        Button::Back => VK_XBUTTON1,
        Button::Forward => VK_XBUTTON2,
    }
}

fn compare_key(buffer: &Buffer, to: Listen) -> Heard {
    // MakeCode, Flags, Reserved, VKey.
    let make = buffer.word(HEADER);
    let flags = u32::from(buffer.word(HEADER + 2));
    let virtual_key = buffer.word(HEADER + 6);
    if make == OVERRUN || virtual_key >= NO_KEY {
        return Heard::Other;
    }
    let code = match make & 0x7F {
        // Programs that make keys do not always give a place.
        // SAFETY: takes and gives numbers only.
        0 => unsafe { MapVirtualKeyW(virtual_key.into(), MAPVK_VK_TO_VSC_EX) as u16 },
        place if flags & RI_KEY_E0 != 0 => 0xE000 | place,
        place if flags & RI_KEY_E1 != 0 => 0xE100 | place,
        place => place,
    };
    let down = flags & RI_KEY_BREAK == 0;
    match to {
        Listen::To(key) if key.code() != Some(code) => Heard::Other,
        Listen::To(_) if down => Heard::Down(virtual_key),
        Listen::To(_) => Heard::Up(virtual_key),
        Listen::Any if down => Heard::Pressed(code),
        Listen::Any => Heard::Other,
    }
}

/// Events only say "Ctrl", "Shift" or "Alt". Which of the two it is, its place says. If both had one
/// name, a lost "up" of the right one could not be seen while the left one is down.
fn left_or_right(virtual_key: VIRTUAL_KEY, code: u16) -> VIRTUAL_KEY {
    match virtual_key {
        VK_CONTROL | VK_SHIFT | VK_MENU => by_place(code).unwrap_or(virtual_key),
        _ => virtual_key,
    }
}

fn by_place(code: u16) -> Option<VIRTUAL_KEY> {
    // SAFETY: takes and gives numbers only.
    let virtual_key = unsafe { MapVirtualKeyW(code.into(), MAPVK_VSC_TO_VK_EX) };
    (virtual_key != 0).then_some(virtual_key as VIRTUAL_KEY)
}

/// All that a key can be before an event of it says which. A key of the number block is two, and Num
/// Lock decides.
fn meanings(code: u16) -> [VIRTUAL_KEY; 2] {
    let place = by_place(code).unwrap_or_default();
    let digit = match code {
        0x47..=0x49 => VK_NUMPAD7 + (code - 0x47),
        0x4B..=0x4D => VK_NUMPAD4 + (code - 0x4B),
        0x4F..=0x51 => VK_NUMPAD1 + (code - 0x4F),
        0x52 => VK_NUMPAD0,
        0x53 => VK_DECIMAL,
        _ => place,
    };
    [place, digit]
}

struct Reader<W> {
    windows: Arc<W>,
    /// Somebody listens.
    busy: Arc<AtomicBool>,
}

impl<W> Reader<W> {
    fn new(windows: W) -> Self {
        Self {
            windows: Arc::new(windows),
            busy: Arc::default(),
        }
    }
}

impl<W> fmt::Debug for Reader<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Keyboard")
    }
}

impl<W: Windows> Reader<W> {
    fn ear(&self) -> io::Result<Ear<W>> {
        Ok(Ear {
            windows: self.windows.clone(),
            busy: self.busy.clone(),
            alarms: None,
            window: Window::new()?,
            signal: Arc::new(Signal::new()?),
            open: [false; 2],
            to: None,
            meanings: [0; 2],
        })
    }
}

impl<W: Windows> Keyboard for Reader<W> {
    fn open(&self) -> io::Result<Box<dyn Listener>> {
        Ok(Box::new(self.ear()?))
    }
}

/// The reader, on its thread.
struct Ear<W: Windows> {
    windows: Arc<W>,
    busy: Arc<AtomicBool>,
    /// Before the window, because they belong to it.
    alarms: Option<Alarms>,
    window: Window,
    signal: Arc<Signal>,
    /// Which of [`Device::ALL`] Windows gives. It can refuse to stop, and only when it did stop this is over.
    open: [bool; 2],
    /// What an event is compared with. Without it none is read, whatever Windows gives.
    to: Option<Listen>,
    /// The virtual keys to ask about.
    meanings: [VIRTUAL_KEY; 2],
}

impl<W: Windows> Ear<W> {
    fn register(&self, device: Device, flags: RAWINPUTDEVICE_FLAGS, window: HWND) -> bool {
        self.windows.register(&RAWINPUTDEVICE {
            // Generic desktop.
            usUsagePage: 1,
            usUsage: device.usage(),
            dwFlags: flags,
            hwndTarget: window,
        })
    }

    fn gets(&self, device: Device) -> bool {
        self.open[device as usize]
    }

    fn stop(&mut self) -> io::Result<()> {
        self.alarms = None;
        self.to = None;
        let was_open = self.is_open();
        let mut result = Ok(());
        for device in Device::ALL {
            if !self.gets(device) {
                continue;
            }
            // Windows wants no window here.
            if self.register(device, RIDEV_REMOVE, ptr::null_mut()) {
                self.open[device as usize] = false;
            } else {
                let error = io::Error::last_os_error();
                let what = match device {
                    Device::Keyboard => "giving keys",
                    Device::Mouse => "telling about the mouse",
                };
                let text = format!("Windows does not stop {what}: {error}");
                result = Err(io::Error::new(error.kind(), text));
            }
        }
        if was_open && !self.is_open() {
            self.busy.store(false, Ordering::Release);
        }
        result
    }

    /// Throws away what was pressed before now. It was for something else, for example for before the user
    /// was muted.
    fn forget(&self) {
        let mut message = MSG::default();
        // No more than this can wait. If Windows did not stop, more could come all the time.
        for _ in 0..10_000 {
            // SAFETY: the message is valid during the call, and the window is ours.
            let found =
                unsafe { PeekMessageW(&mut message, self.window.0, WM_INPUT, WM_INPUT, PM_REMOVE) };
            if found == 0 {
                return;
            }
            // SAFETY: Windows just gave this message. It throws away the event after this.
            unsafe { DispatchMessageW(&message) };
        }
    }

    /// Windows only tells that a device is gone. It does so for what it gives us, and with a button as the
    /// talk key that is the mouse.
    fn named(&self, event: KeyEvent) -> KeyEvent {
        let is_button = matches!(self.to, Some(Listen::To(key)) if key.button().is_some());
        match event {
            KeyEvent::End(Why::KeyboardGone) if is_button => KeyEvent::End(Why::MouseGone),
            event => event,
        }
    }

    /// `None` if it was another key.
    fn hear(&mut self, input: HRAWINPUT) -> Option<KeyEvent> {
        // A message from before `stop` can still be here.
        let to = self.to?;
        let mut buffer = Buffer::new();
        let size = self.windows.read(input, &mut buffer);
        let mut ours = |virtual_key| {
            if let Listen::To(key) = to
                && let Some(code) = key.code()
            {
                self.meanings = [left_or_right(virtual_key, code); 2];
            }
        };
        match decode(&mut buffer, size, to) {
            Heard::Other => None,
            Heard::Down(virtual_key) => {
                ours(virtual_key);
                Some(KeyEvent::Down)
            }
            Heard::Up(virtual_key) => {
                ours(virtual_key);
                Some(KeyEvent::Up)
            }
            Heard::Pressed(code) => Some(KeyEvent::Pressed(code)),
            Heard::Clicked(button) => Some(KeyEvent::Clicked(button)),
            Heard::Broken => Some(KeyEvent::End(Why::Unreadable)),
        }
    }
}

impl<W: Windows> Listener for Ear<W> {
    fn bell(&self) -> Bell {
        let signal = self.signal.clone();
        Arc::new(move || signal.ring())
    }

    fn listen(&mut self, to: Option<Listen>) -> io::Result<()> {
        if to == self.to && to.is_some() == self.is_open() {
            return Ok(());
        }
        let stopped = self.stop();
        let Some(to) = to else {
            return stopped;
        };
        // If Windows did not stop, it is still ours, and what comes now takes the place of that. But only for
        // the same device: a mouse does not replace a keyboard that goes on, and then nothing new begins.
        let needed = Device::needed(to);
        let in_the_way = |device: &Device| self.gets(*device) && !needed.contains(device);
        if Device::ALL.iter().any(in_the_way) {
            return stopped;
        }
        if !self.is_open() && self.busy.swap(true, Ordering::Acquire) {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
        self.forget();
        // Never `RIDEV_NOLEGACY`: our own window would get no keys any more.
        let flags = match to {
            Listen::To(_) => RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
            // Without the first one Windows only gives what is pressed in a window of this program.
            Listen::Any => RIDEV_DEVNOTIFY,
        };
        for device in needed {
            if !self.register(*device, flags, self.window.0) {
                let error = io::Error::last_os_error();
                // The other one can have begun. If that does not stop, [`Listener::is_open`] says so.
                let _ = self.stop();
                self.busy.store(self.is_open(), Ordering::Release);
                return Err(error);
            }
            self.open[*device as usize] = true;
        }
        self.to = Some(to);
        if let Listen::To(key) = to {
            self.meanings = match (key.code(), key.button()) {
                (Some(code), _) => meanings(code),
                (None, button) => [button.map_or(0, button_key); 2],
            };
            self.alarms = self.windows.watch(&self.window);
        }
        SEEN.set(None);
        Ok(())
    }

    fn is_open(&self) -> bool {
        self.open.contains(&true)
    }

    fn is_in_front(&self) -> bool {
        self.windows.is_in_front()
    }

    fn is_down(&mut self) -> bool {
        let is_down = |key: &VIRTUAL_KEY| *key != 0 && self.windows.is_down(*key);
        matches!(self.to, Some(Listen::To(_))) && self.meanings.iter().any(is_down)
    }

    fn next(&mut self, wait: Option<Duration>) -> KeyEvent {
        let start = Instant::now();
        loop {
            // The end of a hold does not wait for keys.
            if let Some(end @ KeyEvent::End(_)) = SEEN.get() {
                SEEN.set(None);
                return self.named(end);
            }
            // Before every message, so that nobody waits until there are no more keys.
            if self.signal.rang() {
                return KeyEvent::Nothing;
            }
            let mut message = MSG::default();
            // SAFETY: the message is valid during the call. This thread has only our own window.
            if unsafe { PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                let event = (message.message == WM_INPUT)
                    .then(|| self.hear(message.lParam as HRAWINPUT))
                    .flatten();
                // SAFETY: Windows just gave this message. It throws away the event after this.
                unsafe { DispatchMessageW(&message) };
                if let Some(event) = event {
                    return event;
                }
                // Somebody can type or move the mouse without end, and the talk key still has to be looked
                // after.
                if wait.is_some_and(|wait| start.elapsed() >= wait) {
                    return KeyEvent::Nothing;
                }
                continue;
            }
            // Windows also calls `on_event` in there when it has no message, so without this it would wait
            // for the next key. That key is down by then, and it would seem to be an old one. For the same
            // reason this comes after the keys that wait.
            if let Some(event) = SEEN.take() {
                return self.named(event);
            }
            let left = wait.map_or(INFINITE, |wait| {
                let left = wait.saturating_sub(start.elapsed());
                // Rounded up, or the last millisecond would be spent running around.
                u32::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(INFINITE - 1)
            });
            // SAFETY: one handle, which is open.
            let result = unsafe {
                MsgWaitForMultipleObjectsEx(
                    1,
                    &self.signal.0,
                    left,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            match result {
                WAIT_OBJECT_0 | WAIT_TIMEOUT => return KeyEvent::Nothing,
                WAIT_FAILED => {
                    // It should not happen. Without this it would never sleep again.
                    std::thread::sleep(Duration::from_millis(10));
                    return KeyEvent::End(Why::Unreadable);
                }
                _ => {}
            }
        }
    }
}

impl<W: Windows> Drop for Ear<W> {
    fn drop(&mut self) {
        for _ in 0..LAST_TRIES {
            if self.stop().is_ok() {
                return;
            }
        }
        // The window goes now, and Windows has nobody left to give a key to.
        self.busy.store(false, Ordering::Release);
    }
}

/// Wakes the thread from outside.
struct Signal(HANDLE);

// SAFETY: a handle of an event may be used from any thread.
unsafe impl Send for Signal {}
// SAFETY: the same.
unsafe impl Sync for Signal {}

impl Signal {
    fn new() -> io::Result<Self> {
        // SAFETY: takes no memory. It resets by itself, and has no name.
        let event = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(event))
    }

    fn ring(&self) {
        // SAFETY: the handle is open until this is dropped.
        unsafe { SetEvent(self.0) };
    }

    /// Whether somebody rang since the last time.
    fn rang(&self) -> bool {
        // SAFETY: the handle is open until this is dropped.
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        // SAFETY: nobody else has this handle.
        unsafe { CloseHandle(self.0) };
    }
}

/// A window that nobody can see or find. Windows needs one to send messages to.
struct Window(HWND);

impl Window {
    fn new() -> io::Result<Self> {
        let name = w!("BrmbleTalkKey");
        // SAFETY: no name means this program, and that is never unloaded.
        let module = unsafe { GetModuleHandleW(ptr::null()) };
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: module,
            lpszClassName: name,
            ..WNDCLASSW::default()
        };
        // SAFETY: the class is valid during the call, and its function and name for ever. The second call
        // has no pointers.
        let known =
            unsafe { RegisterClassW(&class) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS };
        if !known {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the class exists, and all that is empty here may be.
        let window = unsafe {
            CreateWindowExW(
                0,
                name,
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                module,
                ptr::null(),
            )
        };
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(window))
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: made on this thread, because it cannot leave it.
        unsafe { DestroyWindow(self.0) };
    }
}

/// Tells when the user cannot hold the key any more, or when another window came in front. It only sees
/// that this happened, and not which window or who. What Windows refuses is missed: the look at the key
/// every 50 ms finds the same, a moment later.
struct Alarms {
    window: HWND,
    session: bool,
    sleep: HPOWERNOTIFY,
    windows: [HWINEVENTHOOK; 2],
}

impl Alarms {
    fn new(window: &Window) -> Self {
        let hook = |event| {
            // SAFETY: the function is there for ever. With this flag Windows calls it on this thread, while
            // that waits for messages.
            unsafe {
                SetWinEventHook(
                    event,
                    event,
                    ptr::null_mut(),
                    Some(on_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            }
        };
        let windows = [EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND].map(hook);
        let window = window.0;
        // SAFETY: the window exists, and `drop` ends both before it goes.
        let (session, sleep) = unsafe {
            (
                WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) != 0,
                RegisterSuspendResumeNotification(window, DEVICE_NOTIFY_WINDOW_HANDLE),
            )
        };
        Self {
            window,
            session,
            sleep,
            windows,
        }
    }
}

impl Drop for Alarms {
    fn drop(&mut self) {
        // SAFETY: each was made by `new` on this thread, and the window is still there.
        unsafe {
            for hook in self.windows {
                if !hook.is_null() {
                    UnhookWinEvent(hook);
                }
            }
            if self.session {
                WTSUnRegisterSessionNotification(self.window);
            }
            if self.sleep != 0 {
                UnregisterSuspendResumeNotification(self.sleep);
            }
        }
    }
}

thread_local! {
    /// What the functions below saw. Windows calls them while the thread takes messages.
    static SEEN: Cell<Option<KeyEvent>> = const { Cell::new(None) };
}

/// The end of a hold is never forgotten because of something else.
fn see(event: KeyEvent) {
    if !matches!(SEEN.get(), Some(KeyEvent::End(_))) {
        SEEN.set(Some(event));
    }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    first: WPARAM,
    second: LPARAM,
) -> LRESULT {
    match message {
        WM_INPUT_DEVICE_CHANGE => {
            if first as u32 == GIDC_REMOVAL {
                see(KeyEvent::End(Why::KeyboardGone));
            }
            0
        }
        WM_WTSSESSION_CHANGE => {
            see(KeyEvent::End(Why::Session));
            0
        }
        WM_POWERBROADCAST => {
            see(if first as u32 == PBT_APMSUSPEND {
                KeyEvent::End(Why::Sleep)
            } else {
                KeyEvent::Look
            });
            1
        }
        // The reader already took it. Only an event of our own window has to go on.
        WM_INPUT if first as u32 & 0xFF != RIM_INPUT => 0,
        // SAFETY: Windows gave these values for this window.
        _ => unsafe { DefWindowProcW(window, message, first, second) },
    }
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    _window: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    see(if event == EVENT_SYSTEM_DESKTOPSWITCH {
        KeyEvent::End(Why::Session)
    } else {
        KeyEvent::Look
    });
}

#[cfg(test)]
mod tests;
