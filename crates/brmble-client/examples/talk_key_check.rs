//! The real test of the talk key, see sections 8.3 and 8.4 of `docs/research/05-talk-key.md`.
//!
//! **It listens to the keyboard or to the mouse, so only the person whose they are may start it.** It shows
//! the chosen key or button and nothing about any other, also not how many there were. It opens no
//! microphone, connects to nothing and makes no keys or clicks. It writes no file: to keep the times, save
//! what it prints. It ends by itself after 15 minutes.
//!
//! It also shows **what kind** of window is in front: this console, a program with more rights, or another
//! one. It asks for no name and no title.
//!
//! ```text
//! cargo run --release -p brmble-client --example talk_key_check -- --listen-to-my-keyboard
//! cargo run --release -p brmble-client --example talk_key_check -- --listen-to-my-mouse
//! ```
//!
//! What to type in its own window, each with Enter: nothing for the next part of the test, or `q` to stop.
//! With the keyboard also `ctrl` for the left Ctrl and `f8` for F8 again. With the mouse `3` for the wheel
//! button, `4` for the back button, with which it begins, and `5` for the forward button.

#[cfg(not(windows))]
fn main() {
    println!("There is no talk key for this system yet.");
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows::main()
}

#[cfg(windows)]
mod windows {
    use std::fmt;
    use std::io;
    use std::process::ExitCode;
    use std::ptr;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, TryRecvError, channel};
    use std::thread;
    use std::time::{Duration, Instant};

    use brmble_client::talk_key::{Key, KeyEvent, Listen, Listener, Rules, Why, keyboard};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
        TOKEN_QUERY, TokenIntegrityLevel,
    };
    use windows_sys::Win32::System::Console::GetConsoleWindow;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThread, OpenProcess, OpenProcessToken,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GA_ROOTOWNER, GetAncestor, GetForegroundWindow, GetWindowThreadProcessId,
    };

    const F8: &str = "key:0042";
    const LEFT_CTRL: &str = "key:001d";
    const WHEEL: &str = "mouse:3";
    const BACK: &str = "mouse:4";
    const FORWARD: &str = "mouse:5";
    const LIMIT: Duration = Duration::from_secs(15 * 60);
    /// How often a program would look that only looks.
    const POLL: Duration = Duration::from_millis(5);
    /// An "up" that comes this much after the system knew it was not lost.
    const DOUBT: Duration = Duration::from_millis(100);
    /// How long it can take until something that was typed is done, or until the other thread is missed.
    const PAUSE: Duration = Duration::from_millis(250);

    /// Whoever agreed to the one did not agree to the other.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Device {
        Keyboard,
        Mouse,
    }

    impl Device {
        fn agreed(argument: Option<&str>) -> Option<Self> {
            match argument {
                Some("--listen-to-my-keyboard") => Some(Self::Keyboard),
                Some("--listen-to-my-mouse") => Some(Self::Mouse),
                _ => None,
            }
        }

        fn first(self) -> &'static str {
            match self {
                Self::Keyboard => F8,
                Self::Mouse => BACK,
            }
        }

        fn help(self) -> &'static str {
            match self {
                Self::Keyboard => "Enter: next part. ctrl: the left Ctrl. f8: F8. q: stop",
                Self::Mouse => {
                    "Enter: next part. 3: wheel button. 4: back button. 5: forward button. q: stop"
                }
            }
        }
    }

    pub fn main() -> ExitCode {
        let Some(device) = Device::agreed(std::env::args().nth(1).as_deref()) else {
            println!(
                "This listens to the keyboard for one key, or to the mouse for one button. If they are \
                 yours, start it with --listen-to-my-keyboard or --listen-to-my-mouse"
            );
            return ExitCode::FAILURE;
        };
        let start = Instant::now();
        let (stop, polled) = (AtomicBool::new(false), Mutex::new(None));
        let mut out = |time, what: &str| say(time, what);
        let result = thread::scope(|scope| {
            scope.spawn(|| {
                let _stop = StopBoth(&stop);
                poll(&polled, start, &stop);
            });
            let _stop = StopBoth(&stop);
            listen(device, start, &mut out, &stop, |key| {
                // Waits until the other thread has written what it saw last.
                *polled.lock().unwrap() = key.map(virtual_key);
            })
        });
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                println!("the {device:?}: {error}");
                ExitCode::FAILURE
            }
        }
    }

    /// When one of the two threads ends, the other one does too. Also after a panic.
    struct StopBoth<'a>(&'a AtomicBool);

    impl Drop for StopBoth<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    fn say(time: Duration, what: &str) {
        println!("{:8.3}  {what}", time.as_secs_f64());
    }

    /// The only function that asks for the real keyboard or mouse.
    fn listen(
        device: Device,
        start: Instant,
        out: Out,
        stop: &AtomicBool,
        polls: impl Fn(Option<&str>),
    ) -> io::Result<()> {
        let keyboard = keyboard().ok_or(io::ErrorKind::Unsupported)?;
        let mut listener = keyboard.open()?;
        let (tell, typed) = channel();
        thread::spawn(move || {
            // Only what is typed in the window of this program. Without that window there is no way to
            // stop it, so the end of this is the end of the test.
            for line in io::stdin().lines().map_while(Result::ok) {
                let Some(wish) = understand(&line, device) else {
                    println!("{}", device.help());
                    continue;
                };
                if tell.send(wish).is_err() {
                    return;
                }
            }
        });
        println!("Listens for 15 minutes. {}", device.help());
        let first = device.first();
        Check::new(&mut *listener, start, out, &in_front).run(first, &typed, LIMIT, stop, polls)
    }

    /// How much the processor worked for this thread, in a unit of its own. It is the thread that gets every
    /// event of the keyboard or mouse. What Windows does for that itself is not in it.
    fn cycles() -> u64 {
        let mut cycles = 0;
        // SAFETY: the number is valid during the call, and a thread always has a handle of itself.
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
        cycles
    }

    /// So many of them are a second of work. Another program can only take some away, so the most counts.
    fn cycles_per_second() -> f64 {
        let once = |_| {
            let (start, before) = (Instant::now(), cycles());
            while start.elapsed() < Duration::from_millis(20) {
                std::hint::spin_loop();
            }
            (cycles() - before) as f64 / start.elapsed().as_secs_f64()
        };
        (0..5).map(once).fold(1.0, f64::max)
    }

    enum Wish {
        NextPart,
        Other(&'static str),
        Stop,
    }

    fn understand(line: &str, device: Device) -> Option<Wish> {
        let key = match (line.trim(), device) {
            ("", _) => return Some(Wish::NextPart),
            ("q", _) => return Some(Wish::Stop),
            ("ctrl", Device::Keyboard) => LEFT_CTRL,
            ("f8", Device::Keyboard) => F8,
            ("3", Device::Mouse) => WHEEL,
            ("4", Device::Mouse) => BACK,
            ("5", Device::Mouse) => FORWARD,
            _ => return None,
        };
        Some(Wish::Other(key))
    }

    /// Who gets the keys that somebody types now. **Only the kind.**
    #[derive(Clone, Copy)]
    enum Front {
        ThisConsole,
        MoreRights,
        /// A program that may not be asked. That can also mean more rights.
        Closed,
        Other,
        Nobody,
    }

    impl fmt::Display for Front {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(match self {
                Self::ThisConsole => "in front: this console",
                Self::MoreRights => "in front: a program with MORE RIGHTS",
                Self::Closed => "in front: a program that MAY NOT BE ASKED",
                Self::Other => "in front: another program",
                Self::Nobody => "in front: nobody",
            })
        }
    }

    fn in_front() -> Front {
        // SAFETY: these take and give numbers only. A window that is gone by now gives none.
        let (window, console, owner) = unsafe {
            let console = GetConsoleWindow();
            // The console of today is a tab, and its window belongs to the program with the tabs.
            let owner = GetAncestor(console, GA_ROOTOWNER);
            (GetForegroundWindow(), console, owner)
        };
        if window.is_null() {
            return Front::Nobody;
        }
        if window == console || window == owner {
            return Front::ThisConsole;
        }
        let mut process = 0;
        // SAFETY: the number is valid during the call.
        unsafe { GetWindowThreadProcessId(window, &mut process) };
        // SAFETY: only gives a number.
        let ours = rights(unsafe { GetCurrentProcessId() });
        match rights(process) {
            None => Front::Closed,
            Some(theirs) if Some(theirs) > ours => Front::MoreRights,
            Some(_) => Front::Other,
        }
    }

    /// The integrity level of a program. `None` if it may not be asked.
    fn rights(process: u32) -> Option<u32> {
        struct Open(HANDLE);
        impl Drop for Open {
            fn drop(&mut self) {
                // SAFETY: only made with an open handle.
                unsafe { CloseHandle(self.0) };
            }
        }
        // SAFETY: takes numbers only.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process) };
        let process = (!process.is_null()).then_some(Open(process))?;
        let mut token = ptr::null_mut();
        // SAFETY: the process is open, and the place for the token is valid during the call.
        let opened = unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } != 0;
        let token = opened.then_some(Open(token))?;
        // Enough for the label and the longest number of an account, 68 bytes.
        let mut label = [0_u64; 16];
        let mut size = 0;
        // SAFETY: the memory is valid during the call and aligned, and its size is right.
        let known = unsafe {
            GetTokenInformation(
                token.0,
                TokenIntegrityLevel,
                label.as_mut_ptr().cast(),
                size_of_val(&label) as u32,
                &mut size,
            )
        } != 0;
        if !known {
            return None;
        }
        // SAFETY: Windows just wrote it there, together with the number that it points to.
        unsafe {
            let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            let last = (*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
            Some(*GetSidSubAuthority(sid, last.into()))
        }
    }

    type Out<'a> = &'a mut dyn FnMut(Duration, &str);

    struct Hold {
        number: u32,
        start: Duration,
        /// How long it took until the system also said that the key is down.
        confirmed: Option<Duration>,
        /// A key that is held says "down" again and again.
        repeats: u32,
    }

    /// The holds since somebody pressed Enter.
    #[derive(Default)]
    struct Part {
        number: u32,
        by_key: u32,
        by_brmble: u32,
        at_once: u32,
        later: u32,
        never: u32,
        /// Presses that the reader heard, and that opened nothing.
        refused: u32,
    }

    impl fmt::Display for Part {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(
                f,
                "=== part {}: {} holds. Ended by the key: {}, by Brmble: {}. Confirmed at once: {}, later: \
                 {}, never: {}. Presses that opened nothing: {}",
                self.number,
                self.by_key + self.by_brmble,
                self.by_key,
                self.by_brmble,
                self.at_once,
                self.later,
                self.never,
                self.refused
            )
        }
    }

    /// The same rules as in a call. Nobody speaks here, so a hold ends after 30 seconds.
    struct Check<'a> {
        listener: &'a mut dyn Listener,
        start: Instant,
        out: Out<'a>,
        front: &'a dyn Fn() -> Front,
        rules: Rules,
        hold: Option<Hold>,
        holds: u32,
        part: Part,
        /// When this part began, and what [`cycles`] said then.
        begun: (Instant, u64),
        cycles_per_second: f64,
        /// A hold that ended because the system says "up", and the event was not here yet.
        doubt: Option<(u32, Duration)>,
        /// The key goes down while the rules are blocked: how often it said that again.
        refused: Option<u32>,
    }

    impl<'a> Check<'a> {
        fn new(
            listener: &'a mut dyn Listener,
            start: Instant,
            out: Out<'a>,
            front: &'a dyn Fn() -> Front,
        ) -> Self {
            Self {
                listener,
                start,
                out,
                front,
                rules: Rules::new(Duration::ZERO, false),
                hold: None,
                holds: 0,
                part: Part {
                    number: 1,
                    ..Part::default()
                },
                begun: (Instant::now(), cycles()),
                cycles_per_second: cycles_per_second(),
                doubt: None,
                refused: None,
            }
        }

        fn run(
            mut self,
            first: &'static str,
            typed: &Receiver<Wish>,
            limit: Duration,
            stop: &AtomicBool,
            polls: impl Fn(Option<&str>),
        ) -> io::Result<()> {
            let result = self.follow(first, typed, limit, stop, &polls);
            // Before anything is written, and whatever happened.
            let stopped = self.listener.listen(None);
            polls(None);
            self.next_part();
            let now = self.start.elapsed();
            match &stopped {
                Ok(()) => (self.out)(now, "the system gives no keys any more"),
                Err(error) => (self.out)(now, &format!("THE SYSTEM GOES ON: {error}")),
            }
            result.and(stopped)
        }

        fn follow(
            &mut self,
            first: &'static str,
            typed: &Receiver<Wish>,
            limit: Duration,
            stop: &AtomicBool,
            polls: &impl Fn(Option<&str>),
        ) -> io::Result<()> {
            self.listen_to(first)?;
            polls(Some(first));
            while self.start.elapsed() < limit && !stop.load(Ordering::Relaxed) {
                match typed.try_recv() {
                    Ok(Wish::NextPart) => self.next_part(),
                    Ok(Wish::Other(key)) => {
                        self.listener.listen(None)?;
                        polls(None);
                        self.next_part();
                        self.listen_to(key)?;
                        polls(Some(key));
                    }
                    Ok(Wish::Stop) | Err(TryRecvError::Disconnected) => break,
                    Err(TryRecvError::Empty) => self.round()?,
                }
            }
            Ok(())
        }

        fn listen_to(&mut self, key: &str) -> io::Result<()> {
            let key = Key::parse(key).ok_or(io::ErrorKind::InvalidInput)?;
            self.listener.listen(Some(Listen::To(key)))?;
            let now = self.start.elapsed();
            self.rules = Rules::of(key, now, self.listener.is_down());
            (self.out)(now, &format!("listens to {}", key.name()));
            Ok(())
        }

        fn next_part(&mut self) {
            let now = self.start.elapsed();
            self.rules.end(now);
            self.end_hold(now, Some("another part began"));
            (self.out)(now, &self.part.to_string());
            let (start, before) = self.begun;
            let (time, worked) = (start.elapsed().as_secs_f64(), cycles() - before);
            let worked = worked as f64 / self.cycles_per_second;
            let share = 100.0 * worked / time.max(0.001);
            let what = format!(
                "    in {time:.1} s this thread worked {:.1} ms, {share:.2}% of one processor",
                worked * 1000.0
            );
            (self.out)(now, &what);
            self.begun = (Instant::now(), cycles());
            self.part = Part {
                number: self.part.number + 1,
                ..Part::default()
            };
            self.doubt = None;
            self.refused = None;
        }

        /// Waits for one thing.
        fn round(&mut self) -> io::Result<()> {
            let now = self.start.elapsed();
            let next = self.rules.next_look().map(|next| next.saturating_sub(now));
            let event = self.listener.next(Some(next.unwrap_or(PAUSE).min(PAUSE)));
            let now = self.start.elapsed();
            let mut look = self.rules.next_look().is_some_and(|next| next <= now);
            match event {
                KeyEvent::Down if self.rules.down(now) => {
                    self.holds += 1;
                    self.hold = Some(Hold {
                        number: self.holds,
                        start: now,
                        confirmed: None,
                        repeats: 0,
                    });
                    self.doubt = None;
                    // Before anything is written: this is the question right after the press.
                    self.look(now);
                    let front = (self.front)();
                    (self.out)(now, &format!("hold {}, {front}", self.holds));
                    look = false;
                }
                KeyEvent::Down => {
                    if let Some(hold) = &mut self.hold {
                        hold.repeats += 1;
                    } else if let Some(more) = &mut self.refused {
                        *more += 1;
                    } else {
                        self.refused = Some(0);
                        self.part.refused += 1;
                        let front = (self.front)();
                        let what = format!("OPENS NOTHING: down, the rules are blocked, {front}");
                        (self.out)(now, &what);
                    }
                }
                KeyEvent::Up => self.up(now),
                KeyEvent::End(why) => {
                    self.rules.block(now);
                    self.end_hold(now, Some(&format!("{why:?}")));
                    if why == Why::Unreadable {
                        return Err(io::Error::other("an event could not be read"));
                    }
                }
                KeyEvent::Look => {
                    let state = if self.look(now) { "DOWN" } else { "up" };
                    let front = (self.front)();
                    let what = format!("    another window: the key is {state}, {front}");
                    (self.out)(now, &what);
                    look = false;
                }
                _ => {}
            }
            if look {
                self.look(now);
            }
            Ok(())
        }

        fn up(&mut self, now: Duration) {
            let was_held = self.rules.up();
            self.end_hold(now, None);
            let doubt = self.doubt.take();
            if let Some((number, ended)) = doubt.filter(|(_, ended)| now - *ended <= DOUBT) {
                let late = (now - ended).as_secs_f64() * 1000.0;
                let what = format!("the \"up\" of hold {number} came {late:.1} ms later");
                (self.out)(now, &what);
                self.part.by_brmble = self.part.by_brmble.saturating_sub(1);
                self.part.by_key += 1;
            } else if let Some(more) = self.refused.take() {
                let what = format!("opens nothing: up, after {more} more \"down\"");
                (self.out)(now, &what);
            } else if !was_held {
                (self.out)(
                    now,
                    "opens nothing: an up that belongs to nothing that is open",
                );
            }
        }

        /// Asks the system once, and gives the answer to the rules. Returns whether the key is down.
        fn look(&mut self, now: Duration) -> bool {
            let down = self.listener.is_down();
            if let Some(hold) = self.hold.as_mut().filter(|_| down) {
                hold.confirmed.get_or_insert(now - hold.start);
            }
            let was_blocked = self.rules.is_blocked();
            if let Some(why) = self.rules.look(now, down, Duration::ZERO) {
                if why == Why::NotDown {
                    self.doubt = self.hold.as_ref().map(|hold| (hold.number, now));
                }
                self.end_hold(now, Some(&format!("{why:?}")));
            } else if !was_blocked && self.rules.is_blocked() {
                let what = "BLOCKED until it goes up: the key is down, and no press was heard";
                (self.out)(now, what);
            } else if was_blocked && !self.rules.is_blocked() {
                self.refused = None;
            }
            down
        }

        /// `why` if it was not the key.
        fn end_hold(&mut self, now: Duration, why: Option<&str>) {
            let Some(hold) = self.hold.take() else { return };
            let part = &mut self.part;
            let confirmed = match hold.confirmed {
                Some(Duration::ZERO) => {
                    part.at_once += 1;
                    "confirmed at once".into()
                }
                Some(after) => {
                    part.later += 1;
                    format!("confirmed after {:.1} ms", after.as_secs_f64() * 1000.0)
                }
                None => {
                    part.never += 1;
                    "NOT CONFIRMED".into()
                }
            };
            let why = match why {
                Some(why) => {
                    part.by_brmble += 1;
                    format!("BRMBLE: {why}")
                }
                None => {
                    part.by_key += 1;
                    "the key went up".into()
                }
            };
            let length = (now - hold.start).as_secs_f64();
            let (number, repeats) = (hold.number, hold.repeats);
            let what = format!(
                "hold {number} ended after {length:.3} s, {repeats} repeats, {confirmed}. {why}"
            );
            (self.out)(now, &what);
        }
    }

    fn virtual_key(key: &str) -> i32 {
        match key {
            WHEEL => return VK_MBUTTON.into(),
            BACK => return VK_XBUTTON1.into(),
            FORWARD => return VK_XBUTTON2.into(),
            _ => {}
        }
        let code = key.trim_start_matches("key:");
        let code = u32::from_str_radix(code, 16).unwrap_or_default();
        // SAFETY: takes and gives numbers only.
        unsafe { MapVirtualKeyW(code, MAPVK_VSC_TO_VK_EX) }.cast_signed()
    }

    /// Only looks at the state of the same key, to compare the times.
    fn poll(virtual_key: &Mutex<Option<i32>>, start: Instant, stop: &AtomicBool) {
        let mut before = (None, false);
        while !stop.load(Ordering::Relaxed) && start.elapsed() < LIMIT {
            let key = virtual_key.lock().unwrap();
            if *key != before.0 {
                before = (*key, false);
            }
            // SAFETY: takes and gives numbers only.
            let is_down = |key: i32| unsafe { GetAsyncKeyState(key) } < 0;
            let down = key.is_some_and(is_down);
            if down != before.1 {
                before.1 = down;
                let time = start.elapsed();
                let state = if down {
                    format!("down, {}", in_front())
                } else {
                    "up".into()
                };
                say(time, &format!("    the system says: {state}"));
            }
            drop(key);
            thread::sleep(POLL);
        }
    }

    /// With an imagined keyboard. **No test here asks for the real one.**
    #[cfg(test)]
    mod tests {
        use std::cell::RefCell;
        use std::collections::VecDeque;
        use std::sync::Arc;
        use std::sync::mpsc::Sender;

        use brmble_client::talk_key::Bell;

        use super::*;

        /// What happens next, and what the system says about the key from then on.
        type Step = (KeyEvent, bool);

        struct Imagined {
            steps: VecDeque<Step>,
            down: bool,
            open: Vec<bool>,
            /// Without it nobody can type any more.
            tell: Option<Sender<Wish>>,
        }

        impl Listener for Imagined {
            fn bell(&self) -> Bell {
                Arc::new(|| {})
            }

            fn listen(&mut self, to: Option<Listen>) -> io::Result<()> {
                self.open.push(to.is_some());
                Ok(())
            }

            fn is_open(&self) -> bool {
                self.open.last() == Some(&true)
            }

            fn is_in_front(&self) -> bool {
                false
            }

            fn is_down(&mut self) -> bool {
                self.down
            }

            fn next(&mut self, wait: Option<Duration>) -> KeyEvent {
                let Some((event, down)) = self.steps.pop_front() else {
                    self.tell = None;
                    return KeyEvent::Nothing;
                };
                self.down = down;
                if event == KeyEvent::Nothing {
                    // The time of the next look.
                    thread::sleep(wait.unwrap());
                }
                event
            }
        }

        struct Test {
            text: String,
            open: Vec<bool>,
            result: io::Result<()>,
        }

        fn run(steps: &[Step], wishes: Vec<Wish>, stop: bool) -> Test {
            run_with(F8, steps, wishes, stop)
        }

        fn run_with(
            first: &'static str,
            steps: &[Step],
            wishes: Vec<Wish>,
            stop: bool,
        ) -> Test {
            let (tell, typed) = channel();
            for wish in wishes {
                tell.send(wish).unwrap();
            }
            let mut imagined = Imagined {
                steps: steps.iter().copied().collect(),
                down: false,
                open: Vec::new(),
                tell: Some(tell),
            };
            let text = RefCell::new(String::new());
            let mut out = |_, what: &str| *text.borrow_mut() += &format!("{what}\n");
            let polls = |key: Option<&str>| *text.borrow_mut() += &format!("polls {key:?}\n");
            let front = || Front::Other;
            let start = Instant::now();
            let check = Check::new(&mut imagined, start, &mut out, &front);
            let stop = AtomicBool::new(stop);
            let result = check.run(first, &typed, Duration::from_secs(10), &stop, polls);
            let text = text.into_inner();
            // Not because the time is over: nobody can type any more, or something stopped it.
            assert!(start.elapsed() < Duration::from_secs(5));
            let open = imagined.open;
            Test { text, open, result }
        }

        #[test]
        fn a_part_counts_how_its_holds_ended() {
            use KeyEvent::{Down, End, Nothing, Up};
            let Test { text, open, result } = run(
                &[
                    (Down, true),
                    (Down, true),
                    (Up, false),
                    // The system knows it a moment later.
                    (Down, false),
                    (Nothing, true),
                    (Up, false),
                    // Locked, and it stays down.
                    (Down, true),
                    (End(Why::Session), true),
                    (Down, true),
                    (Down, true),
                    (Up, false),
                    // The system knows the "up" first.
                    (Down, true),
                    (Nothing, false),
                    (Up, false),
                    // And here it is lost. The next press has nothing to do with that.
                    (Down, true),
                    (Nothing, false),
                    (Down, true),
                    (Up, false),
                ],
                vec![],
                false,
            );
            let summary = "=== part 1: 6 holds. Ended by the key: 4, by Brmble: 2. Confirmed at once: 5, \
                           later: 1, never: 0. Presses that opened nothing: 1\n";
            assert!(text.contains(summary), "{text}");
            for line in [
                "hold 1 ended after 0.000 s, 1 repeats",
                "BRMBLE: Session",
                "OPENS NOTHING: down, the rules are blocked, in front: another program",
                "opens nothing: up, after 1 more \"down\"",
                "the \"up\" of hold 4 came",
            ] {
                assert_eq!(text.matches(line).count(), 1, "{line}: {text}");
            }
            assert_eq!(text.matches("came").count(), 1, "{text}");
            assert!(
                text.ends_with("the system gives no keys any more\n"),
                "{text}"
            );
            assert_eq!(open, [true, false]);
            assert!(result.is_ok());
        }

        /// This is how a game would look that hides the button from Windows.
        #[test]
        fn a_button_that_nobody_confirms_is_seen() {
            use KeyEvent::{Down, Nothing, Up};
            let steps = [(Down, false), (Nothing, false), (Up, false)];
            let text = run_with(BACK, &steps, vec![], false).text;
            assert!(text.contains("listens to Mouse: back button\n"), "{text}");
            assert!(text.contains("NOT CONFIRMED. BRMBLE: NotDown"), "{text}");
            assert!(text.contains("% of one processor\n"), "{text}");
            // A key that Windows never knew may stay down.
            let text = run(&steps, vec![], false).text;
            assert!(text.contains("NOT CONFIRMED. the key went up"), "{text}");
        }

        #[test]
        fn a_mouse_is_no_keyboard() {
            assert_eq!(Device::agreed(None), None);
            assert_eq!(Device::agreed(Some("--listen")), None);
            let keyboard = Device::agreed(Some("--listen-to-my-keyboard")).unwrap();
            let mouse = Device::agreed(Some("--listen-to-my-mouse")).unwrap();
            assert_eq!((keyboard, mouse), (Device::Keyboard, Device::Mouse));
            let is_button = |key: &str| Key::parse(key).unwrap().button().is_some();
            assert!(!is_button(keyboard.first()) && is_button(mouse.first()));
            let check = |lines: &[&str], own, other| {
                for line in lines {
                    let Some(Wish::Other(key)) = understand(line, own) else {
                        panic!("{line}");
                    };
                    assert_eq!(is_button(key), own == mouse, "{line}");
                    assert!(understand(line, other).is_none(), "{line}");
                }
            };
            check(&["ctrl", "f8"], keyboard, mouse);
            check(&["3", "4", "5"], mouse, keyboard);
            assert_eq!([WHEEL, BACK, FORWARD].map(virtual_key), [4, 5, 6]);
        }

        /// What went wrong in the first real test: another window, and the key is down before it is heard.
        #[test]
        fn a_press_that_is_swallowed_is_seen() {
            use KeyEvent::{Down, Look, Nothing, Up};
            let steps = [
                (Look, false),
                (Down, true),
                (Up, false),
                (Look, true),
                (Down, true),
                (Up, false),
                (Up, false),
                (Look, true),
                (Nothing, false),
            ];
            let text = run(&steps, vec![], false).text;
            let expected = "    another window: the key is up, in front: another program\n\
                            hold 1, in front: another program\n";
            assert!(text.contains(expected), "{text}");
            let expected = "BLOCKED until it goes up: the key is down, and no press was heard\n\
                            \x20   another window: the key is DOWN, in front: another program\n\
                            OPENS NOTHING: down, the rules are blocked, in front: another program\n\
                            opens nothing: up, after 0 more \"down\"\n\
                            opens nothing: an up that belongs to nothing that is open\n";
            assert!(text.contains(expected), "{text}");
            assert_eq!(text.matches("BLOCKED").count(), 2, "{text}");

            // It went up without a word, so the next one is another press.
            let steps = [(Look, true), (Down, true), (Nothing, false)].repeat(2);
            let text = run(&steps, vec![], false).text;
            assert!(text.contains("Presses that opened nothing: 2"), "{text}");
        }

        #[test]
        fn what_is_typed_begins_a_part_or_chooses_a_key() {
            let understand = |line| understand(line, Device::Keyboard);
            let wishes = ["", "ctrl", "f8"].map(|line| understand(line).unwrap());
            let Test { text, open, .. } = run(&[(KeyEvent::Down, true)], wishes.into(), false);
            assert_eq!(text.matches("===").count(), 4, "{text}");
            let last = "=== part 4: 1 holds. Ended by the key: 0, by Brmble: 1.";
            assert!(text.contains(last), "{text}");
            // It never writes while it listens to a key that is over, or looks at it.
            assert_eq!(text.matches("polls None\n===").count(), 2, "{text}");
            assert_eq!(
                text.matches("polls None\nhold 1 ended").count(),
                1,
                "{text}"
            );
            assert_eq!(open, [true, false, true, false, true, false]);
            assert!(matches!(understand("q\r"), Some(Wish::Stop)));
            for wrong in ["x", "key:0001", "key:0042", "key:001c", "hello"] {
                assert!(understand(wrong).is_none(), "{wrong}");
            }
        }

        #[test]
        fn it_ends_when_it_cannot_go_on() {
            let steps = [
                (KeyEvent::Down, true),
                (KeyEvent::End(Why::Unreadable), true),
                (KeyEvent::Down, true),
            ];
            let test = run(&steps, vec![], false);
            assert!(test.result.is_err());
            assert!(test.text.contains("BRMBLE: Unreadable"), "{}", test.text);
            assert!(test.text.contains("part 1: 1 holds"), "{}", test.text);
            assert_eq!(test.open, [true, false]);
            // The other thread is gone.
            let test = run(&steps, vec![], true);
            assert!(test.text.contains("part 1: 0 holds"), "{}", test.text);
            assert_eq!(test.open, [true, false]);

            let stop = AtomicBool::new(false);
            let died = std::panic::catch_unwind(|| {
                let _stop = StopBoth(&stop);
                panic!("on purpose");
            });
            assert!(died.is_err() && stop.load(Ordering::Relaxed));
        }

        /// It asks Windows about this program only.
        #[test]
        fn we_have_no_more_rights_than_ourselves() {
            // SAFETY: only gives a number.
            let ours = rights(unsafe { GetCurrentProcessId() });
            // From low to system.
            assert!((0x1000..=0x4000).contains(&ours.unwrap()), "{ours:?}");
            assert_eq!(rights(0), None);
        }
    }
}
