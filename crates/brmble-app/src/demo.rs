//! A made-up server and a worker that plays the client and the engine, to look at every state. Nothing
//! here opens a real device or a connection.

use std::sync::Arc;
use std::time::{Duration, Instant};

use brmble_client::call::fake::{Fake, RealTime, Spec};
use brmble_client::call::{Backend, Connection, Direction, Level};
use brmble_client::chat as service;
use brmble_client::talk_key::{KeyKind, Why};
use brmble_client::{
    Author, Channel, ConnectionError, Fingerprint, OfflineReason, ROOT_CHANNEL, ReceivedText,
    RejectType, ServerAddress, TextError, TextFrom, TextId, TextPlace, User, UserHash,
    VoiceBlocked,
};
use futures::channel::mpsc::Receiver;

use crate::chat::{Chat, Keeper, Person, Sending};
use crate::key::{Choice, KeyNow, Unchosen};
use crate::link::{Back, Closed, Front, Intent, Words, link};
use crate::model::{
    Account, Device, Login, Looks, Model, Refusal, Settings, Stage, Strictness, Talk, Voice,
};
use crate::notice::{Can, News, Notice, Trouble};
use crate::words::{Offline, PORT};

/// How long a round of the worker waits for an intent.
const ROUND: Duration = Duration::from_millis(20);
/// How long an attempt to connect takes.
const ATTEMPT: Duration = Duration::from_secs(1);
/// How long somebody can choose a key. Here nobody hears one.
const CHOICE: Duration = Duration::from_secs(10);
const ROOK: u32 = 2;
const OURS: &str = "0.1.0-test.15";
const NEW: &str = "0.1.0-test.16";

/// What the window can be asked to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    /// Voice activation, and we say nothing.
    Ready,
    Sending,
    Muted,
    Deafened,
    /// Push-to-talk.
    Key,
    /// The talk key is a button of the mouse, the one with the longest name.
    Mouse,
    /// Brmble closed the microphone while the user held the key. With the longest reason.
    KeyClosed,
    /// An administrator muted us.
    Kept,
    NoMicrophone,
    /// The worker stops after the first round.
    Hang,
    /// Another copy of the program was first.
    Twice,
    /// The settings are not read yet.
    Starting,
    /// The question about the old account.
    OldAccount,
    /// The question which of several accounts this server knows.
    Account,
    Connect,
    /// The first attempt did not reach the server.
    Failed,
    Connecting,
    Certificate,
    /// The connection is gone, and the client tries again.
    Reconnecting,
    /// The server is full, and the client tries again.
    Full,
    Kicked,
    /// Messages that can be there together.
    Notices,
    /// People wrote something, and two messages are new.
    Chat,
    /// The server keeps what people write, and there is something new in other channels too.
    History,
    /// There is a new version of Brmble, and nobody is connected.
    Update,
    /// It is on the disk.
    UpdateReady,
    /// It did not start, so this is the old one again.
    UpdateFailed,
}

impl Scene {
    pub const ALL: [(&str, Self); 27] = [
        ("ready", Self::Ready),
        ("sending", Self::Sending),
        ("muted", Self::Muted),
        ("deafened", Self::Deafened),
        ("key", Self::Key),
        ("mouse", Self::Mouse),
        ("key-closed", Self::KeyClosed),
        ("kept", Self::Kept),
        ("no-microphone", Self::NoMicrophone),
        ("hang", Self::Hang),
        ("twice", Self::Twice),
        ("starting", Self::Starting),
        ("old-account", Self::OldAccount),
        ("account", Self::Account),
        ("connect", Self::Connect),
        ("failed", Self::Failed),
        ("connecting", Self::Connecting),
        ("certificate", Self::Certificate),
        ("reconnecting", Self::Reconnecting),
        ("full", Self::Full),
        ("kicked", Self::Kicked),
        ("notices", Self::Notices),
        ("chat", Self::Chat),
        ("history", Self::History),
        ("update", Self::Update),
        ("update-ready", Self::UpdateReady),
        ("update-failed", Self::UpdateFailed),
    ];

    pub fn named(name: &str) -> Option<Self> {
        let mut all = Self::ALL.iter();
        all.find(|(known, _)| *known == name)
            .map(|(_, scene)| *scene)
    }

    pub fn model(self) -> Model {
        let lost = |error| Offline {
            reason: OfflineReason::ConnectionLost,
            error,
        };
        let server = night_shift().server;
        let offline = |stage| Model {
            stage,
            ..disconnected()
        };
        match self {
            Self::Twice => return offline(Stage::Refused(Refusal::RunsAlready)),
            Self::Starting => return offline(Stage::Starting),
            Self::OldAccount => return offline(Stage::OldAccount(None)),
            Self::Account => {
                let account = |id: &str, name: &str, used_on: &[&str]| Account {
                    id: id.into(),
                    name: name.into(),
                    used_on: used_on.iter().map(ToString::to_string).collect(),
                };
                let accounts = vec![
                    account("1", "Rook", &["voice.example.org", "127.0.0.1:50000"]),
                    account("2", "Rook the tester", &[]),
                ];
                return offline(Stage::Account { server, accounts });
            }
            Self::Connect => return offline(Stage::Connect),
            Self::Failed => {
                let error = ConnectionError::Unreachable(std::io::ErrorKind::TimedOut);
                return offline(Stage::Failed(lost(Some(error))));
            }
            Self::Connecting => {
                let mut model = offline(Stage::Connecting(server));
                open_microphone(&mut model);
                return model;
            }
            Self::Certificate => {
                let old = Fingerprint(std::array::from_fn(|index| index as u8 * 7));
                let new = Fingerprint(std::array::from_fn(|index| 255 - index as u8 * 5));
                return offline(Stage::Certificate { server, old, new });
            }
            Self::Kicked => {
                let by = Some("Fennel".into());
                let reason = "Your microphone is on in an empty room".into();
                let reason = OfflineReason::Kicked {
                    by,
                    reason,
                    banned: false,
                };
                return offline(Stage::Ended(Offline {
                    reason,
                    error: None,
                }));
            }
            Self::Update | Self::UpdateReady | Self::UpdateFailed => {
                let (new, ours) = (NEW.into(), OURS.into());
                let news = match self {
                    Self::Update => News::There {
                        new,
                        ours,
                        can: Can::Now,
                    },
                    Self::UpdateReady => News::Ready { new },
                    _ => News::CameBack { new, ours },
                };
                let mut model = offline(Stage::Connect);
                model.other_notices.push(Notice::Update(news));
                return model;
            }
            _ => {}
        }

        let mut model = connected("Rook");
        let mut voice = Voice::default();
        match self {
            Self::Sending => voice.sending = true,
            Self::Muted => (voice.silent, voice.muted) = (true, true),
            Self::Deafened => (voice.silent, voice.deafened) = (true, true),
            Self::Mouse => {
                model.settings.talk = Talk::Key(Some("Mouse: forward button".into()));
                model.settings.kind = Some(KeyKind::Button);
                voice.key = KeyNow::Works;
            }
            Self::Key | Self::KeyClosed => {
                model.settings.talk = Talk::Key(Some("Caps Lock".into()));
                model.settings.kind = Some(KeyKind::Lock);
                voice.key = KeyNow::Works;
                if self == Self::KeyClosed {
                    (voice.key, voice.closed) = (KeyNow::LetGo, Some(Why::NotDown));
                }
            }
            Self::Kept => {
                (voice.silent, voice.blocked) = (true, Some(VoiceBlocked::ServerMuted));
            }
            Self::NoMicrophone => {
                voice.no_microphone = true;
                close_microphone(&mut model);
                model
                    .other_notices
                    .push(Notice::Microphone(Trouble::Missing));
            }
            Self::Reconnecting | Self::Full => {
                (voice.silent, voice.blocked) = (true, Some(VoiceBlocked::Offline));
                model.stage = Stage::Reconnecting(lost(None), 4);
                if self == Self::Full {
                    let (kind, reason) = (RejectType::ServerFull, String::new());
                    let reason = OfflineReason::Rejected { kind, reason };
                    model.stage = Stage::Reconnecting(
                        Offline {
                            reason,
                            error: None,
                        },
                        30,
                    );
                }
            }
            Self::Notices => {
                let text = "You may not enter Raid Planning";
                model.other_notices = vec![
                    Notice::SilentMicrophone,
                    Notice::Bluetooth {
                        id: "2".into(),
                        name: "Headset of Rook".into(),
                    },
                    Notice::Tunnel,
                    Notice::FirstVisit,
                    Notice::Channel(text.into()),
                ];
            }
            Self::Chat => model.chat = Arc::new(conversation()),
            Self::History => model.chat = Arc::new(history()),
            _ => {}
        }
        if let Some(rook) = model.users.get_mut(&ROOK) {
            rook.self_mute = voice.muted || voice.deafened;
            rook.self_deaf = voice.deafened;
            rook.mute = self == Self::Kept;
        }
        model.voice = Some(voice);
        model
    }
}

/// An imagined computer with devices, for a test that has the whole program. The room is quiet, and not
/// silent like a microphone that is switched off. Its clock runs until the second result is dropped.
pub fn computer() -> std::io::Result<(Arc<dyn Backend>, RealTime)> {
    let fake = Fake::new(1);
    let add = |direction, name, connection| {
        let spec = Spec {
            connection,
            ..Spec::default()
        };
        let device = fake.add(direction, name, spec);
        if direction == Direction::Capture {
            fake.set_room(&device, |time| (time * 7919.0).sin() as f32 * 0.001);
        }
        device
    };
    for (direction, name) in [
        (Direction::Capture, "Desk microphone"),
        (Direction::Playback, "Speakers"),
    ] {
        let device = add(direction, name, Connection::Usb);
        fake.set_default(direction, Some(&device));
    }
    add(Direction::Capture, "Headset of Rook", Connection::Bluetooth);
    add(
        Direction::Playback,
        "Headphones of Rook",
        Connection::Bluetooth,
    );
    let clock = fake.follow_real_time()?;
    Ok((fake, clock))
}

/// The one that the settings of the example have.
fn open_microphone(model: &mut Model) {
    let microphones = &mut model.settings.microphones;
    // The default is another name for the first one.
    let chosen = microphones.iter().position(|device| device.chosen);
    let used = chosen.unwrap_or(0).max(1);
    for (index, device) in microphones.iter_mut().enumerate() {
        device.used = index == used;
        if device.used {
            model.microphone = Some(device.name.clone());
        }
    }
}

fn close_microphone(model: &mut Model) {
    model.microphone = None;
    for device in &mut model.settings.microphones {
        device.used = false;
    }
}

fn night_shift() -> Login {
    let server = ServerAddress {
        host: "voice.example.com".into(),
        port: PORT,
    };
    Login {
        server,
        name: "Rook".into(),
    }
}

fn disconnected() -> Model {
    let device = |id: &str, name: &str, chosen| Device {
        id: id.into(),
        name: name.into(),
        chosen,
        used: false,
    };
    let other = ServerAddress {
        host: "127.0.0.1".into(),
        port: 50000,
    };
    Model {
        recent: vec![
            night_shift(),
            Login {
                server: other,
                name: "Rook the tester".into(),
            },
        ],
        settings: Settings {
            microphones: vec![
                device("", "Default of Windows (Desk microphone)", true),
                device("1", "Desk microphone", false),
                device("2", "Headset of Rook", false),
            ],
            loudspeakers: vec![
                device("", "Default of Windows (Speakers)", true),
                device("3", "Speakers", false),
                device("2", "Headset of Rook", false),
            ],
            level: None,
            speech: None,
            talk: Talk::Voice,
            strictness: Strictness::Normal,
            suppresses_noise: false,
            hears_keys: true,
            choice: Choice::None,
            kind: None,
            updates: Some(Looks {
                on: true,
                answered: Some(12),
            }),
        },
        ..Model::default()
    }
}

/// Something of everything that can be in a chat.
fn conversation() -> Chat {
    let mut chat = Chat::default();
    chat.enter(2);
    let theirs = |name: &str, text: &str| ReceivedText {
        from: TextFrom::User(Author {
            session: 1,
            name: name.into(),
            hash: None,
        }),
        place: TextPlace::Channel(2),
        text: text.into(),
        pictures: 0,
        cut: false,
    };
    chat.receive(theirs("Fennel", "Is everybody here?"));
    chat.say(2, "Nearly. Moss is getting tea".into(), Some(TextId(1)));
    chat.answer(TextId(1), Sending::Sent);
    chat.miss(3);
    chat.receive(ReceivedText {
        pictures: 1,
        ..theirs("Tilde", "This is the map")
    });
    chat.say(2, "Which way first?".into(), Some(TextId(2)));
    chat.answer(TextId(2), Sending::Failed(TextError::TooLate));
    let last = chat.lines(2).next_back().map(|line| line.number);
    if let Some(seen) = last.and_then(|last| chat.seen(2, last)) {
        chat.read(2, seen);
    }
    let long = "North, along the river, and wait at the bridge until all of us are there. ";
    let long = long.repeat(3) + "\nThe rest is on https://map.example/north?from=river";
    chat.receive(theirs("Juno", &long));
    chat.receive(ReceivedText {
        place: TextPlace::Private,
        from: TextFrom::User(Author {
            session: 6,
            name: "Pike".into(),
            hash: Some(UserHash([6; 20])),
        }),
        ..theirs("Pike", "Can I come along?")
    });
    chat
}

/// What a server keeps of three channels.
fn history() -> Chat {
    const HOUR: u64 = 3_600_000;
    /// 20 December 2026, 18:00 in Greenwich.
    const START: u64 = 1_797_789_600_000;
    let mut chat = Chat::default();
    chat.enter(2);
    chat.set_keeper(Keeper::Server { works: true });
    let texts = [
        ("Fennel", "The bridge is closed. We go around it tomorrow"),
        ("You", "Good. I bring the map"),
        ("Tilde", "Who has the key of the boat?"),
        ("Juno", "I do"),
    ];
    let line = |number: usize| {
        let (name, text) = texts[number % texts.len()];
        service::Line {
            id: format!("${number}"),
            at: START + 5 * HOUR * number as u64,
            user: None,
            name: Some(name.into()),
            is_ours: name == "You",
            text: (number != 6).then(|| text.into()),
            is_cut: false,
            is_edited: number == 8,
            reply_to: None,
        }
    };
    for (channel, count, new) in [(1, 30, 12), (2, 24, 3), (3, 4, 0)] {
        let first = (new > 0).then(|| format!("${}", count - new));
        let view = service::View {
            has_room: true,
            lines: (0..count).map(line).collect(),
            unread: service::Unread {
                count: new,
                more: false,
                first,
            },
            newest: Some(format!("${}", count - 1)),
            is_start: true,
            ..service::View::default()
        };
        chat.set_history(channel, Some(&view));
    }
    chat
}

/// The server of the design mockups.
fn connected(name: &str) -> Model {
    let mut model = Model {
        stage: Stage::Online,
        server: "Night Shift".into(),
        me: ROOK,
        voice: Some(Voice::default()),
        ..disconnected()
    };
    open_microphone(&mut model);
    let mut channel = |id, name: &str, parent, position| {
        let channel = Channel {
            name: name.into(),
            parent,
            position,
        };
        model.channels.insert(id, channel);
    };
    channel(ROOT_CHANNEL, "Night Shift", None, 0);
    channel(1, "Lobby", Some(ROOT_CHANNEL), 0);
    channel(2, "Deep Dive", Some(ROOT_CHANNEL), 1);
    channel(3, "Ranked", Some(ROOT_CHANNEL), 2);
    channel(4, "Practice", Some(3), 0);
    channel(5, "Raid Planning", Some(ROOT_CHANNEL), 3);
    channel(6, "AFK", Some(ROOT_CHANNEL), 4);
    channel(7, "Music", Some(ROOT_CHANNEL), 5);

    let mut user = |session, name: &str, channel, self_mute, self_deaf| {
        let user = User {
            name: name.into(),
            hash: Some(UserHash([session as u8; 20])),
            channel,
            self_mute,
            self_deaf,
            mute: false,
            deaf: false,
            suppress: false,
        };
        model.users.insert(session, user);
    };
    user(1, "Fennel", 2, false, false);
    user(ROOK, name, 2, false, false);
    user(3, "Tilde", 2, false, false);
    user(4, "Juno", 2, true, false);
    user(5, "Moss", 2, true, true);
    user(6, "Pike", 1, false, false);
    user(7, "Wren", 1, false, false);
    user(8, "Quill", 3, false, false);
    user(9, "Dove", 3, false, false);
    user(10, "Sable", 4, true, false);
    user(11, "Hazel", 5, false, false);
    user(12, "Ash", 6, true, true);
    model.talking.insert(1);
    let quiet = Level {
        volume: 0.5,
        muted: false,
    };
    model.levels.insert(3, quiet);
    model
}

/// Starts the worker.
pub fn start(scene: Scene) -> std::io::Result<(Front, Receiver<()>)> {
    let (front, back, changes) = link(scene.model(), Instant::now());
    let thread = std::thread::Builder::new().name("brmble-app".into());
    thread.spawn(move || {
        run(scene, back);
    })?;
    Ok((front, changes))
}

/// Gives what is left when the window is gone.
fn run(scene: Scene, mut back: Back) -> Model {
    let mut world = World::new(scene.model());
    let mut handled = 0;
    loop {
        back.publish(&world.model, handled, Instant::now());
        if scene == Scene::Hang {
            // It keeps its side, so the window can only notice that the signs stop.
            loop {
                std::thread::park();
            }
        }
        match back.wait(ROUND) {
            Ok(None) => {}
            Ok(Some((number, intent))) => {
                world.handle(intent, Instant::now());
                handled = number;
            }
            Err(Closed) => {
                world.handle(Intent::Mute(true), Instant::now());
                return world.model;
            }
        }
        world.pass(Instant::now());
    }
}

/// What the client, the engine and the server would do.
struct World {
    model: Model,
    /// The attempt that goes on ends then, always well.
    arrives: Option<(Login, Instant)>,
    login: Login,
    /// Kept while voice activation is on.
    key: Option<String>,
    /// The user chooses a key since then.
    chooses: Option<Instant>,
}

impl World {
    fn new(model: Model) -> Self {
        let key = match &model.settings.talk {
            Talk::Key(key) => key.clone(),
            Talk::Voice => None,
        };
        Self {
            model,
            arrives: None,
            login: night_shift(),
            key,
            chooses: None,
        }
    }

    fn pass(&mut self, now: Instant) {
        let is_over = |since: &mut Instant| now.saturating_duration_since(*since) >= CHOICE;
        if self.chooses.take_if(is_over).is_some() {
            self.model.settings.choice = Choice::Unchanged(Unchosen::TimeOver);
        }
        if let Some((login, _)) = self.arrives.take_if(|(_, time)| *time <= now) {
            let mut recent = std::mem::take(&mut self.model.recent);
            recent.retain(|known| *known != login);
            recent.insert(0, login.clone());
            let settings = std::mem::take(&mut self.model.settings);
            self.model = Model {
                recent,
                settings,
                ..connected(&login.name)
            };
            self.login = login;
        }
    }

    fn connect(&mut self, login: Login, now: Instant) {
        // Somebody who waits for the way back keeps the page with the channels.
        self.model.stage = match &self.model.stage {
            Stage::Reconnecting(offline, _) => Stage::Reconnecting(offline.clone(), 0),
            _ => Stage::Connecting(login.server.clone()),
        };
        self.arrives = Some((login, now + ATTEMPT));
    }

    fn disconnect(&mut self) {
        self.arrives = None;
        self.model = Model {
            recent: std::mem::take(&mut self.model.recent),
            settings: std::mem::take(&mut self.model.settings),
            ..Model::default()
        };
    }

    fn handle(&mut self, intent: Intent, now: Instant) {
        let model = &mut self.model;
        match intent {
            Intent::Say {
                channel,
                to,
                words: Words(words),
                ..
            } => say(model, channel, to, words),
            Intent::SayAgain(number) => {
                let back = Arc::make_mut(&mut model.chat).take_back(number);
                if let Some((channel, to, words)) = back {
                    say(model, channel, to, words);
                }
            }
            Intent::TakeBack(number) => {
                Arc::make_mut(&mut model.chat).take_back(number);
            }
            Intent::Read { channel, seen } => {
                Arc::make_mut(&mut model.chat).read(channel, seen);
            }
            // All that there is of the chat is here from the start.
            Intent::LookAt(_) | Intent::Older(_) | Intent::RetryChat | Intent::TrustChat(_) => {}
            Intent::OldAccount(_) => self.disconnect(),
            Intent::Connect(login, _) | Intent::Again(login) => self.connect(login, now),
            Intent::Retry | Intent::UseAccount(_) => self.connect(self.login.clone(), now),
            Intent::TrustCertificate(shown) => {
                if matches!(&model.stage, Stage::Certificate { new, .. } if *new == shown) {
                    self.connect(self.login.clone(), now);
                }
            }
            Intent::Cancel | Intent::Change | Intent::RefuseCertificate | Intent::Leave => {
                self.disconnect();
            }
            Intent::Join(channel) => {
                if let Some(user) = model.users.get_mut(&model.me)
                    && model.channels.contains_key(&channel)
                {
                    user.channel = channel;
                }
            }
            Intent::Microphone(id) => {
                choose(&mut model.settings.microphones, &id);
                model.other_notices.retain(|notice| {
                    !matches!(
                        notice.kind(),
                        "microphone" | "silent-microphone" | "bluetooth"
                    )
                });
                if let Some(voice) = &mut model.voice {
                    voice.no_microphone = false;
                    open_microphone(model);
                }
            }
            Intent::Loudspeaker(id) => {
                choose(&mut model.settings.loudspeakers, &id);
                model
                    .other_notices
                    .retain(|notice| notice.kind() != "loudspeaker");
            }
            Intent::UseHeadset(headset) => model
                .other_notices
                .retain(|notice| !matches!(notice, Notice::Bluetooth { id, .. } if *id == headset)),
            Intent::Level {
                session,
                hash,
                level,
            } => {
                let user = model.users.get(&session);
                if user.is_some_and(|user| user.hash == hash) {
                    model.levels.insert(session, level);
                }
            }
            Intent::Close(seen) => model.other_notices.retain(|notice| *notice != seen),
            Intent::PushToTalk(on) => {
                model.settings.talk = if on {
                    Talk::Key(self.key.clone())
                } else {
                    Talk::Voice
                };
            }
            Intent::ChooseKey(on) => {
                self.chooses = on.then_some(now);
                model.settings.choice = if on { Choice::Waiting } else { Choice::None };
            }
            Intent::LeaveChoice => {
                self.chooses = None;
                model.settings.choice = Choice::Unchanged(Unchosen::FocusLost);
            }
            Intent::RemoveKey => {
                (self.key, model.settings.kind) = (None, None);
                model.settings.talk = Talk::Key(None);
            }
            Intent::TryKey => {
                let is_key = |notice: &Notice| notice.kind() == "talk-key";
                model.other_notices.retain(|notice| !is_key(notice));
            }
            Intent::Strictness(strictness) => model.settings.strictness = strictness,
            Intent::SuppressNoise(on) => model.settings.suppresses_noise = on,
            Intent::Update => {
                let is_update = |notice: &Notice| notice.kind() == "update";
                model.other_notices.retain(|notice| !is_update(notice));
                let news = News::Ready { new: NEW.into() };
                model.other_notices.push(Notice::Update(news));
            }
            Intent::Restart => model.restarts = true,
            Intent::LookForUpdates(on) => {
                if let Some(looks) = &mut model.settings.updates {
                    looks.on = on;
                }
            }
            Intent::ShowLevel(on) => {
                model.settings.level = on.then_some(0.4);
                model.settings.speech = on.then_some(true);
            }
            Intent::Mute(_) | Intent::Deafen(_) | Intent::Press | Intent::Release => {
                self.speak(&intent);
            }
        }
    }

    fn speak(&mut self, intent: &Intent) {
        let model = &mut self.model;
        let Some(voice) = &mut model.voice else {
            return;
        };
        match intent {
            Intent::Mute(on) => voice.muted = *on,
            Intent::Deafen(on) => voice.deafened = *on,
            Intent::Press => voice.sending = model.settings.talk != Talk::Voice,
            Intent::Release => voice.sending = false,
            _ => {}
        }
        voice.silent = voice.blocked.is_some() || voice.muted || voice.deafened;
        voice.sending &= !voice.silent && !voice.no_microphone;
        if let Some(user) = model.users.get_mut(&model.me) {
            user.self_mute = voice.muted || voice.deafened;
            user.self_deaf = voice.deafened;
        }
    }
}

/// The server takes everything.
fn say(model: &mut Model, channel: u32, to: Option<Person>, words: String) {
    let chat = Arc::make_mut(&mut model.chat);
    chat.say_to(channel, to, words, Some(TextId(0)));
    chat.answer(TextId(0), Sending::Sent);
}

fn choose(devices: &mut [Device], id: &str) {
    if devices.iter().any(|device| device.id == id) {
        for device in devices {
            device.chosen = device.id == id;
        }
    }
}

#[cfg(test)]
mod tests {
    use brmble_client::call::Role;

    use super::*;
    use crate::model::VoiceState;

    #[test]
    fn a_wish_comes_back_as_a_model() {
        let (mut front, _changes) = start(Scene::Sending).unwrap();
        let start = Instant::now();
        front.send(Intent::Mute(true), start);
        while front.asked_to_mute().is_some() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the worker does not answer"
            );
            std::thread::sleep(Duration::from_millis(1));
            front.is_known(Instant::now());
        }
        let model = front.model();
        assert_eq!(model.voice_state(true), Some(VoiceState::Muted));
        assert!(!model.voice.as_ref().unwrap().sending);
    }

    #[test]
    fn nobody_hears_us_after_the_window_is_gone() {
        let now = Instant::now();
        let (mut front, back, _changes) = link(Scene::Key.model(), now);
        front.send(Intent::Press, now);
        drop(front);
        let model = run(Scene::Key, back);
        let voice = model.voice.unwrap();
        assert!(voice.silent && !voice.sending);
        let (mut front, back, _changes) = link(Scene::Sending.model(), now);
        front.send(Intent::Mute(false), now);
        drop(front);
        let voice = run(Scene::Sending, back).voice.unwrap();
        assert!(voice.silent && !voice.sending);
    }

    #[test]
    fn the_talk_button_does_not_open_a_mute() {
        let mut world = World::new(Scene::Key.model());
        let now = Instant::now();
        for (intent, sends) in [
            (Intent::Press, true),
            (Intent::Mute(true), false),
            (Intent::Press, false),
            (Intent::Mute(false), false),
        ] {
            world.handle(intent, now);
            assert_eq!(world.model.voice.as_ref().unwrap().sending, sends);
        }
    }

    #[test]
    fn without_a_microphone_nothing_is_sent() {
        let mut model = Scene::NoMicrophone.model();
        model.settings.talk = Talk::Key(None);
        let mut world = World::new(model);
        world.handle(Intent::Press, Instant::now());
        assert!(!world.model.voice.unwrap().sending);
    }

    #[test]
    fn a_message_that_came_after_the_click_stays() {
        let mut world = World::new(Scene::Notices.model());
        let count = world.model.other_notices.len();
        let now = Instant::now();
        world.handle(Intent::Close(Notice::Channel("An older one".into())), now);
        world.handle(Intent::UseHeadset("Another headset".into()), now);
        assert_eq!(world.model.other_notices.len(), count);
        let seen = world.model.other_notices[count - 1].clone();
        world.handle(Intent::Close(seen), now);
        assert_eq!(world.model.other_notices.len(), count - 1);
    }

    #[test]
    fn the_imagined_computer_has_a_headset_that_is_not_the_default() {
        let (backend, _clock) = computer().unwrap();
        for direction in [Direction::Capture, Direction::Playback] {
            let default = backend.default_device(direction, Role::Voice).unwrap();
            let devices = backend.devices(direction).unwrap();
            assert_eq!(devices.len(), 2);
            for device in devices {
                let bluetooth = device.connection == Connection::Bluetooth;
                assert_eq!(bluetooth, Some(device.id) != default);
            }
        }
    }

    #[test]
    fn a_volume_is_for_the_person_that_was_visible() {
        let mut world = World::new(Scene::Ready.model());
        let level = Level {
            volume: 0.1,
            muted: true,
        };
        for (hash, counts) in [(None, false), (Some(UserHash([1; 20])), true)] {
            let intent = Intent::Level {
                session: 1,
                hash,
                level,
            };
            world.handle(intent, Instant::now());
            assert_eq!(world.model.level(1) == level, counts);
        }
    }

    #[test]
    fn a_login_goes_from_page_to_page() {
        let mut world = World::new(Scene::Certificate.model());
        let now = Instant::now();
        world.handle(Intent::TrustCertificate(Fingerprint([0; 32])), now);
        assert!(
            matches!(world.model.stage, Stage::Certificate { .. }),
            "not the one it shows"
        );
        let Stage::Certificate { new, .. } = world.model.stage else {
            unreachable!()
        };
        world.handle(Intent::TrustCertificate(new), now);
        assert!(matches!(world.model.stage, Stage::Connecting(_)));
        world.pass(now + ATTEMPT / 2);
        assert!(matches!(world.model.stage, Stage::Connecting(_)));
        world.pass(now + ATTEMPT);
        assert_eq!(world.model.stage, Stage::Online);
        world.handle(Intent::Leave, now);
        assert_eq!(world.model.stage, Stage::Connect);
        assert_eq!(
            (world.model.users.len(), world.model.voice.clone()),
            (0, None)
        );
        assert_eq!(world.model.recent.len(), 2);
    }
}
