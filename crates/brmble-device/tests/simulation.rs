//! Whole streams on an imagined computer: sound, delay, faults and recovery.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use brmble_device::fake::{Fake, Played, Rounds, Spec};
use brmble_device::{
    Backend, CaptureReader, DeviceId, Direction, Driver, Event, Failure, Layout, Next, OpenRequest,
    Period, PlaybackWriter, Processing, RATE, Role, SampleFormat, Selection, Stats, Status, Stream,
    StreamConfig, Time, Wake, WhenLost, capture, playback,
};

const PLAYBACK: Direction = Direction::Playback;
const CAPTURE: Direction = Direction::Capture;

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

/// The sample with this number, for sound that only carries its own position. An `f32` holds it
/// exactly for almost six minutes. Never 0, so silence stands out.
fn code(number: u64) -> f32 {
    (number + 1) as f32 / 16_777_216.0
}

fn number(sample: f32) -> Option<u64> {
    let number = (sample * 16_777_216.0) as u64;
    number.checked_sub(1)
}

/// A piece of the recording: samples, time, lost before, first of a device.
type Piece = (Vec<f32>, Time, u64, bool);

enum Engine {
    /// Reads at once.
    Reader(CaptureReader, Vec<Piece>),
    /// Writes numbered samples. Also notes when each fill said that its first sample is heard.
    Writer {
        writer: PlaybackWriter,
        sent: u64,
        promises: Vec<(u64, Time)>,
        /// From the moment that sound is written until it is heard.
        delays: Vec<Duration>,
        fills: Vec<usize>,
    },
}

struct Rig {
    fake: Arc<Fake>,
    driver: Driver,
    stream: Stream,
    events: Arc<Mutex<Vec<(Time, Event)>>>,
    /// When the driver wants to run again.
    due: Time,
    engine: Engine,
    /// The thread of the engine runs this much after it is called.
    engine_late: Duration,
    engine_due: Option<Time>,
    steps: u64,
}

impl Rig {
    fn new(fake: &Arc<Fake>, direction: Direction, config: StreamConfig) -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        let on_event = {
            let (events, fake) = (events.clone(), fake.clone());
            move |event| events.lock().unwrap().push((fake.now(), event))
        };
        let (driver, engine) = match direction {
            Direction::Capture => {
                let (driver, reader) = capture(fake.clone(), config, on_event);
                (driver, Engine::Reader(reader, Vec::new()))
            }
            Direction::Playback => {
                let (driver, writer) = playback(fake.clone(), config, on_event);
                let engine = Engine::Writer {
                    writer,
                    sent: 0,
                    promises: Vec::new(),
                    delays: Vec::new(),
                    fills: Vec::new(),
                };
                (driver, engine)
            }
        };
        Self {
            fake: fake.clone(),
            stream: driver.handle(),
            driver,
            events,
            due: Time::ZERO,
            engine,
            engine_late: Duration::ZERO,
            engine_due: None,
            steps: 0,
        }
    }

    fn run_for(&mut self, duration: Duration) {
        let end = self.fake.now() + duration;
        loop {
            self.settle();
            let wanted = [self.fake.next(), self.engine_due, Some(self.due)];
            let next = wanted.into_iter().flatten().min().unwrap_or(end);
            if next >= end {
                self.fake.advance(end);
                self.settle();
                return;
            }
            self.fake.advance(next);
        }
    }

    /// Lets both other threads do what is due now.
    fn settle(&mut self) {
        let now = self.fake.now();
        loop {
            // Like the real thread, it runs again at once if it was called during a step.
            if !self.driver.is_awake() && now < self.due {
                break;
            }
            self.steps += 1;
            self.due = self.driver.step(now).unwrap_or(Time::MAX);
        }
        let awake = match &self.engine {
            Engine::Reader(reader, _) => reader.is_awake(),
            Engine::Writer { writer, .. } => writer.is_awake(),
        };
        if awake && self.engine_due.is_none() {
            self.engine_due = Some(now + self.engine_late);
        }
        if self.engine_due.is_some_and(|due| due <= now) {
            self.engine_due = None;
            self.engine_runs();
        }
    }

    fn engine_runs(&mut self) {
        match &mut self.engine {
            Engine::Reader(reader, pieces) => reader.read(|piece| {
                let samples = piece.samples.to_vec();
                pieces.push((samples, piece.time, piece.lost, piece.first));
            }),
            Engine::Writer {
                writer,
                sent,
                promises,
                delays,
                fills,
            } => {
                let promise = writer.heard_at();
                let first = *sent;
                let count = writer.fill(|out| {
                    for sample in out {
                        *sample = code(*sent);
                        *sent += 1;
                    }
                });
                assert_eq!(count as u64, *sent - first);
                if count > 0 {
                    fills.push(count);
                    promises.extend(promise.map(|time| (first, time)));
                    delays.extend(promise.map(|time| time.saturating_sub(self.fake.now())));
                }
            }
        }
    }

    fn events(&self) -> Vec<Event> {
        let mut events = self.events.lock().unwrap();
        events.drain(..).map(|(_, event)| event).collect()
    }

    fn pieces(&mut self) -> Vec<Piece> {
        match &mut self.engine {
            Engine::Reader(_, pieces) => std::mem::take(pieces),
            Engine::Writer { .. } => panic!("not a microphone"),
        }
    }

    fn writer(&mut self) -> &mut PlaybackWriter {
        match &mut self.engine {
            Engine::Writer { writer, .. } => writer,
            Engine::Reader(..) => panic!("not a loudspeaker"),
        }
    }

    /// Closes the stream and returns what was heard.
    fn finish(&mut self, device: &DeviceId) -> Vec<Played> {
        self.due = Time::ZERO;
        // The rig keeps a handle, so close by its command.
        let handle = std::mem::replace(&mut self.stream, self.driver.handle());
        handle.close();
        self.settle();
        assert_eq!(self.stream.status(), Status::Closed);
        self.fake.take_played(device)
    }
}

/// Checks that the numbered samples come in order. Returns how many silent frames there are after
/// the first sound, and how many samples were skipped.
fn check(played: &Played) -> (u64, u64) {
    let start = played.samples.iter().position(|sample| *sample != 0.0);
    let sound = &played.samples[start.expect("no sound at all")..];
    let (mut silent, mut skipped, mut last) = (0, 0, None);
    for sample in sound {
        let Some(number) = number(*sample) else {
            silent += 1;
            continue;
        };
        if let Some(last) = last {
            assert!(number > last, "sound was repeated");
            skipped += number - last - 1;
        }
        last = Some(number);
    }
    (silent, skipped)
}

fn speaker(fake: &Fake, spec: Spec) -> DeviceId {
    let id = fake.add(PLAYBACK, "speaker", spec);
    fake.set_default(PLAYBACK, Some(&id));
    id
}

fn microphone(fake: &Fake, spec: Spec) -> DeviceId {
    let id = fake.add(CAPTURE, "microphone", spec);
    fake.set_default(CAPTURE, Some(&id));
    fake.set_room(&id, room);
    id
}

/// 440 Hz, so that a wrong time shows as a wrong phase.
fn room(time: f64) -> f32 {
    (std::f64::consts::TAU * 440.0 * time).sin() as f32 * 0.5
}

fn started(event: &Event) -> bool {
    matches!(event, Event::Started(_))
}

fn stopped(device: Option<&DeviceId>, why: Failure, next: Next) -> Event {
    Event::Stopped {
        device: device.cloned(),
        why,
        next,
    }
}

// Sound and delay

#[test]
fn playback_has_no_fault_and_the_delay_that_the_design_says() {
    // USB devices with the driver of Windows, an onboard device, one in between, and one that has
    // 10 ms only. Period, and all frames that wait for the device.
    for (shortest, filled) in [(336, 336), (128, 256), (144, 288), (480, 480)] {
        for seed in 0..3 {
            let fake = Fake::new(seed);
            let mut spec = Spec {
                jitter: Duration::from_micros(500),
                ppm: 100.0,
                ..Spec::default()
            };
            spec.periods.shortest = shortest;
            let device = speaker(&fake, spec);
            let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
            rig.engine_late = Duration::from_micros(700);
            rig.run_for(secs(10));
            assert!(rig.stream.stats().is_clean(), "{:?}", rig.stream.stats());
            assert_eq!(rig.writer().level(), filled);
            let Engine::Writer {
                promises, delays, ..
            } = &rig.engine
            else {
                unreachable!()
            };
            let promises = promises.clone();
            // The slack of 5 ms, or whole periods if that is less than 1 ms more, and the latency of
            // the device. The jitter and the engine take a part of it.
            let slack = if filled == 288 {
                ms(6)
            } else {
                ms(5) + Duration::from_micros(400)
            };
            let longest = delays[10..].iter().max().unwrap();
            assert!(*longest <= slack + ms(1), "{shortest}: {longest:?}");

            let played = rig.finish(&device).remove(0);
            assert_eq!(check(&played), (0, 0));
            assert_eq!(played.starved, 0);
            // The device takes what waits, and then the first sample of the engine.
            let first = played.samples.iter().position(|s| *s != 0.0).unwrap();
            for (sent, promise) in &promises[10..] {
                let heard = played.time(first + *sent as usize);
                let error = heard.as_secs_f64() - promise.as_secs_f64();
                assert!(error.abs() < 0.000_05, "{error}");
            }
            assert!(first <= filled, "{first} frames before the first sound");
        }
    }
}

/// Official Mumble's delay moved by up to 10 ms with the phase between the clocks of the two devices
/// (measured in PR #6). Here it may only move by the two short periods.
#[test]
fn the_phase_between_two_devices_matters_little() {
    let mut ages = Vec::new();
    for phase in 0..40 {
        let fake = Fake::new(phase);
        let mut spec = Spec::default();
        speaker(&fake, spec.clone());
        spec.periods.shortest = 336;
        microphone(&fake, spec);
        let mut input = Rig::new(&fake, CAPTURE, StreamConfig::default());
        let mut output = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        input.run_for(Duration::from_micros(phase * 251));
        // One step at a time for both, because they share the clock.
        let end = fake.now() + ms(300);
        while fake.now() < end {
            input.settle();
            output.settle();
            fake.advance(fake.next().unwrap_or(end).min(end));
        }
        input.settle();
        output.settle();
        // How old the newest recorded sound is when the next sample is heard.
        let newest = input.pieces().last().map(|piece| {
            let length = piece.0.len() as f64 / f64::from(RATE);
            piece.1 + Duration::from_secs_f64(length)
        });
        ages.push(output.writer().heard_at().unwrap() - newest.unwrap());
    }
    let least = *ages.iter().min().unwrap();
    let most = *ages.iter().max().unwrap();
    println!("{least:?} to {most:?}");
    assert!(most - least <= ms(10), "{least:?} to {most:?}");
    // Buffer and latency are 6 + 1 ms. The longest wait for a packet is 7 ms, and that for the next
    // round of the loudspeaker 3 ms.
    assert!(most <= ms(17), "{most:?}");
}

#[test]
fn a_microphone_gives_the_sound_with_the_right_time() {
    for (rate, format, channels, stamps_end) in [
        (48_000, SampleFormat::F32, 2, false),
        (48_000, SampleFormat::F32, 2, true),
        (48_000, SampleFormat::I16, 1, false),
        (44_100, SampleFormat::I24, 2, true),
        (96_000, SampleFormat::I32, 4, false),
        (16_000, SampleFormat::I16, 1, true),
    ] {
        let fake = Fake::new(1);
        let mut spec = Spec {
            rate,
            layout: Layout { format, channels },
            jitter: Duration::from_micros(500),
            ppm: -80.0,
            stamps_end,
            ..Spec::default()
        };
        spec.periods.default = rate / 100;
        spec.periods.longest = rate / 100;
        microphone(&fake, spec);
        let mut rig = Rig::new(&fake, CAPTURE, StreamConfig::default());
        rig.run_for(secs(10));
        assert!(rig.stream.stats().is_clean());

        let pieces = rig.pieces();
        let total: usize = pieces.iter().map(|piece| piece.0.len()).sum();
        assert!((total as f64 / 480_000.0 - 1.0).abs() < 0.002, "{total}");
        assert!(pieces[0].3 && pieces[1..].iter().all(|piece| !piece.3));
        let mut worst = 0.0f64;
        // The filter of the converter needs a moment.
        for (samples, time, lost, _) in &pieces[5..] {
            assert_eq!(*lost, 0);
            for (index, sample) in samples.iter().enumerate() {
                let time = time.as_secs_f64() + index as f64 / f64::from(RATE);
                worst = worst.max(f64::from((sample - room(time)).abs()));
            }
        }
        // A time that is off by one sample would give 0.029 here.
        println!("{rate} {stamps_end}: {worst}");
        assert!(worst < 0.002, "{rate} {stamps_end}: {worst}");
    }
}

/// The filter of a converter remembers sound. Over a gap that would be sound from the wrong time.
#[test]
fn sound_from_before_a_gap_is_not_heard_after_it() {
    /// A tone that ends in the middle of the gap.
    fn ending(time: f64) -> f32 {
        if time < 3.02 { room(time) } else { 0.0 }
    }
    for rate in [16_000, 44_100, 48_000, 96_000] {
        for (heard, ends) in [(ending as fn(f64) -> f32, true), (room, false)] {
            let fake = Fake::new(26);
            let mut spec = Spec {
                rate,
                buffer: rate / 50,
                ..Spec::default()
            };
            spec.periods.default = rate / 100;
            spec.periods.longest = rate / 100;
            let device = microphone(&fake, spec);
            fake.set_room(&device, heard);
            let mut rig = Rig::new(&fake, CAPTURE, StreamConfig::default());
            rig.run_for(ms(1_980));
            fake.delay(&device, ms(70));
            rig.run_for(secs(1));

            let pieces = rig.pieces();
            let mut gaps = (0..pieces.len()).filter(|index| pieces[*index].2 > 0);
            let gap = gaps.next().expect("no gap");
            assert_eq!(gaps.next(), None);
            // Where the piece before the gap ends, plus what is missing, the next one begins.
            let time = |index: usize| pieces[index].1.as_secs_f64();
            let missing = (pieces[gap - 1].0.len() as u64 + pieces[gap].2) as f64;
            let error = time(gap) - time(gap - 1) - missing / f64::from(RATE);
            assert!(error.abs() < 2.1 / f64::from(RATE), "{rate}: {error}");
            let start = time(gap) + if ends { 0.0 } else { 0.003 };
            for (samples, time, ..) in &pieces[gap..] {
                for (index, sample) in samples.iter().enumerate() {
                    let time = time.as_secs_f64() + index as f64 / f64::from(RATE);
                    let error = f64::from((sample - heard(time)).abs());
                    assert!(time < start || error < 0.002, "{rate}: {error} at {time}");
                }
            }
        }
    }
}

#[test]
fn any_size_of_callback_works() {
    for (least, most) in [(1, 96), (96, 96), (1, 4096), (4096, 4096)] {
        for seed in 0..4 {
            let fake = Fake::new(seed);
            let spec = Spec {
                rounds: Rounds::Any(least, most),
                buffer: 8192,
                ..Spec::default()
            };
            let device = speaker(&fake, spec.clone());
            microphone(&fake, spec);
            let mut output = Rig::new(&fake, PLAYBACK, StreamConfig::default());
            output.run_for(secs(5));
            let stats = output.stream.stats();
            let played = output.finish(&device).remove(0);
            assert_eq!(check(&played), (0, 0), "{least} to {most}");
            assert!(stats.is_clean(), "{least} to {most}: {stats:?}");

            let mut input = Rig::new(&fake, CAPTURE, StreamConfig::default());
            input.run_for(secs(5));
            assert!(input.stream.stats().is_clean());
            let frames: usize = input.pieces().iter().map(|piece| piece.0.len()).sum();
            assert!(frames + 4096 >= 240_000, "{frames}");
        }
    }
}

/// The playout thread can begin at any moment: before the device starts, or many rounds later. Until
/// then the device plays silence. None of that may stay behind as delay, and `heard_at` has to be
/// right.
#[test]
fn no_start_leaves_delay_behind() {
    for shortest in [144, 336, 480] {
        let mut found = Vec::new();
        for start in 0..120u64 {
            let fake = Fake::new(start);
            let mut spec = Spec {
                jitter: Duration::from_micros(50),
                ..Spec::default()
            };
            spec.periods.shortest = shortest;
            let device = speaker(&fake, spec);
            // Another program had a longer period until now, or had not.
            fake.fix_period(&device, (start % 2 == 0).then_some(480));
            let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
            rig.engine_due = Some(Duration::from_micros(start * 250));
            rig.run_for(Duration::from_micros(start * 170));
            fake.fix_period(&device, None);
            rig.run_for(secs(1));
            let level = rig.writer().level();
            let Engine::Writer {
                promises, delays, ..
            } = &rig.engine
            else {
                unreachable!()
            };
            // Old enough to be heard by now, also if more waits after a shortage.
            let (promise, last) = (promises[promises.len() - 60], delays[delays.len() - 60]);
            if rig.stream.stats().is_clean() {
                found.push((level, last));
            }
            // The last one, if the driver opened the device again.
            let played = rig.finish(&device).pop().unwrap();
            let heard = played.samples.iter().position(|s| *s == code(promise.0));
            let off = played.time(heard.unwrap()).as_secs_f64() - promise.1.as_secs_f64();
            assert!(off.abs() < 0.000_1, "{shortest} {start}: {off}");
        }
        assert!(found.len() > 30, "{}", found.len());
        let least = found.iter().map(|f| f.1).min().unwrap();
        let most = found.iter().map(|f| f.1).max().unwrap();
        println!(
            "{shortest}: {} clean starts, {least:?} to {most:?}",
            found.len()
        );
        assert!(
            most - least < Duration::from_micros(300),
            "{least:?} {most:?}"
        );
    }
}

/// The device of the measurement: 7 ms at best, and a stream that starts before the device has
/// changed to that period is heard 8 ms later for as long as it runs.
fn slow_to_change(changes: Duration) -> Spec {
    let mut spec = Spec {
        jitter: Duration::from_micros(50),
        changes,
        extra: ms(8),
        ..Spec::default()
    };
    spec.periods.shortest = 336;
    spec
}

/// How much later than told each delivery was heard, in ms, with the number of its first sample. And the number
/// of each sample that was heard right after silence.
fn told_too_early(mut rig: Rig, device: &DeviceId) -> (Vec<(u64, f64)>, Vec<u64>) {
    let Engine::Writer { promises, .. } = &rig.engine else {
        unreachable!()
    };
    let promises = promises.clone();
    let played = rig.finish(device).pop().unwrap();
    let mut numbers = HashMap::new();
    for (at, sample) in played.samples.iter().enumerate() {
        numbers.extend(number(*sample).map(|number| (number, at)));
    }
    let heard = |(first, told): &(u64, Time)| {
        let at = numbers.get(first)?;
        let off = played.time(*at).as_secs_f64() - told.as_secs_f64();
        Some((*first, off * 1e3))
    };
    let mut after_silence = Vec::new();
    let mut silent = true;
    for sample in &played.samples {
        let number = number(*sample);
        after_silence.extend(number.filter(|_| silent));
        silent = number.is_none();
    }
    // The last ones were still waiting at the end.
    (promises.iter().filter_map(heard).collect(), after_silence)
}

/// PulseAudio gives no position. Then the time comes from what waits, and the latency that it tells.
#[test]
fn heard_at_is_right_without_a_position() {
    for shortest in [48, 144, 336, 480] {
        for blind in [false, true] {
            let fake = Fake::new(6);
            let mut spec = Spec {
                blind,
                ..seven_ms()
            };
            spec.periods.shortest = shortest;
            let device = speaker(&fake, spec);
            let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
            rig.run_for(ms(300));
            let (wrong, _) = told_too_early(rig, &device);
            assert!(wrong.len() > 20, "{shortest}, {blind}: {}", wrong.len());
            let found = wrong.iter().find(|(_, off)| off.abs() > 0.01);
            assert_eq!(found, None, "{shortest}, {blind}");
        }
    }
}

/// The device plays a silent round while its buffer is empty, and sound that comes then is heard after it. At
/// the start, and after a hole by either thread, at each moment within a round.
#[test]
fn heard_at_is_right_after_an_empty_buffer() {
    for (shortest, blind) in [48, 144, 336, 480]
        .map(|p| [(p, false), (p, true)])
        .concat()
    {
        for (at, what) in ["start", "playout thread", "audio thread"]
            .iter()
            .enumerate()
        {
            for moment in 0..20 {
                let fake = Fake::new(moment);
                let mut spec = Spec {
                    blind,
                    ..seven_ms()
                };
                spec.periods.shortest = shortest;
                let device = speaker(&fake, spec);
                let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
                let round = Duration::from_secs_f64(f64::from(shortest) / 48e3);
                let late = ms(30) + round.mul_f64(moment as f64 / 20.0);
                if at == 0 {
                    rig.engine_late = late;
                    while fills(&rig) == 0 {
                        rig.run_for(Duration::from_micros(50));
                    }
                    rig.engine_late = Duration::ZERO;
                }
                rig.run_for(ms(200));
                match at {
                    0 => {}
                    1 => next_call_is_late(&mut rig, late),
                    _ => fake.delay(&device, late),
                }
                rig.run_for(ms(200));
                let stats = rig.stream.stats();
                let holes = stats.underruns + stats.late;
                assert_eq!(holes > 0, at > 0, "{shortest}, {blind}, {what}, {moment}");
                let (wrong, after_silence) = told_too_early(rig, &device);
                // Without a position the time counts from when the audio thread ran, and that was late.
                let early = if blind && at == 2 {
                    round
                } else {
                    Duration::ZERO
                };
                let allowed = -early.as_secs_f64() * 1e3 - 0.01..0.01;
                // Only the first delivery of a normal start has no time, because nobody asked for it.
                let after_silence = &after_silence[usize::from(at > 0)..];
                assert!(
                    !after_silence.is_empty(),
                    "{shortest}, {blind}, {what}, {moment}"
                );
                for next in after_silence {
                    let is_there = wrong.iter().any(|(first, _)| first == next);
                    assert!(is_there, "{shortest}, {blind}, {what}, {moment}: {next}");
                }
                let found = wrong.iter().find(|(_, off)| !allowed.contains(off));
                assert_eq!(found, None, "{shortest}, {blind}, {what}, {moment}");
            }
        }
    }
}

/// Opens the loudspeaker and lets it play. Returns how long it took to start and the delay from
/// written until heard, after a check that `heard_at` was right about it.
fn delay_of_a_start(fake: &Arc<Fake>, device: &DeviceId) -> (Duration, Duration) {
    let begin = fake.now();
    let mut rig = Rig::new(fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(1));
    let started = rig.events.lock().unwrap()[0].0 - begin;
    assert!(rig.stream.stats().is_clean(), "{:?}", rig.stream.stats());
    let Engine::Writer {
        promises, delays, ..
    } = &rig.engine
    else {
        unreachable!()
    };
    let (promise, delay) = (promises[promises.len() - 30], delays[delays.len() - 30]);
    let played = rig.finish(device).pop().unwrap();
    let heard = played.samples.iter().position(|s| *s == code(promise.0));
    let off = played.time(heard.unwrap()).as_secs_f64() - promise.1.as_secs_f64();
    assert!(off.abs() < 0.000_1, "{off}");
    (started, delay)
}

/// A user starts when the device works with its default period, a second start follows on the first.
#[test]
fn a_normal_start_has_the_delay_of_a_second_one() {
    for changes in [0, 5, 20, 40, 80].map(ms) {
        let fake = Fake::new(3);
        let device = speaker(&fake, slow_to_change(changes));
        let (waited, first) = delay_of_a_start(&fake, &device);
        assert_eq!(fake.silences(&device), 1);
        assert!(waited <= changes + ms(3), "{waited:?}");
        let (at_once, second) = delay_of_a_start(&fake, &device);
        assert_eq!((at_once, fake.silences(&device)), (ms(0), 1));
        println!("{changes:?}: {first:?}, then {second:?}");
        assert!(
            first.abs_diff(second) < Duration::from_micros(200),
            "{changes:?}: {first:?}, then {second:?}"
        );
        // The device is back at its default some time later, so it is a normal start again.
        let later = fake.now() + secs(20);
        fake.advance(later);
        let (_, third) = delay_of_a_start(&fake, &device);
        assert_eq!(fake.silences(&device), 2);
        assert!(first.abs_diff(third) < Duration::from_micros(200));
    }
}

/// The silent stream has to stay until the real one is there.
#[test]
fn a_device_that_changes_back_at_once_has_no_time_to() {
    let mut found = Vec::new();
    for lingers in [0, 10_000].map(ms) {
        let fake = Fake::new(3);
        let mut spec = slow_to_change(ms(20));
        spec.lingers = lingers;
        let device = speaker(&fake, spec);
        found.push(delay_of_a_start(&fake, &device));
    }
    assert_eq!(found[0], found[1]);
}

/// How often the engine has delivered.
fn fills(rig: &Rig) -> usize {
    match &rig.engine {
        Engine::Writer { fills, .. } => fills.len(),
        Engine::Reader(..) => unreachable!(),
    }
}

/// Runs until the playout thread has delivered once more, and then makes its next call this late.
fn next_call_is_late(rig: &mut Rig, late: Duration) {
    for late in [Duration::ZERO, late] {
        let before = fills(rig);
        rig.engine_late = late;
        while fills(rig) == before {
            rig.run_for(Duration::from_micros(50));
        }
    }
    rig.engine_late = Duration::ZERO;
}

fn last_delay(rig: &Rig) -> Duration {
    match &rig.engine {
        Engine::Writer { delays, .. } => delays[delays.len() - 1],
        Engine::Reader(..) => unreachable!(),
    }
}

/// The silence before the first sound is no fault, but it may not hide one that follows.
#[test]
fn a_shortage_right_after_the_first_sound_is_counted_and_repaired() {
    for begin in 0..80 {
        for more in 0..3 {
            let fake = Fake::new(begin);
            let mut spec = Spec::default();
            spec.periods.shortest = 336;
            let device = speaker(&fake, spec);
            let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
            rig.engine_due = Some(fake.now() + Duration::from_micros(30_000 + begin * 350));
            for _ in 0..more {
                next_call_is_late(&mut rig, Duration::ZERO);
            }
            next_call_is_late(&mut rig, ms(12));
            rig.run_for(ms(500));
            let stats = rig.stream.stats();
            assert_eq!(
                (stats.underruns, stats.late),
                (1, 0),
                "{begin} {more}: {stats:?}"
            );
            // The playout thread is called at once from now on, so there is a whole round.
            let delay = last_delay(&rig);
            assert!(
                delay > Duration::from_micros(7_900),
                "{begin} {more}: {delay:?}"
            );
            let played = rig.finish(&device).remove(0);
            assert_eq!(check(&played).0, stats.missed, "{begin} {more}");
        }
    }
}

/// However long it takes, it is one fault, and the delay grows by one step for it.
#[test]
fn one_long_shortage_counts_once() {
    for late in [20, 50, 100, 1_000].map(ms) {
        let fake = Fake::new(1);
        let mut spec = Spec::default();
        spec.periods.shortest = 336;
        let device = speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(ms(500));
        for count in 1..=2 {
            next_call_is_late(&mut rig, late);
            rig.run_for(ms(500));
            let stats = rig.stream.stats();
            assert_eq!(
                (stats.underruns, stats.late),
                (count, 0),
                "{late:?}: {stats:?}"
            );
            // First the time that was left over, then one period more.
            assert_eq!(rig.writer().level(), 336 * count as usize, "{late:?}");
        }
        let stats = rig.stream.stats();
        let played = rig.finish(&device).remove(0);
        assert_eq!(check(&played).0, stats.missed);
    }
}

/// A loudspeaker as in the long run on a real one: a period of 7 ms and a buffer of 15 ms.
fn seven_ms() -> Spec {
    let mut spec = Spec {
        buffer: 738,
        ..Spec::default()
    };
    spec.periods.shortest = 336;
    spec
}

/// Runs for `duration`, and says after how much of it the delay became less.
fn time_until_less(rig: &mut Rig, duration: Duration) -> Option<Duration> {
    let (begin, before) = (rig.fake.now(), last_delay(rig));
    while rig.fake.now() < begin + duration {
        rig.run_for(ms(100));
        if last_delay(rig) + ms(1) < before {
            return Some(rig.fake.now() - begin);
        }
    }
    None
}

/// As seen on a real device: a busy computer left two holes with 33 ms in between.
#[test]
fn one_incident_is_one_step() {
    let fake = Fake::new(1);
    let device = speaker(&fake, seven_ms());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(ms(500));
    for (count, level) in [(2, 336), (4, 672), (6, 1_008)] {
        for _ in 0..2 {
            next_call_is_late(&mut rig, ms(25));
            rig.run_for(ms(33));
        }
        rig.run_for(ms(500));
        let stats = rig.stream.stats();
        assert_eq!((stats.underruns, stats.late), (count, 0), "{stats:?}");
        assert_eq!(rig.writer().level(), level);
    }
    let stats = rig.stream.stats();
    assert_eq!(check(&rig.finish(&device).remove(0)), (stats.missed, 0));
}

/// Three holes in a row are one bad moment, and no reason to open the device again.
#[test]
fn one_incident_is_one_reason_for_a_longer_period() {
    let fake = Fake::new(4);
    let device = speaker(&fake, seven_ms());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(ms(500));
    for _ in 0..3 {
        fake.delay(&device, ms(60));
        rig.run_for(ms(93));
    }
    rig.run_for(secs(1));
    assert!(rig.stream.stats().late > 2, "{:?}", rig.stream.stats());
    assert_eq!(fake.opened(&device), 1);
}

/// Nobody has to keep the delay of one bad moment for the whole evening. The way back leaves out
/// no sound and adds no silence.
#[test]
fn the_delay_goes_back_after_a_quiet_time() {
    // With 10 ms the second period does not fit in the buffer, and a part of it waits in the ring.
    for period in [336, 480] {
        let fake = Fake::new(1);
        let mut spec = seven_ms();
        spec.periods.shortest = period;
        let device = speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(secs(2));
        let mut delays = vec![last_delay(&rig)];
        for _ in 0..3 {
            next_call_is_late(&mut rig, ms(40));
            rig.run_for(ms(500));
            delays.push(last_delay(&rig));
        }
        assert!(delays.is_sorted() && delays[3] > delays[0] + ms(15));
        let stats = rig.stream.stats();
        while let Some(before) = delays.pop() {
            assert_eq!(last_delay(&rig), before);
            let less = time_until_less(&mut rig, secs(100));
            assert_eq!(less.is_some(), !delays.is_empty());
            if let Some(waited) = less {
                assert!(waited > secs(55) && waited < secs(61), "{waited:?}");
            }
        }
        assert_eq!(rig.stream.stats().underruns, stats.underruns);
        assert_eq!(check(&rig.finish(&device).remove(0)), (stats.missed, 0));
    }
}

/// The shortage that comes back after the way down was heard. So each time it takes twice as long
/// until that is tried again.
#[test]
fn a_shortage_that_comes_back_makes_the_next_wait_longer() {
    let fake = Fake::new(1);
    let device = speaker(&fake, seven_ms());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(2));
    for minutes in [1, 2, 4] {
        next_call_is_late(&mut rig, ms(12));
        rig.run_for(ms(500));
        let waited = time_until_less(&mut rig, secs(600)).unwrap();
        let expected = secs(60 * minutes);
        assert!(waited <= expected && waited + secs(1) > expected);
        // Soon after.
        rig.run_for(secs(10));
    }
    assert_eq!(rig.stream.stats().underruns, 3);
    assert_eq!(rig.finish(&device).len(), 1);
}

/// What a computer needs all the time it also keeps, without a new hole every few minutes to find
/// that out.
#[test]
fn a_computer_that_stays_too_busy_is_not_tried_again() {
    // How late the engine and the audio thread are, in micro seconds, and how often.
    for (engine, audio, every) in [
        (5_300, 0, secs(1)),
        (8_000, 0, secs(1)),
        (12_000, 0, secs(50)),
        (17_000, 0, secs(20)),
        (0, 8_000, secs(20)),
        (0, 13_000, secs(50)),
        (4_000, 5_000, secs(50)),
    ] {
        let fake = Fake::new(5);
        let device = speaker(&fake, seven_ms());
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(secs(2));
        let busy = |rig: &mut Rig, duration: Duration| {
            let end = rig.fake.now() + duration;
            while rig.fake.now() < end {
                if audio > 0 {
                    fake.delay(&device, Duration::from_micros(audio));
                }
                rig.engine_late = Duration::from_micros(engine);
                rig.run_for(ms(20));
                rig.engine_late = Duration::ZERO;
                rig.run_for(every - ms(20));
            }
        };
        busy(&mut rig, secs(200));
        let (stats, delay) = (rig.stream.stats(), last_delay(&rig));
        assert!(
            (1..=3).contains(&(stats.underruns + stats.late)),
            "{stats:?}"
        );
        busy(&mut rig, secs(900));
        let after = rig.stream.stats();
        assert_eq!(after.underruns + after.late, stats.underruns + stats.late);
        assert!(last_delay(&rig) + ms(1) > delay, "{engine} {audio}");
        // And when it is no longer busy, it goes back.
        assert!(
            time_until_less(&mut rig, secs(61)).is_some(),
            "{engine} {audio}"
        );
    }
}

/// The sound for a round was there in time, but the audio thread gave it to the device just after
/// that took the round. The step more was needed then, although nothing was missing.
#[test]
fn sound_that_did_not_reach_the_device_in_time_does_not_count() {
    // With 10 ms a part of the second period always waits in the ring, and that is no lateness.
    for (period, incidents) in [(336, 2), (336, 3), (480, 2), (480, 3)] {
        let fake = Fake::new(5);
        let mut spec = seven_ms();
        spec.periods.shortest = period;
        let device = speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(secs(2));
        for _ in 0..incidents {
            next_call_is_late(&mut rig, ms(40));
            rig.run_for(ms(500));
        }
        let stats = rig.stream.stats();
        let needed = 2 * period as usize;
        assert_eq!(rig.writer().level(), incidents * period as usize);
        for _ in 0..30 {
            fake.delay_filled(&device, ms(10));
            rig.run_for(secs(30));
            assert!(
                rig.writer().level() >= needed,
                "{period} {:?}",
                rig.fake.now()
            );
        }
        // One step was enough, so a second one is not kept.
        assert_eq!(rig.writer().level(), needed);
        let after = rig.stream.stats();
        assert_eq!((after.underruns, after.late), (stats.underruns, stats.late));
        // And without that it goes back.
        assert!(time_until_less(&mut rig, secs(61)).is_some());
    }
}

/// A computer that is too slow once in a while, just when everything seemed well again.
#[test]
fn trouble_every_few_minutes_makes_no_swing() {
    for every in [70, 100, 150].map(secs) {
        let fake = Fake::new(5);
        speaker(&fake, seven_ms());
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(secs(2));
        let mut heard = Vec::new();
        while fake.now() < secs(20 * 60) {
            let (before, minute) = (rig.stream.stats().underruns, fake.now().as_secs() / 60);
            next_call_is_late(&mut rig, ms(12));
            rig.run_for(every);
            if rig.stream.stats().underruns > before {
                heard.push(minute);
            }
        }
        // The first ones have to teach it. After that, every wait is long enough to see the next.
        assert!(heard.len() <= 4, "{every:?}: {heard:?}");
        assert!(
            heard.iter().all(|minute| *minute < 10),
            "{every:?}: {heard:?}"
        );
    }
}

/// One step does not prevent these, but several do. If a step only came when the next one is within a
/// minute, each of these would be heard, for hours. See "Tried and not taken" in the README.
#[test]
fn a_long_hold_up_that_comes_back_is_heard_less_in_the_end() {
    let fake = Fake::new(5);
    let device = speaker(&fake, seven_ms());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(2));
    // What the loudspeaker itself had nothing to play for, since the last time.
    let starved = || -> u64 {
        fake.take_heard(&device)
            .iter()
            .map(|part| part.starved)
            .sum()
    };
    starved();
    let mut heard = Vec::new();
    for count in 0..12 {
        let before = rig.stream.stats();
        next_call_is_late(&mut rig, ms(25));
        rig.run_for(secs(120));
        let after = rig.stream.stats();
        let missing = starved();
        assert_eq!(after.missed - before.missed, missing, "{count}");
        assert_eq!(after.underruns > before.underruns, missing > 0, "{count}");
        if missing > 0 {
            heard.push(count);
        }
    }
    assert_eq!(heard.first(), Some(&0), "{heard:?}");
    assert!(heard.iter().all(|count| *count < 8), "{heard:?}");
}

/// The same for a device that wants its sound at once, as on phones.
#[test]
fn the_ring_of_a_phone_gets_shorter_again() {
    let fake = Fake::new(2);
    let spec = Spec {
        rounds: Rounds::Any(96, 96),
        ..Spec::default()
    };
    let device = speaker(&fake, spec);
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(2));
    let level = rig.writer().level();
    for _ in 0..2 {
        next_call_is_late(&mut rig, ms(5));
        rig.run_for(ms(20));
    }
    rig.run_for(secs(1));
    let stats = rig.stream.stats();
    assert!(stats.underruns >= 2, "{stats:?}");
    let more = rig.writer().level();
    assert!(more > level && more <= level + 96, "{level} {more}");
    // It stays as long as it is needed.
    for _ in 0..8 {
        next_call_is_late(&mut rig, ms(3));
        rig.run_for(secs(30));
    }
    assert_eq!(rig.writer().level(), more);
    rig.run_for(secs(61));
    assert_eq!(rig.writer().level(), level);
    assert_eq!(rig.stream.stats().underruns, stats.underruns);
    assert_eq!(check(&rig.finish(&device).remove(0)), (stats.missed, 0));
}

/// Tests must not take the time of the threads that play the real sound of this computer.
#[test]
fn an_imagined_computer_raises_no_priority() {
    use brmble_device::Backend;
    assert!(Fake::new(1).raise_priority().is_none());
}

/// Without an end to the waiting there would be no sound. With it there is sound, but later.
#[test]
fn a_device_that_does_not_change_in_time_plays_anyway() {
    let fake = Fake::new(3);
    let device = speaker(&fake, slow_to_change(secs(3)));
    let (waited, first) = delay_of_a_start(&fake, &device);
    assert_eq!(waited, ms(90));
    let later = fake.now() + secs(5);
    fake.advance(later);
    let (_, second) = delay_of_a_start(&fake, &device);
    let more = first - second;
    assert!(
        more.abs_diff(ms(8)) < Duration::from_micros(200),
        "{more:?}"
    );
}

/// Another device or format is a normal start too, also when the stream runs already.
#[test]
fn a_change_of_device_or_format_leaves_no_delay_behind() {
    let fake = Fake::new(4);
    let one = speaker(&fake, slow_to_change(ms(20)));
    let two = fake.add(PLAYBACK, "headset", slow_to_change(ms(20)));
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    let mut found = Vec::new();
    for step in 0..3 {
        match step {
            0 => {}
            1 => fake.set_default(PLAYBACK, Some(&two)),
            _ => {
                // The format changes after the device had no stream for a while.
                fake.refuse(&two, Some(Failure::Busy));
                rig.run_for(secs(20));
                fake.refuse(&two, None);
                fake.change(&two, |spec| spec.layout.format = SampleFormat::I16);
            }
        }
        rig.run_for(secs(10));
        let Engine::Writer { delays, .. } = &rig.engine else {
            unreachable!()
        };
        found.push(delays[delays.len() - 1]);
    }
    assert_eq!((fake.silences(&one), fake.silences(&two)), (1, 2));
    println!("{found:?}");
    let (least, most) = (found.iter().min().unwrap(), found.iter().max().unwrap());
    assert!(*most - *least < Duration::from_micros(300), "{found:?}");
}

/// What another program holds is taken as it is, and costs no time.
#[test]
fn a_period_that_another_program_holds_is_no_reason_to_wait_long() {
    for (fixed, silences, waited) in [(144, 0, 0), (336, 0, 0), (480, 1, 90)] {
        let fake = Fake::new(5);
        let device = speaker(&fake, slow_to_change(ms(20)));
        fake.fix_period(&device, Some(fixed));
        let begin = fake.now();
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(ms(200));
        assert_eq!(
            rig.events.lock().unwrap()[0].0 - begin,
            ms(waited),
            "{fixed}"
        );
        assert_eq!(fake.silences(&device), silences, "{fixed}");
        rig.finish(&device);
    }
    // Nor does anything go first for a stream that wants the default period.
    let fake = Fake::new(5);
    let device = speaker(&fake, slow_to_change(ms(20)));
    let config = StreamConfig {
        period: Period::Default,
        ..StreamConfig::default()
    };
    let mut rig = Rig::new(&fake, PLAYBACK, config);
    rig.run_for(ms(200));
    assert_eq!(fake.silences(&device), 0);
    assert!(rig.stream.stats().is_clean());
}

/// Both threads together have 5 ms, however long a round is.
#[test]
fn both_threads_share_the_time_of_one_round() {
    for (engine, clean) in [(2_700, true), (3_400, true), (5_100, false)] {
        let fake = Fake::new(6);
        let mut spec = Spec {
            jitter: Duration::from_micros(500),
            ..Spec::default()
        };
        spec.periods.shortest = 336;
        let device = speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(ms(500));
        rig.engine_late = Duration::from_micros(engine);
        rig.run_for(secs(10));
        let stats = rig.stream.stats();
        assert_eq!(stats.is_clean(), clean, "{engine}: {stats:?}");
        // Once sound was missing, the engine is called at once. So that happens once.
        assert_eq!(stats.underruns, u64::from(!clean));
        assert!(stats.slowest >= Duration::from_micros(engine));
        assert_eq!(rig.finish(&device).remove(0).starved == 0, clean);
    }
}

/// A call that is still open must not be forgotten when the next one comes.
#[test]
fn the_slowest_time_counts_from_the_oldest_open_call() {
    for engine in [3, 8, 16, 30] {
        let fake = Fake::new(8);
        let mut spec = Spec::default();
        spec.periods.shortest = 336;
        speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(ms(500));
        rig.engine_late = ms(engine);
        rig.run_for(ms(8));
        rig.engine_late = Duration::ZERO;
        rig.run_for(ms(200));
        let slowest = rig.stream.stats().slowest;
        assert!(slowest >= ms(engine), "{engine}: {slowest:?}");
        assert!(slowest < ms(engine + 1), "{engine}: {slowest:?}");
    }
}

/// The one who was too late gets the blame, because each has another cure.
#[test]
fn a_late_timer_is_no_fault_of_the_engine() {
    for (timer, engine, late, underruns) in [
        // Micro seconds that each is late, and what is counted.
        (0, 0, 0, 0),
        (2_000, 1_000, 0, 0),
        (4_500, 1_000, 1, 0),
        (9_000, 1_000, 1, 0),
        (0, 5_500, 0, 1),
        (500, 5_500, 0, 1),
    ] {
        let fake = Fake::new(8);
        let mut spec = Spec {
            jitter: Duration::from_micros(100),
            ..Spec::default()
        };
        spec.periods.shortest = 336;
        let device = speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(ms(500));
        fake.delay_timer(&device, Duration::from_micros(timer));
        rig.engine_late = Duration::from_micros(engine);
        rig.run_for(ms(100));
        let stats = rig.stream.stats();
        let faults = (stats.late, stats.underruns);
        assert_eq!(faults, (late, underruns), "{timer} {engine}: {stats:?}");
        let starved = rig.finish(&device).remove(0).starved;
        assert_eq!(starved, stats.starved + stats.missed);
    }
}

#[test]
fn a_loudspeaker_at_another_rate_gets_the_same_sound() {
    for rate in [44_100, 96_000, 192_000, 16_000] {
        let fake = Fake::new(2);
        let mut spec = Spec {
            rate,
            jitter: Duration::from_micros(300),
            buffer: rate / 40,
            ..Spec::default()
        };
        spec.periods.default = rate / 100;
        spec.periods.longest = rate / 100;
        spec.periods.shortest = rate / 400;
        spec.periods.step = 1;
        let device = speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(secs(10));
        assert!(rig.stream.stats().is_clean());
        let played = rig.finish(&device).remove(0);
        assert_eq!(played.starved, 0);
        // The numbers form a ramp. After the filter it is still one, at another slope.
        // A sample of the engine that is lost or added anywhere makes a step of 1.
        let ramp = &played.samples[rate as usize / 10..];
        let expected = 100.0 * f64::from(RATE) / f64::from(rate);
        for part in ramp.windows(101) {
            let error = f64::from(part[100] - part[0]) * 16_777_216.0 - expected;
            assert!(error.abs() < 0.7, "{rate}: {error}");
        }
    }
}

// Faults

#[test]
fn an_audio_thread_that_is_late_is_counted_and_gets_more_time() {
    let fake = Fake::new(3);
    let device = speaker(&fake, Spec::default());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(2));
    // Within the 6 ms in the buffer.
    fake.delay(&device, ms(4));
    rig.run_for(secs(2));
    assert!(rig.stream.stats().is_clean(), "{:?}", rig.stream.stats());
    fake.delay(&device, ms(8));
    rig.run_for(secs(2));
    let stats = rig.stream.stats();
    assert_eq!(stats.late, 1);
    // The same again is no longer too late, because the buffer now holds one period more.
    fake.delay(&device, ms(7));
    rig.run_for(secs(2));
    assert_eq!(rig.stream.stats().late, 1);
    let played = rig.finish(&device).remove(0);
    // What was missing is about what the thread was late by, and nothing was thrown away.
    assert!(
        played.starved > 0 && played.starved < 480,
        "{}",
        played.starved
    );
    assert_eq!(check(&played).1, 0);
}

/// Whether the device ran dry depends on the moment within a round, not on how late the thread was.
/// So compare with what the loudspeaker really played.
#[test]
fn silence_of_the_device_is_counted_to_the_frame() {
    // The numbers of the stream before the hold-up and at the end, and what was missing.
    let play = |seed: u64, delay: Duration| {
        let fake = Fake::new(seed);
        let mut spec = Spec {
            rate: if seed.is_multiple_of(4) {
                44_100
            } else {
                48_000
            },
            ppm: [-200.0, 0.0, 200.0][seed as usize / 4 % 3],
            jitter: Duration::from_micros(seed % 5 * 700),
            wobble: Duration::from_micros(seed % 7 * 50),
            ..Spec::default()
        };
        if seed.is_multiple_of(3) {
            spec.periods.shortest = 480;
        }
        let device = speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(ms(1_500 + seed * 31 % 97));
        let before = rig.stream.stats();
        fake.delay(&device, delay);
        rig.run_for(ms(1_500));
        let stats = rig.stream.stats();
        (before, stats, rig.finish(&device).remove(0).starved)
    };
    let (mut wrong, mut dry, mut own) = (Vec::new(), 0, Vec::new());
    for seed in 0..500u64 {
        let delay = Duration::from_micros(seed * 7_919 % 28_000);
        let (before, stats, starved) = play(seed, delay);
        dry += u32::from(starved > 0);
        let times = stats.late + stats.underruns;
        let counted = stats.starved + stats.missed;
        // The wobble is at most 0.3 ms, which is 15 frames.
        if (times > 0) != (starved > 0) || counted.abs_diff(starved) > 16 * times {
            wrong.push((seed, starved, stats));
        }
        // Less than this can also be the sum of small delays of both threads.
        if before.is_clean() && starved > 0 && delay > ms(16) {
            // With much jitter a case can have a hole of its own. The hold-up moves the rounds after
            // it, so such a hole can be at another place. That is why this counts per case.
            let (_, calm, _) = play(seed, Duration::ZERO);
            if !calm.is_clean() {
                own.push(seed);
            }
            let name = format!("{seed}: {stats:?}, without the hold-up {calm:?}");
            assert_eq!(stats.late, calm.late + 1, "{name}");
            assert!(stats.missed <= calm.missed, "{name}");
        }
    }
    let few = &wrong[..wrong.len().min(5)];
    assert!(
        wrong.is_empty(),
        "{} of 500 wrong, such as {few:?}",
        wrong.len()
    );
    // Enough cases of both kinds.
    assert!(dry > 50 && 500 - dry > 50, "{dry}");
    // More would say that the queue got worse without any hold-up.
    assert!(own.len() <= 2, "{own:?}");
}

fn running(status: Status) -> (u32, u32) {
    match status {
        Status::Running(info) => (info.period, info.longest),
        other => panic!("{other:?}"),
    }
}

/// On Windows the shortest period that anybody asks for counts for everybody.
#[test]
fn the_period_that_another_program_causes_is_reported_and_does_no_harm() {
    let fake = Fake::new(24);
    let device = speaker(&fake, Spec::default());
    let config = StreamConfig {
        period: Period::Default,
        ..StreamConfig::default()
    };
    fake.fix_period(&device, Some(144));
    let mut rig = Rig::new(&fake, PLAYBACK, config);
    rig.run_for(secs(2));
    let events = rig.events();
    assert!(matches!(&events[..], [Event::Started(info)] if info.period == 144));
    assert_eq!(running(rig.stream.status()), (144, 480));
    for (fixed, period) in [(None, 480), (Some(336), 336), (None, 480)] {
        fake.fix_period(&device, fixed);
        rig.run_for(secs(6));
        let events = rig.events();
        assert!(matches!(&events[..], [Event::Period(info)] if info.period == period));
        assert_eq!(running(rig.stream.status()), (period, 480));
    }
    assert!(rig.stream.stats().is_clean(), "{:?}", rig.stream.stats());
    assert_eq!(rig.finish(&device).remove(0).starved, 0);
}

/// Another program can do this at any moment: between two rounds, and while the playout thread is not
/// called yet. As long as both threads are on time, no sound may be missing.
#[test]
fn a_change_of_the_period_at_any_moment_does_no_harm() {
    let mut wrong = Vec::new();
    for asked in [480, 384, 336] {
        for other in [144, 240, 336, 400] {
            if other >= asked {
                continue;
            }
            // Each step is a bit longer than whole rounds of both lengths, so it moves through them.
            for quarter in 0..48 {
                let fake = Fake::new(31);
                let mut spec = Spec {
                    jitter: Duration::from_micros(300),
                    ..Spec::default()
                };
                spec.periods.shortest = asked;
                let device = speaker(&fake, spec);
                let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
                rig.engine_late = ms(1);
                rig.run_for(ms(500) + Duration::from_micros(quarter * 250));
                for _ in 0..3 {
                    fake.fix_period(&device, Some(other));
                    rig.run_for(ms(200));
                    fake.fix_period(&device, None);
                    rig.run_for(ms(200));
                }
                let stats = rig.stream.stats();
                let starved = rig.finish(&device).remove(0).starved;
                if starved > 0 || !stats.is_clean() {
                    wrong.push((asked, other, quarter, starved, stats.late, stats.underruns));
                }
            }
        }
    }
    let few = &wrong[..wrong.len().min(5)];
    assert!(wrong.is_empty(), "{} wrong: {few:?}", wrong.len());
}

/// PulseAudio says how much the device takes, a moment after that changed. Then no more is ready than those
/// rounds need, and the way back to long ones costs one hole at most.
#[test]
fn a_device_that_tells_its_rounds_gets_what_they_need() {
    let mut holes = 0;
    for quarter in 0..160 {
        let fake = Fake::new(quarter);
        let mut spec = Spec {
            jitter: Duration::from_micros(300),
            tells: Some(ms(1)),
            blind: quarter >= 80,
            ..Spec::default()
        };
        spec.periods.shortest = 480;
        let device = speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.engine_late = ms(1);
        rig.run_for(ms(500) + Duration::from_micros(quarter * 250));
        assert_eq!(rig.writer().level(), 480);
        for _ in 0..3 {
            let before = rig.stream.stats();
            fake.vary_period(&device, Some((24, 48)));
            rig.run_for(ms(100));
            assert_eq!(rig.writer().level(), 240);
            // What is ready, one round, and the latency of the device.
            assert!(last_delay(&rig) <= ms(7), "{:?}", last_delay(&rig));
            let short = rig.stream.stats();
            assert_eq!(
                (short.late, short.underruns),
                (before.late, before.underruns)
            );

            fake.vary_period(&device, None);
            rig.run_for(ms(200));
            assert_eq!(rig.writer().level(), 480);
            let after = rig.stream.stats();
            // 240 were ready, without the two short rounds that the engine is behind.
            let new = after.late + after.underruns - short.late - short.underruns;
            let silent = after.starved + after.missed - short.starved - short.missed;
            assert!(
                new <= 1 && silent <= 336,
                "{quarter}: {new} holes, {silent} frames"
            );
            holes += new;
        }
        let stats = rig.stream.stats();
        let played = rig.finish(&device).remove(0);
        assert_eq!(
            check(&played),
            (stats.starved + stats.missed, 0),
            "{quarter}"
        );
    }
    assert!(holes > 0, "a hole that never comes needs no answer");
}

/// The engine is late just when the rounds get long again, so the first long one finds less than a short
/// one. That part of the hole is known before the device says how long the round was.
#[test]
fn a_hole_that_was_known_in_part_is_counted_once() {
    let mut holes = 0;
    for step in 0..400 {
        let fake = Fake::new(step);
        let mut spec = Spec {
            jitter: Duration::from_micros(100),
            tells: Some(ms(1)),
            blind: true,
            ..Spec::default()
        };
        spec.periods.shortest = 480;
        let device = speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(ms(500));
        fake.vary_period(&device, Some((24, 48)));
        rig.run_for(ms(200));
        let before = rig.stream.stats();
        rig.engine_late = ms(8);
        rig.run_for(Duration::from_micros(4_000 + step * 5));
        fake.vary_period(&device, None);
        rig.run_for(ms(30));
        rig.engine_late = Duration::ZERO;
        rig.run_for(ms(300));
        let stats = rig.stream.stats();
        let counted = stats.starved + stats.missed;
        holes += u32::from(counted > before.starved + before.missed);
        let played = rig.finish(&device).remove(0);
        let (silent, lost) = check(&played);
        // Without a position nobody sees half of a short round.
        assert!(
            counted.abs_diff(silent) <= 24,
            "{step}: {silent}, {stats:?}"
        );
        assert_eq!(lost, 0, "{step}");
    }
    assert!(holes > 300, "{holes}");
}

/// What the device took from its buffer has to do then.
#[test]
fn a_hole_is_counted_right_without_a_position_too() {
    for late in [12, 20, 190, 1_190].map(ms) {
        for quarter in 0..40 {
            let fake = Fake::new(quarter);
            let mut spec = Spec {
                jitter: Duration::from_micros(300),
                blind: true,
                ..Spec::default()
            };
            spec.periods.shortest = 480;
            let device = speaker(&fake, spec);
            let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
            rig.run_for(ms(500) + Duration::from_micros(quarter * 250));
            next_call_is_late(&mut rig, late);
            rig.run_for(secs(1));
            let stats = rig.stream.stats();
            assert_eq!((stats.underruns, stats.late), (1, 0), "{late:?}: {stats:?}");
            let played = rig.finish(&device).remove(0);
            assert_eq!(check(&played), (stats.missed, 0), "{late:?}");
        }
    }
}

/// If the engine is late while the period gets longer again, a part of a round can be missing.
#[test]
fn small_pieces_of_silence_are_counted_too() {
    let (mut wrong, mut small) = (Vec::new(), 0);
    for seed in 0..600u64 {
        let fake = Fake::new(seed);
        let asked = [480, 336, 384][seed as usize % 3];
        let other = [144, 240, 304][seed as usize / 3 % 3];
        let mut spec = Spec {
            jitter: Duration::from_micros(seed % 5 * 100),
            wobble: Duration::from_micros(seed % 7 * 50),
            ppm: [-200.0, 0.0, 200.0][seed as usize / 9 % 3],
            ..Spec::default()
        };
        spec.periods.shortest = asked;
        let device = speaker(&fake, spec);
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(ms(500));
        fake.fix_period(&device, Some(other));
        rig.run_for(ms(300) + Duration::from_micros(seed * 377 % 10_000));
        rig.engine_late = Duration::from_micros(2_000 + seed * 617 % 6_000);
        fake.fix_period(&device, None);
        rig.run_for(ms(60));
        rig.engine_late = Duration::ZERO;
        rig.run_for(ms(300));
        let stats = rig.stream.stats();
        let starved = rig.finish(&device).remove(0).starved;
        small += u32::from(starved > 0 && starved < u64::from(asked) / 2);
        let times = stats.late + stats.underruns;
        let counted = stats.starved + stats.missed;
        if (times > 0) != (starved > 0) || counted.abs_diff(starved) > 16 * times {
            wrong.push((seed, asked, other, starved, stats));
        }
    }
    let few = &wrong[..wrong.len().min(4)];
    assert!(wrong.is_empty(), "{} wrong: {few:?}", wrong.len());
    assert!(small > 20, "{small}");
}

/// This should not happen, because our own request counts too. If it does, it must not last.
#[test]
fn a_period_that_gets_longer_than_agreed_is_survived() {
    let fake = Fake::new(25);
    let device = speaker(&fake, Spec::default());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(2));
    fake.fix_period(&device, Some(480));
    // The first silence calls the driver, which does not wait for its next look.
    rig.run_for(ms(100));
    assert_eq!(running(rig.stream.status()).0, 480);
    rig.run_for(secs(1));
    let before = rig.stream.stats();
    rig.run_for(secs(20));
    let after = rig.stream.stats();
    let faults = |stats: Stats| (stats.late, stats.underruns);
    assert_eq!(faults(before), faults(after));
}

#[test]
fn an_engine_that_is_late_is_counted_and_gets_more_time() {
    let fake = Fake::new(3);
    let device = speaker(&fake, Spec::default());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(2));
    // One period in the ring and one in the buffer: 5 ms is no problem.
    rig.engine_late = ms(5);
    rig.run_for(ms(3));
    rig.engine_late = Duration::ZERO;
    rig.run_for(secs(2));
    assert!(rig.stream.stats().is_clean(), "{:?}", rig.stream.stats());

    rig.engine_late = ms(12);
    rig.run_for(secs(5));
    let stats = rig.stream.stats();
    assert!(stats.underruns > 0 && stats.missed > 0, "{stats:?}");
    assert_eq!(stats.late, 0);
    let level = rig.writer().level();
    assert!(level > 288 && level <= 1056 + 960, "{level}");
    // It is still that late, but now enough is ready.
    rig.run_for(secs(5));
    assert_eq!(rig.stream.stats().underruns, stats.underruns);
    let played = rig.finish(&device).remove(0);
    // The device plays the silence by itself, and what the engine makes is only later.
    assert_eq!(played.starved, stats.missed);
    let (silent, skipped) = check(&played);
    assert_eq!((silent, skipped), (stats.missed, 0));
}

#[test]
fn too_many_late_rounds_lead_to_a_longer_period() {
    let fake = Fake::new(4);
    let device = speaker(&fake, Spec::default());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    let mut periods = Vec::new();
    for _ in 0..40 {
        fake.delay(&device, ms(60));
        rig.run_for(ms(500));
        for event in rig.events() {
            if let Event::Started(info) = event {
                periods.push(info.period);
            }
        }
    }
    // Twice as long each time, up to the default of Windows, and then no further.
    assert_eq!(periods, [144, 288, 480]);
}

#[test]
fn a_period_that_cannot_get_longer_is_left_alone() {
    let fake = Fake::new(4);
    let mut spec = Spec::default();
    spec.periods.longest = 144;
    let device = speaker(&fake, spec);
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    for _ in 0..200 {
        fake.delay(&device, ms(60));
        rig.run_for(ms(500));
    }
    assert_eq!(fake.opened(&device), 2);
    assert!(fake.is_open(&device));
}

#[test]
fn a_microphone_that_loses_sound_says_how_much() {
    let fake = Fake::new(5);
    let device = microphone(&fake, Spec::default());
    let mut rig = Rig::new(&fake, CAPTURE, StreamConfig::default());
    rig.run_for(secs(1));
    // The buffer holds 22 ms.
    fake.delay(&device, ms(50));
    rig.run_for(secs(1));
    let stats = rig.stream.stats();
    assert_eq!(stats.gaps, 1);
    assert!(stats.lost > 480 && stats.lost < 2_400, "{stats:?}");
    let pieces = rig.pieces();
    let lost: u64 = pieces.iter().map(|piece| piece.2).sum();
    assert_eq!(lost, stats.lost);
    // Time and length still fit together, with the loss.
    let mut expected: Option<Time> = None;
    for (samples, time, lost, _) in pieces {
        if let Some(expected) = expected {
            let gap = Duration::from_secs_f64(lost as f64 / f64::from(RATE));
            assert!(time.abs_diff(expected + gap) < Duration::from_micros(2));
        }
        expected = Some(time + Duration::from_secs_f64(samples.len() as f64 / f64::from(RATE)));
    }
}

#[test]
fn an_engine_that_does_not_read_loses_sound_and_learns_how_much() {
    let fake = Fake::new(5);
    microphone(&fake, Spec::default());
    let mut rig = Rig::new(&fake, CAPTURE, StreamConfig::default());
    rig.run_for(secs(1));
    let before: usize = rig.pieces().iter().map(|piece| piece.0.len()).sum();
    rig.engine_late = secs(1);
    rig.run_for(secs(2));
    rig.engine_late = Duration::ZERO;
    rig.run_for(secs(2));
    let stats = rig.stream.stats();
    assert!(stats.dropped > 24_000, "{stats:?}");
    let after = rig.pieces();
    let lost: u64 = after.iter().map(|piece| piece.2).sum();
    assert_eq!(lost, stats.dropped);
    let read: usize = after.iter().map(|piece| piece.0.len()).sum();
    // The last round may still be under way.
    assert!((before + read) as u64 + lost + 480 >= stats.frames);
}

#[test]
fn the_drift_between_two_devices_is_measured() {
    let fake = Fake::new(6);
    let spec = |ppm| Spec {
        ppm,
        jitter: ms(1),
        ..Spec::default()
    };
    speaker(&fake, spec(-60.0));
    microphone(&fake, spec(90.0));
    let mut input = Rig::new(&fake, CAPTURE, StreamConfig::default());
    input.run_for(secs(60));
    let mut output = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    output.run_for(secs(60));
    let Engine::Reader(reader, _) = &input.engine else {
        unreachable!()
    };
    let microphone = reader.clock().unwrap();
    let speaker = output.writer().clock().unwrap();
    assert!((microphone.ppm - 90.0).abs() < 1.0, "{microphone:?}");
    assert!((speaker.ppm + 60.0).abs() < 1.0, "{speaker:?}");
    assert!((microphone.relative_to(speaker).ppm - 150.0).abs() < 2.0);
}

// Devices that come and go

#[test]
fn a_computer_without_devices_is_normal() {
    for direction in [CAPTURE, PLAYBACK] {
        let fake = Fake::new(7);
        let mut rig = Rig::new(&fake, direction, StreamConfig::default());
        rig.run_for(secs(600));
        let events = rig.events();
        assert_eq!(events, [stopped(None, Failure::NoDevice, Next::Retry)]);
        // About once every 5 s, not a busy loop.
        assert!(rig.steps < 200, "{} steps", rig.steps);
        assert!(matches!(rig.stream.status(), Status::Stopped { .. }));

        // The first device that appears is used at once.
        let device = fake.add(direction, "first", Spec::default());
        fake.set_default(direction, Some(&device));
        rig.run_for(ms(600));
        assert!(fake.is_open(&device));
        assert!(rig.events().iter().all(started));
    }
}

/// The most important rule: a headset that disappears never leads to sound from the loudspeakers.
#[test]
fn a_lost_headset_never_makes_the_loudspeakers_play() {
    // How long the system takes between the two messages, and which comes first.
    for (default_first, between) in [
        (false, 0),
        (true, 0),
        (true, 100),
        (true, 900),
        (false, 900),
    ] {
        for fixed in [false, true] {
            let fake = Fake::new(8);
            let headset = fake.add(PLAYBACK, "headset", Spec::default());
            let speakers = fake.add(PLAYBACK, "speakers", Spec::default());
            fake.set_default(PLAYBACK, Some(&headset));
            let mut config = StreamConfig::default();
            if fixed {
                config.device = Selection::Fixed(headset.clone());
            }
            let mut rig = Rig::new(&fake, PLAYBACK, config);
            rig.run_for(secs(10));
            assert!(rig.events().iter().all(started));

            if default_first {
                fake.set_default(PLAYBACK, Some(&speakers));
                rig.run_for(ms(between));
                fake.unplug(&headset);
            } else {
                fake.unplug(&headset);
                rig.run_for(ms(between));
                fake.set_default(PLAYBACK, Some(&speakers));
            }
            rig.run_for(secs(120));
            assert_eq!(fake.opened(&speakers), 0);
            let last = stopped(Some(&headset), Failure::NoDevice, Next::WaitForDevice);
            assert_eq!(rig.events().last(), Some(&last));

            // Back in its plug, while the loudspeakers are still the default for a moment.
            fake.plug_in(&headset);
            rig.run_for(ms(500));
            fake.set_default(PLAYBACK, Some(&headset));
            rig.run_for(secs(10));
            assert!(fake.is_open(&headset));
            assert_eq!(fake.opened(&speakers), 0);
            assert!(rig.events().iter().all(started));
            for played in rig.finish(&headset) {
                assert_eq!(check(&played), (0, 0));
            }
        }
    }
}

/// A stream that starts on the wrong kind of device would be a loudspeaker without sound in its
/// buffer, or a microphone that nobody asked for.
#[test]
fn a_device_for_the_other_direction_is_refused() {
    for (direction, other) in [(CAPTURE, PLAYBACK), (PLAYBACK, CAPTURE)] {
        let fake = Fake::new(9);
        let right = fake.add(direction, "right", Spec::default());
        let wrong = fake.add(other, "wrong", Spec::default());
        let config = StreamConfig {
            device: Selection::Fixed(wrong.clone()),
            ..StreamConfig::default()
        };
        let mut rig = Rig::new(&fake, direction, config);
        rig.run_for(secs(60));
        assert_eq!(fake.opened(&wrong), 0);
        let expected = stopped(Some(&wrong), Failure::WrongDirection, Next::WaitForDevice);
        assert_eq!(rig.events(), [expected]);

        // The backend itself refuses as well, whoever asks.
        let request = OpenRequest {
            device: wrong,
            period: Period::Shortest,
            stretch: 1,
            processing: Processing::System,
            duck_others: false,
        };
        let wake = Arc::new(Wake::new());
        let result = match direction {
            Direction::Capture => {
                fake.open_capture(&request, Box::new(|_| panic!("connected")), wake)
            }
            Direction::Playback => {
                fake.open_playback(&request, Box::new(|_| panic!("connected")), wake)
            }
        };
        assert_eq!(result.err(), Some(Failure::WrongDirection));

        rig.stream.select(Selection::Fixed(right.clone()));
        rig.run_for(ms(20));
        assert!(fake.is_open(&right));
    }
}

#[test]
fn after_a_loss_the_caller_decides() {
    let fake = Fake::new(9);
    let headset = speaker(&fake, Spec::default());
    let speakers = fake.add(PLAYBACK, "speakers", Spec::default());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(1));
    fake.unplug(&headset);
    fake.set_default(PLAYBACK, Some(&speakers));
    rig.run_for(secs(1));
    assert!(!fake.is_open(&speakers));
    rig.stream.select(Selection::Fixed(speakers.clone()));
    rig.run_for(ms(20));
    assert!(fake.is_open(&speakers));
    // A chosen device stays, whatever the default does.
    fake.plug_in(&headset);
    fake.set_default(PLAYBACK, Some(&headset));
    rig.run_for(secs(60));
    assert!(fake.is_open(&speakers));

    // Or the caller agreed beforehand. Then it still says what it does.
    let config = StreamConfig {
        when_lost: WhenLost::Follow,
        ..StreamConfig::default()
    };
    let mut rig = Rig::new(&fake, PLAYBACK, config);
    rig.run_for(secs(1));
    assert!(fake.is_open(&headset));
    rig.events();
    fake.unplug(&headset);
    fake.set_default(PLAYBACK, Some(&speakers));
    rig.run_for(secs(1));
    let events = rig.events();
    let moving = Event::Moving {
        from: headset,
        to: speakers.clone(),
    };
    let position = events.iter().position(|event| *event == moving).unwrap();
    assert!(started(&events[position + 1]), "{events:?}");
    assert_eq!(fake.opened(&speakers), 2);
}

/// Runs a loudspeaker whose event handler can use its own stream, and counts the steps.
fn with_handler(
    fake: &Arc<Fake>,
    config: StreamConfig,
    mut react: impl FnMut(Event, &mut Option<Stream>) + Send + 'static,
) -> impl FnMut(Duration) -> u64 {
    let stream = Arc::new(Mutex::new(None));
    let theirs = stream.clone();
    let (mut driver, mut writer) = playback(fake.clone(), config, move |event| {
        react(event, &mut theirs.lock().unwrap());
    });
    *stream.lock().unwrap() = Some(driver.handle());
    let (fake, mut due) = (fake.clone(), Time::ZERO);
    move |duration| {
        let (end, mut steps) = (fake.now() + duration, 0);
        while fake.now() < end {
            if writer.is_awake() {
                writer.fill(|out| out.fill(0.5));
            }
            if driver.is_awake() || fake.now() >= due {
                due = driver.step(fake.now()).unwrap_or(Time::MAX);
                steps += 1;
                assert!(steps < 100_000, "a busy loop");
                continue;
            }
            fake.advance(fake.next().unwrap_or(end).min(due).min(end));
        }
        steps
    }
}

#[test]
fn a_handler_that_closes_the_stream_is_obeyed_before_anything_opens() {
    for case in 0..4 {
        let fake = Fake::new(20);
        let first = speaker(&fake, Spec::default());
        let second = fake.add(PLAYBACK, "second", Spec::default());
        let config = StreamConfig {
            when_lost: WhenLost::Follow,
            ..StreamConfig::default()
        };
        let mut run = with_handler(&fake, config, move |event, stream| {
            let close = match event {
                Event::Moving { .. } => case < 2,
                Event::Slower { .. } => case == 2,
                Event::Started(_) => case == 3,
                Event::Stopped { .. } | Event::Period(_) => false,
            };
            if close {
                stream.take().unwrap().close();
            }
        });
        run(secs(2));
        match case {
            // The user makes another device the default, or the first one disappears.
            0 => fake.set_default(PLAYBACK, Some(&second)),
            1 => {
                fake.set_default(PLAYBACK, Some(&second));
                fake.unplug(&first);
            }
            2 => {
                for _ in 0..10 {
                    fake.delay(&first, ms(60));
                    run(ms(500));
                }
            }
            _ => (),
        }
        run(secs(20));
        assert_eq!(
            (fake.opened(&first), fake.opened(&second)),
            (1, 0),
            "case {case}"
        );
        assert!(!fake.is_open(&first), "case {case}");
    }
}

#[test]
fn a_stream_that_is_closed_while_it_opens_never_starts() {
    let fake = Fake::new(23);
    let device = speaker(&fake, Spec::default());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    let stream = rig.driver.handle();
    fake.while_opening(&device, || stream.close());
    rig.run_for(secs(2));
    assert_eq!(rig.events(), []);
    assert_eq!(fake.opened(&device), 1);
    assert_eq!(fake.take_played(&device).len(), 0);
}

#[test]
fn a_handler_that_chooses_a_device_is_obeyed_before_anything_opens() {
    let fake = Fake::new(21);
    let first = speaker(&fake, Spec::default());
    let second = fake.add(PLAYBACK, "second", Spec::default());
    let choice = first.clone();
    let mut run = with_handler(&fake, StreamConfig::default(), move |event, stream| {
        if let Event::Moving { .. } = event {
            stream
                .as_ref()
                .unwrap()
                .select(Selection::Fixed(choice.clone()));
        }
    });
    run(secs(2));
    fake.set_default(PLAYBACK, Some(&second));
    run(secs(20));
    assert_eq!(fake.opened(&second), 0);
    assert!(fake.is_open(&first));
}

#[test]
fn a_handler_that_always_chooses_again_makes_no_busy_loop() {
    let fake = Fake::new(22);
    let device = speaker(&fake, Spec::default());
    fake.refuse(&device, Some(Failure::Busy));
    let mut run = with_handler(&fake, StreamConfig::default(), |event, stream| {
        if let Event::Stopped { .. } = event {
            let again = Selection::Default(Role::Voice);
            stream.as_ref().unwrap().select(again);
        }
    });
    let steps = run(secs(10));
    assert!(steps < 1_000, "{steps} steps in 10 s");
}

#[test]
fn a_new_default_is_followed_and_announced() {
    let fake = Fake::new(10);
    let first = speaker(&fake, Spec::default());
    let second = fake.add(PLAYBACK, "second", Spec::default());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(5));
    rig.events();
    fake.set_default(PLAYBACK, Some(&second));
    rig.run_for(ms(900));
    assert!(fake.is_open(&first));
    rig.run_for(ms(300));
    assert!(!fake.is_open(&first) && fake.is_open(&second));
    let events = rig.events();
    let moving = Event::Moving {
        from: first.clone(),
        to: second.clone(),
    };
    assert_eq!(events[0], moving);
    assert!(events.len() == 2 && started(&events[1]));
    // Back and forth within a second changes nothing.
    fake.set_default(PLAYBACK, Some(&first));
    rig.run_for(ms(500));
    fake.set_default(PLAYBACK, Some(&second));
    rig.run_for(secs(10));
    assert_eq!(rig.events(), []);
}

#[test]
fn another_format_is_picked_up_within_a_tenth_of_a_second() {
    for direction in [CAPTURE, PLAYBACK] {
        let fake = Fake::new(11);
        let device = match direction {
            Direction::Capture => microphone(&fake, Spec::default()),
            Direction::Playback => speaker(&fake, Spec::default()),
        };
        let mut rig = Rig::new(&fake, direction, StreamConfig::default());
        rig.run_for(secs(2));
        rig.events();
        fake.change(&device, |spec| {
            spec.rate = 44_100;
            spec.layout.format = SampleFormat::I16;
            spec.periods.default = 441;
            spec.periods.longest = 441;
        });
        rig.run_for(ms(100));
        let events = rig.events();
        assert_eq!(
            events[0],
            stopped(Some(&device), Failure::Changed, Next::Retry)
        );
        assert!(matches!(&events[1], Event::Started(info) if info.rate == 44_100));
        rig.run_for(secs(2));
        assert_eq!(rig.events(), []);
        assert!(rig.stream.stats().is_clean());
        if direction == CAPTURE {
            // The engine can see where the old sound ends.
            let firsts = rig.pieces().iter().filter(|piece| piece.3).count();
            assert_eq!(firsts, 2);
        }
    }
}

#[test]
fn a_device_that_another_program_took_comes_back() {
    let fake = Fake::new(12);
    let device = speaker(&fake, Spec::default());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(10));
    rig.events();
    fake.refuse(&device, Some(Failure::Busy));
    let before = fake.opened(&device);
    rig.run_for(secs(600));
    // One report for the end of the stream, one for the reason, and few attempts.
    let expected = [Failure::Changed, Failure::Busy];
    let expected = expected.map(|why| stopped(Some(&device), why, Next::Retry));
    assert_eq!(rig.events(), expected);
    assert!(fake.opened(&device) - before < 135);
    fake.refuse(&device, None);
    rig.run_for(secs(6));
    assert!(fake.is_open(&device));
}

#[test]
fn a_restart_of_the_audio_service_is_survived() {
    let fake = Fake::new(13);
    let device = speaker(&fake, Spec::default());
    let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
    rig.run_for(secs(10));
    fake.set_service(false);
    rig.run_for(secs(8));
    assert!(matches!(
        rig.stream.status(),
        Status::Stopped {
            why: Failure::NoService,
            next: Next::Retry
        }
    ));
    fake.set_service(true);
    rig.run_for(secs(6));
    assert!(fake.is_open(&device));
    // Changes are reported again, so the loss of the device is noticed and so is its return.
    fake.unplug(&device);
    rig.run_for(secs(60));
    fake.plug_in(&device);
    rig.run_for(ms(600));
    assert!(fake.is_open(&device));
}

#[test]
fn sleep_ends_in_sound() {
    for then in [None, Some(Failure::Stalled), Some(Failure::Changed)] {
        let fake = Fake::new(14);
        let device = speaker(&fake, Spec::default());
        let mut rig = Rig::new(&fake, PLAYBACK, StreamConfig::default());
        rig.run_for(secs(10));
        fake.sleep(secs(3_600 * 8), then);
        rig.run_for(ms(200));
        assert!(fake.is_open(&device), "{then:?}");
        let rounds = rig.stream.stats().rounds;
        rig.run_for(secs(10));
        assert!(rig.stream.stats().rounds > rounds + 3_000);
        let clock = rig.writer().clock();
        assert!(clock.is_none_or(|clock| clock.ppm.abs() < 5.0), "{clock:?}");
    }
}

/// Anything can happen at any time. Afterwards the stream runs, on the right device.
#[test]
fn a_thousand_random_accidents() {
    for seed in 0..40 {
        let fake = Fake::new(seed);
        let direction = [CAPTURE, PLAYBACK][seed as usize % 2];
        let one = fake.add(direction, "one", Spec::default());
        let two = fake.add(direction, "two", Spec::default());
        fake.set_default(direction, Some(&one));
        let mut rig = Rig::new(&fake, direction, StreamConfig::default());
        let mut random = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut pick = |most: u64| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random % most
        };
        for _ in 0..25 {
            let device = [&one, &two][pick(2) as usize].clone();
            match pick(9) {
                0 => fake.unplug(&device),
                1 | 2 => fake.plug_in(&device),
                3 => fake.set_default(direction, Some(&device)),
                4 => fake.refuse(&device, [None, Some(Failure::Busy)][pick(2) as usize]),
                5 => fake.set_service(pick(2) == 0),
                6 => fake.delay(&device, ms(pick(300))),
                7 => fake.sleep(secs(pick(100)), None),
                _ => fake.change(&device, |spec| {
                    spec.rate = [44_100, 48_000][pick(2) as usize]
                }),
            }
            rig.run_for(ms(pick(3_000)));
        }
        fake.set_service(true);
        for device in [&one, &two] {
            fake.refuse(device, None);
            fake.plug_in(device);
        }
        fake.set_default(direction, Some(&two));
        rig.run_for(secs(12));
        assert!(fake.is_open(&two) && !fake.is_open(&one), "seed {seed}");
        assert!(matches!(rig.stream.status(), Status::Running(_)));
        // Every start is announced, and nothing is announced twice in a row.
        let events = rig.events();
        assert!(
            events.windows(2).all(|pair| pair[0] != pair[1]),
            "seed {seed}"
        );
    }
}

#[test]
fn the_default_period_can_be_asked_for() {
    let fake = Fake::new(15);
    speaker(&fake, Spec::default());
    let config = StreamConfig {
        period: Period::Default,
        ..StreamConfig::default()
    };
    let mut rig = Rig::new(&fake, PLAYBACK, config);
    rig.run_for(secs(1));
    let Status::Running(info) = rig.stream.status() else {
        panic!("not running")
    };
    assert_eq!((info.period, info.default_period), (480, 480));
}
