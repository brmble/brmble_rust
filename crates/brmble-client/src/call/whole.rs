//! Both audio threads by hand, from a microphone to a loudspeaker, on a computer whose clock only
//! moves when the test says so. An hour takes a minute, and it is the same every time.
//!
//! Only the network thread and the sockets are missing: packets go from one queue to the other, after
//! a delay that the test chooses.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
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
use super::playing::{self, Clocks, Playing};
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
            incoming,
            allocated: 0,
        }
    }

    /// Everything that happens in this time, in order. A packet arrives `delay` after it left; the
    /// function gets its number.
    fn run(&mut self, time: Duration, delay: impl Fn(u64) -> Option<Duration>) {
        let end = self.fake.now() + time;
        while self.fake.now() < end {
            for driver in &mut self.drivers {
                driver.step(self.fake.now());
            }
            // At least every 5 s, because the drivers want to be asked.
            let next = self.fake.next().unwrap_or(end).min(end);
            let next = self.line.front().map_or(next, |(time, _)| next.min(*time));
            self.fake.advance(next.max(self.fake.now()));
            while let Some((_, packet)) = self.line.pop_front_if(|(time, _)| *time <= next) {
                assert!(self.incoming.give(packet));
            }

            let before = CALLS.get();
            if self.sending.is_awake() {
                self.sending.round();
            }
            if self.playing.is_awake() {
                self.playing.round();
            }
            self.allocated += CALLS.get() - before;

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
    path.sent.lease.start(down + ms(300));
    path.to_sending.give(sending::Order::Hold(down));
    path.run(ms(1000), delay);

    let line = line_up(&path.fake.take_heard(&path.speaker), down, 48 * 1000);
    let last = line.iter().rposition(|sample| sample.abs() > 1e-3).unwrap();
    assert!((300..300 + 200 + 60).contains(&(last / 48)), "{last}");

    path.to_playing
        .give(playing::Order::Closed(path.fake.now()));
    path.run(ms(500), delay);
    let played = path.fake.take_heard(&path.speaker);
    let samples = played.iter().flat_map(|played| &played.samples);
    let loudest = samples.fold(0.0, |most: f32, sample| most.max(sample.abs()));
    assert!((0.05..0.07).contains(&loudest), "{loudest}");
    assert_eq!(path.allocated, 0);
}
