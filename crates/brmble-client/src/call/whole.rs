//! Both audio threads by hand, from a microphone to a loudspeaker, on a computer whose clock only
//! moves when the test says so. An hour takes a minute, and it is the same every time.
//!
//! Only the network thread and the sockets are missing: packets go from one queue to the other, after
//! a delay that the test chooses.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use brmble_device::fake::{Fake, Spec};
use brmble_device::{
    Backend, Direction, Driver, Period, Periods, Selection, Stream, StreamConfig, capture, playback,
};
use brmble_engine::capture::{Capture, CaptureConfig, Transmit};
use brmble_engine::playout::{Playout, PlayoutConfig};
use brmble_proto::ReceivedVoice;
use brmble_testkit::path::{Found, LongCheck, line_up};
use rtrb::Consumer;

use super::orders::{Orders, orders};
use super::playing::{self, Clocks, Playing, WAIT};
use super::report::Board;
use super::sending::{self, Sending};
use crate::voice::{
    Incoming, IncomingSender, OutgoingPacket, Standing, VoicePacket, VoiceSender, incoming_queue,
    outgoing_queue,
};
use crate::{Route, Time};

#[path = "../../../brmble-engine/tests/common/mod.rs"]
mod sound;

thread_local! {
    static CALLS: Cell<u64> = const { Cell::new(0) };
}

/// Calls to the allocator by this thread.
pub(crate) fn allocations() -> u64 {
    CALLS.get()
}

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: every call goes to `System` unchanged; the counter does not touch the memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        CALLS.set(CALLS.get() + 1);
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        CALLS.set(CALLS.get() + 1);
        // SAFETY: `pointer` came from `System.alloc` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

fn us(count: u64) -> Duration {
    Duration::from_micros(count)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ben {
    Hears,
    /// It is not open yet.
    HasNoLoudspeaker,
    /// The loudspeaker, in the middle of the call.
    HasUnpluggedIt,
    /// His whole computer does. What anna says meanwhile never comes.
    Sleeps,
    /// Only the thread that plays gets no processor. Packets come in, and the loudspeaker goes on.
    IsHeldUp,
}

/// Anna speaks and ben listens.
struct Path {
    fake: Arc<Fake>,
    drivers: [Driver; 2],
    streams: [Stream; 2],
    speaker: brmble_device::DeviceId,
    sending: Sending,
    to_sending: Orders<sending::Order>,
    sent: Arc<Board>,
    playing: Playing,
    to_playing: Orders<playing::Order>,
    played: Arc<Board>,
    outgoing: Consumer<OutgoingPacket>,
    /// Packets on their way, and when they arrive.
    line: VecDeque<(Time, Incoming)>,
    ben: Ben,
    /// When the thread between the network and the loudspeaker ran the last time.
    round: Time,
    incoming: IncomingSender,
    /// Calls of the allocator in the audio threads.
    allocated: u64,
}

impl Path {
    fn new(
        transmit: Transmit,
        microphone: Spec,
        speaker: Spec,
        room: impl Fn(f64) -> f32 + Send + Sync + 'static,
    ) -> Self {
        let fake = Fake::new(1);
        let microphone = fake.add(Direction::Capture, "microphone", microphone);
        let speaker = fake.add(Direction::Playback, "speaker", speaker);
        fake.set_room(&microphone, room);
        let config = |device: &_, period| StreamConfig {
            device: Selection::Fixed(Clone::clone(device)),
            period,
            ..StreamConfig::default()
        };

        let config_in = config(&microphone, Period::Default);
        let (recorder, reader) = capture(fake.clone(), config_in, |_| {});
        let (to_sending, received) = orders(reader.waker());
        let (outgoing_in, outgoing) = outgoing_queue();
        let standing = Arc::new(Standing::default());
        standing.set_open(true);
        let voice = VoiceSender::new(
            outgoing_in,
            std::thread::current(),
            Arc::default(),
            standing,
        );
        let sent = Arc::new(Board::default());
        let encoder = Capture::new(CaptureConfig {
            transmit,
            ..CaptureConfig::default()
        });
        let sending = Sending::new(
            fake.clone(),
            reader,
            encoder.unwrap(),
            voice,
            received,
            sent.clone(),
            false,
        );

        let config_out = config(&speaker, Period::Shortest);
        let (player, writer) = playback(fake.clone(), config_out, |_| {});
        let (to_playing, received) = orders(writer.waker());
        let (incoming, voice) = incoming_queue();
        let played = Arc::new(Board::default());
        let playout = Playout::new(PlayoutConfig {
            talkers: 4,
            ..PlayoutConfig::default()
        });
        let playing = Playing::new(
            fake.clone(),
            Clocks::SAME,
            writer,
            playout.unwrap(),
            voice,
            received,
            played.clone(),
        );
        Self {
            fake,
            streams: [recorder.handle(), player.handle()],
            drivers: [recorder, player],
            speaker,
            sending,
            to_sending,
            sent,
            playing,
            to_playing,
            played,
            outgoing,
            line: VecDeque::new(),
            ben: Ben::Hears,
            round: Time::ZERO,
            incoming,
            allocated: 0,
        }
    }

    /// Everything that happens in this time, in order. A packet arrives `delay` after it left; the
    /// function gets its number.
    fn run(&mut self, time: Duration, delay: impl Fn(u64) -> Option<Duration>) {
        let end = self.fake.now() + time;
        while self.fake.now() < end {
            let now = self.fake.now();
            let there = match self.ben {
                Ben::Hears | Ben::HasUnpluggedIt | Ben::IsHeldUp => 2,
                Ben::HasNoLoudspeaker | Ben::Sleeps => 1,
            };
            for driver in &mut self.drivers[..there] {
                driver.step(now);
            }
            // At least every 5 s, because the drivers want to be asked.
            let next = self.fake.next().unwrap_or(end).min(end);
            let next = self.line.front().map_or(next, |(time, _)| next.min(*time));
            let next = next.min(self.round + WAIT);
            self.fake.advance(next.max(self.fake.now()));
            while let Some((_, packet)) = self.line.pop_front_if(|(time, _)| *time <= next) {
                if self.ben != Ben::Sleeps {
                    assert!(self.incoming.give(packet));
                }
            }

            let before = allocations();
            if self.sending.is_awake() {
                self.sending.round();
            }
            // Without a loudspeaker it wakes up by itself.
            let now = self.fake.now();
            if self.playing.is_awake() || now >= self.round + WAIT {
                self.round = now;
                if !matches!(self.ben, Ben::Sleeps | Ben::IsHeldUp) {
                    self.playing.round();
                }
            }
            self.allocated += allocations() - before;

            while let Ok(packet) = self.outgoing.pop() {
                let voice = ReceivedVoice {
                    speaker: 1,
                    target: 0,
                    sequence: packet.sequence,
                    last: packet.last,
                    opus: packet.opus().to_vec(),
                };
                if let Some(delay) = delay(packet.sequence) {
                    let arrival = self.fake.now() + delay;
                    let packet = VoicePacket::new(&voice, 1, Route::Udp, arrival).unwrap();
                    self.line.push_back((arrival, Incoming::Voice(packet)));
                }
            }
        }
    }

    fn is_clean(&self) -> bool {
        let [microphone, speaker] = self.streams.each_ref().map(Stream::stats);
        let played = self.played.played();
        microphone.is_clean()
            && speaker.is_clean()
            && self.sent.refused.load(Relaxed) == 0
            && self.sent.broken_off.load(Relaxed) == 0
            && played.late + played.duplicates + played.strays + played.invalid == 0
            && played.no_room + played.discarded + played.deep + played.plain == 0
    }
}

/// The devices of the PC on which official Mumble was measured: a microphone with blocks of 10 ms, and
/// a loudspeaker with 7 ms. Their clocks are not the same, and their threads wake up late at times.
fn devices() -> (Spec, Spec) {
    let microphone = Spec {
        ppm: 40.0,
        jitter: us(300),
        ..Spec::default()
    };
    let speaker = Spec {
        periods: Periods {
            default: 480,
            step: 48,
            shortest: 336,
            longest: 480,
        },
        ppm: -60.0,
        jitter: us(300),
        latency: ms(7),
        ..Spec::default()
    };
    (microphone, speaker)
}

/// The sound of a room in which somebody says this over and over again, by the clock of the test.
fn repeated(sound: Vec<f32>) -> impl Fn(f64) -> f32 + Send + Sync + 'static {
    move |time| {
        let place = time * 48_000.0;
        let (first, part) = (place.floor() as usize, place.fract() as f32);
        let at = |index: usize| sound[index % sound.len()];
        at(first) * (1.0 - part) + at(first + 1) * part
    }
}

fn delay_in_ms(found: &[Found]) -> Vec<f64> {
    let mut delays: Vec<f64> = found.iter().map(|f| f.delay as f64 / 48.0).collect();
    delays.sort_by(f64::total_cmp);
    delays
}

/// Speaks for `time`, and checks every sample of it: all is there, on time, and no thread allocated.
fn conversation(transmit: Transmit, time: Duration) {
    const PART: Duration = Duration::from_secs(20);
    let voice = sound::speech(20.0);
    let (microphone, speaker) = devices();
    let mut path = Path::new(transmit, microphone, speaker, repeated(voice.clone()));
    // On a quiet network, up to 2 ms later than usual.
    let delay = |number: u64| Some(ms(10) + us(number * 7919 % 2000));
    path.run(ms(1000), delay);
    // The room says it since the start of the clock, and from here on everything has to be there.
    let start = path.fake.now();
    path.fake.take_heard(&path.speaker);
    let mut check = LongCheck::new(voice, Duration::ZERO, start);
    let mut all = Vec::new();
    while check.checked() < start + time {
        path.run(PART, delay);
        all.extend(check.hear(&path.fake.take_heard(&path.speaker)));
    }
    let delays = delay_in_ms(&all);
    let at = |share: f64| delays[((delays.len() - 1) as f64 * share) as usize];
    let alike = all.iter().filter(|piece| piece.likeness > 0.8).count();
    println!(
        "{transmit:?}, {} s: {} pieces of 200 ms, {alike} alike. Microphone to loudspeaker p50 {:.1} ms, \
         p95 {:.1}, most {:.1}",
        time.as_secs(),
        all.len(),
        at(0.5),
        at(0.95),
        at(1.0)
    );
    let (sent, played) = (&path.sent, &path.played);
    println!("microphone {}", sent.microphone.read());
    println!("waited     {}", sent.waited.read());
    println!("buffered   {}", played.buffered.read());
    println!("speaker    {}", played.loudspeaker.read());
    println!("{:?}\n{:?}", sent.sent(), played.played());
    println!("{:?}", path.streams.each_ref().map(Stream::stats));

    assert!(path.is_clean(), "something was lost");
    assert_eq!(path.allocated, 0, "calls to the allocator");
    // A third of it is pauses.
    assert!(all.len() as f64 > time.as_secs_f64() * 3.0);
    assert_eq!(alike, all.len());
    assert!(at(1.0) < at(0.5) + 10.0);
    // The parts that the report shows are all there is: with the length of a packet, the look-ahead
    // of the encoder and the network.
    let parts = [&sent.waited, &played.buffered, &played.loudspeaker];
    let parts = parts.map(|part| part.read().mean);
    let sum = 10.0 + 2.5 + 11.0 + parts.iter().sum::<f64>();
    println!("the parts make {sum:.2} ms");
    assert!((sum - at(0.5)).abs() < 0.1, "{sum} {parts:?}");
}

#[test]
fn a_minute_of_talking_is_heard_completely() {
    conversation(Transmit::Continuous, Duration::from_secs(60));
}

/// One packet is on its way for long, and holds up those behind it just before we take them: so it is late
/// because of the way, and they are because of us.
#[test]
fn a_late_packet_tells_where_it_lost_its_time() {
    let (microphone, speaker) = devices();
    let voice = repeated(sound::speech(20.0));
    let mut path = Path::new(Transmit::Continuous, microphone, speaker, voice);
    path.run(ms(4000), |number| {
        Some(ms(if number == 300 { 81 } else { 1 }))
    });
    let late = path.played.late_since(&mut 0);
    assert_eq!(late.len() as u64, path.played.played().late);
    assert!((2..=8).contains(&late.len()), "{late:?}");
    for (packet, number) in late.iter().zip(300..) {
        assert_eq!((packet.speaker, packet.sequence), (1, number));
        let handed = path.sent.handed(number).unwrap();
        let way = if number == 300 { ms(81) } else { ms(1) };
        assert_eq!(packet.arrival - handed, way);
        // The blocks of the microphone come a bit unevenly.
        let more = packet.arrival.saturating_sub(packet.due.unwrap());
        assert!(more <= way && way - more < ms(3), "{number}: {more:?}");
        let waited = packet.taken - packet.arrival;
        assert_eq!(waited < ms(11), number == 300, "{number}: {waited:?}");
    }
    assert_eq!(path.allocated, 0);
}

/// `cargo test --release -p brmble-client --lib an_hour -- --ignored --nocapture`
#[test]
#[ignore = "takes a minute, and more without --release"]
fn an_hour_of_talking_is_heard_completely() {
    conversation(Transmit::Continuous, Duration::from_secs(3600));
}

/// Loss on the network is made up for, and everything goes on at the same pace.
#[test]
fn a_bad_network_costs_no_dropout() {
    let voice = sound::speech(20.0);
    let (microphone, speaker) = devices();
    let mut path = Path::new(Transmit::Continuous, microphone, speaker, repeated(voice));
    let delay = |number: u64| {
        let lost = number % 97 < 3;
        (!lost).then_some(ms(10) + us(number * 104_729 % 15_000))
    };
    path.run(Duration::from_secs(20), delay);
    let [microphone, speaker] = path.streams.each_ref().map(Stream::stats);
    assert!(microphone.is_clean() && speaker.is_clean(), "{speaker:?}");
    let played = path.played.played();
    let made = played.deep + played.plain;
    assert!((24_000..100_000).contains(&made), "{played:?}");
    assert_eq!(path.allocated, 0);
}

/// Between the words nothing is sent, and the key is a moment that both sides agree on.
#[test]
fn the_key_lets_through_what_was_said_while_it_was_down() {
    let voice = sound::speech(20.0);
    let (microphone, speaker) = devices();
    let mut path = Path::new(Transmit::PushToTalk, microphone, speaker, repeated(voice));
    let delay = |_| Some(ms(5));
    path.run(ms(1000), delay);
    path.fake.take_heard(&path.speaker);
    let down = path.fake.now();
    path.to_sending.give(sending::Order::Press(down));
    path.run(ms(700), delay);
    let up = path.fake.now();
    path.to_sending.give(sending::Order::Release(up));
    path.run(ms(600), delay);

    let line = line_up(&path.fake.take_heard(&path.speaker), down, 48 * 1300);
    let first = line.iter().position(|sample| sample.abs() > 1e-3).unwrap();
    let last = line.iter().rposition(|sample| sample.abs() > 1e-3).unwrap();
    // From shortly after the key until at most the tail after its release.
    assert!((10..60).contains(&(first / 48)), "{first}");
    assert!((700..700 + 200 + 60).contains(&(last / 48)), "{last}");
    let quiet = line[first..48 * 700].chunks(480);
    let quiet = quiet.filter(|part| part.iter().all(|sample| *sample == 0.0));
    assert_eq!(quiet.count(), 0);
    assert_eq!(path.allocated, 0);
}

/// A hold that nobody confirms ends by itself, and tells the user. That does not cost memory either.
#[test]
fn a_hold_ends_when_the_key_thread_hangs() {
    let voice = sound::speech(20.0);
    let (microphone, speaker) = devices();
    let mut path = Path::new(Transmit::PushToTalk, microphone, speaker, repeated(voice));
    let delay = |_| Some(ms(5));
    path.run(ms(1000), delay);
    path.fake.take_heard(&path.speaker);
    let down = path.fake.now();
    path.sent.lease.start(down, down + ms(300));
    path.to_sending.give(sending::Order::Hold {
        at: down,
        turns: 1,
        channel: 0,
    });
    path.run(ms(1000), delay);

    let line = line_up(&path.fake.take_heard(&path.speaker), down, 48 * 1000);
    let last = line.iter().rposition(|sample| sample.abs() > 1e-3).unwrap();
    assert!((300..300 + 200 + 60).contains(&(last / 48)), "{last}");

    // Both sides of one call have one board.
    let asked = path.sent.take_notice().unwrap();
    assert!((ms(300)..ms(310)).contains(&(asked - down)), "{asked:?}");
    path.played.ask_for_notice(path.fake.now());
    for _ in 0..2 {
        path.run(ms(500), delay);
        let played = path.fake.take_heard(&path.speaker);
        let samples = played.iter().flat_map(|played| &played.samples);
        let loudest = samples.fold(0.0, |most: f32, sample| most.max(sample.abs()));
        assert!((0.05..0.07).contains(&loudest), "{loudest}");
        // And as the key thread asks for it.
        path.to_playing
            .give(playing::Order::Closed(path.fake.now()));
    }
    assert_eq!(path.allocated, 0);
}

/// Packets that came too late, and pieces of 10 ms that were guessed.
fn flaws(path: &Path) -> (u64, u64) {
    let played = path.played.played();
    (played.late, (played.deep + played.plain).div_ceil(480))
}

/// How long packets waited on average before they were played, in the time that `run` takes.
fn waited(path: &mut Path, run: impl FnOnce(&mut Path)) -> f64 {
    let sum = |path: &Path| {
        let read = path.played.buffered.read();
        (read.mean * read.count as f64, read.count as f64)
    };
    let before = sum(path);
    run(path);
    let after = sum(path);
    (after.0 - before.0) / (after.1 - before.1)
}

/// Anna speaks already or begins to, and ben's loudspeaker is still being opened. Nothing is guessed,
/// nothing counts as late, and he hears her with the same delay as with a loudspeaker that was there.
#[test]
fn a_loudspeaker_that_takes_time_to_open_costs_nothing() {
    for shortest in [144, 336, 480] {
        let mut usual = [0.0; 2];
        for opening in [0, 20, 80, 300, 1000] {
            let mut waits = [0.0; 2];
            const TIMES: u64 = 12;
            for n in 0..TIMES {
                let (microphone, mut speaker) = devices();
                speaker.periods.shortest = shortest;
                let voice = sound::speech(20.0);
                let mut path =
                    Path::new(Transmit::Continuous, microphone, speaker, repeated(voice));
                let (clock, begins) = (path.fake.clone(), us(n * 5170 % 60_000));
                let delay = move |number: u64| {
                    let speaks = clock.now() >= begins;
                    speaks.then(|| ms(1) + us(number * 7919 % 2000))
                };
                path.ben = Ben::HasNoLoudspeaker;
                path.run(ms(opening) + us(n * 730 % 10_000), &delay);
                path.ben = Ben::Hears;
                path.run(ms(1000), &delay);
                for wait in &mut waits {
                    *wait += waited(&mut path, |path| path.run(ms(1000), &delay)) / TIMES as f64;
                }
                assert_eq!(flaws(&path), (0, 0), "{shortest}, {opening} ms, {n}");
                assert_eq!(path.allocated, 0);
            }
            println!("{shortest} samples, open after {opening} ms: a packet waits {waits:.1?} ms");
            if opening == 0 {
                usual = waits;
            }
            for (wait, usual) in waits.iter().zip(usual) {
                assert!(
                    *wait < usual + 1.0,
                    "{shortest}, {opening} ms: {wait} and {usual}"
                );
            }
        }
    }
}

/// In the middle of what anna says, ben's loudspeaker is gone for a while, his computer sleeps, or the
/// thread that plays is held up. A second later everything is as before.
///
/// Being held up for so short that the loudspeaker misses less than 100 ms is in the next test, because
/// nothing is left out then. It got sound for up to 10 ms before that.
#[test]
fn a_loudspeaker_that_was_away_costs_nothing_afterwards() {
    for (ben, away) in [
        (Ben::HasUnpluggedIt, 50),
        (Ben::HasUnpluggedIt, 300),
        (Ben::HasUnpluggedIt, 5000),
        (Ben::Sleeps, 300),
        (Ben::Sleeps, 5000),
        (Ben::Sleeps, 60_000),
        (Ben::IsHeldUp, 110),
        (Ben::IsHeldUp, 600),
    ] {
        let mut waits = [0.0; 3];
        const TIMES: u64 = 12;
        for n in 0..TIMES {
            let (microphone, speaker) = devices();
            let voice = sound::speech(20.0);
            let mut path = Path::new(Transmit::Continuous, microphone, speaker, repeated(voice));
            let delay = |number: u64| Some(ms(1) + us(number * 7919 % 2000));
            path.run(ms(3000) + us(n * 1730), delay);
            waits[0] += waited(&mut path, |path| path.run(ms(1000), delay)) / TIMES as f64;
            let before = flaws(&path);
            assert_eq!(before, (0, 0));
            path.ben = ben;
            if ben == Ben::HasUnpluggedIt {
                path.fake.unplug(&path.speaker);
            }
            path.run(ms(away) + us(n * 730 % 10_000), delay);
            path.fake.plug_in(&path.speaker);
            path.ben = Ben::Hears;
            path.run(ms(1000), delay);
            if ben != Ben::Sleeps {
                // What he missed is counted, as sound or as packets.
                let packets = path.played.played().discarded;
                let missed = path.played.unheard.load(Relaxed) / 48 + packets * 10;
                assert!(missed + 50 > away, "{missed} of {away} ms");
            }
            let after = flaws(&path);
            for wait in &mut waits[1..] {
                *wait += waited(&mut path, |path| path.run(ms(1000), delay)) / TIMES as f64;
            }
            assert_eq!(flaws(&path), after, "{ben:?}, {away} ms, {n}");
            if ben != Ben::Sleeps {
                assert_eq!(after, before, "{away} ms, {n}");
            }
            assert_eq!(path.allocated, 0);
        }
        println!("{ben:?} for {away} ms: a packet waits {waits:.1?} ms");
        assert!(
            waits[1..].iter().all(|wait| *wait < waits[0] + 1.0),
            "{waits:?}"
        );
    }
}

/// The thread that plays is held up for a short time in the middle of what anna says, or a few times within a
/// second. Nothing of that is left out, so ben hears her later at first. A second later it is as before.
#[test]
fn a_short_hold_up_is_no_delay_a_second_later() {
    let several: [&[u64]; 2] = [&[40; 5], &[30, 60, 90, 45, 75]];
    for held in [&[10][..], &[30], &[50], &[80], &[99]]
        .into_iter()
        .chain(several)
    {
        const TIMES: u64 = 12;
        let (mut usual, mut waits) = (0.0, [0.0; 3]);
        let mut stretched = 0;
        for n in 0..TIMES {
            let (microphone, speaker) = devices();
            let voice = sound::speech(20.0);
            let mut path = Path::new(Transmit::Continuous, microphone, speaker, repeated(voice));
            let delay = |number: u64| Some(ms(1) + us(number * 7919 % 2000));
            path.run(ms(3000) + us(n * 1730), delay);
            usual += waited(&mut path, |path| path.run(ms(1000), delay)) / TIMES as f64;
            let before = path.played.played().stretched;
            for (index, held) in held.iter().enumerate() {
                if index > 0 {
                    path.run(ms(100), delay);
                }
                path.ben = Ben::IsHeldUp;
                path.run(ms(*held), delay);
                path.ben = Ben::Hears;
            }
            for wait in &mut waits {
                *wait += waited(&mut path, |path| path.run(ms(1000), delay)) / TIMES as f64;
            }
            let played = path.played.played();
            stretched += (played.stretched - before) / 48;
            assert_eq!(flaws(&path), (0, 0), "{held:?} ms, {n}");
            assert_eq!(path.allocated, 0);
        }
        let taken_out = stretched / TIMES;
        println!(
            "Held up for {held:?} ms: a packet waits {usual:.1} ms, then {waits:.1?} ms. Taken out: {taken_out} ms"
        );
        assert!(
            waits[1..].iter().all(|wait| *wait < usual + 1.0),
            "{held:?} ms: {usual}, {waits:?}"
        );
    }
}

/// The engine knows how much the loudspeaker takes at a time. With 7 ms it then leaves small differences alone,
/// so what these two clocks drift apart, 1 ms in 10 s, is made up for half as often.
#[test]
fn clocks_that_drift_apart_change_the_speed_now_and_then() {
    let (microphone, speaker) = devices();
    let voice = sound::speech(20.0);
    let mut path = Path::new(Transmit::Continuous, microphone, speaker, repeated(voice));
    path.run(ms(20_000), |_| Some(ms(1)));
    let before = path.played.played().speed_changes;
    path.run(ms(100_000), |_| Some(ms(1)));
    let changes = path.played.played().speed_changes - before;
    println!("{changes} changes of speed in 100 s");
    assert!((2..=7).contains(&changes), "{changes}");
    assert_eq!(flaws(&path), (0, 0));
}

/// The same when another loudspeaker takes over between two rounds of the thread for the playout, which then never
/// sees that there was none.
#[test]
fn a_new_loudspeaker_brings_its_own_rounds() {
    let (microphone, quick) = devices();
    let mut slow = quick.clone();
    slow.periods.shortest = 480;
    let voice = sound::speech(20.0);
    let mut path = Path::new(Transmit::Continuous, microphone, slow, repeated(voice));
    let slow = path.speaker.clone();
    let quick = path.fake.add(Direction::Playback, "quick", quick);
    let mut changes = [0; 4];
    for (changes, device) in changes.iter_mut().zip([&slow, &quick, &slow, &quick]) {
        path.streams[1].select(Selection::Fixed(device.clone()));
        path.ben = Ben::IsHeldUp;
        while !path.fake.is_open(device) {
            path.run(us(100), |_| Some(ms(1)));
        }
        path.ben = Ben::Hears;
        path.run(ms(20_000), |_| Some(ms(1)));
        let before = path.played.played().speed_changes;
        let wait = waited(&mut path, |path| path.run(ms(100_000), |_| Some(ms(1))));
        *changes = path.played.played().speed_changes - before;
        println!("a packet waits {wait:.2} ms");
    }
    println!("{changes:?} changes of speed in 100 s with 10, 7, 10 and 7 ms");
    let [slow, quick, slow_again, quick_again] = changes;
    assert!(slow <= 3 && slow_again <= 3, "{changes:?}");
    assert!(
        (2..=7).contains(&quick) && (2..=7).contains(&quick_again),
        "{changes:?}"
    );
}

/// Every word begins at once and whole. When nobody spoke for more than 30 s, it is forgotten when his
/// packets come, and only how much that varies is still known. The first packet can then be one that waits
/// less than most, and a later one comes too late. That is because of the network, but more because of a
/// loudspeaker whose rounds do not fit to packets of 10 ms: one of 3 ms hardly has it, one of 7 ms does.
/// This is what it costs.
#[test]
fn a_word_after_a_long_silence_costs_at_most_one_packet() {
    for (shortest, limit) in [(144, 1), (336, 5)] {
        let (mut words, mut flawed) = (0, 0);
        for n in 0..8 {
            let (microphone, mut speaker) = devices();
            speaker.periods.shortest = shortest;
            let voice = sound::speech(20.0);
            let mut path = Path::new(Transmit::PushToTalk, microphone, speaker, repeated(voice));
            let noise = RefCell::new(sound::Noise::new(n as u32 + 1));
            let delay = |_| {
                let random = noise.borrow_mut().next() * 0.5 + 0.5;
                Some(ms(1) + us(n * 1250 + (random * 3000.0) as u64))
            };
            path.run(ms(300), delay);
            for silence in [0, 700, 35_000, 35_000, 35_000, 35_000, 700] {
                path.run(ms(silence), delay);
                let before = flaws(&path);
                path.to_sending.give(sending::Order::Press(path.fake.now()));
                path.run(ms(1000), delay);
                path.to_sending
                    .give(sending::Order::Release(path.fake.now()));
                path.run(ms(300), delay);
                let after = flaws(&path);
                let flaws = (after.0 - before.0, after.1 - before.1);
                if silence > 30_000 {
                    words += 1;
                    flawed += u64::from(flaws != (0, 0));
                    assert!(flaws.0 <= 1 && flaws.1 <= 1, "{n}: {flaws:?}");
                } else {
                    assert_eq!(flaws, (0, 0), "{n}, after {silence} ms");
                }
            }
            let played = path.played.played();
            assert!(played.from_packets > 7 * 48_000, "{played:?}");
        }
        println!("{shortest} samples: {flawed} of {words} words after a long silence have a flaw");
        assert!(flawed <= limit, "{shortest}: {flawed} of {words}");
    }
}

/// The first packets of a talker come earlier than all later ones, so the delay that they ask for is too
/// short. This is what that costs now, until the longer one is followed.
#[test]
fn first_packets_that_come_early_cost_a_few() {
    for (early, limit) in [(10, (1, 1)), (15, (2, 2)), (20, (3, 4))] {
        for count in [1, 3, 10, 30] {
            let mut most = (0, 0);
            for n in 0..6 {
                let (microphone, speaker) = devices();
                let voice = sound::speech(20.0);
                let mut path =
                    Path::new(Transmit::Continuous, microphone, speaker, repeated(voice));
                path.run(ms(300) + us(n * 1370), |_| None);
                let first = Cell::new(None);
                let delay = |number: u64| {
                    let first = first.get().unwrap_or_else(|| {
                        first.set(Some(number));
                        number
                    });
                    let later = if number - first < count { 0 } else { early };
                    Some(ms(1 + later) + us(number * 7919 % 1000))
                };
                path.run(ms(1000), delay);
                let (late, guessed) = flaws(&path);
                most = (most.0.max(late), most.1.max(guessed));
                path.run(ms(3000), delay);
                assert_eq!(flaws(&path), (late, guessed), "{early} ms, {count}, {n}");
            }
            println!(
                "the first {count} packets {early} ms early: at most {most:?} late and guessed"
            );
            assert!(
                most.0 <= limit.0 && most.1 <= limit.1,
                "{early} ms, {count}: {most:?}"
            );
        }
    }
}
