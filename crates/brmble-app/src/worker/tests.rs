//! With the real client and a server in this process. All folders are made up and disappear again, and
//! all devices are imagined.

#[path = "tests/chat.rs"]
mod chat;
#[path = "tests/hang.rs"]
mod hang;
#[path = "tests/kept.rs"]
mod kept;
#[path = "tests/key.rs"]
mod key;
#[path = "tests/pace.rs"]
mod pace;
#[path = "tests/sound.rs"]
pub(crate) mod sound;
#[path = "tests/update.rs"]
mod updates;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use brmble_client::Identity;
use brmble_client::call::fake::{Fake, RealTime, Spec};
use brmble_client::storage::Zeroizing;
use brmble_testkit::fake_server::{FakeServer, LOBBY, Seen, ServerCertificate, TEAM};
use brmble_testkit::relay::Relay;
use p12_keystore::{Certificate, KeyStore, KeyStoreEntry, PrivateKey, PrivateKeyChain};
use ring::digest::{self, SHA256};
use serde_json::json;

use super::*;
use crate::files::Folders;
use crate::keyboard::Imagined;
use crate::model::{Refusal, VoiceState};
use hang::Computer;

const SOON: Duration = Duration::from_secs(20);
const PASSWORD: &str = "swordfish";

/// An empty folder that disappears again.
struct Folder(PathBuf);

impl Folder {
    /// A test program that was stopped leaves its folders behind, and the system gives its id to another
    /// program later. So a name can be taken already.
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        loop {
            let number = COUNT.fetch_add(1, Ordering::Relaxed);
            let name = format!("brmble-app-test-{}-{number}", std::process::id());
            let path = std::env::temp_dir().join(name);
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(problem) if problem.kind() == io::ErrorKind::AlreadyExists => {}
                Err(problem) => panic!("{}: {problem}", path.display()),
            }
        }
    }

    /// Every file in it, with what is in there.
    fn files(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(folder: &Path, files: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, files);
                } else {
                    let content = fs::read(&path).unwrap();
                    files.push((path, content));
                }
            }
        }
        let mut files = Vec::new();
        walk(&self.0, &mut files);
        files.sort();
        files
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Stands in for the encryption of the system. It hides the text and notices another purpose.
struct Hidden;

impl Hidden {
    fn check(plain: &[u8], purpose: &[u8]) -> Vec<u8> {
        digest::digest(&SHA256, &[purpose, b"/", plain].concat())
            .as_ref()
            .to_vec()
    }
}

impl Protector for Hidden {
    fn protect(&self, plain: &[u8], purpose: &[u8]) -> Result<Vec<u8>, String> {
        let hidden = plain.iter().map(|byte| byte ^ 0x5a);
        Ok(Self::check(plain, purpose)
            .into_iter()
            .chain(hidden)
            .collect())
    }

    fn unprotect(&self, encrypted: &[u8], purpose: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        let (check, hidden) = encrypted.split_at_checked(32).ok_or("too short")?;
        let plain: Vec<u8> = hidden.iter().map(|byte| byte ^ 0x5a).collect();
        if Self::check(&plain, purpose) != check {
            return Err("changed".into());
        }
        Ok(plain.into())
    }
}

/// An imagined computer with a microphone and a loudspeaker. No test opens a real one.
struct Desk {
    fake: Arc<Fake>,
    /// The same one, for the program.
    computer: Arc<Computer>,
    _clock: RealTime,
    microphone: DeviceId,
    loudspeaker: DeviceId,
    keyboard: Imagined,
    /// For the next program that starts here.
    updates: Mutex<Option<update::Options>>,
    /// See [`Options::unanswered`].
    unanswered: Arc<AtomicBool>,
    /// The loudest sample that the microphone heard since somebody asked, how many samples, and the
    /// last moment of it in seconds.
    heard: Arc<Mutex<(f32, u64, f64)>>,
    start: Instant,
}

impl Desk {
    fn new() -> Arc<Self> {
        pace::watch();
        let fake = Fake::new(1);
        let microphone = fake.add(Direction::Capture, "Desk microphone", Spec::default());
        let loudspeaker = fake.add(Direction::Playback, "Speakers", Spec::default());
        fake.set_room(&microphone, quiet);
        fake.set_default(Direction::Capture, Some(&microphone));
        fake.set_default(Direction::Playback, Some(&loudspeaker));
        Arc::new(Self {
            _clock: fake.follow_real_time().unwrap(),
            computer: Arc::new(Computer::new(fake.clone())),
            fake,
            microphone,
            loudspeaker,
            keyboard: Imagined::default(),
            updates: Mutex::default(),
            unanswered: Arc::default(),
            heard: Arc::default(),
            start: Instant::now(),
        })
    }

    /// Everything that can be the reason of a failure. The first number is about this computer: if it is
    /// large, a time on the clock proves nothing.
    fn explain(&self) -> String {
        format!(
            "6 ms of work took up to {:?} since this test began; {}; imagined sound \
             card: overslept {:?}, open {}, opened {}, now {:?}; the microphone heard (loudest, samples, last) {:?}",
            pace::longest_since(self.start),
            self.computer.take_rounds(),
            self.fake.take_overslept(),
            self.fake.is_open(&self.microphone),
            self.fake.opened(&self.microphone),
            self.fake.now(),
            std::mem::take(&mut *self.heard.lock().unwrap()),
        )
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("while this failed: {}", self.explain());
        }
    }
}

/// A room without speech. A microphone that gives nothing at all is switched off.
fn quiet(time: f64) -> f32 {
    (time * 7919.0).sin() as f32 * 0.001
}

/// The program without its window.
struct Program {
    front: Front,
    _changes: Receiver<()>,
    worker: Worker,
    desk: Arc<Desk>,
    /// When it was seen first in a call with the server.
    online: Option<Instant>,
}

impl Program {
    fn start(data: &Folder, old: Option<&Folder>) -> Self {
        Self::with(data, old, false)
    }

    fn with(data: &Folder, old: Option<&Folder>, only_here: bool) -> Self {
        Self::run(data, old, only_here, Arc::new(Hidden))
    }

    fn run(
        data: &Folder,
        old: Option<&Folder>,
        only_here: bool,
        protector: Arc<dyn Protector>,
    ) -> Self {
        Self::at(&Desk::new(), data, old, only_here, protector)
    }

    fn at(
        desk: &Arc<Desk>,
        data: &Folder,
        old: Option<&Folder>,
        only_here: bool,
        protector: Arc<dyn Protector>,
    ) -> Self {
        let folders = Folders {
            data: data.0.clone(),
            old: old.map(|old| old.0.clone()),
        };
        let options = Options {
            // The one before has to be done with it.
            place: folders.claim(Duration::ZERO).unwrap(),
            protector,
            backend: desk.computer.clone(),
            keyboard: Some(Arc::new(desk.keyboard.clone())),
            only_here,
            updates: desk.updates.lock().unwrap().take(),
            unanswered: desk.unanswered.clone(),
        };
        let (front, changes, worker) = start(options).unwrap();
        let mut program = Self {
            front,
            _changes: changes,
            worker,
            desk: desk.clone(),
            online: None,
        };
        program.wait("settings", |model| model.stage != Stage::Starting);
        program
    }

    fn send(&mut self, intent: Intent) {
        self.front.send(intent, Instant::now());
    }

    /// Looks, as the window does all the time.
    fn model(&mut self) -> Arc<Model> {
        self.front.still_held();
        self.front.is_known(Instant::now());
        let model = self.front.model();
        if model.stage != Stage::Online {
            self.online = None;
        } else if self.online.is_none() {
            self.online = Some(Instant::now());
        }
        model
    }

    fn wait(&mut self, what: &str, wanted: impl Fn(&Model) -> bool) -> Arc<Model> {
        let start = Instant::now();
        self.desk.explain();
        loop {
            let model = self.model();
            if wanted(&model) {
                return model;
            }
            if start.elapsed() >= SOON {
                let known = self.front.is_known(Instant::now());
                let online = self.online.map(|online| online.elapsed());
                panic!(
                    "no {what}: {model:?}\nknown {known}, online for {online:?}; {}\n{}",
                    self.desk.explain(),
                    self.front.report()
                );
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn wait_for(&mut self, stage: Stage) -> Arc<Model> {
        let what = format!("{stage:?}");
        self.wait(&what, |model| model.stage == stage)
    }

    fn connect(&mut self, server: &ServerAddress, password: &str) {
        let login = login(server, "Rook");
        self.send(Intent::Connect(login, Password(password.into())));
    }

    /// Nobody uses the microphone any more. The threads of the call end a moment after it.
    fn wait_until_closed(&mut self) {
        let start = Instant::now();
        while self.desk.fake.is_open(&self.desk.microphone) {
            assert!(start.elapsed() < SOON, "the microphone stays open");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Waits until the mute that was sent last is handled, and with it everything before it.
    fn settle(&mut self) -> Duration {
        let start = Instant::now();
        self.model();
        while self.front.asked_to_mute().is_some() {
            assert!(start.elapsed() < SOON, "the worker does not answer");
            thread::sleep(Duration::from_millis(1));
            self.model();
        }
        start.elapsed()
    }

    fn close(self) -> Option<Swap> {
        drop(self.front);
        let start = Instant::now();
        let swap = self.worker.finish();
        assert!(start.elapsed() < FAREWELL, "the worker does not end");
        swap
    }
}

fn login(server: &ServerAddress, name: &str) -> Login {
    Login {
        server: server.clone(),
        name: name.into(),
    }
}

fn place(address: std::net::SocketAddr) -> ServerAddress {
    ServerAddress {
        host: address.ip().to_string(),
        port: address.port(),
    }
}

fn storage(model: &Model) -> Option<&str> {
    model.other_notices.iter().find_map(|notice| match notice {
        Notice::Storage(text) => Some(&text[..]),
        _ => None,
    })
}

fn channel_notice(model: &Model) -> Option<&str> {
    model.other_notices.iter().find_map(|notice| match notice {
        Notice::Channel(text) => Some(&text[..]),
        _ => None,
    })
}

/// The certificates that clients showed, in order.
fn identities(server: &FakeServer) -> Vec<[u8; 20]> {
    let seen = server.seen().into_iter();
    seen.filter_map(|(_, seen)| match seen {
        Seen::Handshake { identity } => identity,
        _ => None,
    })
    .collect()
}

fn logins(server: &FakeServer) -> Vec<(String, String)> {
    let seen = server.seen().into_iter();
    seen.filter_map(|(_, seen)| match seen {
        Seen::Login { name, password } => Some((name, password)),
        _ => None,
    })
    .collect()
}

#[test]
fn a_login_is_remembered_and_the_password_stays_secret() {
    let (data, server) = (Folder::new(), FakeServer::start(PASSWORD).unwrap());
    let address = place(server.address());
    let mut program = Program::start(&data, None);
    program.wait_for(Stage::Connect);
    program.connect(&address, PASSWORD);
    let model = program.wait_for(Stage::Online);
    assert_eq!(model.user_name(model.me), "Rook (you)");
    assert_eq!(model.channels.len(), 3);
    assert_eq!(model.server_name(), words::shown(&address), "not \"Root\"");
    assert_eq!(model.recent, [login(&address, "Rook")]);
    let voice = model.voice.as_ref().unwrap();
    assert!(!voice.sending);
    assert!(model.other_notices.contains(&Notice::FirstVisit));
    program.close();
    let gone = Instant::now();
    while server.count(|seen| matches!(seen, Seen::Left(_))) == 0 {
        assert!(gone.elapsed() < SOON, "still connected");
        thread::sleep(Duration::from_millis(1));
    }

    for (path, content) in data.files() {
        let mut parts = content.windows(PASSWORD.len());
        let found = parts.any(|part| part == PASSWORD.as_bytes());
        assert!(!found, "{}", path.display());
    }

    // The next start knows the server, the password and who we are.
    let mut program = Program::start(&data, None);
    let model = program.wait_for(Stage::Connect);
    assert_eq!(model.recent, [login(&address, "Rook")]);
    program.send(Intent::Again(login(&address, "Rook")));
    let model = program.wait_for(Stage::Online);
    assert!(!model.other_notices.contains(&Notice::FirstVisit));
    let known = identities(&server);
    assert_eq!((known.len(), known[0]), (2, known[1]));
    assert_eq!(logins(&server)[1], ("Rook".into(), PASSWORD.into()));
    program.close();
}

#[test]
fn a_wrong_password_is_not_kept() {
    let (data, server) = (Folder::new(), FakeServer::start(PASSWORD).unwrap());
    let address = place(server.address());
    let mut program = Program::start(&data, None);
    program.connect(&address, "wrong");
    let failed = |model: &Model| matches!(model.stage, Stage::Failed(_));
    let model = program.wait("refusal", failed);
    let Stage::Failed(offline) = &model.stage else {
        unreachable!()
    };
    assert_eq!(offline.title(), "The password is wrong");
    assert_eq!((model.recent.len(), model.voice.clone()), (0, None));

    program.connect(&address, "");
    // The next refusal can come before anybody sees that it connects. After this it is not the old one.
    program.send(Intent::Mute(false));
    program.settle();
    program.wait("refusal", failed);
    assert_eq!(logins(&server)[1].1, "", "the wrong one was not saved");
    program.connect(&address, PASSWORD);
    program.wait_for(Stage::Online);
    program.close();
}

#[test]
fn a_kick_ends_it_until_the_user_comes_back() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let mut program = Program::start(&data, None);
    program.connect(&place(server.address()), "");
    let me = program.wait_for(Stage::Online).me;
    server.kick(me, "Enough");
    let model = program.wait("end", |model| matches!(model.stage, Stage::Ended(_)));
    let Stage::Ended(offline) = &model.stage else {
        unreachable!()
    };
    assert_eq!(offline.title(), "You were removed from the server");
    assert_eq!(offline.detail().unwrap(), "The reason: \"Enough\"");
    assert_eq!((model.users.len(), model.voice.clone()), (0, None));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(logins(&server).len(), 1, "it does not come back by itself");
    program.send(Intent::Retry);
    program.wait_for(Stage::Online);
    program.close();
}

#[test]
fn another_certificate_gets_nothing_before_the_user_trusts_it() {
    let (data, server) = (Folder::new(), FakeServer::start(PASSWORD).unwrap());
    let address = place(server.address());
    let mut program = Program::start(&data, None);
    program.connect(&address, PASSWORD);
    program.wait_for(Stage::Online);
    program.close();

    let (old, new) = (server.certificate(), ServerCertificate::create());
    server.set_certificate(new.clone());
    let question = Stage::Certificate {
        server: address.clone(),
        old: old.fingerprint(),
        new: new.fingerprint(),
    };
    let mut program = Program::start(&data, None);
    program.wait_for(Stage::Connect);
    program.connect(&address, PASSWORD);
    let model = program.wait_for(question.clone());
    assert_eq!((&model.voice, &model.microphone), (&None, &None));
    program.wait_until_closed();
    program.send(Intent::RefuseCertificate);
    program.wait_for(Stage::Connect);
    program.send(Intent::Again(login(&address, "Rook")));
    program.wait_for(question.clone());
    program.send(Intent::TrustCertificate(old.fingerprint()));
    // Handled, and nothing happens: it is not the one on the page.
    program.send(Intent::Mute(false));
    program.settle();
    assert_eq!(program.model().stage, question);
    assert_eq!(logins(&server).len(), 1, "only from before");

    program.send(Intent::TrustCertificate(new.fingerprint()));
    program.wait_for(Stage::Online);
    assert_eq!(logins(&server)[1], ("Rook".into(), PASSWORD.into()));
    program.close();
    // From now on it is this one.
    let mut program = Program::start(&data, None);
    program.wait_for(Stage::Connect);
    program.send(Intent::Again(login(&address, "Rook")));
    program.wait_for(Stage::Online);
    program.close();
}

/// The user said yes. That it cannot be saved is a message and no reason to ask again.
#[test]
fn a_trusted_certificate_counts_also_if_it_is_not_saved() {
    let (data, server) = (Folder::new(), FakeServer::start(PASSWORD).unwrap());
    let address = place(server.address());
    let mut program = Program::start(&data, None);
    program.connect(&address, PASSWORD);
    program.wait_for(Stage::Online);
    program.close();

    let new = ServerCertificate::create();
    server.set_certificate(new.clone());
    let full = Arc::new(Stops(Mutex::new(0)));
    let mut program = Program::run(&data, None, false, full);
    program.send(Intent::Again(login(&address, "Rook")));
    program.wait("question", |model| {
        matches!(model.stage, Stage::Certificate { .. })
    });
    program.send(Intent::TrustCertificate(new.fingerprint()));
    let model = program.wait_for(Stage::Online);
    let problem = storage(&model).expect("a message");
    assert!(problem.contains("was not saved"), "{problem}");
    program.close();
}

#[test]
fn a_server_without_udp_gives_a_message_after_a_while() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    server.block_udp(true);
    let mut program = Program::start(&data, None);
    program.connect(&place(server.address()), "");
    let model = program.wait_for(Stage::Online);
    let start = Instant::now();
    assert!(!model.other_notices.contains(&Notice::Tunnel));
    program.wait("message", |model| {
        model.other_notices.contains(&Notice::Tunnel)
    });
    assert!(start.elapsed() > TUNNEL / 2, "{:?}", start.elapsed());
    program.close();
}

#[test]
fn a_server_that_goes_and_comes_back() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let relay = Relay::start(server.address()).unwrap();
    let mut program = Program::start(&data, None);
    program.connect(&place(relay.address()), "");
    program.wait_for(Stage::Online);
    program.send(Intent::Join(TEAM));
    program.wait("move", |model| model.own_channel() == Some(TEAM));
    program.send(Intent::Mute(true));
    program.wait("mute on the server", |model| {
        model.users[&model.me].self_mute
    });

    relay.refuse(true);
    relay.cut();
    let model = program.wait(
        "countdown",
        |model| matches!(&model.stage, Stage::Reconnecting(_, seconds) if *seconds > 0),
    );
    assert_eq!(model.channels.len(), 3, "the window keeps the channels");
    assert_eq!(model.own_channel(), Some(TEAM));
    assert_eq!(model.voice_state(true), Some(VoiceState::Muted));
    relay.refuse(false);
    program.send(Intent::Retry);
    program.wait_for(Stage::Online);
    let model = program.wait("return", |model| model.own_channel() == Some(TEAM));
    assert!(model.users[&model.me].self_mute, "still muted");
    program.close();
}

#[test]
fn a_thousand_people_come_at_once() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let names = (0..1000).map(|number| format!("Person {number}"));
    server.set_crowd(names.collect());
    let mut program = Program::start(&data, None);
    program.connect(&place(server.address()), "");
    let model = program.wait("people", |model| {
        // Never half of them.
        assert!(model.users.is_empty() || model.users.len() == 1001);
        model.stage == Stage::Online
    });
    assert_eq!(model.people(LOBBY).len(), 1000);
    let asked = Instant::now();
    program.send(Intent::Mute(true));
    program.wait("mute", |model| {
        model.voice.as_ref().is_some_and(|voice| voice.muted)
    });
    let time = asked.elapsed();
    assert!(time < crate::link::PATIENCE, "{time:?}");
    program.close();
}

#[test]
fn a_file_that_somebody_holds_delays_nothing_else() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let address = place(server.address());
    let mut program = Program::start(&data, None);
    program.connect(&address, "");
    program.wait_for(Stage::Online);
    let lock = data.0.join("secrets").join("lock");
    let lock = File::options().write(true).open(lock).unwrap();
    lock.lock().unwrap();

    // This has to read the secrets, and cannot.
    program.connect(&address, "");
    let held = Instant::now();
    program.wait_for(Stage::Connecting(address.clone()));
    while held.elapsed() < Duration::from_secs(5) {
        for on in [true, false] {
            program.send(Intent::Mute(on));
            let time = program.settle();
            assert!(time < crate::link::PATIENCE, "{time:?}");
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(program.model().stage, Stage::Connecting(address.clone()));
    program.send(Intent::Cancel);
    program.wait_for(Stage::Connect);
    drop(lock);
    // The answer for the attempt that was cancelled starts nothing.
    thread::sleep(Duration::from_millis(500));
    assert_eq!(program.model().stage, Stage::Connect);
    assert_eq!(logins(&server).len(), 1);
    program.close();
}

#[test]
fn damaged_settings_are_put_aside() {
    let data = Folder::new();
    fs::write(data.0.join("settings.json"), "{\"servers\": [").unwrap();
    let mut program = Program::start(&data, None);
    let model = program.wait("message", |model| storage(model).is_some());
    assert_eq!(model.stage, Stage::Connect);
    let text = storage(&model).unwrap().to_owned();
    assert!(text.contains("damaged"), "{text}");
    program.send(Intent::Close(Notice::Storage(text)));
    program.wait("end of the message", |model| storage(model).is_none());
    program.send(Intent::RemoveKey);
    program.send(Intent::Mute(true));
    program.settle();
    program.close();
    let mut files = data.files();
    files.retain(|(path, _)| !path.ends_with("lock"));
    let names = files.iter().map(|(path, _)| path.file_name().unwrap());
    let names: Vec<_> = names.collect();
    assert_eq!(names, ["settings.damaged.json", "settings.json"]);
    assert_eq!(files[0].1, b"{\"servers\": [");
}

/// Another program has the file for itself.
#[cfg(windows)]
#[test]
fn settings_that_cannot_be_read_are_never_replaced() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let data = Folder::new();
    let path = data.0.join("settings.json");
    let server = json!({"host": "127.0.0.1", "port": 1, "name": "Rook"});
    let settings = json!({"servers": [server]}).to_string();
    fs::write(&path, &settings).unwrap();
    let hold = || File::options().read(true).share_mode(0).open(&path);

    // For a moment: nobody notices.
    let held = hold().unwrap();
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        drop(held);
    });
    let mut program = Program::start(&data, None);
    let model = program.model();
    assert_eq!((model.recent.len(), storage(&model)), (1, None));
    program.close();
    release.join().unwrap();

    // For too long: the program goes on without them, and leaves them alone from then on.
    let held = hold().unwrap();
    let mut program = Program::start(&data, None);
    let model = program.model();
    let problem = storage(&model).unwrap();
    assert!(problem.contains("changes are not saved"), "{problem}");
    drop(held);
    program.send(Intent::RemoveKey);
    program.wait("another message", |model| {
        storage(model).is_some_and(|text| text != problem)
    });
    program.close();
    assert_eq!(fs::read_to_string(&path).unwrap(), settings);
}

#[test]
fn a_change_before_the_settings_are_read_does_not_erase_them() {
    let data = Folder::new();
    let server = json!({"host": "voice.example", "port": 1, "name": "Rook"});
    let settings = json!({"servers": [server]}).to_string();
    fs::write(data.0.join("settings.json"), &settings).unwrap();
    // Hours can pass until the thread for files gets a turn, so this looks at the worker itself.
    let folders = Folders {
        data: data.0.clone(),
        old: None,
    };
    let place = folders.claim(Duration::ZERO).unwrap();
    let files = Files::start(place, Arc::new(Hidden));
    let lister = Lister::start(Devices::default).unwrap();
    let mut state = State::new(files.unwrap(), Fake::new(1), lister, false);
    state.handle(Intent::RemoveKey);
    state.handle(Intent::PushToTalk(true));
    let login = login(&words::address("localhost").unwrap(), "Rook");
    state.handle(Intent::Again(login));
    assert_eq!(state.model.stage, Stage::Starting);
    state.files.finish();
    let after = fs::read_to_string(data.0.join("settings.json")).unwrap();
    assert_eq!(after, settings);
}

#[test]
fn an_identity_that_cannot_be_read_is_never_replaced() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let address = place(server.address());
    let mut program = Program::start(&data, None);
    program.connect(&address, "");
    program.wait_for(Stage::Online);
    program.close();
    let secrets = |data: &Folder| {
        let mut files = data.files();
        files.retain(|(path, _)| path.parent().unwrap().ends_with("secrets"));
        files
    };
    for (path, content) in secrets(&data) {
        if !content.is_empty() {
            fs::write(path, "damaged").unwrap();
        }
    }
    let before = secrets(&data);
    let mut program = Program::start(&data, None);
    program.wait_for(Stage::Connect);
    program.connect(&address, "");
    let model = program.wait("message", |model| storage(model).is_some());
    assert_eq!(model.stage, Stage::Connect);
    program.close();
    assert_eq!(secrets(&data), before);
    assert_eq!(identities(&server).len(), 1, "nobody was contacted");
}

#[test]
fn a_test_window_stays_on_this_computer() {
    let data = Folder::new();
    let mut program = Program::with(&data, None, true);
    program.wait_for(Stage::Connect);
    let other = ServerAddress {
        host: "voice.example".into(),
        port: words::PORT,
    };
    program.connect(&other, "");
    program.wait("refusal", |model| storage(model).is_some());
    program.close();
    for (host, here) in [
        ("127.0.0.1", true),
        ("::1", true),
        ("localhost", true),
        ("localhost.example", false),
        ("192.168.1.1", false),
        ("0.0.0.0", false),
    ] {
        let host = host.to_owned();
        assert_eq!(is_here(&ServerAddress { host, port: 1 }), here);
    }
}

/// A certificate file as the old client has it, and the name by which servers know its owner.
fn old_certificate(path: &Path) -> [u8; 20] {
    let key = rcgen::KeyPair::generate().unwrap();
    let params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    let certificate = params.self_signed(&key).unwrap();
    let chain = PrivateKeyChain::new(
        vec![1_u8],
        PrivateKey::from_der(&key.serialize_der()).unwrap(),
        [Certificate::from_der(certificate.der()).unwrap()],
    );
    let mut store = KeyStore::new();
    store.add_entry("made-up", KeyStoreEntry::PrivateKeyChain(chain));
    let file = store.writer("").write().unwrap();
    fs::write(path, &file).unwrap();
    Identity::from_pfx(&file, "").unwrap().hash()
}

/// Two profiles and two servers. Gives the certificates of both.
fn old_account(folder: &Folder, server: &ServerAddress) -> [[u8; 20]; 2] {
    let certificates = folder.0.join("certs");
    fs::create_dir(&certificates).unwrap();
    let (anna, ben) = ("made-up-1", "made-up-2");
    let known = [(anna, "Anna"), (ben, "Ben")]
        .map(|(id, name)| old_certificate(&certificates.join(format!("{name}_{id}.pfx"))));
    let settings = json!({
        "servers": [
            {"id": "s1", "label": "Away", "host": "127.0.0.1", "port": 1, "password": "",
             "defaultProfileId": ben},
            {"id": "s2", "label": "Home", "host": server.host, "port": server.port,
             "password": PASSWORD},
            {"id": "s3", "label": "Service", "apiUrl": "https://brmble.example"},
        ],
        "lastConnectedServerId": "s2",
        "profiles": [{"id": anna, "name": "Anna"}, {"id": ben, "name": "Ben"}],
        "activeProfileId": anna,
    });
    fs::write(folder.0.join("config.json"), settings.to_string()).unwrap();
    known
}

#[test]
fn the_old_account_comes_along() {
    let (data, old) = (Folder::new(), Folder::new());
    let server = FakeServer::start(PASSWORD).unwrap();
    let address = place(server.address());
    let [anna, _] = old_account(&old, &address);
    let before = old.files();
    let mut program = Program::start(&data, Some(&old));
    program.wait_for(Stage::OldAccount(None));
    program.send(Intent::OldAccount(true));
    let model = program.wait_for(Stage::Connect);
    let away = words::address("127.0.0.1:1").unwrap();
    let expected = [login(&address, "Anna"), login(&away, "Ben")];
    assert_eq!(model.recent, expected);
    let missing = storage(&model).unwrap();
    assert!(missing.contains("Service"), "{missing}");

    program.send(Intent::Again(login(&address, "Anna")));
    program.wait_for(Stage::Online);
    assert_eq!(identities(&server), [anna]);
    assert_eq!(logins(&server), [("Anna".into(), PASSWORD.into())]);
    program.close();
    assert_eq!(old.files(), before, "the old files stay as they are");

    // Nobody asks twice, and another name is still the same account.
    let mut program = Program::start(&data, Some(&old));
    program.wait_for(Stage::Connect);
    program.connect(&address, PASSWORD);
    program.wait_for(Stage::Online);
    assert_eq!(identities(&server), [anna, anna]);
    program.close();

    // Without its settings, and without the old program, it is still nobody new.
    fs::write(data.0.join("settings.json"), "damaged").unwrap();
    let mut program = Program::start(&data, None);
    program.wait_for(Stage::Connect);
    program.connect(&address, PASSWORD);
    program.wait_for(Stage::Online);
    assert_eq!(identities(&server), [anna, anna, anna]);
    program.close();
}

#[test]
fn a_server_whose_certificate_did_not_come_along_is_not_contacted() {
    let (data, old) = (Folder::new(), Folder::new());
    let server = FakeServer::start("").unwrap();
    let elsewhere = words::address("127.0.0.1:1").unwrap();
    old_account(&old, &elsewhere);
    // Now the one of Ben leads to a server that would answer.
    change_old(&old, |settings| {
        settings["servers"][0]["port"] = json!(server.address().port());
    });
    fs::remove_file(old.0.join("certs/Ben_made-up-2.pfx")).unwrap();

    let mut program = Program::start(&data, Some(&old));
    program.send(Intent::OldAccount(true));
    let model = program.wait_for(Stage::Connect);
    let missing = storage(&model).unwrap().to_owned();
    assert!(missing.contains("Ben has no certificate"), "{missing}");
    program.send(Intent::Again(login(&place(server.address()), "Ben")));
    program.wait("message", |model| {
        storage(model).is_some_and(|text| text.contains("is gone"))
    });
    assert_eq!(program.model().stage, Stage::Connect);
    program.close();
    assert_eq!(server.seen(), [], "it would know somebody new there");
}

#[test]
fn an_old_account_without_its_certificate_does_not_come_along() {
    let (data, old) = (Folder::new(), Folder::new());
    let server = FakeServer::start(PASSWORD).unwrap();
    let address = place(server.address());
    let [anna, _] = old_account(&old, &address);
    fs::write(old.0.join("certs/Anna_made-up-1.pfx"), "damaged").unwrap();
    let mut program = Program::start(&data, Some(&old));
    program.wait_for(Stage::OldAccount(None));
    // Nobody can go around the question.
    program.connect(&address, PASSWORD);
    program.send(Intent::Mute(true));
    program.settle();
    assert_eq!(program.model().stage, Stage::OldAccount(None));
    program.send(Intent::OldAccount(true));
    let model = program.wait("problem", |model| {
        matches!(model.stage, Stage::OldAccount(Some(_)))
    });
    let Stage::OldAccount(Some(problem)) = &model.stage else {
        unreachable!()
    };
    assert!(problem.contains("Anna"), "{problem}");
    program.send(Intent::OldAccount(false));
    program.wait_for(Stage::Connect);
    program.close();

    let mut program = Program::start(&data, Some(&old));
    let model = program.wait_for(Stage::Connect);
    assert_eq!(model.recent, [], "somebody new");
    program.connect(&address, PASSWORD);
    program.wait_for(Stage::Online);
    assert_ne!(identities(&server), [anna]);
    program.close();
}

/// Changes what the old client had.
fn change_old(old: &Folder, change: impl FnOnce(&mut serde_json::Value)) {
    let path = old.0.join("config.json");
    let mut settings = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    change(&mut settings);
    fs::write(path, settings.to_string()).unwrap();
}

/// Takes the old account along, and closes the program.
fn take_along(data: &Folder, old: &Folder) -> Arc<Model> {
    let mut program = Program::start(data, Some(old));
    program.wait_for(Stage::OldAccount(None));
    program.send(Intent::OldAccount(true));
    let model = program.wait_for(Stage::Connect);
    program.close();
    model
}

/// Everything in the store for secrets but its lock.
fn entries(data: &Folder) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = data.files();
    files.retain(|(path, _)| path.extension().is_some_and(|end| end == "secret"));
    files
}

/// The server of a second account is somewhere behind the servers that fit in the list.
#[test]
fn who_we_are_depends_neither_on_the_list_nor_on_the_settings() {
    let old = Folder::new();
    let (home, away) = (
        FakeServer::start(PASSWORD).unwrap(),
        FakeServer::start("").unwrap(),
    );
    let [anna, ben] = old_account(&old, &place(home.address()));
    change_old(&old, |settings| {
        let servers = settings["servers"].as_array_mut().unwrap();
        let mut last = servers.remove(0);
        last["port"] = json!(away.address().port());
        for port in 2..52 {
            let id = format!("more-{port}");
            servers.push(json!({"id": id, "label": "", "host": "127.0.0.1", "port": port}));
        }
        servers.push(last);
    });
    for lost in ["nothing", "damaged", "missing"] {
        let data = Folder::new();
        let model = take_along(&data, &old);
        assert_eq!(model.recent.len(), 50);
        let place_of_ben = place(away.address());
        let is_ben = |login: &Login| login.server == place_of_ben;
        assert!(!model.recent.iter().any(is_ben), "it is in the list");
        let settings = data.0.join("settings.json");
        match lost {
            "damaged" => fs::write(settings, "damaged").unwrap(),
            "missing" => fs::remove_file(settings).unwrap(),
            _ => {}
        }

        let mut program = Program::start(&data, None);
        let start = program.wait_for(Stage::Connect);
        assert_eq!(start.recent, model.recent, "{lost}");
        let told = storage(&start).is_some_and(|text| text.contains("those of your old account"));
        assert_eq!(told, lost != "nothing", "{lost}");
        program.close();

        // It is told once, also if nothing else is saved.
        let mut program = Program::start(&data, None);
        let start = program.wait_for(Stage::Connect);
        assert_eq!(start.recent, model.recent, "{lost}");
        assert_eq!(storage(&start), None, "{lost}");
        program.connect(&place_of_ben, "");
        program.wait_for(Stage::Online);
        assert_eq!(identities(&away).last(), Some(&ben), "{lost}");
        // This one is Anna, and has the password that the old client knew.
        program.connect(&place(home.address()), "");
        program.wait("another server", |model| {
            model.stage == Stage::Online && model.server == words::shown(&place(home.address()))
        });
        assert_eq!(identities(&home).last(), Some(&anna), "{lost}");
        let login = logins(&home).pop().unwrap();
        assert_eq!(login, ("Rook".into(), PASSWORD.into()));
        program.close();
    }
}

#[test]
fn with_several_accounts_a_new_server_is_a_question() {
    let (data, old) = (Folder::new(), Folder::new());
    let server = FakeServer::start(PASSWORD).unwrap();
    let address = place(server.address());
    let [_, ben] = old_account(&old, &words::address("127.0.0.1:2").unwrap());
    take_along(&data, &old);

    let mut program = Program::start(&data, None);
    program.wait_for(Stage::Connect);
    program.connect(&address, PASSWORD);
    let asks = |model: &Model| matches!(model.stage, Stage::Account { .. });
    let model = program.wait("question", asks);
    let Stage::Account {
        server: on,
        accounts,
    } = &model.stage
    else {
        unreachable!()
    };
    assert_eq!(*on, address);
    let names = accounts.iter().map(|account| &account.name[..]);
    assert_eq!(names.collect::<Vec<_>>(), ["Anna", "Ben"]);
    // One that is not on the page.
    program.send(Intent::UseAccount("made-up-3".into()));
    program.send(Intent::Mute(false));
    program.settle();
    assert_eq!(program.model().stage, model.stage);
    program.send(Intent::Cancel);
    program.wait_for(Stage::Connect);
    assert_eq!(server.seen(), [], "nobody was contacted");

    program.connect(&address, PASSWORD);
    program.wait("question", asks);
    program.send(Intent::UseAccount("made-up-2".into()));
    program.wait_for(Stage::Online);
    assert_eq!(identities(&server), [ben]);
    assert_eq!(logins(&server), [("Rook".into(), PASSWORD.into())]);
    program.close();

    // The answer stays, also without the settings.
    fs::remove_file(data.0.join("settings.json")).unwrap();
    let mut program = Program::start(&data, None);
    program.wait_for(Stage::Connect);
    program.connect(&address, "");
    program.wait_for(Stage::Online);
    assert_eq!(identities(&server), [ben, ben]);
    program.close();
}

#[test]
fn without_knowing_who_we_are_nobody_is_contacted() {
    let (data, old) = (Folder::new(), Folder::new());
    let server = FakeServer::start(PASSWORD).unwrap();
    let address = place(server.address());
    old_account(&old, &address);
    take_along(&data, &old);
    let before = entries(&data);
    assert_eq!(before.len(), 1, "all of it is one entry");
    fs::write(&before[0].0, "damaged").unwrap();

    let mut program = Program::start(&data, Some(&old));
    let model = program.wait_for(Stage::Connect);
    let text = storage(&model).unwrap().to_owned();
    assert!(text.contains("Who you are"), "{text}");
    program.send(Intent::Close(Notice::Storage(text)));
    program.wait("end of the message", |model| storage(model).is_none());
    program.connect(&address, PASSWORD);
    program.wait("message", |model| storage(model).is_some());
    assert_eq!(program.model().stage, Stage::Connect);
    program.close();
    assert_eq!(server.seen(), []);
    assert_eq!(entries(&data).len(), 1, "no new identity");
}

/// Only the user decides to be somebody new, also if there is nothing left to choose.
#[test]
fn an_account_that_is_gone_is_a_question_again() {
    let (data, old) = (Folder::new(), Folder::new());
    let server = FakeServer::start(PASSWORD).unwrap();
    let address = place(server.address());
    let [anna, _] = old_account(&old, &address);
    take_along(&data, &old);
    let remove = || fs::remove_file(&entries(&data)[0].0).unwrap();
    remove();
    let mut program = Program::start(&data, None);
    let model = program.wait_for(Stage::OldAccount(None));
    assert!(storage(&model).unwrap().contains("is gone"));
    program.connect(&address, PASSWORD);
    program.send(Intent::Mute(false));
    program.settle();
    assert_eq!(program.model().stage, Stage::OldAccount(None));
    program.close();
    assert_eq!((server.seen(), entries(&data).len()), (vec![], 0));

    take_along(&data, &old);
    let mut program = Program::start(&data, None);
    program.wait_for(Stage::Connect);
    program.connect(&address, "");
    program.wait_for(Stage::Online);
    assert_eq!(identities(&server), [anna]);
    program.close();
}

/// The window cannot ask for this, so it asks the thread for files.
#[test]
fn an_old_account_does_not_replace_a_new_one() {
    let (data, old) = (Folder::new(), Folder::new());
    let address = words::address("127.0.0.1:1").unwrap();
    old_account(&old, &address);
    let folders = Folders {
        data: data.0.clone(),
        old: Some(old.0.clone()),
    };
    let place = folders.claim(Duration::ZERO).unwrap();
    let mut files = Files::start(place, Arc::new(Hidden)).unwrap();
    files.send(Job::Open {
        attempt: 1,
        login: login(&address, "Rook"),
        account: None,
        typed: None,
    });
    files.send(Job::TakeOver(Kept::default()));
    let start = Instant::now();
    let answer = loop {
        match files.answer() {
            Some(Done::TakenOver(answer)) => break answer,
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(1)),
        }
        assert!(start.elapsed() < SOON, "no answer");
    };
    let problem = answer.unwrap_err();
    assert!(problem.contains("another one already"), "{problem}");
    files.finish();
    assert_eq!(entries(&data).len(), 1, "only the new one");
}

/// Encrypts this many times and then no more, as if the program stopped there.
struct Stops(Mutex<u32>);

impl Protector for Stops {
    fn protect(&self, plain: &[u8], purpose: &[u8]) -> Result<Vec<u8>, String> {
        let mut left = self.0.lock().unwrap();
        *left = left.checked_sub(1).ok_or("no key")?;
        Hidden.protect(plain, purpose)
    }

    fn unprotect(&self, encrypted: &[u8], purpose: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        Hidden.unprotect(encrypted, purpose)
    }
}

#[test]
fn an_old_account_comes_along_as_a_whole_or_not_at_all() {
    let old = Folder::new();
    let server = FakeServer::start(PASSWORD).unwrap();
    let address = place(server.address());
    let [anna, ben] = old_account(&old, &address);
    let mut failed = 0;
    for (left, new) in [(0, false), (0, true), (1, false), (2, false)] {
        let data = Folder::new();
        let stops = Arc::new(Stops(Mutex::new(left)));
        let mut program = Program::run(&data, Some(&old), false, stops);
        program.wait_for(Stage::OldAccount(None));
        program.send(Intent::OldAccount(true));
        let model = program.wait("answer", |model| {
            matches!(model.stage, Stage::OldAccount(Some(_)) | Stage::Connect)
        });
        program.close();
        if model.stage != Stage::Connect {
            failed += 1;
            assert_eq!(entries(&data), [], "something stayed behind");
            let mut program = Program::start(&data, Some(&old));
            program.wait_for(Stage::OldAccount(None));
            program.send(Intent::OldAccount(!new));
            program.wait_for(Stage::Connect);
            program.close();
        }

        let before = logins(&server).len();
        let mut program = Program::start(&data, None);
        program.wait_for(Stage::Connect);
        program.connect(&address, "");
        program.wait("answer of the server", |model| {
            matches!(model.stage, Stage::Online | Stage::Failed(_))
        });
        program.close();
        let (_, password) = &logins(&server)[before];
        let identity = identities(&server).pop().unwrap();
        if new {
            assert_eq!(password, "", "somebody new does not know it");
            assert!(![anna, ben].contains(&identity));
        } else {
            assert_eq!((&password[..], identity), (PASSWORD, anna));
        }
    }
    assert_eq!(
        failed, 2,
        "only without the first entry, because there is one"
    );
}

/// The settings are only the list of servers.
#[test]
fn an_old_account_comes_along_without_settings() {
    let (data, old) = (Folder::new(), Folder::new());
    let server = FakeServer::start(PASSWORD).unwrap();
    let address = place(server.address());
    let [anna, _] = old_account(&old, &address);
    // A folder in the place of the file: it cannot be read, so it is not replaced either.
    let settings = data.0.join("settings.json");
    fs::create_dir(&settings).unwrap();
    let model = take_along(&data, &old);
    let text = storage(&model).unwrap();
    assert!(text.contains("settings are not saved"), "{text}");
    assert_eq!(model.recent.len(), 2);

    fs::remove_dir(&settings).unwrap();
    let mut program = Program::start(&data, Some(&old));
    let start = program.wait_for(Stage::Connect);
    assert_eq!(start.recent, model.recent);
    program.connect(&address, "");
    program.wait_for(Stage::Online);
    assert_eq!(identities(&server), [anna]);
    program.close();
}

#[test]
fn only_one_copy_uses_a_folder() {
    let data = Folder::new();
    let claim = |patience| {
        let folders = Folders {
            data: data.0.clone(),
            old: None,
        };
        folders.claim(patience)
    };
    let program = Program::start(&data, None);
    let second = claim(Duration::ZERO).unwrap_err();
    assert_eq!(second, Refusal::RunsAlready);
    program.close();

    // One that still saves is waited for.
    let held = claim(Duration::ZERO).unwrap();
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        drop(held);
    });
    claim(SOON).unwrap();
    release.join().unwrap();

    let file = data.0.join("lock").join("inside a file");
    let folders = Folders {
        data: file,
        old: None,
    };
    let refused = folders.claim(Duration::ZERO).unwrap_err();
    assert!(matches!(refused, Refusal::Folder(_)), "{refused:?}");
}

/// The rest needs no server.
struct Told {
    model: Model,
    line: Line,
    server: ServerAddress,
    now: Instant,
}

impl Told {
    fn new() -> Self {
        let server = words::address("voice.example").unwrap();
        Self {
            model: Model {
                stage: Stage::Connecting(server.clone()),
                ..Model::default()
            },
            line: Line::new(),
            server,
            now: Instant::now(),
        }
    }

    fn tell(&mut self, event: Event) -> Option<Follow> {
        let place = Some(&self.server);
        apply(&mut self.model, &mut self.line, place, event, self.now)
    }

    fn channel(&mut self, id: u32, name: &str) {
        let channel = Channel {
            name: name.into(),
            parent: (id != ROOT_CHANNEL).then_some(ROOT_CHANNEL),
            position: 0,
        };
        self.tell(Event::Channel { id, channel });
    }

    fn user(&mut self, session: u32, name: &str) {
        let user = User {
            name: name.into(),
            hash: None,
            channel: ROOT_CHANNEL,
            self_mute: false,
            self_deaf: false,
            mute: false,
            deaf: false,
            suppress: false,
        };
        self.tell(Event::User { session, user });
    }

    fn online() -> Self {
        let mut told = Self::new();
        told.channel(ROOT_CHANNEL, "Night Shift");
        told.channel(5, "Raid Planning");
        told.user(1, "Rook");
        let follow = told.tell(Event::Online { session: 1 });
        assert_eq!(follow, Some(Follow::Arrived));
        told
    }

    fn offline(&mut self, reason: OfflineReason, retry: bool) -> Option<Follow> {
        self.tell(Event::Offline {
            reason,
            error: None,
            retry_at: retry.then_some(Duration::from_secs(9)),
        })
    }
}

fn full() -> OfflineReason {
    OfflineReason::Rejected {
        kind: brmble_client::RejectType::ServerFull,
        reason: String::new(),
    }
}

#[test]
fn a_first_attempt_that_fails_does_not_go_on_unseen() {
    let mut told = Told::new();
    // The client would try again with a full server.
    assert_eq!(told.offline(full(), true), Some(Follow::Drop));
    assert!(matches!(told.model.stage, Stage::Failed(_)));
    let mut told = Told::online();
    assert_eq!(told.offline(full(), true), None);
    assert!(matches!(told.model.stage, Stage::Reconnecting(..)));
    assert_eq!(told.offline(full(), false), Some(Follow::Drop));
    assert!(matches!(told.model.stage, Stage::Ended(_)));
}

#[test]
fn the_old_picture_stays_until_the_new_one_is_whole() {
    let mut told = Told::online();
    assert_eq!(told.model.server_name(), "Night Shift");
    told.offline(OfflineReason::TimedOut, true);
    let before = told.model.clone();
    told.tell(Event::Connecting);
    told.channel(ROOT_CHANNEL, "Root");
    told.user(7, "Rook");
    assert_eq!(told.model, before);
    told.tell(Event::Online { session: 7 });
    assert_eq!(told.model.users.keys().collect::<Vec<_>>(), [&7]);
    assert_eq!(told.model.channels.len(), 1);
    assert_eq!(told.model.server_name(), "voice.example");
    told.user(8, "Fennel");
    told.tell(Event::UserLeft(7));
    assert_eq!(told.model.users.keys().collect::<Vec<_>>(), [&8]);
}

/// The server can use a number again, and we do not see that while we are away.
#[test]
fn what_belongs_to_a_channel_goes_with_it() {
    let mut told = Told::online();
    let owner = |told: &Told| told.model.chat.owner(5);
    let first = owner(&told);
    for (name, stays) in [("Raid Planning", true), ("Cooking", false)] {
        told.offline(OfflineReason::TimedOut, true);
        told.tell(Event::Connecting);
        told.channel(ROOT_CHANNEL, "Night Shift");
        told.channel(5, name);
        told.user(1, "Rook");
        told.tell(Event::Online { session: 1 });
        assert_eq!(owner(&told) == first, stays, "{name}");
    }
    let second = owner(&told);
    told.channel(5, "Baking");
    assert_eq!(owner(&told), second, "a new name while we are there");
    let mut owners = vec![first, second];
    for _ in 0..2 {
        told.tell(Event::ChannelRemoved(5));
        told.channel(5, "Baking");
        assert!(!owners.contains(&owner(&told)), "it was somebody else's");
        owners.push(owner(&told));
    }
}

#[test]
fn a_refusal_is_told_once_and_with_the_reason() {
    let mut told = Told::online();
    let denied = |kind, permission, channel, reason: Option<&str>| Event::PermissionDenied {
        kind,
        permission,
        channel,
        reason: reason.map(str::to_owned),
    };
    let failed = |error| Event::JoinFailed { channel: 5, error };
    told.tell(denied(DenyType::ChannelFull, None, Some(5), None));
    told.tell(failed(JoinError::Denied));
    let text = channel_notice(&told.model);
    assert_eq!(text, Some("Raid Planning is full"));

    told.tell(denied(DenyType::Permission, Some(ENTER), Some(5), None));
    told.tell(failed(JoinError::Denied));
    let text = channel_notice(&told.model);
    assert_eq!(text, Some("You may not enter Raid Planning"));

    let reason = Some("Only\nfor members");
    told.tell(denied(DenyType::Text, None, None, reason));
    let text = channel_notice(&told.model).unwrap();
    assert!(
        text.ends_with("The server says: \"Only for members\""),
        "{text}"
    );

    // This one comes alone.
    told.user(2, "Fennel");
    told.tell(failed(JoinError::Denied));
    let text = channel_notice(&told.model);
    assert_eq!(text, Some("You may not enter Raid Planning"));
    told.tell(failed(JoinError::NoAnswer));
    assert_eq!(told.model.other_notices.len(), 1);
}

#[test]
fn a_name_without_end_is_cut_when_it_comes_in() {
    let mut told = Told::online();
    let name = "\u{1f980}".repeat(500_000);
    told.user(2, &name);
    told.channel(6, &name);
    for name in [&told.model.users[&2].name, &told.model.channels[&6].name] {
        assert_eq!(name.chars().count(), LONGEST_NAME);
        assert!(name.capacity() < 10 * LONGEST_NAME);
    }
}

#[test]
fn another_certificate_during_a_call_ends_the_call() {
    let mut told = Told::online();
    let certificates = [Fingerprint([1; 32]), Fingerprint([2; 32])];
    let changed = OfflineReason::CertificateChanged {
        expected: certificates[0],
        presented: certificates[1],
    };
    // Whoever trusts it starts again: without channels there is nothing to come back to.
    assert_eq!(told.offline(changed, false), Some(Follow::Drop));
    assert!(matches!(&told.model.stage, Stage::Certificate { new, .. } if *new == certificates[1]));
    assert!(told.model.users.is_empty());
}
