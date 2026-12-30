//! The program without its window, for the test in `harness/mute`: does anybody hear what is said while it
//! says "You are muted"? It mutes and holds the talk key at fixed times, as a user would, and it asks for
//! a click in the recording at each of these moments and when the model says so. An example is never part
//! of a release.
//!
//! ```text
//! mute-talker --server ADDR --data DIR --microphone ID --loudspeaker ID --plan FILE --talk voice|key
//!             --clicks PROGRAM --clicks-sink SINK --clicks-source SOURCE
//! ```
//!
//! A line of the plan is a time in seconds since the microphone gave the first sound, and what happens
//! then: `mute`, `unmute`, `key-down`, `key-up`, `voice`, `key`, `deafen`, `undeafen`, `leave` (the server),
//! `again` (to it) or `end`. For every click it writes a line: `click NAME AT LATE`, with the time of the
//! command in seconds and the most milliseconds that the click can be late.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    match talker::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("mute-talker: {problem}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("mute-talker: only for Linux");
    ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
mod talker {
    use std::collections::{HashMap, VecDeque};
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{self, Receiver};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, Instant};
    use std::{fmt, fs, io, thread};

    use brmble_app::files::Folders;
    use brmble_app::link::{Front, Intent, Password};
    use brmble_app::model::{Login, Model, Stage, Talk, VoiceState};
    use brmble_app::worker::{self, Options};
    use brmble_client::ServerAddress;
    use brmble_client::storage::{Protector, Zeroizing};
    use brmble_client::talk_key::{Bell, Key, KeyEvent, Keyboard, Listen, Listener};

    /// F8.
    const TALK_KEY: u16 = 0x42;
    /// How often it looks at the model. A window looks once for every picture, so it is later.
    const LOOK: Duration = Duration::from_micros(100);
    const SOON: Duration = Duration::from_secs(20);

    pub fn run() -> Result<(), String> {
        let options = options()?;
        let get = |name: &str| {
            options
                .get(name)
                .cloned()
                .ok_or(format!("--{name} is missing"))
        };
        let plan = plan(&get("plan")?)?;
        let by_key = get("talk")? == "key";
        let (clicks, heard) = Clicks::start(
            &get("clicks")?,
            &get("clicks-sink")?,
            &get("clicks-source")?,
        )
        .map_err(|error| format!("the clicks do not start: {error}"))?;
        let mut talker = Talker::connect(&get("server")?, &get("data")?, clicks, heard)?;
        talker
            .front
            .send(Intent::Microphone(get("microphone")?), Instant::now());
        talker
            .front
            .send(Intent::Loudspeaker(get("loudspeaker")?), Instant::now());
        let name = get("microphone")?;
        talker.wait("microphone", |model| {
            let microphones = &model.settings.microphones;
            let ours = microphones
                .iter()
                .any(|device| device.id == name && device.used);
            ours && model
                .voice
                .as_ref()
                .is_some_and(|voice| !voice.no_microphone)
        })?;
        if by_key {
            talker.choose_key()?;
        }
        println!("ready");
        let start = talker.clicks_say("start", Duration::from_secs(120))?;
        for (at, what) in plan {
            let at = start + Duration::from_secs_f64(at);
            talker.watch(start, at)?;
            if what == "end" {
                break;
            }
            talker.act(&what, start)?;
        }
        println!("done");
        let Talker {
            front,
            worker,
            clicks,
            ..
        } = talker;
        drop(front);
        worker.finish();
        clicks.end();
        Ok(())
    }

    fn options() -> Result<HashMap<String, String>, String> {
        let mut found = HashMap::new();
        let mut arguments = std::env::args().skip(1);
        while let Some(argument) = arguments.next() {
            let name = argument
                .strip_prefix("--")
                .ok_or(format!("what is {argument}?"))?;
            let value = arguments
                .next()
                .ok_or(format!("{argument} needs a value"))?;
            found.insert(name.to_owned(), value);
        }
        Ok(found)
    }

    fn plan(path: &str) -> Result<Vec<(f64, String)>, String> {
        let text = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
        let read = |line: &str| {
            let (at, what) = line.split_once(' ')?;
            Some((at.parse().ok()?, what.trim().to_owned()))
        };
        let lines = text.lines().filter(|line| !line.is_empty());
        lines
            .map(|line| read(line).ok_or(format!("{path} has a line {line:?}")))
            .collect()
    }

    struct Talker {
        front: Front,
        login: Login,
        worker: worker::Worker,
        keyboard: Keys,
        clicks: Clicks,
        heard: Receiver<(String, Instant)>,
        /// Clicks that were not heard yet: what for, the moment itself, and the last one at which that was
        /// not known yet.
        open: VecDeque<(&'static str, Instant, Instant)>,
        /// What the model has to say next, and the click for that.
        awaited: Option<&'static str>,
    }

    impl Talker {
        fn connect(
            server: &str,
            data: &str,
            clicks: Clicks,
            heard: Receiver<(String, Instant)>,
        ) -> Result<Self, String> {
            let keyboard = Keys::default();
            let folders = Folders {
                data: data.into(),
                old: None,
            };
            let place = folders
                .claim(Duration::ZERO)
                .map_err(|refusal| refusal.text())?;
            let (front, _changes, worker) = worker::start(Options {
                place,
                protector: Arc::new(Open),
                backend: Arc::new(brmble_device::Pulse::new(None)),
                keyboard: Some(Arc::new(keyboard.clone())),
                only_here: true,
                updates: None,
            })
            .map_err(|error| format!("the worker does not start: {error}"))?;
            let (host, port) = server.rsplit_once(':').ok_or("--server needs a port")?;
            let login = Login {
                server: ServerAddress {
                    host: host.into(),
                    port: port.parse().map_err(|_| "--server needs a port")?,
                },
                name: "A".into(),
            };
            let mut talker = Self {
                front,
                login: login.clone(),
                worker,
                keyboard,
                clicks,
                heard,
                open: VecDeque::new(),
                awaited: None,
            };
            talker.clicks_say("ready", SOON)?;
            talker.wait("settings", |model| model.stage != Stage::Starting)?;
            let connect = Intent::Connect(login, Password(String::new()));
            talker.front.send(connect, Instant::now());
            talker.wait("connection", |model| model.stage == Stage::Online)?;
            Ok(talker)
        }

        fn clicks_say(&mut self, what: &str, limit: Duration) -> Result<Instant, String> {
            match self.heard.recv_timeout(limit) {
                Ok((said, at)) if said == what => Ok(at),
                Ok((said, _)) => Err(format!("the clicks say {said} and not {what}")),
                Err(_) => Err(format!("the clicks do not say {what}")),
            }
        }

        /// The model, and whether it says anything about our voice.
        fn look(&mut self) -> (Arc<Model>, bool) {
            let known = self.front.is_known(Instant::now());
            (self.front.model(), known)
        }

        fn wait(&mut self, what: &str, wanted: impl Fn(&Model) -> bool) -> Result<(), String> {
            let start = Instant::now();
            loop {
                let (model, _) = self.look();
                if wanted(&model) {
                    return Ok(());
                }
                if start.elapsed() > SOON {
                    return Err(format!("no {what}: {model:?}"));
                }
                thread::sleep(Duration::from_millis(1));
            }
        }

        /// As a user does it: the program hears the key, and not the window.
        fn choose_key(&mut self) -> Result<(), String> {
            self.front.send(Intent::PushToTalk(true), Instant::now());
            self.front.send(Intent::ChooseKey(true), Instant::now());
            let start = Instant::now();
            while !self.keyboard.press_for_choice() {
                self.look();
                if start.elapsed() > SOON {
                    return Err("nobody waits for a key".into());
                }
                thread::sleep(Duration::from_millis(1));
            }
            self.wait("talk key", |model| {
                let talk = &model.settings.talk;
                let voice = model.voice.as_ref();
                matches!(talk, Talk::Key(Some(_)))
                    && voice.is_some_and(|voice| {
                        matches!(voice.state(talk, true), VoiceState::HoldKey(Some(_)))
                    })
            })
        }

        /// Looks at the model until `end`, as the window does all the time.
        fn watch(&mut self, start: Instant, end: Instant) -> Result<(), String> {
            let mut before = Instant::now();
            loop {
                let now = Instant::now();
                let (model, known) = self.look();
                let state = model.voice_state(known);
                let said = match self.awaited {
                    Some("muted") => state == Some(VoiceState::Muted),
                    Some("silent") => state.is_some_and(|state| state != VoiceState::Sending),
                    _ => false,
                };
                if let Some(name) = self.awaited.take_if(|_| said) {
                    self.click(name, now, before)?;
                }
                before = now;
                while let Ok((said, at)) = self.heard.try_recv() {
                    let (name, moment, since) = self
                        .open
                        .pop_front()
                        .ok_or(format!("the clicks say {said}"))?;
                    let late = at.saturating_duration_since(since).as_secs_f64() * 1000.0;
                    let moment = moment.saturating_duration_since(start).as_secs_f64();
                    println!("click {name} {moment:.6} {late:.3}");
                }
                if now >= end {
                    return Ok(());
                }
                thread::sleep(LOOK.min(end.saturating_duration_since(now)));
            }
        }

        fn click(&mut self, name: &'static str, at: Instant, since: Instant) -> Result<(), String> {
            self.open.push_back((name, at, since));
            self.clicks
                .ask()
                .map_err(|error| format!("no click: {error}"))
        }

        fn act(&mut self, what: &str, start: Instant) -> Result<(), String> {
            let now = Instant::now();
            let name = match what {
                "mute" => "mute",
                "unmute" => "unmute",
                "key-down" => "key down",
                "key-up" => "key up",
                _ => "other",
            };
            self.click(name, now, now)?;
            match what {
                "mute" => self.front.send(Intent::Mute(true), now),
                "unmute" => self.front.send(Intent::Mute(false), now),
                "key-down" => self.keyboard.set(true),
                "key-up" => self.keyboard.set(false),
                "deafen" => self.front.send(Intent::Deafen(true), now),
                "undeafen" => self.front.send(Intent::Deafen(false), now),
                "voice" => self.front.send(Intent::PushToTalk(false), now),
                "key" => self.front.send(Intent::PushToTalk(true), now),
                "leave" => self.front.send(Intent::Change, now),
                "again" => self.front.send(Intent::Again(self.login.clone()), now),
                _ => return Err(format!("the plan says {what:?}")),
            }
            match what {
                "mute" => self.awaited = Some("muted"),
                "key-up" => self.awaited = Some("silent"),
                // It was never said, and the judge sees that.
                "unmute" | "key-down" => self.awaited = None,
                _ => {}
            }
            println!(
                "did {what} {:.6}",
                now.saturating_duration_since(start).as_secs_f64()
            );
            Ok(())
        }
    }

    /// The program that plays the clicks. It is another one, because it needs a stream without any delay.
    struct Clicks {
        child: Child,
        input: ChildStdin,
    }

    impl Clicks {
        /// Also gives what it says, with the moment at which that came.
        fn start(
            program: &str,
            sink: &str,
            source: &str,
        ) -> io::Result<(Self, Receiver<(String, Instant)>)> {
            let mut command = Command::new(program);
            command
                .args([sink, source])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            let mut child = command.spawn()?;
            let input = child.stdin.take().expect("it is piped");
            let output = BufReader::new(child.stdout.take().expect("it is piped"));
            let (said, heard) = mpsc::channel();
            thread::spawn(move || {
                for line in output.lines().map_while(Result::ok) {
                    if said.send((line, Instant::now())).is_err() {
                        return;
                    }
                }
            });
            Ok((Self { child, input }, heard))
        }

        fn ask(&mut self) -> io::Result<()> {
            self.input.write_all(b"\n")
        }

        fn end(mut self) {
            drop(self.input);
            let _ = self.child.wait();
        }
    }

    /// A folder that disappears with the container needs no encryption.
    struct Open;

    impl Protector for Open {
        fn protect(&self, plain: &[u8], _: &[u8]) -> Result<Vec<u8>, String> {
            Ok(plain.to_vec())
        }

        fn unprotect(&self, encrypted: &[u8], _: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
            Ok(encrypted.to_vec().into())
        }
    }

    /// A keyboard with one key. The program hears it on the same thread as a real one.
    #[derive(Clone, Default)]
    struct Keys(Arc<(Mutex<KeysNow>, Condvar)>);

    #[derive(Default)]
    struct KeysNow {
        listeners: u32,
        /// The one that has the keyboard, and what it wants to hear.
        owner: Option<(u32, Listen)>,
        down: bool,
        events: VecDeque<KeyEvent>,
        rung: Vec<u32>,
    }

    impl fmt::Debug for Keys {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("Keys(..)")
        }
    }

    impl Keys {
        fn lock(&self) -> MutexGuard<'_, KeysNow> {
            self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
        }

        fn set(&self, down: bool) {
            let mut now = self.lock();
            now.down = down;
            if matches!(now.owner, Some((_, Listen::To(_)))) {
                let event = if down { KeyEvent::Down } else { KeyEvent::Up };
                now.events.push_back(event);
            }
            self.0.1.notify_all();
        }

        /// `false` if nobody chooses a key now.
        fn press_for_choice(&self) -> bool {
            let mut now = self.lock();
            let chooses = matches!(now.owner, Some((_, Listen::Any)));
            if chooses {
                now.events.push_back(KeyEvent::Pressed(TALK_KEY));
                self.0.1.notify_all();
            }
            chooses
        }
    }

    impl Keyboard for Keys {
        fn open(&self) -> io::Result<Box<dyn Listener>> {
            let mut now = self.lock();
            now.listeners += 1;
            Ok(Box::new(Ear {
                keys: self.clone(),
                number: now.listeners,
            }))
        }
    }

    struct Ear {
        keys: Keys,
        number: u32,
    }

    impl Ear {
        fn has_it(&self, now: &KeysNow) -> bool {
            now.owner.is_some_and(|(owner, _)| owner == self.number)
        }
    }

    impl Listener for Ear {
        fn bell(&self) -> Bell {
            let (keys, number) = (self.keys.clone(), self.number);
            Arc::new(move || {
                keys.lock().rung.push(number);
                keys.0.1.notify_all();
            })
        }

        fn listen(&mut self, to: Option<Listen>) -> io::Result<()> {
            let mut now = self.keys.lock();
            if now.owner.is_some() && !self.has_it(&now) {
                let busy = io::ErrorKind::ResourceBusy.into();
                return to.map_or(Ok(()), |_| Err(busy));
            }
            now.events.clear();
            now.owner = to.map(|to| (self.number, to));
            Ok(())
        }

        fn is_open(&self) -> bool {
            self.has_it(&self.keys.lock())
        }

        fn is_in_front(&self) -> bool {
            true
        }

        fn is_down(&mut self) -> bool {
            let now = self.keys.lock();
            let ours = Key::parse(&format!("key:{TALK_KEY:04x}"));
            now.down && matches!(now.owner, Some((_, Listen::To(key))) if Some(key) == ours)
        }

        fn next(&mut self, wait: Option<Duration>) -> KeyEvent {
            let end = wait.map(|wait| Instant::now() + wait);
            let mut now = self.keys.lock();
            loop {
                if self.has_it(&now)
                    && let Some(event) = now.events.pop_front()
                {
                    return event;
                }
                let rung = now.rung.len();
                now.rung.retain(|number| *number != self.number);
                let left = end.map(|end| end.saturating_duration_since(Instant::now()));
                if now.rung.len() != rung || left.is_some_and(|left| left.is_zero()) {
                    return KeyEvent::Nothing;
                }
                let left = left.unwrap_or(Duration::from_secs(1));
                let woken = self.keys.0.1.wait_timeout(now, left);
                now = woken.unwrap_or_else(PoisonError::into_inner).0;
            }
        }
    }

    impl Drop for Ear {
        fn drop(&mut self) {
            let mut now = self.keys.lock();
            if self.has_it(&now) {
                now.owner = None;
                now.events.clear();
            }
        }
    }
}
