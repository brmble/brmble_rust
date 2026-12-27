//! The program for the first test with a real microphone and loudspeaker, with imagined ones.

use std::ffi::OsString;
use std::thread;
use std::time::{Duration, Instant};

use brmble_device::fake::{Fake, Spec};
use brmble_device::{Direction, Periods};
use brmble_testkit::fake_server::{FakeServer, Seen};

fn arguments(line: &str) -> Vec<OsString> {
    line.split_whitespace().map(OsString::from).collect()
}

/// One test, because the password is a variable of the whole process.
#[test]
fn a_check_ends_by_itself_and_closes_the_microphone() {
    // SAFETY: this process has no other test, and nothing reads variables yet.
    unsafe { std::env::set_var("BRMBLE_PASSWORD", "secret") };
    let server = FakeServer::start("secret").unwrap();
    let fake = Fake::new(1);
    let _clock = fake.follow_real_time().unwrap();
    // Long periods, because this computer can be busy. A check fails on every dropout.
    let calm = || Spec {
        periods: Periods {
            default: 1920,
            step: 16,
            shortest: 1920,
            longest: 1920,
        },
        buffer: 3840,
        ..Spec::default()
    };
    let microphone = fake.add(Direction::Capture, "microphone", calm());
    fake.set_default(Direction::Capture, Some(&microphone));
    let voice_of_somebody = |time: f64| 0.3 * (time * 440.0 * std::f64::consts::TAU).sin() as f32;
    fake.set_room(&microphone, voice_of_somebody);
    let speaker = fake.add(Direction::Playback, "speaker", calm());
    fake.set_default(Direction::Playback, Some(&speaker));
    // How much was played, and how much of that was not silent.
    let heard = || {
        let samples = fake.take_heard(&speaker);
        let samples = samples.iter().flat_map(|played| &played.samples);
        let loud = samples.clone().filter(|sample| **sample != 0.0).count();
        (samples.count(), loud)
    };
    let run = |line: &str| {
        let start = Instant::now();
        let line = line.replace("SERVER", &server.address().to_string());
        let code = brmble_cli::run(arguments(&line), fake.clone());
        (code == std::process::ExitCode::SUCCESS, start.elapsed())
    };
    let voice = || {
        let seen = server.seen();
        let is_voice = |seen: &&(Instant, Seen)| matches!(seen.1, Seen::Voice { .. });
        seen.iter().filter(is_voice).count()
    };
    let devices = "--name anna --microphone default --loudspeaker default";

    // Nobody pressed the key.
    let (good, time) = run(&format!("check --server SERVER {devices} --seconds 2"));
    assert!(!good, "a check without a word proves nothing");
    assert!(time < Duration::from_secs(4), "{time:?}");
    assert_eq!((fake.opened(&microphone), voice()), (1, 0));
    assert!(!fake.is_open(&microphone));

    let mode = "--mode continuous";
    let line = format!("check --server SERVER {devices} --seconds 2 {mode}");
    // One without any fault proves that a good check succeeds.
    assert!((0..8).any(|_| run(&line).0));
    assert!(voice() > 50, "{}", voice());
    assert!(!fake.is_open(&microphone) && !fake.is_open(&speaker));
    // The voice went all the way, and nobody in the room heard it.
    let (played, loud) = heard();
    assert!(played > 100_000 && loud == 0, "{loud} of {played}");

    run(&format!("{line} --audible"));
    let (played, loud) = heard();
    assert!(loud > 24_000, "{loud} of {played}");

    // Zeros arrive as well as a voice does, and prove nothing about the microphone.
    fake.set_room(&microphone, |_| 0.0);
    let line = format!("check --server SERVER {devices} --seconds 1 {mode}");
    assert!(!(0..4).any(|_| run(&line).0));
    fake.set_room(&microphone, voice_of_somebody);

    // It goes on as long as all is well, and stops early when nothing arrives any more.
    let (ended, time) = thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(Duration::from_secs(12));
            fake.unplug(&speaker);
        });
        run(&format!(
            "check --server SERVER {devices} --seconds 60 {mode}"
        ))
    });
    let seconds = time.as_secs_f64();
    assert!(!ended && (20.0..26.0).contains(&seconds), "{seconds}");
    assert!(!fake.is_open(&microphone));

    // Another computer: refused before anything opens. Before that a busy computer can have opened
    // the loudspeaker again, with a longer period.
    let opened = || (fake.opened(&microphone), fake.opened(&speaker));
    let before = opened();
    let (ended, _) = run(&format!("check --server 192.0.2.1 {devices}"));
    assert!(!ended);
    assert_eq!(opened(), before);
}
