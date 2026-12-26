//! The program for the first test with a real microphone, with an imagined one.

use std::ffi::OsString;
use std::sync::Arc;
use std::time::{Duration, Instant};

use brmble_device::Direction;
use brmble_device::fake::{Fake, Spec};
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
    let microphone = fake.add(Direction::Capture, "microphone", Spec::default());
    fake.set_default(Direction::Capture, Some(&microphone));
    fake.set_room(&microphone, |time| {
        0.3 * (time * 440.0 * std::f64::consts::TAU).sin() as f32
    });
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
    let devices = "--name anna --microphone default --loudspeaker none";

    // Nobody pressed the key.
    let (ended, time) = run(&format!("check --server SERVER {devices} --seconds 2"));
    assert!(ended && time < Duration::from_secs(4), "{time:?}");
    assert_eq!((fake.opened(&microphone), voice()), (1, 0));
    assert!(!fake.is_open(&microphone));

    let mode = "--mode continuous";
    let (ended, _) = run(&format!(
        "check --server SERVER {devices} --seconds 2 {mode}"
    ));
    assert!(ended && voice() > 50, "{}", voice());
    assert!(!fake.is_open(&microphone));

    // Another computer: refused before anything opens.
    let (ended, _) = run(&format!("check --server 192.0.2.1 {devices}"));
    assert!(!ended);
    assert_eq!(fake.opened(&microphone), 2);
    let _: Arc<Fake> = fake;
}
