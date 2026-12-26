//! The real audio system of this computer, without ever opening a device: the only device asked for
//! does not exist. So this is safe on every PC, and the same on a server without sound.

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use brmble_device::{
    DeviceId, Direction, Event, Failure, Next, Selection, Status, StreamConfig, capture, playback,
    raise_priority, system,
};

#[test]
fn a_stream_waits_for_a_device_that_does_not_exist() {
    let missing = DeviceId("{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}".into());
    for direction in [Direction::Capture, Direction::Playback] {
        let config = StreamConfig {
            device: Selection::Fixed(missing.clone()),
            ..StreamConfig::default()
        };
        let (events, received) = channel();
        let on_event = move |event| events.send(event).unwrap();
        let driver = match direction {
            Direction::Capture => capture(system(), config, on_event).0,
            Direction::Playback => playback(system(), config, on_event).0,
        };
        let stream = driver.spawn().unwrap();
        match received.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Stopped { device, why, next } => {
                assert_eq!(device.as_ref(), Some(&missing));
                match why {
                    Failure::NoDevice => assert_eq!(next, Next::WaitForDevice),
                    // A server without the audio service.
                    Failure::NoService => assert_eq!(next, Next::Retry),
                    other => panic!("{other}"),
                }
            }
            other => panic!("{other:?}"),
        }
        // It keeps trying, but has nothing new to say.
        assert!(received.recv_timeout(Duration::from_secs(1)).is_err());
        assert!(matches!(stream.status(), Status::Stopped { .. }));
        assert_eq!(stream.stats().opened, 0);
        let begin = Instant::now();
        stream.close();
        assert!(begin.elapsed() < Duration::from_secs(2));
    }
}

#[test]
fn a_thread_gets_a_higher_priority_or_a_clear_answer() {
    let priority = raise_priority();
    println!("raised: {}", priority.is_some());
    assert!(cfg!(windows) || priority.is_none());
}
