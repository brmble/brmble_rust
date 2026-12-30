//! The sound of the program: complete calls on both sides, all on imagined devices.

use std::io::{self, Write as _};
use std::net::TcpListener;

use brmble_client::call::{Call, Connection, Failure};
use brmble_client::{Credentials, Identity};
use brmble_testkit::path::{Person, Stage as Room};

use super::hang::SENDS;
use super::*;
use crate::notice::Trouble;

/// Syllables of a voice that goes up and down. Four seconds that can be repeated.
fn speech() -> Vec<f32> {
    use std::f64::consts::TAU;
    let sample = |index: u32| {
        let time = f64::from(index) / 48_000.;
        let phase = 130. * time - 8. * (TAU * 0.5 * time).cos();
        let wave = |n: u32| (TAU * phase * f64::from(n)).sin() / f64::from(n);
        let loud = (TAU * 2.5 * time).sin().max(0.).sqrt();
        (0.12 * loud * (1..12).map(wave).sum::<f64>()) as f32 + quiet(time)
    };
    (0..4 * 48_000).map(sample).collect()
}

/// The noise of a room that gets a bit louder for a moment, each 0.8 seconds.
fn bursts() -> Vec<f32> {
    let mut random = 1_u32;
    let sample = |index: u32| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        let noise = (f64::from(random) / f64::from(u32::MAX) - 0.5) as f32;
        let is_loud = index % 38_400 < 9_600;
        0.002 * noise * if is_loud { LOUDER } else { 1. }
    };
    (0..5 * 38_400).map(sample).collect()
}

/// Enough for the lowest value and not for the others.
const LOUDER: f32 = 2.5;

impl Desk {
    /// The user speaks from now on.
    pub(super) fn speak(&self) {
        self.say(speech());
    }

    fn say(&self, sound: Vec<f32>) {
        let begin = self.fake.now().as_secs_f64();
        let heard = self.heard.clone();
        self.fake.set_room(&self.microphone, move |time| {
            let place = ((time - begin) * 48_000.).max(0.) as usize;
            let sample = sound[place % sound.len()];
            let mut heard = heard.lock().unwrap();
            *heard = (heard.0.max(sample.abs()), heard.1 + 1, time);
            sample
        });
    }

    /// Whether the loudspeaker played something since the last time.
    fn hears(&self) -> bool {
        let heard = self.fake.take_heard(&self.loudspeaker);
        let mut samples = heard.iter().flat_map(|played| &played.samples);
        samples.any(|sample| sample.abs() > 1e-3)
    }
}

impl Program {
    pub(super) fn on(desk: &Arc<Desk>, data: &Folder) -> Self {
        Self::at(desk, data, None, false, Arc::new(Hidden))
    }

    pub(super) fn wait_for_voice(&mut self, state: VoiceState) -> Arc<Model> {
        let what = format!("{state:?}");
        self.wait(&what, |model| {
            model.voice_state(true) == Some(state.clone())
        })
    }

    /// Goes to the server, and waits until the microphone works.
    pub(super) fn enter(&mut self, server: &FakeServer) -> Arc<Model> {
        self.connect(&place(server.address()), "");
        self.wait_for(Stage::Online);
        self.wait_for_voice(VoiceState::Ready)
    }
}

/// Somebody else with a complete call.
pub(super) struct Friend {
    person: Person,
    _room: Room,
}

impl Friend {
    pub(super) fn enter(server: &FakeServer, name: &str, identity: &Identity) -> Self {
        let client = ClientConfig {
            server: place(server.address()),
            identity: identity.clone(),
            credentials: Credentials {
                username: name.into(),
                password: None,
                tokens: vec![],
            },
            certificate: None,
            release: "Brmble test".into(),
            voice: VoiceSettings {
                self_mute: false,
                self_deaf: false,
                transmit_mode: TransmitMode::VoiceActivity,
                channel: None,
            },
        };
        let mut config = CallConfig::default();
        config.capture.transmit = Transmit::Continuous;
        let room = Room::new().unwrap();
        let person = room.enter(client, config, Spec::default(), Spec::default());
        Self {
            person: person.unwrap(),
            _room: room,
        }
    }

    fn call(&self) -> &Call {
        &self.person.call
    }
}

/// Somebody who speaks all the time in a call with push to talk. The test puts a window before it, so
/// this is only there where the window is.
#[cfg(windows)]
pub(crate) struct Speaker {
    server: FakeServer,
    relay: Relay,
    _ben: Friend,
    desk: Arc<Desk>,
    worker: Worker,
    _changes: Receiver<()>,
    _data: Folder,
}

#[cfg(windows)]
impl Speaker {
    pub(crate) fn new() -> (Front, Self) {
        let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
        let relay = Relay::start(server.address()).unwrap();
        let ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
        let desk = Desk::new();
        let mut program = Program::on(&desk, &data);
        program.connect(&place(relay.address()), "");
        program.wait_for_voice(VoiceState::Ready);
        program.send(Intent::PushToTalk(true));
        program.wait_for_voice(VoiceState::HoldKey(None));
        desk.say(speech());
        let speaker = Self {
            server,
            relay,
            _ben: ben,
            desk,
            worker: program.worker,
            _changes: program._changes,
            _data: data,
        };
        (program.front, speaker)
    }

    pub(crate) fn session(&self) -> u32 {
        self.server.session_of("Rook").unwrap()
    }

    /// The voice of this connection that the server got, with the end of each utterance.
    pub(crate) fn sent(&self) -> Vec<bool> {
        voice(&self.server, self.session())
    }

    /// Whether our voice came over UDP. Right after connecting it goes through TCP.
    pub(crate) fn is_over_udp(&self) -> bool {
        let me = self.session();
        let is_ours = |seen: &Seen| matches!(seen, Seen::Voice { speaker, route: Route::Udp, .. } if *speaker == me);
        self.server.count(is_ours) > 0
    }

    pub(crate) fn computer(&self) -> Arc<hang::Computer> {
        self.desk.computer.clone()
    }

    pub(crate) fn keyboard(&self) -> Imagined {
        self.desk.keyboard.clone()
    }

    pub(crate) fn is_recording(&self) -> bool {
        self.desk.fake.is_open(&self.desk.microphone)
    }

    /// The connection breaks, and then the server has another certificate.
    pub(crate) fn change_certificate(&self) {
        self.server.set_certificate(ServerCertificate::create());
        self.relay.cut();
    }

    pub(crate) fn certificate(&self) -> Fingerprint {
        self.server.certificate().fingerprint()
    }

    /// The voice of this connection after `start`, and how long after it each time.
    pub(crate) fn sent_since(&self, start: Instant) -> Vec<(Duration, bool)> {
        voice_since(&self.server, self.session(), start)
    }

    /// The window of this connection is gone since `closed`, and so the program ends.
    pub(crate) fn finish(self, me: u32, closed: Instant) {
        self.worker.finish();
        assert!(!self.desk.fake.is_open(&self.desk.microphone));
        wait_until("the end", || {
            self.server.count(|seen| *seen == Seen::Left(me)) == 1
        });
        assert_ends_at_once(&self.desk, &self.server, me, closed);
    }
}

pub(super) fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < SOON, "not in time: {what}");
        thread::sleep(Duration::from_millis(1));
    }
}

/// Voice of this user that the server got, with the end of each utterance.
pub(super) fn voice(server: &FakeServer, me: u32) -> Vec<bool> {
    let seen = server.seen().into_iter();
    seen.filter_map(|(_, seen)| match seen {
        Seen::Voice { speaker, last, .. } if speaker == me => Some(last),
        _ => None,
    })
    .collect()
}

/// The voice that the server got after `start`, and how long after it each time. Also what came after the
/// user had left.
fn voice_since(server: &FakeServer, me: u32, start: Instant) -> Vec<(Duration, bool)> {
    let seen = server.seen().into_iter();
    seen.filter_map(|(at, seen)| match seen {
        Seen::Voice { speaker, last, .. } | Seen::TooLate { speaker, last, .. }
            if speaker == me && at > start =>
        {
            Some((at - start, last))
        }
        _ => None,
    })
    .collect()
}

/// All voice of this user that the server got, for a message: how many ms after `moment`, whether an
/// utterance ended with it, and whether the user had left by then.
fn times_around(server: &FakeServer, me: u32, moment: Instant) -> String {
    let ms = |time: Duration| time.as_secs_f64() * 1000.0;
    let seen = server.seen().into_iter();
    let times = seen.filter_map(|(at, seen)| {
        let (last, late) = match seen {
            Seen::Voice { speaker, last, .. } if speaker == me => (last, ""),
            Seen::TooLate { speaker, last, .. } if speaker == me => (last, " after leaving"),
            _ => return None,
        };
        let after = at.saturating_duration_since(moment);
        let before = moment.saturating_duration_since(at);
        let end = if last { " end" } else { "" };
        Some(format!("{:.1}{end}{late}", ms(after) - ms(before)))
    });
    times.collect::<Vec<_>>().join(", ")
}

/// The number of the last thing that this user said, and whether it is an end. The numbers count here and
/// not the order in which the packets came: UDP can overtake older voice that still waits for TCP, and the
/// goodbye over TCP can overtake UDP.
fn last_said(server: &FakeServer, me: u32) -> Option<(u64, bool)> {
    let seen = server.seen().into_iter();
    let said = seen.filter_map(|(_, seen)| match seen {
        Seen::Voice {
            speaker,
            sequence,
            last,
            ..
        }
        | Seen::TooLate {
            speaker,
            sequence,
            last,
        } if speaker == me => Some((sequence, last)),
        _ => None,
    });
    said.max()
}

/// What this user said last is an end. It can also be from before `stopped`, if the microphone gave nothing
/// just then.
///
/// Only a call that says that it closed our voice without an answer of the thread that sends may miss it.
/// That the thread or the computer was late is no excuse. This is about the end alone: how long voice may
/// still leave is demanded by [`assert_ends_at_once`], always.
#[track_caller]
fn assert_clean_end(desk: &Desk, server: &FakeServer, me: u32, stopped: Instant) {
    if last_said(server, me).is_some_and(|(_, last)| last) {
        return;
    }
    let times = times_around(server, me, stopped);
    assert!(desk.unanswered.load(Relaxed), "no clean end: {times}");
    // Also if the test passes: `eprintln!` would be silent then.
    let name = thread::current().name().unwrap_or_default().to_owned();
    let _ = writeln!(io::stderr(), "{name}: excused, no clean end: {times}");
}

/// The user asked for a mute or closed the program at `stopped` and goes on speaking. Almost nothing of
/// that leaves.
#[track_caller]
fn assert_ends_at_once(desk: &Desk, server: &FakeServer, me: u32, stopped: Instant) {
    // Whatever still comes would be here by now.
    thread::sleep(Duration::from_millis(500));
    let late = voice_since(server, me, stopped);
    let (time, _) = late.last().copied().unwrap_or_default();
    assert!(time < Duration::from_millis(500), "{late:?}");
    assert!(late.len() <= 25, "{late:?}");
    assert_clean_end(desk, server, me, stopped);
}

/// Nothing arrives any more, although somebody speaks. What left just before is still on its way.
#[track_caller]
pub(super) fn assert_silent(server: &FakeServer, me: u32) {
    let start = Instant::now();
    thread::sleep(Duration::from_millis(50));
    let before = voice(server, me);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        voice(server, me).len(),
        before.len(),
        "still sending, in ms since this looks: {}",
        times_around(server, me, start)
    );
}

fn has(model: &Model, kind: &str) -> bool {
    let mut notices = model.other_notices.iter();
    notices.any(|notice| notice.kind() == kind)
}

#[test]
fn after_you_are_muted_nothing_arrives() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
    ben.call().set_muted(true);
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let model = program.enter(&server);
    let me = model.me;
    assert_eq!(model.microphone.as_deref(), Some("Desk microphone"));
    assert!(voice(&server, me).is_empty(), "a quiet room");

    desk.say(speech());
    let model = program.wait_for_voice(VoiceState::Sending);
    assert_eq!(model.person(me, true).text(), "Speaking");
    wait_until("Ben hears it", || !ben.call().talking().is_empty());

    let mut before = None;
    for (intent, state) in [
        (Intent::Mute(true), VoiceState::Muted),
        (Intent::Deafen(true), VoiceState::Deafened),
    ] {
        // The end of the utterance before this one must not count for this one.
        wait_until("something new", || {
            last_said(&server, me).is_some_and(|(number, last)| !last && Some(number) > before)
        });
        let start = Instant::now();
        program.send(intent.clone());
        let model = program.wait_for_voice(state);
        assert!(model.voice.as_ref().unwrap().silent);
        assert_silent(&server, me);
        assert_ends_at_once(&desk, &server, me, start);
        before = last_said(&server, me).map(|(number, _)| number);
        program.send(match intent {
            Intent::Mute(_) => Intent::Mute(false),
            _ => Intent::Deafen(false),
        });
        program.wait_for_voice(VoiceState::Sending);
    }
    program.close();
}

/// The mute is complete without this thread, but what it said last is that we are sending. Nobody may
/// read that and think that the mute did not work.
#[test]
fn a_mute_is_shown_although_the_thread_that_sends_hangs() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
    ben.call().set_muted(true);
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let me = program.enter(&server).me;
    desk.say(speech());
    for (on, off, state) in [
        (Intent::Mute(true), Intent::Mute(false), VoiceState::Muted),
        (
            Intent::Deafen(true),
            Intent::Deafen(false),
            VoiceState::Deafened,
        ),
    ] {
        let start = Instant::now();
        let mut is_old = false;
        // If it hangs between two words there is nothing old to see. Then once more.
        while !is_old {
            assert!(start.elapsed() < SOON, "it never hung during a word");
            program.wait_for_voice(VoiceState::Sending);
            let hang = desk.computer.hang(SENDS);
            hang.wait();
            program.send(on.clone());
            let model = program.wait_for_voice(state.clone());
            is_old = model.voice.as_ref().unwrap().sending;
            assert_ne!(model.person(me, true).text(), "Speaking");
            assert_silent(&server, me);
            let before = voice(&server, me).len();
            assert_eq!(program.model().voice_state(true), Some(state.clone()));

            // It goes on in the middle of what it did, and nothing of that leaves.
            drop(hang);
            program.wait("newer meter", |model| {
                !model.voice.as_ref().unwrap().sending
            });
            assert_silent(&server, me);
            assert_eq!(voice(&server, me).len(), before, "it left after the mute");
            assert_eq!(program.model().voice_state(true), Some(state.clone()));
            program.send(off.clone());
        }
    }
    program.wait_for_voice(VoiceState::Sending);
    program.close();
}

#[test]
fn whoever_speaks_is_shown_and_heard() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    program.enter(&server);
    let id = server.session_of("Ben").unwrap();
    ben.person.say(speech(), true);
    let model = program.wait("Ben", |model| model.talking.contains(&id));
    assert_eq!(model.person(id, true).text(), "Speaking");
    wait_until("a sound", || desk.hears());
    ben.call().set_muted(true);
    program.wait("the end", |model| model.talking.is_empty());
    program.close();
}

/// A disk that hangs while it saves the password.
struct Hangs(Mutex<()>);
impl Protector for Hangs {
    fn protect(&self, plain: &[u8], purpose: &[u8]) -> Result<Vec<u8>, String> {
        let is_password = plain.ends_with(PASSWORD.as_bytes());
        let _turn = is_password.then(|| self.0.lock().unwrap());
        Hidden.protect(plain, purpose)
    }

    fn unprotect(&self, hidden: &[u8], purpose: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        Hidden.unprotect(hidden, purpose)
    }
}

/// The window is gone, and nobody can mute or let go of a button any more.
#[test]
fn nobody_is_heard_after_the_window_is_closed() {
    let (data, server) = (Folder::new(), FakeServer::start(PASSWORD).unwrap());
    // Then voice goes through TCP, where the end of an utterance can wait for its turn. The test with the
    // window has UDP.
    server.block_udp(true);
    let desk = Desk::new();
    let disk = Arc::new(Hangs(Mutex::new(())));
    let hanging = disk.0.lock().unwrap();
    let mut program = Program::at(&desk, &data, None, false, disk.clone());
    program.connect(&place(server.address()), PASSWORD);
    let me = program.wait_for(Stage::Online).me;
    program.send(Intent::PushToTalk(true));
    program.wait_for_voice(VoiceState::HoldKey(None));
    desk.say(speech());
    program.send(Intent::Press);
    program.wait_for_voice(VoiceState::Sending);
    program.wait("voice", |_| !voice(&server, me).is_empty());
    let Program { front, worker, .. } = program;
    let closed = Instant::now();
    drop(front);
    wait_until("the end", || {
        server.count(|seen| *seen == Seen::Left(me)) == 1
    });
    wait_until("nobody records", || !desk.fake.is_open(&desk.microphone));
    let took = closed.elapsed();
    assert_ends_at_once(&desk, &server, me, closed);
    assert!(took < Duration::from_secs(2), "{took:?}");

    // All of that did not wait for the disk.
    assert!(!worker.thread.is_finished());
    drop(hanging);
    worker.finish();
    assert!(!desk.fake.is_open(&desk.microphone));
    assert!(!desk.fake.is_open(&desk.loudspeaker));
}

/// Windows waits for nothing after this, and it does not wait for a disk that hangs either.
#[test]
fn the_call_ends_with_the_session_while_the_window_is_there() {
    let (data, server) = (Folder::new(), FakeServer::start(PASSWORD).unwrap());
    let desk = Desk::new();
    let disk = Arc::new(Hangs(Mutex::new(())));
    let hanging = disk.0.lock().unwrap();
    let mut program = Program::at(&desk, &data, None, false, disk.clone());
    program.connect(&place(server.address()), PASSWORD);
    let me = program.wait_for(Stage::Online).me;
    program.send(Intent::PushToTalk(true));
    program.wait_for_voice(VoiceState::HoldKey(None));
    desk.say(speech());
    program.send(Intent::Press);
    program.wait_for_voice(VoiceState::Sending);
    program.wait("voice", |_| !voice(&server, me).is_empty());
    let Program { front, worker, .. } = program;
    let ends = Instant::now();
    worker.finish_with_session();
    let took = ends.elapsed();
    assert!(took < Duration::from_secs(4), "Windows waits 5 s: {took:?}");
    assert!(!desk.fake.is_open(&desk.microphone));
    assert!(!desk.fake.is_open(&desk.loudspeaker));
    wait_until("the end", || {
        server.count(|seen| *seen == Seen::Left(me)) == 1
    });
    assert_ends_at_once(&desk, &server, me, ends);
    drop((front, hanging));
}

/// Whoever chose the talk button is not on the air because of a file. The settings that say so are
/// lost, so nobody hears anything until the user wants that.
#[test]
fn without_the_old_settings_the_program_starts_muted() {
    let settings = json!({"push_to_talk": true}).to_string();
    type Loss = fn(&Path, &str);
    let losses: [(&str, Loss); 3] = [
        ("damaged", |path, settings| {
            fs::write(path, &settings[..settings.len() - 1]).unwrap();
        }),
        // It was put aside, and the program ended before it saved anything.
        ("damaged", |path, settings| {
            fs::write(path.with_extension("damaged.json"), settings).unwrap();
        }),
        // A folder in the place of the file.
        ("cannot be read", |path, _| fs::create_dir(path).unwrap()),
    ];
    for (word, lose) in losses {
        let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
        let _ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
        lose(&data.0.join("settings.json"), &settings);
        let desk = Desk::new();
        desk.say(speech());
        let mut program = Program::on(&desk, &data);
        let model = program.wait("message", |model| storage(model).is_some());
        let text = storage(&model).unwrap();
        assert!(text.contains(word), "{text}");
        assert!(text.contains("You are muted"), "{text}");
        program.connect(&place(server.address()), "");
        program.wait_for(Stage::Online);
        let me = program.wait_for_voice(VoiceState::Muted).me;
        assert_silent(&server, me);
        assert!(voice(&server, me).is_empty(), "{word}");
        program.wait("mute on the server", |model| model.users[&me].self_mute);

        program.send(Intent::Mute(false));
        program.wait_for_voice(VoiceState::Sending);
        wait_until("voice", || !voice(&server, me).is_empty());
        program.close();
    }
}

/// The new settings do not say how the user wants to talk either, until the user unmutes.
#[test]
fn it_stays_muted_over_a_new_start_until_the_user_unmutes() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let _ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
    fs::write(data.0.join("settings.json"), "damaged").unwrap();
    let desk = Desk::new();
    desk.say(speech());
    let mut program = Program::on(&desk, &data);
    program.wait("message", |model| storage(model).is_some());
    program.send(Intent::RemoveKey);
    // A window that closes goes before what still waits, and this is what `settle` waits for.
    program.send(Intent::Mute(true));
    program.settle();
    program.close();

    let mut program = Program::on(&desk, &data);
    program.connect(&place(server.address()), "");
    let model = program.wait_for_voice(VoiceState::Muted);
    assert_eq!(storage(&model), None);
    assert_silent(&server, model.me);
    program.send(Intent::Mute(false));
    program.wait_for_voice(VoiceState::Sending);
    program.close();

    let mut program = Program::on(&desk, &data);
    program.connect(&place(server.address()), "");
    program.wait_for_voice(VoiceState::Sending);
    program.close();
}

#[test]
fn the_talk_button_sends_only_while_it_is_down() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let _ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let me = program.enter(&server).me;
    program.send(Intent::PushToTalk(true));
    let model = program.wait_for_voice(VoiceState::HoldKey(None));
    assert_eq!(model.settings.talk, Talk::Key(None));
    desk.say(speech());
    assert_silent(&server, me);
    assert!(voice(&server, me).is_empty());
    for _ in 0..2 {
        program.send(Intent::Press);
        program.wait_for_voice(VoiceState::Sending);
        program.send(Intent::Release);
        program.wait_for_voice(VoiceState::HoldKey(None));
        assert_silent(&server, me);
    }

    // The next call starts with the choice of the user.
    program.close();
    let mut program = Program::on(&desk, &data);
    program.connect(&place(server.address()), "");
    let model = program.wait_for_voice(VoiceState::HoldKey(None));
    assert_eq!(voice(&server, model.me).len(), 0);
    program.send(Intent::PushToTalk(false));
    program.wait_for_voice(VoiceState::Sending);
    program.close();
}

/// The worker without its thread.
fn by_hand(desk: &Desk, data: &Folder) -> State {
    let folders = Folders {
        data: data.0.clone(),
        old: None,
    };
    let place_of_files = folders.claim(Duration::ZERO).unwrap();
    let files = Files::start(place_of_files, Arc::new(Hidden)).unwrap();
    let backend = desk.fake.clone();
    let lister = Lister::start(move || Devices::list(&*backend)).unwrap();
    State::new(files, desk.computer.clone(), lister, false)
}

/// The user let go before the worker got to the press, and the message about that is still on its way.
/// A message that arrived would have taken the place of the press. This makes the worker by hand, so
/// that all of that is so before it looks.
#[test]
fn a_press_that_is_over_sends_nothing() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let _ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
    let desk = Desk::new();
    desk.say(speech());
    let mut state = by_hand(&desk, &data);
    let pass_until = |state: &mut State, what: &str, done: fn(&Model) -> bool| {
        wait_until(what, || {
            state.pass(Instant::now());
            done(&state.model)
        });
    };
    pass_until(&mut state, "settings", |model| {
        model.stage == Stage::Connect
    });
    state.handle(Intent::PushToTalk(true));
    let login = login(&place(server.address()), "Rook");
    state.handle(Intent::Connect(login, Password(String::new())));
    pass_until(&mut state, "the call", |model| {
        model.voice_state(true) == Some(VoiceState::HoldKey(None))
    });
    let me = state.model.me;
    // A press also sends a bit of what was recorded before it, so there has to be something.
    let start = Instant::now();
    wait_until("some sound", || {
        state.pass(Instant::now());
        start.elapsed() > Duration::from_millis(300)
    });

    let (mut front, back, _changes) = link(state.model.clone(), Instant::now());
    front.send(Intent::Press, Instant::now());
    front.send_too_late(Intent::Release, Instant::now());
    assert!(front.is_behind());
    assert_eq!(front.handled(), 0);
    let worker = thread::spawn(move || state.run(back));
    wait_until("an answer to the press", || front.handled() == 1);
    thread::sleep(Duration::from_secs(1));
    assert_eq!(voice(&server, me), [false; 0]);

    // The next one is heard.
    front.send(Intent::Press, Instant::now());
    wait_until("voice", || {
        front.still_held() && !voice(&server, me).is_empty()
    });
    drop(front);
    worker.join().unwrap();
}

#[test]
fn a_bluetooth_headset_opens_only_after_a_yes() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let desk = Desk::new();
    let spec = Spec {
        connection: Connection::Bluetooth,
        ..Spec::default()
    };
    let headset = desk.fake.add(Direction::Capture, "Headset", spec);
    desk.fake.set_room(&headset, quiet);
    let mut program = Program::on(&desk, &data);
    // Everything is fine until somebody switches the headset on.
    program.enter(&server);
    desk.fake.set_default(Direction::Capture, Some(&headset));
    let question = Notice::Bluetooth {
        id: headset.0.clone(),
        name: "Headset".into(),
    };
    let asked = |model: &Model| model.other_notices.contains(&question);
    let model = program.wait("question", asked);
    assert_eq!(model.voice_state(true), Some(VoiceState::Ready));
    assert_eq!(model.microphone.as_deref(), Some("Desk microphone"));

    // A new call has no other microphone. The question is the only message about it.
    program.connect(&place(server.address()), "");
    program.wait_for(Stage::Online);
    program.wait_for_voice(VoiceState::NoMicrophone);
    program.wait("question", asked);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        assert!(!has(&program.model(), "microphone"));
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(desk.fake.opened(&headset), 0);

    // Another one than the user saw.
    program.send(Intent::UseHeadset("another".into()));
    program.send(Intent::Mute(false));
    program.settle();
    assert!(asked(&program.model()));
    program.send(Intent::UseHeadset(headset.0.clone()));
    let model = program.wait_for_voice(VoiceState::Ready);
    assert!(!asked(&model));
    assert_eq!(model.microphone.as_deref(), Some("Headset"));
    program.close();

    let mut program = Program::on(&desk, &data);
    let model = program.enter(&server);
    assert_eq!(model.microphone.as_deref(), Some("Headset"));
    assert!(!has(&model, "bluetooth"), "asked only once");
    program.close();
}

/// Whoever chooses a headset goes on speaking until the answer.
#[test]
fn a_headset_that_the_user_chooses_asks_before_the_switch() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let desk = Desk::new();
    let spec = Spec {
        connection: Connection::Bluetooth,
        ..Spec::default()
    };
    let headset = desk.fake.add(Direction::Capture, "Headset", spec);
    desk.fake.set_room(&headset, quiet);
    let mut program = Program::on(&desk, &data);
    program.enter(&server);
    let listed = |model: &Model| model.settings.microphones.len() == 3;
    program.wait("the list", listed);
    let ask = |program: &mut Program| {
        program.send(Intent::Microphone(headset.0.clone()));
        program.wait("question", |model| has(model, "bluetooth"))
    };
    let ours = |model: &Model| {
        assert_eq!(model.voice_state(true), Some(VoiceState::Ready));
        assert_eq!(model.microphone.as_deref(), Some("Desk microphone"));
        assert!(model.settings.microphones[0].chosen, "not chosen yet");
    };
    ours(&ask(&mut program));
    thread::sleep(Duration::from_millis(300));
    ours(&program.model());

    // Another choice is a no.
    program.send(Intent::Microphone(String::new()));
    ours(&program.wait("no question", |model| !has(model, "bluetooth")));
    assert_eq!(desk.fake.opened(&desk.microphone), 1, "without a gap");

    // It is about this call, and nothing is remembered without an answer.
    ask(&mut program);
    program.send(Intent::Leave);
    let model = program.wait_for(Stage::Connect);
    assert!(!has(&model, "bluetooth"));
    let model = program.enter(&server);
    ours(&model);
    assert!(!has(&model, "bluetooth"));
    assert_eq!(desk.fake.opened(&headset), 0);

    ask(&mut program);
    program.send(Intent::UseHeadset(headset.0.clone()));
    let model = program.wait("the headset", |model| {
        model.microphone.as_deref() == Some("Headset")
    });
    let mut listed = model.settings.microphones.iter();
    assert!(listed.any(|device| device.id == headset.0 && device.chosen));
    assert!(!has(&model, "bluetooth"));
    program.close();
}

#[test]
fn a_device_that_does_not_work_gives_a_message() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    program.enter(&server);
    let ends = |device: &DeviceId| desk.fake.refuse(device, Some(Failure::Busy));
    let works = |device: &DeviceId| desk.fake.refuse(device, None);
    ends(&desk.microphone);
    let busy = Notice::Microphone(Trouble::InUse);
    let model = program.wait("busy", |model| model.other_notices.contains(&busy));
    assert_eq!(model.voice_state(true), Some(VoiceState::NoMicrophone));
    assert_eq!(model.microphone, None);
    works(&desk.microphone);
    program.wait_for_voice(VoiceState::Ready);
    program.wait("the end of it", |model| !has(model, "microphone"));

    ends(&desk.loudspeaker);
    let busy = Notice::Loudspeaker(Trouble::InUse);
    program.wait("busy", |model| model.other_notices.contains(&busy));
    works(&desk.loudspeaker);
    program.wait("the end of it", |model| !has(model, "loudspeaker"));

    // The one that the user chose is gone, and another one is there.
    let other = Spec::default();
    let other = desk.fake.add(Direction::Capture, "Webcam", other);
    desk.fake.set_room(&other, quiet);
    program.send(Intent::Microphone(desk.microphone.0.clone()));
    program.wait("the choice", |model| {
        let mut devices = model.settings.microphones.iter();
        devices.any(|device| device.id == desk.microphone.0 && device.chosen)
    });
    desk.fake.unplug(&desk.microphone);
    let gone = Notice::Microphone(Trouble::Gone("Desk microphone".into()));
    program.wait("gone", |model| model.other_notices.contains(&gone));
    program.send(Intent::Microphone(other.0.clone()));
    let model = program.wait_for_voice(VoiceState::Ready);
    assert_eq!(model.microphone.as_deref(), Some("Webcam"));
    program.wait("the end of it", |model| !has(model, "microphone"));
    program.close();
}

#[test]
fn without_any_device_the_call_goes_on() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let desk = Desk::new();
    for (direction, device) in [
        (Direction::Capture, &desk.microphone),
        (Direction::Playback, &desk.loudspeaker),
    ] {
        desk.fake.set_default(direction, None);
        desk.fake.unplug(device);
    }
    let mut program = Program::on(&desk, &data);
    program.connect(&place(server.address()), "");
    program.wait_for(Stage::Online);
    let wanted = [
        Notice::Microphone(Trouble::Missing),
        Notice::Loudspeaker(Trouble::Missing),
    ];
    program.wait("both messages", |model| {
        wanted
            .iter()
            .all(|notice| model.other_notices.contains(notice))
    });
    // Leaving takes the messages along: they are about the call.
    program.send(Intent::Leave);
    let model = program.wait_for(Stage::Connect);
    assert!(!has(&model, "microphone") && !has(&model, "loudspeaker"));
    program.close();
}

#[test]
fn a_microphone_that_gives_nothing_is_told() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let desk = Desk::new();
    desk.fake.set_room(&desk.microphone, |_| 0.0);
    let mut program = Program::on(&desk, &data);
    program.connect(&place(server.address()), "");
    program.wait("message", |model| has(model, "silent-microphone"));
    desk.fake.set_room(&desk.microphone, quiet);
    program.wait("the end of it", |model| !has(model, "silent-microphone"));
    program.close();
}

#[test]
fn a_volume_belongs_to_the_certificate_and_not_to_the_name() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let [ben, carl] = [(); 2].map(|()| Identity::create().unwrap());
    let quiet = Level {
        volume: 0.5,
        muted: true,
    };
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let me = program.enter(&server).me;
    let set = |program: &mut Program, session, hash: Option<UserHash>| {
        program.send(Intent::Level {
            session,
            hash,
            level: quiet,
        });
        program.send(Intent::Mute(false));
        program.settle();
    };
    let hash_of = |identity: &Identity| Some(UserHash(identity.hash()));
    let come = |program: &mut Program, name: &str, identity: &Identity| {
        let friend = Friend::enter(&server, name, identity);
        let known = |user: &User| user.name == name;
        program.wait(name, |model| model.users.values().any(known));
        (friend, server.session_of(name).unwrap())
    };
    let gone = |program: &mut Program, id: u32| {
        program.wait("the end", |model| !model.users.contains_key(&id));
    };

    let (friend, id) = come(&mut program, "Ben", &ben);
    // The user looked at somebody else, or it is about the user.
    set(&mut program, id, hash_of(&carl));
    let own = program.model().users[&me].hash;
    assert!(own.is_some());
    set(&mut program, me, own);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(program.model().levels.len(), 0);
    set(&mut program, id, hash_of(&ben));
    let model = program.wait("the level", |model| model.level(id) == quiet);
    assert_eq!(model.person(id, true).text(), "Muted by you");
    friend.person.say(speech(), true);
    wait_until("Ben speaks", || !voice(&server, id).is_empty());
    desk.hears();
    thread::sleep(Duration::from_millis(500));
    assert!(!desk.hears());
    drop(friend);
    gone(&mut program, id);

    // The same one, and the server gives the same session again.
    server.give_next(id);
    let (friend, again) = come(&mut program, "Ben", &ben);
    assert_eq!(again, id);
    program.wait("the level", |model| model.level(id) == quiet);
    drop(friend);
    gone(&mut program, id);

    // Somebody else with the same name, and even with the same session.
    server.give_next(id);
    let (friend, again) = come(&mut program, "Ben", &carl);
    assert_eq!(again, id);
    friend.person.say(speech(), true);
    wait_until("Carl is heard", || desk.hears());
    assert_eq!(program.model().level(id), Level::default());
    drop(friend);
    gone(&mut program, id);

    // And the first one with another name.
    let (friend, id) = come(&mut program, "Benny", &ben);
    program.wait("the level", |model| model.level(id) == quiet);
    program.close();

    // The program remembers it, whoever comes first.
    let mut program = Program::on(&desk, &data);
    program.enter(&server);
    program.wait("the level", |model| model.level(id) == quiet);
    let usual = Intent::Level {
        session: id,
        hash: Some(UserHash(ben.hash())),
        level: Level::default(),
    };
    program.send(usual);
    program.wait("the end of it", |model| model.levels.is_empty());
    program.close();
    drop(friend);
    let settings = fs::read_to_string(data.0.join("settings.json")).unwrap();
    assert!(!settings.contains(&UserHash(ben.hash()).to_string()));
}

#[test]
fn a_volume_that_got_lost_is_asked_again() {
    let mut line = Line::new();
    let start = Instant::now();
    let quiet = Level {
        volume: 0.5,
        muted: false,
    };
    let deaf = |_| Level::default();
    let due = |line: &mut Line, time, has: fn(u32) -> Level| {
        let people = [1, 2].into_iter();
        line.due(start + time, people, has).to_vec()
    };
    line.want(1, quiet);
    assert_eq!(due(&mut line, Duration::ZERO, deaf), [(1, quiet)]);
    assert_eq!(due(&mut line, AGAIN / 2, deaf), [], "it gets a moment");
    assert_eq!(due(&mut line, AGAIN, deaf), [(1, quiet)]);
    // A new wish does not wait for that.
    line.want(2, quiet);
    assert_eq!(due(&mut line, AGAIN, deaf), [(1, quiet), (2, quiet)]);
    let has = |_| Level {
        volume: 0.5,
        muted: false,
    };
    assert_eq!(due(&mut line, AGAIN * 3, has), [], "it has them");
    // Somebody left, and the order for that person got to the next one with this session.
    line.levels.remove(&2);
    assert_eq!(due(&mut line, AGAIN * 5, has), [(2, Level::default())]);
}

/// An order is on its way for a moment, and the engine still has what it had before.
#[test]
fn what_the_user_wanted_last_is_what_the_engine_gets() {
    let quiet = Level {
        volume: 1.0,
        muted: true,
    };
    let start = Instant::now();
    for late in [1, 3, 7] {
        for wishes in [
            vec![quiet, Level::default()],
            vec![quiet, Level::default(), quiet, Level::default(), quiet],
        ] {
            let mut line = Line::new();
            let mut engine = Level::default();
            let mut on_the_way = std::collections::VecDeque::from(vec![None; late]);
            let last = *wishes.last().unwrap();
            let mut wishes = wishes.into_iter();
            for round in 0..200 {
                if let Some(wish) = wishes.next() {
                    line.want(1, wish);
                }
                let now = start + Duration::from_millis(20) * round;
                let order = line.due(now, [1].into_iter(), |_| engine);
                on_the_way.push_back(order.first().map(|(_, level)| *level));
                engine = on_the_way.pop_front().unwrap().unwrap_or(engine);
            }
            assert_eq!(engine, last, "{late} rounds late");
        }
    }
}

#[test]
fn quick_clicks_on_a_volume_end_right() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    program.enter(&server);
    let model = program.wait("Ben", |model| model.users.len() == 2);
    let id = server.session_of("Ben").unwrap();
    let hash = model.users[&id].hash;
    ben.person.say(speech(), true);
    for _ in 0..30 {
        for muted in [true, false] {
            program.send(Intent::Level {
                session: id,
                hash,
                level: Level {
                    muted,
                    ..Level::default()
                },
            });
            program.send(Intent::Mute(false));
            program.settle();
        }
        // The first order can still be on its way, and then the level looks right for a moment.
        thread::sleep(AGAIN);
        program.wait("the last click", |model| {
            model.level(id) == Level::default()
        });
    }
    desk.hears();
    wait_until("Ben is heard", || desk.hears());
    program.close();
}

#[test]
fn the_settings_show_what_is_there_now() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    let names = |model: &Model| {
        let devices = model.settings.microphones.iter();
        devices
            .map(|device| (device.name.clone(), device.chosen, device.used))
            .collect::<Vec<_>>()
    };
    let default = String::from("Default of Windows (Desk microphone)");
    program.send(Intent::ShowLevel(true));
    let model = program.wait("the list", |model| names(model).len() == 2);
    let listed = names(&model);
    assert_eq!(listed[0], (default.clone(), true, false));
    assert_eq!(listed[1], ("Desk microphone".into(), false, false));
    assert_eq!(model.settings.level, None, "nothing is open");

    program.enter(&server);
    let model = program.wait("the level", |model| model.settings.level.is_some());
    assert!(model.settings.level.unwrap() < 0.3);
    assert_eq!(names(&model)[1], ("Desk microphone".into(), false, true));
    desk.say(speech());
    program.wait("a higher level", |model| {
        model.settings.level.is_some_and(|level| level > 0.4)
    });
    desk.fake.add(Direction::Capture, "Webcam", Spec::default());
    program.wait("the new one", |model| names(model).len() == 3);
    program.send(Intent::ShowLevel(false));
    program.wait("no level", |model| model.settings.level.is_none());
    program.close();
}

/// The values that the engine was measured with. A key leaves no choice.
#[test]
fn each_choice_has_its_own_value() {
    let value = |strictness, by_key| {
        let config = voice_config(strictness, by_key);
        let usual = VoiceConfig {
            above_noise: config.above_noise,
            ..VoiceConfig::default()
        };
        assert_eq!(config, usual, "nothing else changes");
        config.above_noise
    };
    assert_eq!(Strictness::ALL.map(|it| value(it, false)), [0., 5., 7.]);
    assert_eq!(Strictness::ALL.map(|it| value(it, true)), [5.; 3]);
}

/// A sound that is a bit louder than the room opens the microphone only with the lowest value.
#[test]
fn how_strictly_noise_is_kept_out_reaches_the_engine() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    // A name from a version that does not exist yet costs nothing else.
    let settings = json!({"strictness": "strangest", "old_account": false}).to_string();
    fs::write(data.0.join("settings.json"), settings).unwrap();
    let desk = Desk::new();
    let mut program = Program::on(&desk, &data);
    program.send(Intent::ShowLevel(true));
    // Before the microphone opens. After a softer room the noise itself would count as speech at first.
    desk.say(bursts());
    let model = program.enter(&server);
    assert_eq!(model.settings.strictness, Strictness::Normal);

    let counts = |model: &Model| model.settings.speech == Some(true);
    let sends = |model: &Model| model.voice.as_ref().is_some_and(Voice::is_sending);
    // The choice, whether a key opens the microphone, muted, and whether the bursts count as speech.
    let steps = [
        (Strictness::High, false, false, false),
        (Strictness::Low, false, false, true),
        (Strictness::Normal, false, false, false),
        (Strictness::Low, false, false, true),
        // With a key it is always the usual one, whatever the user chose or chooses now.
        (Strictness::Low, true, false, false),
        (Strictness::High, true, false, false),
        // Both change together.
        (Strictness::Low, false, false, true),
        // It still says how the sound counts, and nobody hears it.
        (Strictness::Low, false, true, true),
    ];
    let mut before = (false, false);
    for step @ (strictness, by_key, muted, speech) in steps {
        program.send(Intent::Strictness(strictness));
        // Only when they change: the way of talking takes the choice along, and would hide that it did not
        // arrive by itself.
        if by_key != before.0 {
            program.send(Intent::PushToTalk(by_key));
        }
        if muted != before.1 {
            program.send(Intent::Mute(muted));
        }
        before = (by_key, muted);
        program.wait("the choice", |model| {
            let settings = &model.settings;
            let has_key = settings.talk != Talk::Voice;
            let silent = model.voice.as_ref().is_some_and(|voice| voice.silent);
            (settings.strictness, has_key, silent) == (strictness, by_key, muted)
        });
        if speech {
            program.wait("speech", |model| counts(model) && sends(model) != muted);
            continue;
        }
        // The last burst from before is over. After that come two more.
        program.wait("noise", |model| !counts(model));
        let end = Instant::now() + Duration::from_millis(1700);
        while Instant::now() < end {
            let model = program.model();
            assert!(!counts(&model) && !sends(&model), "{step:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }
    program.close();
    // The next call begins with it.
    let mut program = Program::on(&desk, &data);
    program.send(Intent::ShowLevel(true));
    program.connect(&place(server.address()), "");
    let model = program.wait_for(Stage::Online);
    assert_eq!(model.settings.strictness, Strictness::Low);
    program.wait("speech", |model| counts(model) && sends(model));
    program.close();

    let kept = fs::read_to_string(data.0.join("settings.json")).unwrap();
    let kept: serde_json::Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(
        (&kept["strictness"], &kept["old_account"]),
        (&json!("low"), &json!(false))
    );
}

/// The user holds the talk button, says something, and goes on holding it, so that others hear the noise of the
/// room. Without a word before it the network takes many seconds to see that white noise is noise. On a machine
/// that is too busy the microphone loses sound, and the noise comes back for a moment after each hole. So this asks
/// whether it gets softer, and not how soon: that is for the tests of the engine.
#[test]
fn a_choice_for_steady_noise_reaches_what_others_hear() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let ben = Friend::enter(&server, "Ben", &Identity::create().unwrap());
    let desk = Desk::new();
    let mut random = 1_u32;
    let noise = |_| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        0.04 * (f64::from(random) / f64::from(u32::MAX) - 0.5) as f32
    };
    let noise: Vec<f32> = (0..5 * 48_000).map(noise).collect();
    // The window says again and again that the button is still down.
    let hold = |program: &mut Program, time| {
        let end = Instant::now() + time;
        while Instant::now() < end {
            assert!(program.front.still_held(), "the button went up");
            thread::sleep(Duration::from_millis(20));
        }
    };
    // How loud the room is for Ben, after a second of speech.
    let level = |program: &mut Program| {
        desk.speak();
        program.send(Intent::Press);
        program.wait_for_voice(VoiceState::Sending);
        hold(program, Duration::from_secs(1));
        desk.say(noise.clone());
        hold(program, Duration::from_secs(2));
        ben.person.heard();
        hold(program, Duration::from_millis(500));
        assert!(!ben.call().talking().is_empty(), "nothing arrives");
        let heard = ben.person.heard();
        let samples: Vec<f32> = heard.into_iter().flat_map(|part| part.samples).collect();
        program.send(Intent::Release);
        program.wait_for_voice(VoiceState::HoldKey(None));
        let power = samples.iter().map(|sample| sample * sample).sum::<f32>();
        10.0 * (power / samples.len() as f32).log10()
    };

    // It is -40 dBFS as it is, and this wants it at least 15 dB softer.
    let wait_for = |program: &mut Program, softer: bool| {
        let end = Instant::now() + SOON;
        loop {
            let now = level(program);
            if (softer && now < -55.0) || (!softer && (now + 40.0).abs() < 2.0) {
                break;
            }
            assert!(Instant::now() < end, "{now} dBFS, softer: {softer}");
        }
    };

    let mut program = Program::on(&desk, &data);
    let model = program.enter(&server);
    assert!(!model.settings.suppresses_noise, "off at first");
    program.send(Intent::PushToTalk(true));
    program.wait_for_voice(VoiceState::HoldKey(None));
    wait_for(&mut program, false);
    for on in [true, false, true] {
        program.send(Intent::SuppressNoise(on));
        program.wait("the choice", |model| model.settings.suppresses_noise == on);
        wait_for(&mut program, on);
    }
    program.close();

    // The next call begins with it.
    let mut program = Program::on(&desk, &data);
    program.connect(&place(server.address()), "");
    let model = program.wait_for_voice(VoiceState::HoldKey(None));
    assert!(model.settings.suppresses_noise);
    wait_for(&mut program, true);
    program.close();
}

/// The thread of the microphone hangs, and so much waits for it already that the next order is refused.
#[test]
fn a_choice_for_steady_noise_that_does_not_arrive_is_not_shown() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let desk = Desk::new();
    let mut state = by_hand(&desk, &data);
    let pass_until = |state: &mut State, stage: Stage| {
        wait_until("the call", || {
            state.pass(Instant::now());
            state.model.stage == stage
        });
    };
    pass_until(&mut state, Stage::Connect);
    let login = login(&place(server.address()), "Rook");
    state.handle(Intent::Connect(login, Password(String::new())));
    pass_until(&mut state, Stage::Online);

    let hang = desk.computer.hang(SENDS);
    hang.wait();
    let refused = (0..2000).any(|_| {
        let wanted = !state.kept.suppress_noise;
        state.handle(Intent::SuppressNoise(wanted));
        state.kept.suppress_noise != wanted
    });
    assert!(refused, "every order was taken");
    state.pass(Instant::now());
    let shown = state.model.settings.suppresses_noise;
    assert_eq!(shown, state.kept.suppress_noise);
    drop(hang);
}

/// It opens before the server answers, so that the first word is not lost.
#[test]
fn a_microphone_that_is_open_while_connecting_is_shown() {
    let data = Folder::new();
    // It takes the connection and never says a word.
    let deaf = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = place(deaf.local_addr().unwrap());
    let mut program = Program::start(&data, None);
    program.connect(&address, "");
    let model = program.wait("the microphone", |model| model.microphone.is_some());
    assert_eq!(model.stage, Stage::Connecting(address));
    assert_eq!(model.voice, None);
    program.send(Intent::Cancel);
    let model = program.wait_for(Stage::Connect);
    assert_eq!(model.microphone, None);
    program.wait_until_closed();
    program.close();
}
