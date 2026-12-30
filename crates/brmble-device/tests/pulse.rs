//! The backend for PulseAudio with a real server, but without a sound card: every test starts a server
//! of its own with imagined devices. Needs the programs `pulseaudio` and `pactl`.
//!
//! ```text
//! docker build -f crates/brmble-device/tests/pulse.Dockerfile -t brmble-pulse-test .
//! docker run --rm brmble-pulse-test
//! ```
#![cfg(target_os = "linux")]

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use brmble_device::{
    Backend, Connection, DeviceId, Direction, Event, Failure, Next, PlaybackWriter, Pulse, Role,
    Selection, Stats, Stream, StreamConfig, capture, playback,
};

const SOON: Duration = Duration::from_secs(20);

/// A server with one loudspeaker, `out`. Its microphone `out.monitor` hears what that plays. Samples
/// stay as they are, so a test can recognise each of them.
struct Server {
    folder: PathBuf,
    process: Child,
    /// More for the command line.
    extra: &'static [&'static str],
}

impl Server {
    fn start() -> Self {
        Self::start_with(&[])
    }

    fn start_with(extra: &'static [&'static str]) -> Self {
        let folder = Self::new_folder();
        let process = Self::run(&folder, extra);
        let server = Self {
            folder,
            process,
            extra,
        };
        server.await_answer();
        server
    }

    /// Never one that is there already, because it is removed afterwards with everything in it.
    fn new_folder() -> PathBuf {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        loop {
            let number = NUMBER.fetch_add(1, SeqCst);
            let name = format!("pulse-{}-{number}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            match std::fs::create_dir(&folder) {
                Ok(()) => return folder,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => panic!("{}: {error}", folder.display()),
            }
        }
    }

    fn run(folder: &PathBuf, extra: &[&str]) -> Child {
        let socket = folder.join("socket");
        Command::new("pulseaudio")
            .args(["-n", "--daemonize=no", "--exit-idle-time=-1"])
            .args(extra)
            .args([
                "--realtime=no",
                "--log-level=error",
                "--use-pid-file=no",
                "-L",
            ])
            .arg(format!(
                "module-native-protocol-unix auth-anonymous=1 socket={}",
                socket.display()
            ))
            .args([
                "-L",
                // Without `norewinds`, PulseAudio replaces silence that it made already when a stream has
                // sound again. A real device plays that, but whoever records this one got the silence
                // before, and misses the first milliseconds of the sound. And an unused device then does
                // nothing for up to 2 s.
                "module-null-sink sink_name=out rate=48000 format=float32le norewinds=1",
            ])
            .env("XDG_RUNTIME_DIR", folder)
            .env("HOME", folder)
            .stdin(Stdio::null())
            .spawn()
            .expect("the program `pulseaudio`")
    }

    fn address(&self) -> String {
        format!("unix:{}", self.folder.join("socket").display())
    }

    fn pactl(&self, arguments: &[&str]) -> Option<String> {
        let output = Command::new("pactl")
            .args(["--server", &self.address()])
            .args(arguments)
            .output()
            .expect("the program `pactl`");
        let text = String::from_utf8(output.stdout).unwrap();
        output.status.success().then_some(text)
    }

    fn await_answer(&self) {
        let start = Instant::now();
        while self.pactl(&["info"]).is_none() {
            assert!(start.elapsed() < SOON, "the server does not start");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }

    fn start_again(&mut self) {
        self.process = Self::run(&self.folder, self.extra);
        self.await_answer();
    }

    fn backend(&self) -> Arc<dyn Backend> {
        Arc::new(Pulse::new(Some(&self.address())))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn id(name: &str) -> DeviceId {
    DeviceId(name.into())
}

fn on(name: &str) -> StreamConfig {
    StreamConfig {
        device: Selection::Fixed(id(name)),
        ..StreamConfig::default()
    }
}

/// Number `n` of a sound in which every sample differs from its neighbours, and none is 0.
fn sample(n: u32) -> f32 {
    (n % 32_749 + 1) as f32 / 32_768.0
}

/// Pieces of that sound, by the number of their first sample and their length, and the silence between
/// them.
#[derive(Debug, PartialEq)]
enum Piece {
    Silence(usize),
    Sound(u32, usize),
}

fn pieces(heard: &[f32]) -> Vec<Piece> {
    let mut pieces = Vec::new();
    for sample in heard {
        let number = (sample * 32_768.0) as u32;
        match (number.checked_sub(1), pieces.last_mut()) {
            (None, Some(Piece::Silence(length))) => *length += 1,
            (None, _) => pieces.push(Piece::Silence(1)),
            (Some(number), Some(Piece::Sound(first, length)))
                if (*first + *length as u32) % 32_749 == number =>
            {
                *length += 1;
            }
            (Some(number), _) => pieces.push(Piece::Sound(number, 1)),
        }
    }
    pieces
}

/// Plays the sound for that long and records it at the same time. After half of it, the thread that
/// plays does nothing for `pause`.
fn play_and_record(length: Duration, pause: Duration) -> (Vec<f32>, Stats, Stats) {
    let server = Server::start();
    let backend = server.backend();
    let (events, started) = channel();
    let playing = events.clone();
    let on_event = move |event| events.send((Direction::Capture, event)).unwrap();
    let (driver, mut reader) = capture(backend.clone(), on("out.monitor"), on_event);
    let microphone = driver.spawn().unwrap();
    let on_event = move |event| playing.send((Direction::Playback, event)).unwrap();
    let (driver, mut writer) = playback(backend, on("out"), on_event);
    let loudspeaker = driver.spawn().unwrap();
    for _ in 0..2 {
        match started.recv_timeout(SOON).unwrap() {
            (direction, Event::Started(info)) => {
                println!("{direction:?}: {info:?}");
                assert_eq!((info.rate, info.layout.channels), (48_000, 2));
                assert_eq!((info.period, info.longest), (480, 480));
            }
            other => panic!("{other:?}"),
        }
    }

    // The first packets of a microphone go nowhere, until it is known what their time means.
    let mut heard = Vec::new();
    let start = Instant::now();
    while heard.is_empty() {
        assert!(start.elapsed() < SOON, "the microphone gives nothing");
        reader.wait(Duration::from_millis(100));
        reader.read(|block| heard.extend_from_slice(block.samples));
    }

    let done = Arc::new(AtomicBool::new(false));
    let theirs = done.clone();
    let player = thread::spawn(move || {
        let start = Instant::now();
        let mut pause = Some(pause);
        let mut next = 0;
        while !theirs.load(SeqCst) {
            if start.elapsed() > length / 2
                && let Some(pause) = pause.take()
            {
                thread::sleep(pause);
            }
            writer.wait(Duration::from_millis(100));
            writer.fill(|out| {
                for out in out {
                    *out = sample(next);
                    next += 1;
                }
            });
        }
    });
    let start = Instant::now();
    while start.elapsed() < length {
        reader.wait(Duration::from_millis(100));
        reader.read(|block| {
            assert_eq!(block.lost, 0);
            heard.extend_from_slice(block.samples);
        });
    }
    let stats = (microphone.stats(), loudspeaker.stats());
    done.store(true, SeqCst);
    player.join().unwrap();
    println!("{stats:?}");
    assert_eq!((stats.0.opened, stats.1.opened), (1, 1));
    (heard, stats.0, stats.1)
}

/// In real time, so a busy computer makes a thread late now and then. What the backend itself does wrong
/// goes wrong every time, so once is enough to prove that it does not.
fn once<T>(mut attempt: impl FnMut() -> Result<T, String>) -> T {
    let mut errors = Vec::new();
    while errors.len() < 10 {
        match attempt() {
            Ok(result) => return result,
            Err(error) => {
                println!("once more: {error}");
                errors.push(error);
            }
        }
    }
    panic!("{errors:#?}");
}

#[test]
fn every_sample_arrives_once_and_in_order() {
    once(|| {
        let (heard, microphone, loudspeaker) =
            play_and_record(Duration::from_secs(3), Duration::ZERO);
        let pieces = pieces(&heard);
        match pieces[..] {
            [Piece::Silence(_), Piece::Sound(0, length)]
                if length > 2 * 48_000 && microphone.is_clean() && loudspeaker.is_clean() =>
            {
                // The device takes 10 ms at a time.
                let round = loudspeaker.frames / loudspeaker.rounds;
                assert!((450..=490).contains(&round), "{loudspeaker:?}");
                Ok(())
            }
            _ => Err(format!("{pieces:?} {loudspeaker:?}")),
        }
    });
}

#[test]
fn a_hole_is_as_long_as_the_engine_was_late_and_loses_nothing() {
    hole(200);
}

/// The backend gives up on a device that does nothing for a second. This one had nothing to do.
#[test]
fn a_hole_of_more_than_a_second_does_not_open_the_device_again() {
    hole(1_200);
}

fn hole(millis: usize) {
    once(|| {
        let pause = Duration::from_millis(millis as u64);
        let length = 2 * (pause + Duration::from_millis(1_300));
        let (heard, _, loudspeaker) = play_and_record(length, pause);
        let pieces = pieces(&heard);
        let start = pieces
            .iter()
            .position(|piece| matches!(piece, Piece::Sound(0, _)))
            .ok_or("no sound at all")?;
        match pieces[start..] {
            [
                Piece::Sound(0, before),
                Piece::Silence(hole),
                Piece::Sound(after, rest),
            ] if after as usize == before % 32_749
                && rest > 48_000
                && (loudspeaker.underruns, loudspeaker.late) == (1, 0) =>
            {
                // The sound that was ready covers a part of the pause, one or two periods.
                let missed = loudspeaker.missed as usize;
                println!("silent for {hole} samples, counted {missed}");
                let longest = (millis + 20) * 48;
                assert!((longest - 2_880..=longest).contains(&hole), "{hole}");
                assert!(missed.abs_diff(hole) <= 960, "{missed} of {hole}");
                Ok(())
            }
            _ => Err(format!("{pieces:?} {loudspeaker:?}")),
        }
    });
}

#[test]
fn devices_are_found_by_direction() {
    let server = Server::start();
    let backend = server.backend();
    for (direction, name, other) in [
        (Direction::Playback, "out", "out.monitor"),
        (Direction::Capture, "out.monitor", "out"),
    ] {
        let devices = backend.devices(direction).unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(
            (&devices[0].id, devices[0].direction),
            (&id(name), direction)
        );
        assert_eq!(devices[0].connection, Connection::Virtual);
        assert!(!devices[0].name.is_empty());
        let usual = backend.default_device(direction, Role::Voice).unwrap();
        assert_eq!(usual, Some(id(name)));
        assert_eq!(backend.is_present(direction, &id(name)), Ok(true));
        assert_eq!(backend.is_present(direction, &id("nothing")), Ok(false));
        let wrong = backend.is_present(direction, &id(other));
        assert_eq!(wrong, Err(Failure::WrongDirection));
    }
}

/// A program that wants its sound as soon as possible. The device takes little at a time as long as this
/// plays.
struct Hurry(Child);

impl Hurry {
    fn start(server: &Server) -> Self {
        let mut program = Command::new("pacat");
        program
            .args(["--server", &server.address(), "--device=out"])
            .args(["--playback", "--raw", "--latency-msec=1", "/dev/zero"]);
        Self(program.spawn().expect("the program `pacat`"))
    }
}

impl Drop for Hurry {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Plays all the time. It ends with this, also if a test fails or tries again: otherwise the threads of
/// that attempt would play on during the next one.
struct Player {
    done: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    /// What is ready, in samples, and the time until the next sample is heard, in microseconds.
    state: Arc<[AtomicU64; 2]>,
}

impl Player {
    fn start(backend: Arc<dyn Backend>, mut writer: PlaybackWriter) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let state = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
        let (their_done, their_state) = (done.clone(), state.clone());
        let thread = thread::spawn(move || {
            while !their_done.load(SeqCst) {
                writer.wait(Duration::from_millis(100));
                let now = backend.now();
                let heard = writer.heard_at().map(|time| time.saturating_sub(now));
                if writer.fill(|out| out.fill(0.25)) > 0 {
                    their_state[0].store(writer.level() as u64, SeqCst);
                    let heard = heard.unwrap_or_default().as_micros() as u64;
                    their_state[1].store(heard, SeqCst);
                }
            }
        });
        Self {
            done,
            thread: Some(thread),
            state,
        }
    }

    fn state(&self) -> [u64; 2] {
        [0, 1].map(|n: usize| self.state[n].load(SeqCst))
    }

    /// Waits until this much is ready.
    fn await_level(&self, level: u64) {
        let start = Instant::now();
        while self.state()[0] != level {
            assert!(start.elapsed() < SOON, "{:?}, not {level}", self.state());
            thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.done.store(true, SeqCst);
        let end = self.thread.take().map(thread::JoinHandle::join);
        if !thread::panicking() {
            end.unwrap().unwrap();
        }
    }
}

/// Somebody who plays through a virtual device, as in the rig.
struct Ear {
    // Ends first, and the server last.
    player: Player,
    stream: Stream,
    events: Receiver<Event>,
    server: Server,
}

impl Ear {
    fn start() -> Self {
        let server = Server::start();
        let ear = [
            "load-module",
            "module-remap-sink",
            "sink_name=ear",
            "master=out",
        ];
        server.pactl(&ear).unwrap();
        let backend = server.backend();
        let (events, received) = channel();
        // Nobody listens any more when the test ends.
        let on_event = move |event| drop(events.send(event));
        let (driver, writer) = playback(backend.clone(), on("ear"), on_event);
        let stream = driver.spawn().unwrap();
        Self {
            player: Player::start(backend, writer),
            stream,
            events: received,
            server,
        }
    }

    /// The next period that is told.
    fn period(&self) -> u32 {
        loop {
            match self.events.recv_timeout(SOON).unwrap() {
                Event::Started(info) | Event::Period(info) => break info.period,
                other => println!("{other:?}"),
            }
        }
    }

    /// What is ready after a second, and the holes until then.
    fn look(&self, what: &str) -> (u64, u64) {
        thread::sleep(Duration::from_secs(1));
        let [level, heard] = self.player.state();
        let stats = self.stream.stats();
        println!("{what}: {level} samples ready, heard after {heard} us, {stats:?}");
        (level, stats.late + stats.underruns)
    }
}

/// The way to a server, on which everything that we send can be held up. What the server says comes at
/// once. So it is a computer on which PulseAudio passes our sound on too late.
struct Way {
    address: PathBuf,
    /// Nothing goes on before this.
    until: Arc<Mutex<Instant>>,
}

impl Way {
    fn to(server: &Server) -> Self {
        let address = server.folder.join("way");
        let listener = UnixListener::bind(&address).unwrap();
        let until = Arc::new(Mutex::new(Instant::now()));
        let (socket, held) = (server.folder.join("socket"), until.clone());
        // It waits for others until the program ends. The rest ends with the server.
        thread::spawn(move || {
            for ours in listener.incoming() {
                let (ours, theirs) = (ours.unwrap(), UnixStream::connect(&socket).unwrap());
                let back = (theirs.try_clone().unwrap(), ours.try_clone().unwrap());
                let held = held.clone();
                thread::spawn(move || pass_on(ours, theirs, Some(&held)));
                thread::spawn(move || pass_on(back.0, back.1, None));
            }
        });
        Self { address, until }
    }

    fn backend(&self) -> Arc<dyn Backend> {
        Arc::new(Pulse::new(Some(&format!(
            "unix:{}",
            self.address.display()
        ))))
    }

    fn hold(&self, time: Duration) {
        *self.until.lock().unwrap() = Instant::now() + time;
    }
}

/// Until one of the two is gone.
fn pass_on(mut from: UnixStream, mut to: UnixStream, held: Option<&Mutex<Instant>>) {
    let mut bytes = vec![0; 1 << 16];
    while let Ok(count @ 1..) = from.read(&mut bytes) {
        if let Some(held) = held {
            let until = *held.lock().unwrap();
            thread::sleep(until.saturating_duration_since(Instant::now()));
        }
        if to.write_all(&bytes[..count]).is_err() {
            break;
        }
    }
    let _ = from.shutdown(std::net::Shutdown::Both);
    let _ = to.shutdown(std::net::Shutdown::Both);
}

/// With short rounds a part of our sound is always on its way to the server. If it stays there too long, the
/// device has nothing, but our own buffer never seems empty. So only the server knows about that hole.
#[test]
fn a_hole_that_only_the_server_sees_is_counted() {
    const HOLES: usize = 5;
    once(|| {
        // With shared memory the sound would not go through the way.
        let server = Server::start_with(&["--disable-shm=yes"]);
        let way = Way::to(&server);
        let (driver, mut reader) = capture(server.backend(), on("out.monitor"), |_| ());
        let _microphone = driver.spawn().unwrap();
        let _other = Hurry::start(&server);
        let (events, started) = channel();
        let on_event = move |event| drop(events.send(event));
        let (driver, writer) = playback(way.backend(), on("out"), on_event);
        let loudspeaker = driver.spawn().unwrap();
        let player = Player::start(way.backend(), writer);
        println!("{:?}", next(&started));
        player.await_level(240);
        thread::sleep(Duration::from_millis(500));
        reader.read(|_| ());

        let before = loudspeaker.stats();
        let mut heard = Vec::new();
        let mut listen = |time: Duration| {
            let start = Instant::now();
            while start.elapsed() < time {
                reader.wait(Duration::from_millis(100));
                reader.read(|block| heard.extend_from_slice(block.samples));
            }
        };
        for _ in 0..HOLES {
            way.hold(Duration::from_millis(9));
            listen(Duration::from_millis(400));
        }
        let after = loudspeaker.stats();

        let silent: Vec<usize> = heard
            .chunk_by(|a, b| (*a == 0.0) == (*b == 0.0))
            .filter(|part| part[0] == 0.0)
            .map(<[f32]>::len)
            .collect();
        let counted = (after.late + after.underruns) - (before.late + before.underruns);
        let missed = (after.starved + after.missed) - (before.starved + before.missed);
        let result = format!("silent for {silent:?} samples, counted {counted} with {missed}");
        println!("{result}");
        // Of the time that it is held up, 5 ms were ready.
        let sum: usize = silent.iter().sum();
        let right = silent.len() == HOLES
            && counted as usize == HOLES
            && sum.abs_diff(missed as usize) <= HOLES * 48;
        right.then_some(()).ok_or(result)
    });
}

/// As in the rig, where official Mumble wants less than we do: it plays on the same device, and both
/// get there through a virtual one.
#[test]
fn how_much_the_device_takes_is_told_and_followed() {
    let faults = once(|| {
        let ear = Ear::start();
        assert_eq!(ear.period(), 480);
        let mut before = ear.look("alone");
        for _ in 0..2 {
            let other = Hurry::start(&ear.server);
            assert_eq!(ear.period(), 48);
            let short = ear.look("with a program in a hurry");
            drop(other);
            assert_eq!(ear.period(), 480);
            let after = ear.look("alone again");
            if (before.0, short.0, after.0) != (480, 240, 480) {
                return Err(format!("{before:?} {short:?} {after:?}"));
            }
            // What was ready for short rounds is less than the first long one, so that has a hole.
            if short.1 > before.1 || after.1 > short.1 + 1 {
                return Err(format!("holes: {} {} {}", before.1, short.1, after.1));
            }
            before = after;
        }
        Ok(before.1)
    });
    println!("{faults} holes in two changes");
}

/// The server was asked a moment ago, because the rounds got short. Each long round has a hole until it is
/// asked again.
#[test]
fn a_program_that_goes_right_after_the_answer_costs_one_hole_too() {
    let silent = once(|| {
        let ear = Ear::start();
        ear.player.await_level(480);
        thread::sleep(Duration::from_millis(500));
        let mut most = 0;
        for pause in [0, 10, 30, 60] {
            let before = ear.stream.stats();
            let other = Hurry::start(&ear.server);
            // So the answer is here.
            ear.player.await_level(240);
            thread::sleep(Duration::from_millis(pause));
            drop(other);
            ear.player.await_level(480);
            thread::sleep(Duration::from_millis(500));
            let after = ear.stream.stats();
            let holes = after.late + after.underruns - before.late - before.underruns;
            let silent = after.starved + after.missed - before.starved - before.missed;
            println!("gone after {pause} ms: {holes} holes, {silent} samples");
            if holes > 1 || silent > 480 {
                return Err(format!("{pause} ms: {holes} holes, {silent} samples"));
            }
            most = most.max(silent);
        }
        Ok(most)
    });
    println!("{silent} samples of silence at most");
}

fn next(events: &Receiver<Event>) -> Event {
    events.recv_timeout(SOON).unwrap()
}

#[test]
fn a_device_or_a_server_that_goes_away_is_told_and_comes_back() {
    let mut server = Server::start();
    let (events, received) = channel();
    let on_event = move |event| events.send(event).unwrap();
    let (driver, _writer) = playback(server.backend(), on("out"), on_event);
    let stream = driver.spawn().unwrap();
    assert!(matches!(next(&received), Event::Started(_)));

    let modules = server.pactl(&["list", "short", "modules"]).unwrap();
    let sink = modules.lines().find(|line| line.contains("null-sink"));
    let number = sink.unwrap().split_whitespace().next().unwrap();
    server.pactl(&["unload-module", number]).unwrap();
    match next(&received) {
        Event::Stopped { why, next, .. } => {
            assert!(matches!(why, Failure::Changed | Failure::NoDevice), "{why}");
            println!("without the device: {why}, {next:?}");
        }
        other => panic!("{other:?}"),
    }
    let sink = ["load-module", "module-null-sink", "sink_name=out"];
    server.pactl(&sink).unwrap();
    // It may tell first that the device is gone.
    let start = Instant::now();
    while !matches!(next(&received), Event::Started(_)) {
        assert!(start.elapsed() < SOON);
    }

    server.stop();
    match next(&received) {
        Event::Stopped { why, next, .. } => {
            assert_eq!((why, next), (Failure::NoService, Next::Retry));
        }
        other => panic!("{other:?}"),
    }
    server.start_again();
    while !matches!(next(&received), Event::Started(_)) {
        assert!(start.elapsed() < 2 * SOON);
    }
    stream.close();
}
