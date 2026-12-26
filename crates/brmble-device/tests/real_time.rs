//! The imagined computer with the real clock and real threads.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use brmble_device::fake::{Fake, Spec};
use brmble_device::{Backend, Direction, Selection, StreamConfig, capture, playback};

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

/// A thread for the engine side of both devices plays what the microphone hears. Where the sound was
/// in time comes back from the loudspeaker, whatever the other programs on this computer do.
#[test]
fn a_program_with_threads_runs_on_it() {
    let fake = Fake::new(1);
    let microphone = fake.add(Direction::Capture, "microphone", Spec::default());
    let speaker = fake.add(Direction::Playback, "speaker", Spec::default());
    // The time in the room, as a level that never repeats in this test.
    fake.set_room(&microphone, |time| (time / 100.0) as f32);
    let clock = fake.follow_real_time().unwrap();

    let config = |device: &_| StreamConfig {
        device: Selection::Fixed(Clone::clone(device)),
        ..StreamConfig::default()
    };
    let (driver, mut reader) = capture(fake.clone(), config(&microphone), |_| {});
    let recording = driver.spawn().unwrap();
    let (driver, mut writer) = playback(fake.clone(), config(&speaker), |_| {});
    let playing = driver.spawn().unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let waker = writer.waker();
    let engine = thread::spawn(move || {
        let mut newest = 0.0;
        while !stopped.load(Ordering::Relaxed) {
            writer.wait(Duration::from_secs(10));
            reader.read(|block| newest = *block.samples.last().unwrap());
            writer.fill(|samples| samples.fill(newest));
        }
    });

    let mut heard = Vec::new();
    for _ in 0..20 {
        thread::sleep(ms(50));
        heard.extend(fake.take_heard(&speaker));
    }
    let before = fake.now();
    thread::sleep(ms(5));
    assert!(fake.now() >= before + ms(5));
    stop.store(true, Ordering::Relaxed);
    waker.call();
    engine.join().unwrap();
    let stats = (recording.stats(), playing.stats());
    recording.close();
    playing.close();
    drop(clock);

    assert!(stats.0.frames > 24_000 && stats.1.frames > 24_000);
    // Every piece goes on where the one before ended.
    for pair in heard.windows(2) {
        let end = pair[0].time(pair[0].samples.len());
        assert!(end.abs_diff(pair[1].start) < Duration::from_micros(1));
    }
    let mut delays: Vec<f64> = heard
        .iter()
        .flat_map(|played| {
            let times = (0..played.samples.len()).map(|n| played.time(n).as_secs_f64());
            times.zip(&played.samples)
        })
        .filter(|(_, sample)| **sample > 0.0)
        .map(|(time, sample)| time - f64::from(*sample) * 100.0)
        .collect();
    assert!(delays.len() > 24_000);
    delays.sort_by(f64::total_cmp);
    // A round of each device, with what has to be ready, and not a trace of the first moments.
    let usual = delays[delays.len() / 2];
    assert!((0.001..0.040).contains(&usual), "{usual}");
}
