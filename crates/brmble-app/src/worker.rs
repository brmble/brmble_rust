//! The worker: it turns intents into orders for the call, and what the call says into a model.
//!
//! It never waits for a file, a name lookup, a list of devices or a thread that ends. All of that
//! happens elsewhere, so a mute is never behind it. The one exception is the thread that waits for a new
//! talk key: it ends as soon as somebody asks, and the call needs the keyboard after it.
//!
//! **What the window says about sound comes from the engine**, asked again in every round. An intent
//! changes only what we want, and never the model.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::mem;
use std::net::IpAddr;
use std::sync::atomic::AtomicBool;
#[cfg(test)]
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use brmble_client::call::{
    Backend, CallConfig, CaptureConfig, DeviceEvent, DeviceId, Direction, Level, Microphone,
    StartedCall, StreamConfig, Transmit, VoiceConfig,
};
use brmble_client::storage::{Protector, Secret};
use brmble_client::talk_key::{Choosing, Key, Keyboard, NotChosen};
use brmble_client::{
    Channel, ClientConfig, Clock, DenyType, Event, Events, Fingerprint, JoinError, OfflineReason,
    ROOT_CHANNEL, Route, ServerAddress, TextError, TextTarget, Texts, Time, TransmitMode, User,
    UserHash, VoiceBlocked, VoiceSettings,
};
use brmble_update::Version;
use futures::channel::mpsc::Receiver;

use crate::chat::{self, Person, Sending};
use crate::files::{Access, Done, Files, Job, Kept, Opened, Place};
use crate::key::{Choice, KeyWatch, Unchosen};
use crate::link::{Asked, Back, Closed, Ending, Front, Intent, Password, Words, link};
use crate::model::{Login, Looks, Model, Stage, Strictness, Talk, Voice};
use crate::notice::Notice;
use crate::sound::{self, Devices, KeptDevice, Lister, Side, Watch};
use crate::update::{self, Swap, Updates};
use crate::words::{self, Offline};

mod kept;

use kept::Kept as KeptChat;

/// How long a round waits for an intent while something goes on.
const BUSY: Duration = Duration::from_millis(20);
/// And otherwise. It is still a sign of life in time.
const IDLE: Duration = Duration::from_millis(250);
/// Reading events ends after this, so that a login with thousands of people delays no intent.
const READING: Duration = Duration::from_millis(5);
/// The same for a text, which has to know all of them.
const READING_ALL: Duration = Duration::from_millis(250);
/// A choice of a key ends by itself after 10 seconds. If it did not even say that, it broke down.
const CHOICE: Duration = Duration::from_secs(12);
/// How often the level of the microphone changes on the screen.
const LEVEL: Duration = Duration::from_millis(100);
/// How long the engine gets for a volume before it is asked again.
const AGAIN: Duration = Duration::from_millis(100);
/// How often the list of devices is read while somebody looks at it.
const LIST: Duration = Duration::from_secs(2);
/// Texts that one round reads.
const TEXTS: usize = 64;
/// Every connection starts in the tunnel, so only a longer time is worth a message.
const TUNNEL: Duration = Duration::from_secs(10);
/// A server can send names of megabytes. Nobody can read more than this.
const LONGEST_NAME: usize = 1000;
/// After the settings were lost.
const NO_UPDATES: &str =
    "Brmble does not look for new versions until you choose that in the settings";
/// `ChanACL::Enter` of Mumble.
const ENTER: u32 = 4;
/// How long the program waits at its end for the connection and the files.
const FAREWELL: Duration = Duration::from_secs(10);
/// The same at the end of a session. Windows ends a program that takes 5 seconds for that.
const LAST_MOMENT: Duration = Duration::from_secs(3);

pub struct Options {
    pub place: Place,
    pub protector: Arc<dyn Protector>,
    /// The devices. A test has imagined ones.
    pub backend: Arc<dyn Backend>,
    /// Where the talk key comes from. A test has an imagined one. Without one there is no talk key, and
    /// the window does not speak of it.
    pub keyboard: Option<Arc<dyn Keyboard>>,
    /// Refuses every server that is not on this computer.
    pub only_here: bool,
    /// Where new versions come from. Without it the program never looks for one, and does not speak of it.
    pub updates: Option<update::Options>,
    /// What the last call says in [`Call::closed_without_answer`](brmble_client::call::Call::closed_without_answer).
    #[cfg(test)]
    pub unanswered: Arc<AtomicBool>,
}

/// The thread of the worker. Its side of the window has to be gone before [`finish`](Self::finish).
pub struct Worker {
    thread: JoinHandle<Option<Swap>>,
    ending: Ending,
}

impl Worker {
    /// Waits until the connection is closed and everything is saved, but not without end. Gives the new
    /// version that the user wants now. If something is not saved yet, there is none.
    pub fn finish(self) -> Option<Swap> {
        self.wait(FAREWELL)
    }

    /// The session of Windows ends, or an installer closes the program. The window is still there, and the program
    /// is gone right after this. **So this gives no new version**, also if the user wanted one a moment ago.
    pub fn finish_with_session(self) {
        self.ending.end();
        self.wait(LAST_MOMENT);
    }

    fn wait(self, limit: Duration) -> Option<Swap> {
        let end = Instant::now() + limit;
        while !self.thread.is_finished() {
            if Instant::now() >= end {
                return None;
            }
            thread::sleep(Duration::from_millis(5));
        }
        self.thread.join().ok().flatten()
    }
}

pub fn start(options: Options) -> io::Result<(Front, Receiver<()>, Worker)> {
    let mut state = prepare(options)?;
    let (front, back, changes) = link(state.model.clone(), Instant::now());
    state.keys.writes = back.writes();
    let ending = front.ending();
    let thread = thread::Builder::new().name("brmble-app".into());
    let thread = thread.spawn(move || state.run(back))?;
    Ok((front, changes, Worker { thread, ending }))
}

fn prepare(options: Options) -> io::Result<State> {
    let files = Files::start(options.place, options.protector)?;
    let backend = options.backend.clone();
    let lister = Lister::start(move || Devices::list(&*backend))?;
    let mut state = State::new(files, options.backend, lister, options.only_here);
    state.keys.keyboard = options.keyboard;
    state.updates = options.updates.map(Updates::new);
    #[cfg(test)]
    {
        state.unanswered = options.unanswered;
    }
    Ok(state)
}

struct State {
    #[cfg(test)]
    unanswered: Arc<AtomicBool>,
    model: Model,
    kept: Kept,
    files: Files,
    only_here: bool,
    /// Goes up with every wish about the connection. An answer to an older one is void.
    attempt: u64,
    /// Where we want to be connected, or were.
    login: Option<Login>,
    /// Saved once the server accepted it.
    typed: Option<Secret>,
    /// The user trusts this certificate, also if that was not saved.
    trusted: Option<Fingerprint>,
    call: Option<Call>,
    /// The user looks at the chat of this channel, and not at that of ours.
    looked: Option<u32>,
    /// What the user wants. The next call starts with it.
    muted: bool,
    deafened: bool,
    /// The talk button is down, as far as the call knows.
    pressed: bool,
    /// Calls that end. That waits for their threads.
    leaving: Vec<JoinHandle<()>>,
    sound: Sound,
    keys: Keys,
    updates: Option<Updates>,
}

/// The talk key, with or without a call. **Nobody listens to the keyboard before there is a key, or
/// before the user wants to choose one.**
#[derive(Default)]
struct Keys {
    keyboard: Option<Arc<dyn Keyboard>>,
    /// The user writes a message.
    writes: Arc<AtomicBool>,
    key: Option<Key>,
    /// Comes with the intent to choose a key.
    asked: Option<Asked>,
    /// It goes on since then.
    choosing: Option<(Choosing, Asked, Instant)>,
    choice: Choice,
}

/// The devices, with or without a call.
struct Sound {
    backend: Arc<dyn Backend>,
    lister: Lister,
    listed: Option<Instant>,
    devices: Devices,
    /// Somebody looks at the settings.
    watched: bool,
    /// When the level on the screen changed last.
    level: Option<Instant>,
    /// A headset that the user chose during a call. The microphone in use goes on until the answer.
    asked: Option<KeptDevice>,
}

/// A call and what we know about its connection.
struct Call {
    voice: brmble_client::call::Call,
    events: Events,
    texts: Texts,
    kept: KeptChat,
    /// How many texts got lost, as far as the model knows.
    missed: u64,
    devices: mpsc::Receiver<(Direction, DeviceEvent)>,
    key: KeyWatch,
    line: Line,
    microphone: Watch,
    loudspeaker: Watch,
}

/// The connection as the events tell it.
struct Line {
    was_online: bool,
    retry_at: Option<Time>,
    blocked: Option<VoiceBlocked>,
    /// Since when voice goes through the tunnel.
    tunnel: Option<Instant>,
    /// The last event was a refusal that is on the screen already.
    refused: bool,
    /// People and channels of a login that goes on. Until it is done the window keeps the old ones.
    users: BTreeMap<u32, User>,
    channels: BTreeMap<u32, Channel>,
    /// How loud we want somebody, by session. Only for this connection and until that person leaves.
    levels: BTreeMap<u32, Level>,
    /// Who had another level in the engine at the last comparison, with the one that we want.
    different: Vec<(u32, Level)>,
    compared: Option<Instant>,
}

impl Line {
    fn new() -> Self {
        Self {
            was_online: false,
            retry_at: None,
            // No event says so before the first connection.
            blocked: Some(VoiceBlocked::Offline),
            tunnel: None,
            refused: false,
            users: BTreeMap::new(),
            channels: BTreeMap::new(),
            levels: BTreeMap::new(),
            different: Vec::new(),
            compared: None,
        }
    }

    fn want(&mut self, session: u32, level: Level) {
        if self.levels.insert(session, level) != Some(level) {
            self.compared = None;
        }
    }

    /// What the engine has to be asked for now. `has` tells what it uses. This compares everybody who is
    /// there again and again, and remembers nothing about orders: one can get lost, and one can still be
    /// on its way when the user wants something else.
    fn due(
        &mut self,
        now: Instant,
        people: impl Iterator<Item = u32>,
        has: impl Fn(u32) -> Level,
    ) -> &[(u32, Level)] {
        let old = |since: Instant| now.saturating_duration_since(since) >= AGAIN;
        if !self.compared.is_none_or(old) {
            return &[];
        }
        self.compared = Some(now);
        let wanted = |session| self.levels.get(&session).copied().unwrap_or_default();
        let people = people.map(|session| (session, wanted(session)));
        self.different = people
            .filter(|(session, level)| has(*session) != *level)
            .collect();
        &self.different
    }

    /// The server may give the sessions to others now.
    fn forget_levels(&mut self) {
        self.levels.clear();
        self.different.clear();
        self.compared = None;
    }
}

/// What an event asks for besides a change of the model.
#[derive(Debug, PartialEq)]
enum Follow {
    Pin(Fingerprint),
    Welcome(String),
    Arrived,
    /// The server said something about this user.
    Person(u32),
    /// The call is of no use any more.
    Drop,
}

impl State {
    fn new(files: Files, backend: Arc<dyn Backend>, lister: Lister, only_here: bool) -> Self {
        Self {
            #[cfg(test)]
            unanswered: Arc::default(),
            model: Model {
                stage: Stage::Starting,
                ..Model::default()
            },
            kept: Kept::default(),
            files,
            only_here,
            attempt: 0,
            login: None,
            typed: None,
            trusted: None,
            call: None,
            looked: None,
            muted: false,
            deafened: false,
            pressed: false,
            leaving: Vec::new(),
            sound: Sound {
                backend,
                lister,
                listed: None,
                devices: Devices::default(),
                watched: false,
                level: None,
                asked: None,
            },
            keys: Keys::default(),
            updates: None,
        }
    }

    fn run(mut self, mut back: Back) -> Option<Swap> {
        let mut handled = 0;
        loop {
            let at = Instant::now();
            if self.pressed && !back.is_held(at) {
                self.release();
            }
            let more = self.pass(at);
            back.publish(&self.model, handled, at);
            #[cfg(test)]
            if let Some(call) = &self.call {
                let unanswered = call.voice.closed_without_answer();
                self.unanswered.store(unanswered, Relaxed);
                back.report(format!(
                    "{:?} {:?}",
                    call.voice.meter(),
                    call.voice.report()
                ));
            }
            let is_busy = self.files.is_busy() || self.keys.choosing.is_some();
            let limit = match (more, self.call.is_some() || is_busy) {
                (true, _) => Duration::ZERO,
                (false, true) => BUSY,
                (false, false) => IDLE,
            };
            match back.wait(limit) {
                Ok(None) => {}
                Ok(Some((number, intent))) => {
                    // Somebody can have let go already, while the message about that still waits.
                    let void = matches!(intent, Intent::Press) && !back.is_held(Instant::now());
                    if matches!(intent, Intent::ChooseKey(true)) {
                        self.keys.asked = Some(back.asked(number));
                    }
                    if !void {
                        self.handle(intent);
                    }
                    handled = number;
                }
                Err(Closed) => break,
            }
        }
        // Nobody can mute any more, so this goes before everything else. It ends our voice first.
        self.hang_up();
        self.keys.choosing = None;
        self.files.finish();
        for thread in self.leaving {
            let _ = thread.join();
        }
        self.updates.and_then(Updates::into_swap)
    }

    /// Takes what came in. `true` means that there is more.
    fn pass(&mut self, now: Instant) -> bool {
        self.leaving.retain(|thread| !thread.is_finished());
        while let Some(done) = self.files.answer() {
            self.on_done(done);
        }
        let more = self.read_events(now);
        self.read_texts();
        self.follow_chat(now);
        self.tell_levels(now);
        self.list_devices(now);
        self.read_choice(now);
        self.show(now);
        self.show_update(now);
        more
    }

    /// Takes everything that Mumble said until now, so that a text goes by the channels that there are. `false` if that
    /// is too much at once. **What is still on its way over the network can always be missing**: Mumble only takes the
    /// number of a channel, and does not look for whom it was.
    fn read_all_events(&mut self) -> bool {
        let start = Instant::now();
        while self.read_events(Instant::now()) {
            if start.elapsed() > READING_ALL {
                return false;
            }
        }
        true
    }

    fn read_events(&mut self, now: Instant) -> bool {
        while let Some(call) = &mut self.call {
            let Some(event) = call.events.try_recv() else {
                return false;
            };
            let is_lost = matches!(event, Event::Offline { .. });
            let place = self.login.as_ref().map(|login| &login.server);
            match apply(&mut self.model, &mut call.line, place, event, now) {
                Some(Follow::Pin(certificate)) => self.pin(certificate),
                Some(Follow::Welcome(text)) => self.welcome(&text, now),
                Some(Follow::Arrived) => self.arrived(),
                Some(Follow::Person(session)) => self.greet(session),
                Some(Follow::Drop) => self.hang_up(),
                None => {}
            }
            if is_lost {
                self.lose_chat(now);
            }
            if now.elapsed() > READING {
                return true;
            }
        }
        false
    }

    /// What others wrote. The queue has an end, so this has one too.
    fn read_texts(&mut self) {
        let online = self.model.stage == Stage::Online;
        let here = self.model.own_channel().filter(|_| online);
        if !self.model.chat.is_in(here) {
            let chat = Arc::make_mut(&mut self.model.chat);
            match here {
                Some(channel) => chat.enter(channel),
                None => chat.leave(),
            }
        }
        let Some(call) = &mut self.call else {
            return;
        };
        for _ in 0..TEXTS {
            let Some(text) = call.texts.try_recv() else {
                break;
            };
            Arc::make_mut(&mut self.model.chat).receive(text);
        }
        let missed = call.texts.missed();
        if missed > call.missed {
            Arc::make_mut(&mut self.model.chat).miss(missed - call.missed);
            call.missed = missed;
        }
    }

    /// `owner` is that of the channel when he wrote it. **If the number belongs to another one now, it goes nowhere.**
    fn say(&mut self, channel: u32, owner: u64, to: Option<Person>, words: String) {
        if to.is_none() {
            let knows_all = self.read_all_events();
            let is_there = self.model.channels.contains_key(&channel);
            let is_same = is_there && self.model.chat.owner(channel) == owner;
            let error = match is_same {
                _ if self.model.stage != Stage::Online => None,
                false => Some(TextError::UnknownChannel),
                true if !knows_all => Some(TextError::TooLate),
                true => None,
            };
            if let Some(error) = error {
                // It stays with him, where he sees it.
                let own = self.model.own_channel().unwrap_or(channel);
                return Arc::make_mut(&mut self.model.chat).fail(own, words, error);
            }
        }
        if to.is_none() && self.say_to_server(channel, &words) {
            return;
        }
        let online = self.model.stage == Stage::Online;
        let call = self.call.as_ref().filter(|_| online);
        let target = match &to {
            None => TextTarget::Channel(channel),
            // If he is gone, the client says so. The channel is never the second choice.
            Some(person) => TextTarget::User {
                session: self.model.session_of(person).unwrap_or(person.session),
                hash: Some(person.hash),
            },
        };
        let id = call.map(|call| call.voice.send_text(target, words.clone()));
        Arc::make_mut(&mut self.model.chat).say_to(channel, to, words, id);
    }

    /// Somebody is there. Whoever we know has the volume of the last time.
    fn greet(&mut self, session: u32) {
        let user = self.model.users.get(&session);
        let hash = user.and_then(|user| user.hash);
        if let Some(level) = hash.and_then(|hash| self.kept.people.level(hash))
            && let Some(call) = &mut self.call
            && session != self.model.me
        {
            call.line.want(session, level);
        }
    }

    /// Tells the engine how loud people have to be.
    fn tell_levels(&mut self, now: Instant) {
        let online = self.model.stage == Stage::Online;
        let Some(call) = self.call.as_mut().filter(|_| online) else {
            return;
        };
        let (voice, people) = (&call.voice, self.model.users.keys().copied());
        for &(session, level) in call.line.due(now, people, |session| voice.level(session)) {
            voice.set_level(session, level);
        }
    }

    fn list_devices(&mut self, now: Instant) {
        let sound = &mut self.sound;
        let mut changed = sound.listed.is_none();
        if let Some(call) = &mut self.call {
            while call.devices.try_recv().is_ok() {
                changed = true;
            }
        }
        let old = |since: Instant| now.saturating_duration_since(since) >= LIST;
        if changed || (sound.watched && sound.listed.is_some_and(old)) {
            sound.listed = Some(now);
            sound.lister.ask();
        }
        if let Some(devices) = sound.lister.answer() {
            sound.devices = devices;
        }
    }

    /// Somebody wants a connection, also if there is none yet. Then no new version may get in the way.
    fn is_in_call(&self) -> bool {
        let free = matches!(
            self.model.stage,
            Stage::Refused(_)
                | Stage::Starting
                | Stage::OldAccount(_)
                | Stage::Connect
                | Stage::Failed(_)
                | Stage::Ended(_)
        );
        !free || self.call.is_some()
    }

    fn show_update(&mut self, now: Instant) {
        let in_call = self.is_in_call();
        let Some(updates) = &mut self.updates else {
            return;
        };
        // Before that nobody knows whether the user wants this.
        if self.model.stage == Stage::Starting {
            return;
        }
        let (on, failed) = (!self.kept.no_update_check, &self.kept.failed_update);
        let failed = failed.as_deref().and_then(Version::read);
        updates.pass(now, on, in_call, failed);
        self.model.restarts = updates.restarts();
        self.model.settings.updates = Some(Looks {
            on,
            answered: updates.answered(now).map(|ago| ago.as_secs() / 60),
        });
        let news = updates.news(in_call);
        set(&mut self.model, "update", news.map(Notice::Update));
    }

    /// The things that change without an event.
    fn show(&mut self, now: Instant) {
        self.show_sound(now);
        self.show_talk();
        let Some(call) = &self.call else {
            return;
        };
        let line = &call.line;
        if let Stage::Reconnecting(_, seconds) = &mut self.model.stage {
            *seconds = line
                .retry_at
                .map_or(0, |time| seconds_until(time, &call.voice.clock()));
        }
        let online = self.model.stage == Stage::Online;
        let tunnel = online
            && line
                .tunnel
                .is_some_and(|since| now.saturating_duration_since(since) >= TUNNEL);
        set(&mut self.model, "tunnel", tunnel.then_some(Notice::Tunnel));
    }

    /// What the engine and the devices do now.
    fn show_sound(&mut self, now: Instant) {
        let sound = &mut self.sound;
        let model = &mut self.model;
        let mut notices = [
            ("microphone", None),
            ("silent-microphone", None),
            ("bluetooth", None),
            ("loudspeaker", None),
            ("talk-key", None),
        ];
        let (mut microphone, mut loudspeaker) = (None, None);
        let (mut level, mut speech) = (None, None);
        model.voice = None;
        model.talking.clear();
        model.levels.clear();
        if let Some(call) = &mut self.call {
            let report = call.voice.report();
            let state = |device: Option<_>| device.map(|(status, _)| status);
            let (input, output) = (state(report.microphone), state(report.loudspeaker));
            microphone = sound::used(input.as_ref()).cloned();
            loudspeaker = sound::used(output.as_ref()).cloned();
            // The meter first, so that a mute after it counts. See `Voice::silent`.
            let meter = call.voice.meter();
            let silent = call.voice.is_muted();
            // The engine mutes us by itself if it could not obey, and then a click has to undo that.
            self.muted = call.voice.is_self_muted();

            let talks = call.voice.transmit() == Transmit::PushToTalk;
            let wanted = talks && self.keys.wanted().is_some();
            let status = call.voice.talk_key();
            let key = call.key.look(status, wanted, !silent, meter.sending, now);

            let question = call.voice.bluetooth_question();
            let stopped = call.microphone.look(input.as_ref(), now);
            // The question says why, and it has the answer next to it.
            let stopped = stopped.filter(|_| question.is_none());
            let question = question.map(|device| KeptDevice {
                id: device.id.0,
                name: device.name,
            });
            // Nobody has to answer about a headset that was switched off.
            let here = |id: &str| sound.devices.microphones.name(&DeviceId(id.into()));
            sound.asked = sound.asked.take().filter(|asked| here(&asked.id).is_some());
            // What the user chose just now goes first.
            let question = sound.asked.clone().or(question);
            let trouble = |why, chosen: &Option<KeptDevice>| sound::trouble(why, chosen.as_ref());
            let dead = microphone.is_some() && meter.microphone == Microphone::Dead;
            let unheard = call.loudspeaker.look(output.as_ref(), now);
            notices = [
                (
                    "microphone",
                    stopped.map(|why| Notice::Microphone(trouble(why, &self.kept.microphone))),
                ),
                (
                    "silent-microphone",
                    dead.then_some(Notice::SilentMicrophone),
                ),
                (
                    "bluetooth",
                    question.map(|KeptDevice { id, name }| Notice::Bluetooth { id, name }),
                ),
                (
                    "loudspeaker",
                    unheard.map(|why| Notice::Loudspeaker(trouble(why, &self.kept.loudspeaker))),
                ),
                ("talk-key", key.trouble.map(Notice::TalkKey)),
            ];

            let line = &call.line;
            if matches!(model.stage, Stage::Online | Stage::Reconnecting(..)) {
                model.voice = Some(Voice {
                    silent,
                    muted: self.muted,
                    deafened: call.voice.is_deafened(),
                    sending: meter.sending,
                    blocked: line.blocked,
                    no_microphone: microphone.is_none(),
                    key: key.now,
                    closed: key.closed,
                });
            }
            if model.stage == Stage::Online {
                let talking = call.voice.talking().into_iter();
                model.talking = talking.filter(|id| model.users.contains_key(id)).collect();
                let different = line.different.iter().map(|(id, _)| id);
                let known = line.levels.keys().chain(different);
                let here = known.filter(|id| model.users.contains_key(id));
                model.levels = here
                    .map(|id| (*id, call.voice.level(*id)))
                    .filter(|(_, level)| *level != Level::default())
                    .collect();
            }
            if sound.watched && microphone.is_some() {
                (level, speech) = (model.settings.level, Some(meter.speech));
                let old = |since: Instant| now.saturating_duration_since(since) >= LEVEL;
                if level.is_none() || sound.level.is_none_or(old) {
                    level = Some(sound::loudness(meter.level));
                    sound.level = Some(now);
                }
            }
        }
        for (kind, notice) in notices {
            set(model, kind, notice);
        }
        (model.settings.level, model.settings.speech) = (level, speech);
        let choices = |side: &Side, chosen: &Option<KeptDevice>, used: &Option<DeviceId>| {
            side.choices(chosen.as_ref(), used.as_ref())
        };
        let (kept, devices) = (&self.kept, &sound.devices);
        model.settings.microphones = choices(&devices.microphones, &kept.microphone, &microphone);
        model.settings.loudspeakers =
            choices(&devices.loudspeakers, &kept.loudspeaker, &loudspeaker);
        model.microphone = microphone.map(|device| {
            let name = devices.microphones.name(&device);
            name.unwrap_or("Microphone").to_owned()
        });
    }

    fn on_done(&mut self, done: Done) {
        match done {
            Done::Started {
                kept,
                question,
                problem,
            } => {
                let silent = kept.lost && kept.no_update_check && self.updates.is_some();
                self.take(kept);
                self.remember_failed();
                if self.model.stage == Stage::Starting {
                    self.model.stage = if question {
                        Stage::OldAccount(None)
                    } else {
                        Stage::Connect
                    };
                }
                self.complain(problem.map(|problem| match silent {
                    true => format!("{problem}. {NO_UPDATES}"),
                    false => problem,
                }));
            }
            Done::Opened { attempt, access } if attempt == self.attempt => match access {
                Ok(Opened::Ready(access)) => self.dial(*access),
                Ok(Opened::Which(accounts)) => {
                    if let Some(login) = &self.login {
                        let server = login.server.clone();
                        self.model.stage = Stage::Account { server, accounts };
                    }
                }
                Err(problem) => self.give_up(problem),
            },
            Done::Pinned {
                attempt,
                presented,
                trusted,
            } if attempt == self.attempt => match trusted {
                Ok(trusted) if trusted == presented => {}
                // This server is not the one that somebody trusted a moment ago.
                Ok(_) => self.give_up(
                    "Another window of Brmble knows this server with another certificate, so the \
                     connection was closed"
                        .into(),
                ),
                Err(problem) => self.complain(Some(problem)),
            },
            Done::Trusted {
                attempt,
                certificate,
                saved,
            } if attempt == self.attempt => {
                if let Some(login) = self.login.clone() {
                    let typed = self.typed.take();
                    self.open(login, typed, None);
                    self.trusted = Some(certificate);
                }
                self.complain(saved.err());
            }
            Done::ChatPinned {
                attempt,
                presented,
                trusted,
            } if attempt == self.attempt => match trusted {
                Ok(trusted) if trusted == presented => {}
                Ok(_) => self.doubt_chat(),
                Err(problem) => self.complain(Some(problem)),
            },
            Done::Opened { .. }
            | Done::Pinned { .. }
            | Done::ChatPinned { .. }
            | Done::Trusted { .. } => {}
            Done::Saved(saved) => self.complain(saved.err()),
            Done::TakenOver(Ok((kept, missing))) => {
                self.take(kept);
                self.model.stage = Stage::Connect;
                self.complain(missing);
            }
            Done::TakenOver(Err(problem)) => {
                self.model.stage = Stage::OldAccount(Some(problem));
            }
            Done::Stopped => {
                let problem = "Nothing can be saved or read any more. Start the program again";
                if self.call.is_none() {
                    self.give_up(problem.into());
                } else {
                    self.complain(Some(problem.into()));
                }
            }
        }
    }

    /// The version that did not start here is not offered again, also not after the next start.
    fn remember_failed(&mut self) {
        let failed = self.updates.as_ref().and_then(Updates::failed);
        let failed = failed.map(|failed| failed.to_string());
        if failed.is_some() && failed != self.kept.failed_update {
            self.kept.failed_update = failed;
            self.keep();
        }
    }

    fn take(&mut self, kept: Kept) {
        self.kept = kept;
        self.muted |= self.kept.lost;
        self.model.recent = self.kept.logins();
        // Without a keyboard it stays in the settings, for a version that has one.
        if self.keys.keyboard.is_some() {
            self.keys.key = self.kept.key.as_deref().and_then(Key::parse);
            if self.keys.key.is_none() && self.kept.key.take().is_some() {
                self.keep();
                tell(&mut self.model, Notice::KeyForgotten);
            }
        }
        self.show_talk();
    }

    /// During a call it is what the engine does.
    fn show_talk(&mut self) {
        let call = self.call.as_ref();
        let transmit = call.map_or(self.transmit(), |call| call.voice.transmit());
        let strictness = self.strictness();
        let settings = &mut self.model.settings;
        settings.talk = if transmit == Transmit::PushToTalk {
            Talk::Key(self.keys.key.map(Key::name))
        } else {
            Talk::Voice
        };
        settings.strictness = strictness;
        settings.suppresses_noise = self.kept.suppress_noise;
        settings.hears_keys = self.keys.keyboard.is_some();
        settings.kind = self.keys.key.map(Key::kind);
        settings.choice.clone_from(&self.keys.choice);
    }

    /// Gives the call its key. While the user chooses another one it has none.
    fn set_key(&mut self) {
        if let Some(call) = &mut self.call
            && self.keys.keyboard.is_some()
        {
            let refused = call.voice.set_talk_key(self.keys.wanted()).err();
            call.key.set(refused.map(|error| error.to_string()));
        }
    }

    /// Starts to choose a key for this intent, or stops.
    fn choose_key(&mut self, asked: Option<Asked>) {
        self.keys.choosing = None;
        self.keys.choice = Choice::None;
        if let (Some(asked), Some(keyboard)) = (asked, self.keys.keyboard.clone()) {
            self.keys.choice = Choice::Waiting;
            // Both listen with the same keyboard, so the call has to stop first.
            self.set_key();
            // The reader hears the end from the window itself: this thread can stand still then.
            let still = asked.clone();
            match Choosing::start(keyboard, move || still.is_wanted()) {
                Ok(choosing) => self.keys.choosing = Some((choosing, asked, Instant::now())),
                Err(error) => {
                    self.keys.choice = Choice::Unchanged(Unchosen::Failed(error.to_string()));
                }
            }
        }
        self.set_key();
    }

    fn read_choice(&mut self, now: Instant) {
        let Some((choosing, asked, since)) = &self.keys.choosing else {
            return;
        };
        let chosen = choosing.take();
        // The message that the choice is over can still wait behind this key, which then was for something
        // else.
        let by_key = matches!(chosen, Some(Ok(_) | Err(NotChosen::Cancelled)));
        let is_wanted = if by_key {
            asked.take()
        } else {
            asked.is_wanted()
        };
        if !is_wanted {
            return self.choose_key(None);
        }
        let chosen = match chosen {
            Some(chosen) => chosen.map_err(Unchosen::from),
            None if now.saturating_duration_since(*since) < CHOICE => return,
            None => Err(Unchosen::Failed("it stopped without an answer".into())),
        };
        self.keys.choosing = None;
        self.keys.choice = match chosen {
            Ok(key) => {
                self.keys.key = Some(key);
                self.kept.key = Some(key.to_setting());
                self.keep();
                Choice::Taken
            }
            Err(why) => Choice::Unchanged(why),
        };
        self.set_key();
    }

    /// What the user chose.
    fn transmit(&self) -> Transmit {
        if self.kept.push_to_talk {
            Transmit::PushToTalk
        } else {
            Transmit::VoiceActivation
        }
    }

    fn strictness(&self) -> Strictness {
        Strictness::from_key(self.kept.strictness.as_deref())
    }

    fn voice_config(&self) -> VoiceConfig {
        voice_config(self.strictness(), self.kept.push_to_talk)
    }

    fn complain(&mut self, problem: Option<String>) {
        if let Some(problem) = problem {
            tell(&mut self.model, Notice::Storage(problem));
        }
    }

    /// Back to the first page because of something on this side.
    fn give_up(&mut self, problem: String) {
        self.leave(Stage::Connect);
        self.complain(Some(problem));
    }

    /// Ends the connection and everything that is still on its way.
    fn leave(&mut self, stage: Stage) {
        self.attempt += 1;
        self.typed = None;
        self.trusted = None;
        self.looked = None;
        self.hang_up();
        clear(&mut self.model, stage);
    }

    /// Nothing leaves after this. The rest happens on another thread, because it waits for the threads
    /// of the call.
    fn hang_up(&mut self) {
        self.sound.asked = None;
        self.pressed = false;
        let Some(mut call) = self.call.take() else {
            return;
        };
        call.voice.disconnect();
        #[cfg(test)]
        self.unanswered
            .store(call.voice.closed_without_answer(), Relaxed);
        let thread = thread::Builder::new().name("brmble-leave".into());
        // Without a thread the call ends right here, and that takes a moment.
        let chat = call.kept.take();
        self.leaving.extend(thread.spawn(move || {
            drop(call);
            // It tells the server what was read. The devices do not have to wait for that.
            if let Some(chat) = chat {
                chat.close();
            }
        }));
    }

    /// `account` is what the user answered about this server.
    fn open(&mut self, login: Login, typed: Option<Secret>, account: Option<String>) {
        self.leave(Stage::Connecting(login.server.clone()));
        if self.only_here && !is_here(&login.server) {
            return self.give_up("This version connects to this computer only".into());
        }
        self.files.send(Job::Open {
            attempt: self.attempt,
            login: login.clone(),
            account,
            typed: typed.clone(),
        });
        self.login = Some(login);
        self.typed = typed;
    }

    /// Everything that a connection needs is there.
    fn dial(&mut self, access: Access) {
        let Some(login) = &self.login else {
            return;
        };
        let kept = KeptChat::new(
            access.identity.clone(),
            login.name.clone(),
            access.chat_certificate,
        );
        let config = ClientConfig {
            server: login.server.clone(),
            identity: access.identity,
            credentials: access.credentials,
            certificate: self.trusted.or(access.certificate),
            release: concat!("Brmble ", env!("CARGO_PKG_VERSION")).into(),
            voice: VoiceSettings {
                self_mute: self.muted,
                self_deaf: self.deafened,
                transmit_mode: TransmitMode::VoiceActivity,
                channel: None,
            },
        };
        let started =
            brmble_client::call::Call::start(self.sound.backend.clone(), config, self.ways());
        match started {
            Ok(started) => {
                let StartedCall {
                    call: voice,
                    events,
                    texts,
                    devices,
                    ..
                } = started;
                voice.connect();
                self.call = Some(Call {
                    voice,
                    events,
                    texts,
                    kept,
                    missed: 0,
                    devices,
                    key: KeyWatch::default(),
                    line: Line::new(),
                    microphone: Watch::default(),
                    loudspeaker: Watch::default(),
                });
                self.set_key();
                self.complain(access.problem);
            }
            Err(error) => self.give_up(format!("The connection does not start: {error}")),
        }
    }

    /// The devices and the way to talk that the user chose. A microphone that is not allowed to open
    /// yet is here too: the call asks.
    fn ways(&self) -> CallConfig {
        let usual = CallConfig::default();
        let on = |usual: Option<StreamConfig>, chosen: &Option<KeptDevice>| {
            Some(StreamConfig {
                device: sound::selection(chosen.as_ref()),
                ..usual.unwrap_or_default()
            })
        };
        CallConfig {
            microphone: on(usual.microphone, &self.kept.microphone),
            loudspeaker: on(usual.loudspeaker, &self.kept.loudspeaker),
            capture: CaptureConfig {
                transmit: self.transmit(),
                voice: self.voice_config(),
                noise_suppression: self.kept.suppress_noise,
                ..usual.capture
            },
            bluetooth: self.kept.headsets.ids(),
            keyboard: self.keys.keyboard.clone(),
            writes: self.keys.writes.clone(),
            ..usual
        }
    }

    fn pin(&mut self, certificate: Fingerprint) {
        if let Some(login) = &self.login {
            self.files.send(Job::Pin {
                attempt: self.attempt,
                server: login.server.clone(),
                certificate,
            });
        }
    }

    /// The server accepted us, so now it is worth to remember how.
    fn arrived(&mut self) {
        self.find_no_chat();
        let people: Vec<u32> = self.model.users.keys().copied().collect();
        for session in people {
            self.greet(session);
        }
        let Some(login) = &self.login else {
            return;
        };
        if let Some(typed) = self.typed.take() {
            let job = Job::KeepPassword(login.server.clone(), typed);
            self.files.send(job);
        }
        if self
            .kept
            .servers
            .first()
            .is_none_or(|first| !first.is(login))
        {
            self.kept.remember(login);
            self.keep();
        }
    }

    fn keep(&mut self) {
        self.model.recent = self.kept.logins();
        self.files.send(Job::Keep(self.kept.clone()));
    }

    /// Whether this has to wait for the settings, or for the answer about the old account. Without
    /// them it would save empty settings, or connect as somebody else.
    fn is_too_early(&self, intent: &Intent) -> bool {
        let answer = matches!(intent, Intent::OldAccount(_));
        match self.model.stage {
            Stage::Starting => !matches!(
                intent,
                Intent::Mute(_) | Intent::Deafen(_) | Intent::Close(_) | Intent::ShowLevel(_)
            ),
            Stage::OldAccount(_) => !answer && intent.is_about_connection(),
            _ => answer,
        }
    }

    fn handle(&mut self, intent: Intent) {
        if self.is_too_early(&intent) {
            return;
        }
        match intent {
            Intent::Say {
                channel,
                owner,
                to,
                words: Words(words),
                ..
            } => self.say(channel, owner, to, words),
            Intent::SayAgain(number) if self.say_to_server_again(number) => {}
            Intent::TakeBack(number) if self.take_back_from_server(number) => {}
            Intent::SayAgain(number) => {
                let back = Arc::make_mut(&mut self.model.chat).take_back(number);
                if let Some((channel, to, words)) = back {
                    // What was here for another channel went away with that.
                    let owner = self.model.chat.owner(channel);
                    self.say(channel, owner, to, words);
                }
            }
            Intent::TakeBack(number) => {
                Arc::make_mut(&mut self.model.chat).take_back(number);
            }
            Intent::Read { channel, seen } => self.read(channel, seen),
            Intent::LookAt(channel) => self.looked = channel,
            Intent::Older(channel) => self.older(channel),
            Intent::RetryChat => self.retry_chat(),
            Intent::TrustChat(shown) => self.trust_chat(shown, Instant::now()),
            Intent::OldAccount(true) => {
                self.model.stage = Stage::Starting;
                self.files.send(Job::TakeOver(self.kept.clone()));
            }
            Intent::OldAccount(false) => {
                self.model.stage = Stage::Connect;
                self.kept.old_account = Some(false);
                self.keep();
            }
            Intent::Connect(login, Password(typed)) => {
                let typed = (!typed.is_empty()).then(|| Secret::new(typed));
                self.open(login, typed, None);
            }
            Intent::Again(login) => self.open(login, None, None),
            Intent::UseAccount(id) => self.use_account(id),
            Intent::Retry => self.retry(),
            Intent::Cancel | Intent::Change | Intent::RefuseCertificate | Intent::Leave => {
                self.leave(Stage::Connect);
            }
            Intent::TrustCertificate(shown) => self.trust(shown),
            Intent::Mute(on) => {
                self.muted = on;
                if let Some(call) = &self.call {
                    call.voice.set_muted(on);
                }
                if !on && mem::take(&mut self.kept.lost) {
                    self.keep();
                }
            }
            Intent::Deafen(on) => {
                self.deafened = on;
                if let Some(call) = &self.call {
                    call.voice.set_deafened(on);
                }
            }
            Intent::Press => {
                if let Some(call) = &self.call {
                    call.voice.press();
                    self.pressed = true;
                }
            }
            Intent::Release => self.release(),
            Intent::Join(channel) => {
                if let Some(call) = &self.call {
                    forget(&mut self.model, "channel");
                    call.voice.join_channel(channel);
                }
            }
            Intent::PushToTalk(on) => {
                self.kept.push_to_talk = on;
                if let Some(call) = &self.call {
                    // If it does not arrive we are muted, and it counts from the unmute on.
                    let (transmit, voice) = (self.transmit(), self.voice_config());
                    call.voice.set_transmit_and_voice(transmit, voice);
                }
                if !on {
                    self.choose_key(None);
                }
                self.keep();
            }
            Intent::Strictness(strictness) => {
                let before = self.kept.strictness.replace(strictness.key().to_owned());
                let (voice, by_key) = (self.voice_config(), self.kept.push_to_talk);
                let arrives = |call: &Call| by_key || call.voice.set_voice(voice);
                if self.call.as_ref().is_none_or(arrives) {
                    self.keep();
                } else {
                    // The page says what the engine has.
                    self.kept.strictness = before;
                }
            }
            Intent::SuppressNoise(on) => {
                let arrives = |call: &Call| call.voice.set_noise_suppression(on);
                // If it does not arrive, the page goes on saying what the engine has.
                if self.call.as_ref().is_none_or(arrives) {
                    self.kept.suppress_noise = on;
                    self.keep();
                }
            }
            Intent::ChooseKey(on) => {
                let asked = self.keys.asked.take();
                self.choose_key(asked.filter(|asked| on && asked.is_wanted()));
            }
            Intent::LeaveChoice => {
                self.choose_key(None);
                self.keys.choice = Choice::Unchanged(Unchosen::FocusLost);
            }
            Intent::RemoveKey => {
                (self.keys.key, self.kept.key) = (None, None);
                self.choose_key(None);
                self.keep();
            }
            Intent::TryKey => self.set_key(),
            Intent::Microphone(id) => {
                let side = &self.sound.devices.microphones;
                let chosen = chosen(id, side, self.kept.microphone.clone());
                let is_headset = |device: &KeptDevice| {
                    side.is_bluetooth(&device.id) && !self.kept.headsets.contains(&device.id)
                };
                // The other microphone would stop at once, so nobody would hear the user until the
                // answer. The call asks too, for whatever this does not know.
                if self.call.is_some() && chosen.as_ref().is_some_and(is_headset) {
                    self.sound.asked = chosen;
                } else {
                    self.use_microphone(chosen);
                }
            }
            Intent::Loudspeaker(id) => {
                let side = &self.sound.devices.loudspeakers;
                let chosen = chosen(id, side, self.kept.loudspeaker.take());
                if let Some(call) = &self.call {
                    call.voice
                        .set_loudspeaker(sound::selection(chosen.as_ref()));
                }
                self.kept.loudspeaker = chosen;
                self.keep();
            }
            Intent::UseHeadset(id) => {
                if let Some(call) = &self.call {
                    call.voice.allow_bluetooth(DeviceId(id.clone()));
                }
                self.kept.headsets.agree(id.clone());
                match self.sound.asked.take() {
                    Some(asked) if asked.id == id => self.use_microphone(Some(asked)),
                    asked => {
                        self.sound.asked = asked;
                        self.keep();
                    }
                }
            }
            Intent::Level {
                session,
                hash,
                level,
            } => self.set_level(session, hash, level),
            Intent::ShowLevel(on) => {
                self.sound.watched = on;
                // The list on the screen can be old.
                self.sound.listed = self.sound.listed.filter(|_| !on);
            }
            Intent::Update => {
                let in_call = self.is_in_call();
                if let Some(updates) = &mut self.updates {
                    updates.fetch(in_call);
                }
            }
            Intent::Restart => {
                let in_call = self.is_in_call();
                if let Some(updates) = &mut self.updates {
                    updates.restart(in_call);
                }
            }
            Intent::LookForUpdates(on) => {
                self.kept.no_update_check = !on;
                self.keep();
            }
            Intent::Close(seen) => {
                let here = self.model.other_notices.contains(&seen);
                if let (Notice::Update(news), Some(updates), true) =
                    (&seen, &mut self.updates, here)
                {
                    updates.close(news);
                }
                self.model.other_notices.retain(|notice| *notice != seen);
            }
        }
    }

    fn release(&mut self) {
        self.pressed = false;
        if let Some(call) = &self.call {
            call.voice.release();
        }
    }

    fn use_microphone(&mut self, chosen: Option<KeptDevice>) {
        self.sound.asked = None;
        if let Some(call) = &self.call {
            call.voice.set_microphone(sound::selection(chosen.as_ref()));
        }
        self.kept.microphone = chosen;
        self.keep();
    }

    /// Only for the person that the user saw: the server can have given the session to somebody else.
    fn set_level(&mut self, session: u32, hash: Option<UserHash>, level: Level) {
        // Who is there now, and not in the round before.
        let more = self.read_events(Instant::now());
        let known = |user: &User| user.hash == hash;
        if more
            || self.model.stage != Stage::Online
            || session == self.model.me
            || !self.model.users.get(&session).is_some_and(known)
        {
            return;
        }
        let level = sound::from_percent(sound::percent(level), level.muted);
        if let Some(call) = &mut self.call {
            call.line.want(session, level);
        }
        if let Some(hash) = hash {
            self.kept.people.remember(hash, level);
            self.keep();
        }
    }

    fn retry(&mut self) {
        match (&mut self.model.stage, &mut self.call) {
            (Stage::Reconnecting(..), Some(call)) => {
                call.line.retry_at = None;
                call.voice.connect();
            }
            _ => {
                if let Some(login) = self.login.clone() {
                    self.open(login, None, None);
                }
            }
        }
    }

    /// Only for an account that the page shows.
    fn use_account(&mut self, id: String) {
        let Stage::Account { accounts, .. } = &self.model.stage else {
            return;
        };
        if accounts.iter().any(|account| account.id == id)
            && let Some(login) = self.login.clone()
        {
            let typed = self.typed.take();
            self.open(login, typed, Some(id));
        }
    }

    /// Only for the certificate that the user looked at.
    fn trust(&mut self, shown: Fingerprint) {
        let Stage::Certificate { server, new, .. } = &self.model.stage else {
            return;
        };
        if *new == shown {
            let server = server.clone();
            self.attempt += 1;
            self.files.send(Job::Trust {
                attempt: self.attempt,
                server: server.clone(),
                certificate: shown,
            });
            self.model.stage = Stage::Connecting(server);
        }
    }
}

impl Keys {
    /// What the call should listen to.
    fn wanted(&self) -> Option<Key> {
        self.key.filter(|_| self.choice != Choice::Waiting)
    }
}

/// What the engine gets for a choice. With a key it is always the usual one: there it only finds the end of
/// the last word after the key goes up.
fn voice_config(strictness: Strictness, by_key: bool) -> VoiceConfig {
    let usual = VoiceConfig::default();
    let above_noise = match strictness {
        _ if by_key => usual.above_noise,
        Strictness::Low => 0.0,
        Strictness::Normal => usual.above_noise,
        Strictness::High => 7.0,
    };
    VoiceConfig {
        above_noise,
        ..usual
    }
}

/// The device with this id, or none for the default. One that is not connected keeps its name.
fn chosen(id: String, side: &Side, before: Option<KeptDevice>) -> Option<KeptDevice> {
    if id.is_empty() {
        return None;
    }
    let before = before.filter(|device| device.id == id);
    let name = side.name(&DeviceId(id.clone())).map(str::to_owned);
    let name = name.or(before.map(|device| device.name));
    Some(KeptDevice {
        name: name.unwrap_or_else(|| id.clone()),
        id,
    })
}

/// Puts an event of the client into the model.
fn apply(
    model: &mut Model,
    line: &mut Line,
    server: Option<&ServerAddress>,
    event: Event,
    now: Instant,
) -> Option<Follow> {
    let online = model.stage == Stage::Online;
    let refused = mem::take(&mut line.refused);
    match event {
        Event::Connecting => line.retry_at = None,
        Event::CertificatePinned(certificate) => {
            tell(model, Notice::FirstVisit);
            return Some(Follow::Pin(certificate));
        }
        Event::User { session, mut user } => {
            cut(&mut user.name);
            if !online {
                line.users.insert(session, user);
                return None;
            }
            model.users.insert(session, user);
            return Some(Follow::Person(session));
        }
        Event::UserLeft(session) => {
            let users = if online {
                &mut model.users
            } else {
                &mut line.users
            };
            users.remove(&session);
            line.levels.remove(&session);
        }
        Event::Channel { id, mut channel } => {
            cut(&mut channel.name);
            let channels = if online {
                &mut model.channels
            } else {
                &mut line.channels
            };
            let is_new = channels.insert(id, channel).is_none();
            if online && is_new {
                Arc::make_mut(&mut model.chat).replace(&BTreeSet::from([id]));
            }
        }
        Event::ChannelRemoved(id) => {
            let channels = if online {
                &mut model.channels
            } else {
                &mut line.channels
            };
            channels.remove(&id);
            if online {
                Arc::make_mut(&mut model.chat).retain(|channel| channel != id);
            }
        }
        Event::Online { session } => {
            model.users = mem::take(&mut line.users);
            let before = mem::replace(&mut model.channels, mem::take(&mut line.channels));
            let channels = &model.channels;
            let chat = Arc::make_mut(&mut model.chat);
            chat.retain(|channel| channels.contains_key(&channel));
            chat.replace(&chat::others(&before, channels));
            line.forget_levels();
            model.me = session;
            model.server = server_name(model, server);
            model.stage = Stage::Online;
            // It starts there, and the client only tells when that changes.
            line.tunnel = Some(now);
            line.was_online = true;
            return Some(Follow::Arrived);
        }
        Event::Offline {
            reason,
            error,
            retry_at,
        } => {
            line.users.clear();
            line.channels.clear();
            line.forget_levels();
            line.tunnel = None;
            return offline(model, line, server, Offline { reason, error }, retry_at);
        }
        Event::VoiceBlocked(blocked) => line.blocked = blocked,
        Event::Route(Route::Tunnel) => {
            line.tunnel.get_or_insert(now);
        }
        Event::Route(Route::Udp) => line.tunnel = None,
        Event::Welcome(text) => return Some(Follow::Welcome(text)),
        Event::BandwidthLimit(_) | Event::Copies(_) => {}
        Event::TextSent(id) => Arc::make_mut(&mut model.chat).answer(id, Sending::Sent),
        Event::TextNotSent { id, error } => {
            Arc::make_mut(&mut model.chat).answer(id, Sending::Failed(error));
        }
        Event::PermissionDenied {
            kind,
            permission,
            channel,
            reason,
        } => {
            line.refused = true;
            let enter = permission == Some(ENTER);
            let text = refusal(model, kind, enter, channel, reason.as_deref());
            tell(model, Notice::Channel(text));
        }
        // The refusal just before this one says why.
        Event::JoinFailed {
            error: JoinError::Denied,
            ..
        } if refused => {}
        Event::JoinFailed { channel, error } => {
            let name = words::start(&model.channel_name(channel), 100);
            let text = match error {
                JoinError::UnknownChannel => "This channel is gone".into(),
                JoinError::Denied => format!("You may not enter {name}"),
                JoinError::NoAnswer => {
                    format!("The server did not answer when you wanted to enter {name}")
                }
            };
            tell(model, Notice::Channel(text));
        }
    }
    None
}

fn offline(
    model: &mut Model,
    line: &mut Line,
    server: Option<&ServerAddress>,
    offline: Offline,
    retry_at: Option<Time>,
) -> Option<Follow> {
    line.retry_at = retry_at;
    match (&offline.reason, server) {
        // Whoever asked for it changed the page already.
        (OfflineReason::Requested, _) => None,
        (
            OfflineReason::CertificateChanged {
                expected,
                presented,
            },
            Some(server),
        ) => {
            let stage = Stage::Certificate {
                server: server.clone(),
                old: *expected,
                new: *presented,
            };
            clear(model, stage);
            // The answer can take long, and nobody has to have an open microphone meanwhile.
            Some(Follow::Drop)
        }
        _ if line.was_online && retry_at.is_some() => {
            model.stage = Stage::Reconnecting(offline, 0);
            None
        }
        _ if line.was_online => {
            clear(model, Stage::Ended(offline));
            Some(Follow::Drop)
        }
        // The client may try again, for example with a full server. Nobody waits for that on this
        // page, and a connection out of nothing would be a surprise.
        _ => {
            clear(model, Stage::Failed(offline));
            Some(Follow::Drop)
        }
    }
}

/// Nothing stays of a connection that is gone, except what is about this computer.
fn clear(model: &mut Model, stage: Stage) {
    let mut old = mem::take(model);
    old.other_notices
        .retain(|notice| matches!(notice, Notice::Storage(_)));
    *model = Model {
        stage,
        recent: old.recent,
        settings: old.settings,
        other_notices: old.other_notices,
        ..Model::default()
    };
}

/// There is one message of each kind.
fn tell(model: &mut Model, notice: Notice) {
    if !model.other_notices.contains(&notice) {
        forget(model, notice.kind());
        model.other_notices.push(notice);
    }
}

/// Tells it as long as it is so.
fn set(model: &mut Model, kind: &str, notice: Option<Notice>) {
    match notice {
        Some(notice) => tell(model, notice),
        None => forget(model, kind),
    }
}

fn forget(model: &mut Model, kind: &str) {
    model.other_notices.retain(|notice| notice.kind() != kind);
}

fn cut(name: &mut String) {
    if let Some((end, _)) = name.char_indices().nth(LONGEST_NAME) {
        name.truncate(end);
        name.shrink_to_fit();
    }
}

/// Most servers call their root channel after themselves.
fn server_name(model: &Model, server: Option<&ServerAddress>) -> String {
    let root = model.channels.get(&ROOT_CHANNEL);
    let name = root.map(|root| words::clean(&root.name));
    name.filter(|name| !name.is_empty() && name != "Root")
        .or_else(|| server.map(words::shown))
        .unwrap_or_default()
}

fn refusal(
    model: &Model,
    kind: DenyType,
    enter: bool,
    channel: Option<u32>,
    reason: Option<&str>,
) -> String {
    let name = channel.map(|id| words::start(&model.channel_name(id), 100));
    let text = match (kind, name) {
        (DenyType::ChannelFull, Some(name)) => format!("{name} is full"),
        (DenyType::ChannelFull, None) => "This channel is full".into(),
        (DenyType::Permission, Some(name)) if enter => format!("You may not enter {name}"),
        (DenyType::Permission, Some(name)) => format!("You are not allowed to do that in {name}"),
        (DenyType::MissingCertificate, _) => "The server asks for a certificate for that".into(),
        _ => "The server does not allow that".into(),
    };
    let reason = reason.map(words::clean).filter(|text| !text.is_empty());
    match reason {
        Some(reason) => format!("{text}. The server says: \"{reason}\""),
        None => text,
    }
}

/// Rounded up, so that 0 means now.
fn seconds_until(time: Time, clock: &Clock) -> u64 {
    let left = time.saturating_sub(clock.now());
    left.as_millis().div_ceil(1000).try_into().unwrap_or(0)
}

/// Whether this address can only be this computer.
fn is_here(server: &ServerAddress) -> bool {
    server.host == "localhost"
        || server
            .host
            .parse()
            .is_ok_and(|address: IpAddr| address.is_loopback())
}

#[cfg(test)]
#[path = "worker/tests.rs"]
pub(crate) mod tests;
