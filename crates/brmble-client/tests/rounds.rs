//! What the rounds of a loudspeaker do to a call, on an imagined computer.
//!
//! The device decides when the engine is asked for sound, and the engine measures the network at those
//! moments. So how much the device takes at a time decides how long everything waits, and it can make
//! the engine think that the network changes.

use std::fmt;
use std::time::Duration;

use brmble_device::fake::{Fake, Spec};
use brmble_device::{Backend, Direction, Selection, StreamConfig, Time, playback};
use brmble_engine::codec::{EncoderConfig, FRAME_SAMPLES};
use brmble_engine::playout::{Budget, Playout, PlayoutConfig, Received};

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod sound;

/// The engine learns the network in the first seconds.
const LEARN: Duration = Duration::from_secs(5);
/// The speed of the engine is looked at over this long.
const LOOK: Duration = Duration::from_millis(100);

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

fn samples(count: u64) -> Duration {
    Duration::from_nanos(count * 1_000_000_000 / 48_000)
}

/// What one loudspeaker did.
struct Heard {
    /// What the backend says about the length of a round, and what the device really takes.
    said: u32,
    rounds: (u32, u32),
    /// Kept ready after each round.
    ready: f64,
    /// From the moment that the engine makes a sample until it is heard, on average.
    until: f64,
    /// From the moment that a packet should come until it is heard: 5%, half and 95%.
    delay: [f64; 3],
    calls: f64,
    /// Share of the time in which the engine plays at another speed, and how often it begins, ends or
    /// turns around.
    steering: f64,
    changes: usize,
    stretched: u64,
    clean: bool,
}

impl fmt::Display for Heard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (least, most) = self.rounds;
        let [low, half, high] = self.delay;
        write!(
            f,
            "says {:>3}, takes {least:>3} to {most:>3}: ready {:>5.2} ms, heard after {:>5.2}, \
             delay {low:>5.2} {half:>5.2} {high:>5.2}, {:>4.0} calls/s, other speed {:>3.0}% in {:>3} parts, \
             stretched {}{}",
            self.said,
            self.ready,
            self.until,
            self.calls,
            100.0 * self.steering,
            self.changes,
            self.stretched,
            if self.clean { "" } else { ", NOT CLEAN" },
        )
    }
}

/// Listens to somebody on a quiet network, whose packets come up to 2 ms later than usual.
fn listen(said: u32, rounds: (u32, u32), ppm: f64, time: Duration) -> Heard {
    let fake = Fake::new(7);
    let mut spec = Spec {
        ppm,
        jitter: Duration::from_micros(300),
        ..Spec::default()
    };
    spec.periods.shortest = said;
    spec.periods.step = 1;
    let device = fake.add(Direction::Playback, "speaker", spec);
    fake.vary_period(&device, (rounds != (said, said)).then_some(rounds));
    let config = StreamConfig {
        device: Selection::Fixed(device),
        ..StreamConfig::default()
    };
    let (mut driver, mut writer) = playback(fake.clone(), config, |_| {});
    let stream = driver.handle();
    let mut playout = Playout::new(PlayoutConfig {
        talkers: 1,
        ..PlayoutConfig::default()
    })
    .unwrap();

    let speech = sound::speech((LEARN + time).as_secs_f32() + 2.0);
    let packets = sound::encode(EncoderConfig::mumble(40_000), &speech, FRAME_SAMPLES);
    let start = fake.now() + Duration::from_millis(500);
    let usual = |number: u64| start + Duration::from_millis(10 * number);
    let arrival = |number: u64| usual(number) + Duration::from_micros(number * 7919 % 2000);
    let (begin, end) = (start + LEARN, start + LEARN + time);

    let mut next = 0;
    let mut due = Time::ZERO;
    let mut made = 0;
    let (mut until, mut delays, mut places) = (Vec::new(), Vec::new(), Vec::new());
    while fake.now() < end {
        while driver.is_awake() || due <= fake.now() {
            due = driver.step(fake.now()).unwrap_or(Time::MAX);
        }
        let events = [fake.next(), Some(due), Some(arrival(next)), Some(end)];
        let event = events.into_iter().flatten().min().unwrap();
        fake.advance(event.max(fake.now()));
        let now = fake.now();
        while arrival(next) <= now {
            playout.insert(&Received {
                talker: 1,
                sequence: next,
                last: false,
                opus: &packets[next as usize],
                arrival: arrival(next),
            });
            next += 1;
        }
        if !writer.is_awake() {
            continue;
        }
        let heard_at = writer.heard_at();
        let count = writer.fill(|out| playout.render(out, now, Budget::UNLIMITED)) as u64;
        made += count;
        if count == 0 || now < begin {
            continue;
        }
        let (Some(heard_at), Some(head)) = (heard_at, playout.playhead(1)) else {
            panic!("nothing plays");
        };
        let place = head.sequence * FRAME_SAMPLES as u64 + head.samples as u64;
        until.push((ms(heard_at.saturating_sub(now)), count));
        let spoken = start + samples(place);
        delays.push(ms((heard_at + samples(count)).saturating_sub(spoken)));
        places.push((now, place as i64 - made as i64));
    }

    delays.sort_by(f64::total_cmp);
    let at = |share: f64| delays[((delays.len() - 1) as f64 * share) as usize];
    // At the usual speed the place moves with what is made.
    let mut turns = Vec::new();
    let mut last = places[0].1;
    let part = |time: Time| (time - begin).as_millis() / LOOK.as_millis();
    for part in places.chunk_by(|a, b| part(a.0) == part(b.0)) {
        let place = part[part.len() - 1].1;
        turns.push((place - last).signum());
        last = place;
    }
    let steering = turns.iter().filter(|turn| **turn != 0).count();
    let whole: u64 = until.iter().map(|(_, count)| count).sum();
    let weighted: f64 = until.iter().map(|(time, count)| time * *count as f64).sum();
    Heard {
        said,
        rounds,
        ready: writer.level() as f64 / 48.0,
        until: weighted / whole as f64,
        delay: [at(0.05), at(0.5), at(0.95)],
        calls: until.len() as f64 / time.as_secs_f64(),
        steering: steering as f64 / turns.len() as f64,
        changes: turns.windows(2).filter(|pair| pair[0] != pair[1]).count(),
        stretched: playout.counters().stretched,
        clean: stream.stats().is_clean(),
    }
}

/// Short rounds cost nothing when the device says that they are short. Otherwise all that a long one could
/// want is ready, and waits.
#[test]
fn short_rounds_cost_no_delay_when_they_are_told() {
    let hear = |said, rounds| {
        let heard = listen(said, rounds, 0.0, Duration::from_secs(10));
        println!("{heard}");
        assert!(heard.clean);
        heard
    };
    let long = hear(480, (480, 480));
    let told = hear(48, (24, 48));
    let untold = hear(480, (24, 48));
    assert!(told.until < long.until + 0.2);
    assert!(untold.until > told.until + 4.5);
    assert!(untold.delay[1] > told.delay[1] + 4.5);
}

/// `cargo test --release -p brmble-client --test rounds -- --ignored --nocapture`
#[test]
#[ignore = "prints a table, and checks nothing"]
fn what_the_rounds_do() {
    let minute = Duration::from_secs(60);
    for ppm in [0.0, -60.0] {
        println!("clock {ppm} ppm");
        for said in [336, 480] {
            let short = [(24, 48), (24, 24), (48, 48), (128, 128), (144, 144)];
            for rounds in short.into_iter().chain([(said, said)]) {
                println!("{}", listen(said, rounds, ppm, minute));
            }
        }
        for (said, rounds) in [(48, (24, 48)), (48, (48, 48)), (128, (128, 128))] {
            println!("{}", listen(said, rounds, ppm, minute));
        }
    }
}
