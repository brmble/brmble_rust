//! The one real test of the talk key, see section 8.3 of `docs/research/05-talk-key.md`.
//!
//! **It listens to the keyboard, so only the person whose keyboard it is may start it.** It shows the
//! chosen key and nothing about any other. It opens no microphone, connects to nothing and makes no keys.
//! It writes no file: to keep the times, save what it prints. It ends by itself after 15 minutes.
//!
//! ```text
//! cargo run --release -p brmble-client --example talk_key_check -- --listen-to-my-keyboard
//! ```
//!
//! What to type in its own window, each with Enter: nothing for the next part of the test, `ctrl` for the
//! left Ctrl, `f8` for F8 again, another key as in the settings (`key:0042` is F8), or `q` to stop.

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
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;
    use std::time::{Duration, Instant};

    use brmble_client::talk_key::{Key, KeyEvent, Listen, Listener, Rules, Why, keyboard};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW,
    };

    const YES: &str = "--listen-to-my-keyboard";
    const F8: &str = "key:0042";
    const LEFT_CTRL: &str = "key:001d";
    const LIMIT: Duration = Duration::from_secs(15 * 60);
    /// How often a program would look that only looks.
    const POLL: Duration = Duration::from_millis(5);
    /// An "up" that comes this much after the system knew it was not lost.
    const DOUBT: Duration = Duration::from_millis(100);

    pub fn main() -> ExitCode {
        if std::env::args().nth(1).as_deref() != Some(YES) {
            println!(
                "This listens to the keyboard, for one key. If it is yours, start it with {YES}"
            );
            return ExitCode::FAILURE;
        }
        let start = Instant::now();
        let (stop, polled) = (AtomicBool::new(false), AtomicI32::new(virtual_key(F8)));
        let mut out = |time, what: &str| say(time, what);
        let result = thread::scope(|scope| {
            scope.spawn(|| poll(&polled, start, &stop));
            let result = listen(start, &mut out, |setting| {
                polled.store(virtual_key(setting), Ordering::Relaxed);
            });
            stop.store(true, Ordering::Relaxed);
            result
        });
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                println!("the keyboard: {error}");
                ExitCode::FAILURE
            }
        }
    }

    fn say(time: Duration, what: &str) {
        println!("{:8.3}  {what}", time.as_secs_f64());
    }

    /// The only function that asks for the real keyboard.
    fn listen(start: Instant, out: Out, polls: impl Fn(&str)) -> io::Result<()> {
        let keyboard = keyboard().ok_or(io::ErrorKind::Unsupported)?;
        let mut listener = keyboard.open()?;
        let (tell, typed) = channel();
        let bell = listener.bell();
        thread::spawn(move || {
            // Only what is typed in the window of this program.
            for line in io::stdin().lines().map_while(Result::ok) {
                let Some(wish) = understand(&line) else {
                    println!("Only Enter, ctrl, f8, a key like {F8}, or q");
                    continue;
                };
                if tell.send(wish).is_err() {
                    return;
                }
                bell();
            }
        });
        println!("Listens for 15 minutes. Enter: next part. ctrl: the left Ctrl. f8: F8. q: stop.");
        Check::new(&mut *listener, start, out).run(&typed, LIMIT, polls)
    }

    enum Wish {
        NextPart,
        Other(String),
        Stop,
    }

    fn understand(line: &str) -> Option<Wish> {
        match line.trim() {
            "" => Some(Wish::NextPart),
            "q" => Some(Wish::Stop),
            "ctrl" => Some(Wish::Other(LEFT_CTRL.into())),
            "f8" => Some(Wish::Other(F8.into())),
            setting => Key::parse(setting).map(|_| Wish::Other(setting.into())),
        }
    }

    type Out<'a> = &'a mut dyn FnMut(Duration, &str);

    struct Hold {
        number: u32,
        start: Duration,
        /// How long it took until the system also said that the key is down.
        confirmed: Option<Duration>,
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
    }

    impl fmt::Display for Part {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(
                f,
                "=== part {}: {} holds. Ended by the key: {}, by Brmble: {}. Confirmed at once: {}, later: \
                 {}, never: {}",
                self.number,
                self.by_key + self.by_brmble,
                self.by_key,
                self.by_brmble,
                self.at_once,
                self.later,
                self.never
            )
        }
    }

    /// The same rules as in a call. Nobody speaks here, so a hold ends after 30 seconds.
    struct Check<'a> {
        listener: &'a mut dyn Listener,
        start: Instant,
        out: Out<'a>,
        rules: Rules,
        hold: Option<Hold>,
        holds: u32,
        part: Part,
        /// A hold that ended because the system says "up", and the event was not here yet.
        doubt: Option<(u32, Duration)>,
    }

    impl<'a> Check<'a> {
        fn new(listener: &'a mut dyn Listener, start: Instant, out: Out<'a>) -> Self {
            Self {
                listener,
                start,
                out,
                rules: Rules::new(Duration::ZERO, false),
                hold: None,
                holds: 0,
                part: Part {
                    number: 1,
                    ..Part::default()
                },
                doubt: None,
            }
        }

        fn run(
            mut self,
            typed: &Receiver<Wish>,
            limit: Duration,
            polls: impl Fn(&str),
        ) -> io::Result<()> {
            self.listen_to(F8)?;
            while self.start.elapsed() < limit {
                match typed.try_recv() {
                    Ok(Wish::NextPart) => self.next_part(),
                    Ok(Wish::Other(setting)) => {
                        self.next_part();
                        self.listen_to(&setting)?;
                        polls(&setting);
                    }
                    Ok(Wish::Stop) => break,
                    Err(_) => self.round(limit),
                }
            }
            self.next_part();
            let now = self.start.elapsed();
            match self.listener.listen(None) {
                Ok(()) => (self.out)(now, "the system gives no keys any more"),
                Err(error) => (self.out)(now, &format!("THE SYSTEM GOES ON: {error}")),
            }
            Ok(())
        }

        fn listen_to(&mut self, setting: &str) -> io::Result<()> {
            let key = Key::parse(setting).ok_or(io::ErrorKind::InvalidInput)?;
            self.listener.listen(Some(Listen::To(key)))?;
            let now = self.start.elapsed();
            self.rules = Rules::new(now, self.listener.is_down());
            (self.out)(now, &format!("listens to {}", key.name()));
            Ok(())
        }

        fn next_part(&mut self) {
            let now = self.start.elapsed();
            self.rules.end(now);
            self.end_hold(now, Some("another part began"));
            (self.out)(now, &self.part.to_string());
            self.part = Part {
                number: self.part.number + 1,
                ..Part::default()
            };
            self.doubt = None;
        }

        /// Waits for one thing.
        fn round(&mut self, limit: Duration) {
            let next = self.rules.next_look().unwrap_or(limit);
            let wait = next.saturating_sub(self.start.elapsed());
            let event = self.listener.next(Some(wait));
            let now = self.start.elapsed();
            let mut look = self.rules.next_look().is_some_and(|next| next <= now);
            match event {
                KeyEvent::Down if self.rules.down(now) => {
                    self.holds += 1;
                    self.hold = Some(Hold {
                        number: self.holds,
                        start: now,
                        confirmed: None,
                    });
                    // Before anything is written: this is the question right after the press.
                    self.look(now);
                    (self.out)(now, &format!("hold {}", self.holds));
                    look = false;
                }
                KeyEvent::Up => {
                    self.rules.up();
                    self.end_hold(now, None);
                    let late = self.doubt.take();
                    if let Some((number, ended)) = late.filter(|(_, ended)| now - *ended <= DOUBT) {
                        let late = (now - ended).as_secs_f64() * 1000.0;
                        let what = format!("the \"up\" of hold {number} came {late:.1} ms later");
                        (self.out)(now, &what);
                        self.part.by_brmble = self.part.by_brmble.saturating_sub(1);
                        self.part.by_key += 1;
                    }
                }
                KeyEvent::End(why) => {
                    if self.rules.end(now) {
                        self.end_hold(now, Some(&format!("{why:?}")));
                    }
                    look = true;
                }
                KeyEvent::Look => look = true,
                _ => {}
            }
            if look {
                self.look(now);
            }
        }

        fn look(&mut self, now: Duration) {
            let down = self.listener.is_down();
            if let Some(hold) = self.hold.as_mut().filter(|_| down) {
                hold.confirmed.get_or_insert(now - hold.start);
            }
            if let Some(why) = self.rules.look(now, down, Duration::ZERO) {
                if why == Why::NotDown {
                    self.doubt = self.hold.as_ref().map(|hold| (hold.number, now));
                }
                self.end_hold(now, Some(&format!("{why:?}")));
            }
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
            let number = hold.number;
            (self.out)(
                now,
                &format!("hold {number} ended after {length:.3} s, {confirmed}. {why}"),
            );
        }
    }

    fn virtual_key(setting: &str) -> i32 {
        let code = setting.trim_start_matches("key:");
        let code = u32::from_str_radix(code, 16).unwrap_or_default();
        // SAFETY: takes and gives numbers only.
        unsafe { MapVirtualKeyW(code, MAPVK_VSC_TO_VK_EX) }.cast_signed()
    }

    /// Only looks at the state of the same key, to compare the times.
    fn poll(virtual_key: &AtomicI32, start: Instant, stop: &AtomicBool) {
        let mut before = false;
        while !stop.load(Ordering::Relaxed) {
            // SAFETY: takes and gives numbers only.
            let down = unsafe { GetAsyncKeyState(virtual_key.load(Ordering::Relaxed)) } < 0;
            if down != before {
                before = down;
                let state = if down { "down" } else { "up" };
                say(start.elapsed(), &format!("    the system says: {state}"));
            }
            thread::sleep(POLL);
        }
    }

    /// With an imagined keyboard. **No test here asks for the real one.**
    #[cfg(test)]
    mod tests {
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
            tell: Sender<Wish>,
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
                    self.tell.send(Wish::Stop).unwrap();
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

        fn run(steps: &[Step], wishes: Vec<Wish>) -> (Vec<String>, Vec<bool>) {
            let (tell, typed) = channel();
            for wish in wishes {
                tell.send(wish).unwrap();
            }
            let mut imagined = Imagined {
                steps: steps.iter().copied().collect(),
                down: false,
                open: Vec::new(),
                tell,
            };
            let mut lines = Vec::new();
            let mut out = |_, what: &str| lines.push(what.to_string());
            let check = Check::new(&mut imagined, Instant::now(), &mut out);
            check.run(&typed, Duration::from_secs(10), |_| {}).unwrap();
            (lines, imagined.open)
        }

        #[test]
        fn a_part_counts_how_its_holds_ended() {
            use KeyEvent::{Down, End, Nothing, Up};
            let (lines, open) = run(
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
                    (Up, false),
                    // The system knows the "up" first.
                    (Down, true),
                    (Nothing, false),
                    (Up, false),
                    // And here it is lost.
                    (Down, true),
                    (Nothing, false),
                ],
                vec![],
            );
            let text = lines.join("\n");
            let summary = "=== part 1: 5 holds. Ended by the key: 3, by Brmble: 2. Confirmed at once: 4, \
                           later: 1, never: 0";
            assert!(text.contains(summary), "{text}");
            assert!(text.contains("BRMBLE: Session"), "{text}");
            assert!(text.contains("the \"up\" of hold 4 came"), "{text}");
            assert!(
                text.ends_with("the system gives no keys any more"),
                "{text}"
            );
            assert_eq!(open, [true, false]);
        }

        #[test]
        fn what_is_typed_begins_a_part_or_chooses_a_key() {
            let wishes = ["", "ctrl", "f8", " key:0043 "].map(|line| understand(line).unwrap());
            let (lines, open) = run(&[(KeyEvent::Down, true)], wishes.into());
            let parts = lines.iter().filter(|line| line.starts_with("==="));
            assert_eq!(parts.count(), 5);
            let last = "=== part 5: 1 holds. Ended by the key: 0, by Brmble: 1.";
            assert!(lines.iter().any(|line| line.starts_with(last)), "{lines:?}");
            assert_eq!(open, [true, true, true, true, false]);
            assert!(matches!(understand("q\r"), Some(Wish::Stop)));
            for wrong in ["x", "key:0001", "hello"] {
                assert!(understand(wrong).is_none(), "{wrong}");
            }
        }
    }
}
