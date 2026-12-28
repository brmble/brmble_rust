//! An imagined keyboard and mouse, for tests and for the feature `driver`. **A build that has this module
//! never listens to the real ones.**

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{fmt, io};

use brmble_client::talk_key::{Bell, Button, Key, KeyEvent, Keyboard, Listen, Listener, Why};

/// How long a key from [`Imagined::follow_input`] waits for somebody who listens.
#[cfg(feature = "driver")]
const PATIENCE: Duration = Duration::from_secs(20);

/// Keys are scan codes, such as `0x42` for F8.
#[derive(Clone, Default)]
pub struct Imagined(Arc<Shared>);

impl fmt::Debug for Imagined {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Imagined(..)")
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    news: Condvar,
}

#[derive(Default)]
struct State {
    /// The number of the listener that has the keyboard. One at a time, as with the real one.
    owner: Option<u32>,
    to: Option<Listen>,
    events: VecDeque<KeyEvent>,
    down: BTreeSet<u16>,
    /// The button of the mouse that is down.
    clicked: Option<Button>,
    /// The user is in another program.
    away: bool,
    /// It cannot be opened, and says this.
    broken: Option<&'static str>,
    /// It goes on giving keys when nobody wants them.
    stuck: bool,
    opened: u32,
    rung: BTreeSet<u32>,
}

impl State {
    fn is(&self, code: u16) -> bool {
        matches!(self.to, Some(Listen::To(key)) if Some(key) == key_of(code))
    }

    fn is_button(&self, button: Button) -> bool {
        self.to == Some(Listen::To(button.into()))
    }
}

fn key_of(code: u16) -> Option<Key> {
    Key::parse(&format!("key:{code:04x}"))
}

impl Imagined {
    fn lock(&self) -> MutexGuard<'_, State> {
        let state = self.0.state.lock();
        state.unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.lock());
        self.0.news.notify_all();
    }

    /// A key goes down. Nobody hears it who does not listen at this moment.
    pub fn down(&self, code: u16) {
        self.change(|state| {
            state.down.insert(code);
            if state.to == Some(Listen::Any) {
                state.events.push_back(KeyEvent::Pressed(code));
            } else if state.is(code) {
                state.events.push_back(KeyEvent::Down);
            }
        });
    }

    pub fn up(&self, code: u16) {
        self.change(|state| {
            state.down.remove(&code);
            if state.is(code) {
                state.events.push_back(KeyEvent::Up);
            }
        });
    }

    /// A button of the mouse goes down, and says nothing more until it goes up.
    pub fn click(&self, button: Button) {
        self.change(|state| {
            state.clicked = Some(button);
            if state.to == Some(Listen::Any) {
                state.events.push_back(KeyEvent::Clicked(button));
            } else if state.is_button(button) {
                state.events.push_back(KeyEvent::Down);
            }
        });
    }

    pub fn unclick(&self) {
        self.change(|state| {
            let button = state.clicked.take();
            if button.is_some_and(|button| state.is_button(button)) {
                state.events.push_back(KeyEvent::Up);
            }
        });
    }

    /// Something happened that no hold survives.
    pub fn end(&self, why: Why) {
        self.change(|state| {
            if matches!(state.to, Some(Listen::To(_))) {
                state.events.push_back(KeyEvent::End(why));
            }
        });
    }

    pub fn leave_window(&self, away: bool) {
        self.change(|state| state.away = away);
    }

    pub fn break_down(&self, error: Option<&'static str>) {
        self.change(|state| state.broken = error);
    }

    pub fn refuse_to_stop(&self, stuck: bool) {
        self.change(|state| state.stuck = stuck);
    }

    /// What somebody listens to now.
    pub fn listens_to(&self) -> Option<Listen> {
        self.lock().to
    }

    /// How often somebody got ready to listen.
    pub fn opened(&self) -> u32 {
        self.lock().opened
    }

    /// Does what stands on the lines of the standard input, for a test outside of this process:
    /// `down CODE`, `up CODE` with a hexadecimal number, or `lock` for a computer that is locked. A key
    /// that goes down waits until somebody listens.
    #[cfg(feature = "driver")]
    pub fn follow_input(self) -> io::Result<()> {
        let thread = std::thread::Builder::new().name("imagined-keyboard".into());
        thread.spawn(move || {
            for line in io::stdin().lines().map_while(Result::ok) {
                let mut words = line.split_whitespace();
                let what = words.next();
                let code = words.next().map(|code| u16::from_str_radix(code, 16));
                match (what, code) {
                    (Some("down"), Some(Ok(code))) => {
                        self.wait_for_listener();
                        self.down(code);
                    }
                    (Some("up"), Some(Ok(code))) => self.up(code),
                    (Some("lock"), None) => self.end(Why::Session),
                    _ => eprintln!("the imagined keyboard does not know {line:?}"),
                }
            }
        })?;
        Ok(())
    }

    #[cfg(feature = "driver")]
    fn wait_for_listener(&self) {
        let start = Instant::now();
        while self.listens_to().is_none() && start.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Keyboard for Imagined {
    fn open(&self) -> io::Result<Box<dyn Listener>> {
        let mut state = self.lock();
        state.opened += 1;
        if let Some(error) = state.broken {
            return Err(io::Error::other(error));
        }
        Ok(Box::new(Ear {
            keyboard: self.clone(),
            number: state.opened,
        }))
    }
}

struct Ear {
    keyboard: Imagined,
    number: u32,
}

impl Listener for Ear {
    fn bell(&self) -> Bell {
        let (keyboard, number) = (self.keyboard.clone(), self.number);
        Arc::new(move || {
            keyboard.change(|state| {
                state.rung.insert(number);
            });
        })
    }

    fn listen(&mut self, to: Option<Listen>) -> io::Result<()> {
        let mut state = self.keyboard.lock();
        let ours = state.owner == Some(self.number);
        if state.owner.is_some() && !ours {
            let busy = io::ErrorKind::ResourceBusy.into();
            return to.map_or(Ok(()), |_| Err(busy));
        }
        state.events.clear();
        state.to = to;
        if ours && to.is_none() && state.stuck {
            return Err(io::Error::other("it does not stop"));
        }
        state.owner = to.map(|_| self.number);
        Ok(())
    }

    fn is_open(&self) -> bool {
        self.keyboard.lock().owner == Some(self.number)
    }

    fn is_in_front(&self) -> bool {
        !self.keyboard.lock().away
    }

    fn is_down(&mut self) -> bool {
        let state = self.keyboard.lock();
        let clicked = state.clicked.is_some_and(|button| state.is_button(button));
        clicked || state.down.iter().any(|code| state.is(*code))
    }

    fn next(&mut self, wait: Option<Duration>) -> KeyEvent {
        let end = wait.map(|wait| Instant::now() + wait);
        let mut state = self.keyboard.lock();
        loop {
            let ours = state.owner == Some(self.number);
            if let Some(event) = state.events.pop_front_if(|_| ours) {
                return event;
            }
            if state.rung.remove(&self.number) {
                return KeyEvent::Nothing;
            }
            let left = end.map(|end| end.saturating_duration_since(Instant::now()));
            if left.is_some_and(|left| left.is_zero()) {
                return KeyEvent::Nothing;
            }
            let news = &self.keyboard.0.news;
            // Without an end it looks again now and then, which harms nobody.
            let left = left.unwrap_or(Duration::from_secs(1));
            let woken = news.wait_timeout(state, left);
            state = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        let mut state = self.keyboard.lock();
        // Windows gives nothing any more to a window that is gone.
        if state.owner == Some(self.number) {
            (state.owner, state.to) = (None, None);
            state.events.clear();
        }
    }
}
