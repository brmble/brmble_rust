//! The one real test of the talk key, see section 8.3 of `docs/research/05-talk-key.md`.
//!
//! **It listens to the keyboard, so only the person whose keyboard it is may start it.** It shows the
//! chosen key and nothing about any other. It opens no microphone, connects to nothing, writes no file and
//! makes no keys. It ends by itself after 15 minutes, or with Ctrl+C.
//!
//! ```text
//! cargo run --release -p brmble-client --example talk_key_check -- --listen-to-my-keyboard
//! ```
//!
//! After that a key can follow, as in the settings: `key:0042` is F8, `key:001d` the left Ctrl.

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
    use std::io;
    use std::process::ExitCode;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use brmble_client::talk_key::{Key, KeyEvent, Listen, Rules, Why, keyboard};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW,
    };

    const YES: &str = "--listen-to-my-keyboard";
    const F8: &str = "key:0042";
    const LIMIT: Duration = Duration::from_secs(15 * 60);
    /// How often a program would look that only looks.
    const POLL: Duration = Duration::from_millis(5);

    pub fn main() -> ExitCode {
        let mut arguments = std::env::args().skip(1);
        if arguments.next().as_deref() != Some(YES) {
            println!(
                "This listens to the keyboard, for one key. If it is yours, start it with {YES}"
            );
            return ExitCode::FAILURE;
        }
        let setting = arguments.next().unwrap_or_else(|| F8.into());
        let Some(key) = Key::parse(&setting) else {
            println!("{setting} cannot be a talk key");
            return ExitCode::FAILURE;
        };
        let stop = AtomicBool::new(false);
        let start = Instant::now();
        let result = thread::scope(|scope| {
            scope.spawn(|| poll(&setting, start, &stop));
            let result = listen(key, start);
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

    struct Hold {
        number: u32,
        start: Duration,
        /// The system also said that the key is down.
        confirmed: bool,
    }

    impl Hold {
        fn end(self, now: Duration, why: Option<Why>) {
            let length = (now - self.start).as_secs_f64();
            let why = why.map_or("the key went up".into(), |why| format!("BRMBLE: {why:?}"));
            let confirmed = if self.confirmed { "" } else { "not " };
            let number = self.number;
            say(
                now,
                &format!("hold {number} ended after {length:.3} s, {confirmed}confirmed. {why}"),
            );
        }
    }

    /// The same rules as in a call. Nobody speaks here, so a hold ends after 30 seconds.
    fn listen(key: Key, start: Instant) -> io::Result<()> {
        let keyboard = keyboard().ok_or(io::ErrorKind::Unsupported)?;
        let mut listener = keyboard.open()?;
        listener.listen(Some(Listen::To(key)))?;
        println!("Listens to {} for 15 minutes.", key.name());
        let mut rules = Rules::new(start.elapsed(), listener.is_down());
        let mut hold: Option<Hold> = None;
        let mut count = 0;
        while start.elapsed() < LIMIT {
            let next = rules.next_look().unwrap_or(LIMIT);
            let event = listener.next(Some(next.saturating_sub(start.elapsed())));
            let now = start.elapsed();
            let mut look = rules.next_look().is_some_and(|next| next <= now);
            match event {
                KeyEvent::Down if rules.down(now) => {
                    count += 1;
                    say(now, &format!("hold {count}"));
                    hold = Some(Hold {
                        number: count,
                        start: now,
                        confirmed: false,
                    });
                    look = true;
                }
                KeyEvent::Up => {
                    rules.up();
                    if let Some(hold) = hold.take() {
                        hold.end(now, None);
                    }
                }
                KeyEvent::End(why) => {
                    if rules.end(now)
                        && let Some(hold) = hold.take()
                    {
                        hold.end(now, Some(why));
                    }
                    look = true;
                }
                KeyEvent::Look => look = true,
                _ => {}
            }
            if look {
                let down = listener.is_down();
                if let Some(hold) = &mut hold {
                    hold.confirmed |= down;
                }
                if let Some(why) = rules.look(now, down, Duration::ZERO)
                    && let Some(hold) = hold.take()
                {
                    hold.end(now, Some(why));
                }
            }
        }
        Ok(())
    }

    /// Only looks at the state of the same key, to compare the times.
    fn poll(setting: &str, start: Instant, stop: &AtomicBool) {
        let code = setting.trim_start_matches("key:");
        let code = u32::from_str_radix(code, 16).unwrap_or_default();
        // SAFETY: takes and gives numbers only.
        let virtual_key = unsafe { MapVirtualKeyW(code, MAPVK_VSC_TO_VK_EX) }.cast_signed();
        let mut before = false;
        while !stop.load(Ordering::Relaxed) {
            // SAFETY: takes and gives numbers only.
            let down = unsafe { GetAsyncKeyState(virtual_key) } < 0;
            if down != before {
                before = down;
                let state = if down { "down" } else { "up" };
                say(start.elapsed(), &format!("    the system says: {state}"));
            }
            thread::sleep(POLL);
        }
    }
}
