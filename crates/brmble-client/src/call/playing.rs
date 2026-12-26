//! The thread between the network thread and the loudspeaker.
//!
//! It sleeps until the device needs sound. Then it takes everything that has arrived and renders what
//! is missing. The device waits for that, so it has less than 5 ms for all of it.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use brmble_device::{Backend, PlaybackWriter, raise_priority};
use brmble_engine::codec::FRAME_SAMPLES;
use brmble_engine::playout::{Arrived, Budget, Costs, Event, Level, Playout, Received};

use super::costs::measure;
use super::orders;
use super::report::Board;
use crate::voice::{Incoming, VoiceReceiver};
use crate::{Clock, Time};

/// Time that the device leaves to both threads together, see the README of `brmble-device`.
const DEADLINE: Duration = Duration::from_millis(5);
/// Longest wait for the device, so that sound goes on without one.
const WAIT: Duration = Duration::from_millis(20);
/// Without a device for this long, sound is rendered and thrown away. Otherwise everything that was
/// said meanwhile would be heard afterwards.
const AWAY: Duration = Duration::from_millis(100);
const FRAME: Duration = Duration::from_millis(10);
/// Packets whose arrival is remembered, for the statistics.
const REMEMBERED: usize = 512;

pub(super) enum Order {
    Deafen(bool),
    Volume(f32),
    Level(u32, Level),
    Stop,
}

/// Turns the clock of the audio devices into the one of the client.
#[derive(Clone, Copy)]
pub(super) struct Clocks {
    /// The client shows this much more, or less.
    ahead: Duration,
    behind: Duration,
}

impl Clocks {
    /// Both are the same clock.
    #[cfg(test)]
    pub const SAME: Self = Self {
        ahead: Duration::ZERO,
        behind: Duration::ZERO,
    };

    pub fn compare(backend: &dyn Backend, client: Clock) -> Self {
        // The try in which the least time went by between the two is the most precise.
        let tries = (0..5).map(|_| {
            let before = client.now();
            let device = backend.now();
            (client.now() - before, before, device)
        });
        let (_, client, device) = tries.min().unwrap_or_default();
        Self {
            ahead: client.saturating_sub(device),
            behind: device.saturating_sub(client),
        }
    }

    fn client(&self, device: Time) -> Time {
        (device + self.ahead).saturating_sub(self.behind)
    }
}

pub(super) struct Playing {
    backend: Arc<dyn Backend>,
    clocks: Clocks,
    writer: PlaybackWriter,
    playout: Playout,
    /// Unknown until the thread runs. Then there is only plain concealment.
    costs: Option<Costs>,
    voice: VoiceReceiver,
    orders: orders::Received<Order>,
    board: Arc<Board>,
    /// The connection of the packets that came last.
    connection: Option<u32>,
    arrivals: Arrivals,
    /// Everything up to this moment was rendered.
    rendered: Time,
    stopped: bool,
}

/// When packets came in. Old ones make place for new ones.
struct Arrivals(Box<[Option<(u32, u64, Time)>; REMEMBERED]>);

impl Arrivals {
    fn place(talker: u32, sequence: u64) -> usize {
        // Neighbours in time and talkers with ids close to each other do not share a place.
        (talker as usize)
            .wrapping_mul(67)
            .wrapping_add(sequence as usize)
            % REMEMBERED
    }

    fn put(&mut self, talker: u32, sequence: u64, arrival: Time) {
        self.0[Self::place(talker, sequence)] = Some((talker, sequence, arrival));
    }

    /// Each only once.
    fn take(&mut self, talker: u32, sequence: u64) -> Option<Time> {
        let place = &mut self.0[Self::place(talker, sequence)];
        let (_, _, arrival) = place.take_if(|(t, s, _)| (*t, *s) == (talker, sequence))?;
        Some(arrival)
    }
}

impl Playing {
    pub fn new(
        backend: Arc<dyn Backend>,
        clocks: Clocks,
        writer: PlaybackWriter,
        playout: Playout,
        voice: VoiceReceiver,
        orders: orders::Received<Order>,
        board: Arc<Board>,
    ) -> Self {
        let rendered = backend.now();
        Self {
            backend,
            clocks,
            writer,
            playout,
            costs: None,
            voice,
            orders,
            board,
            connection: None,
            arrivals: Arrivals(Box::new([None; REMEMBERED])),
            rendered,
            stopped: false,
        }
    }

    /// Runs until [`Order::Stop`].
    pub fn run(mut self) {
        let _priority = raise_priority();
        // The device takes longer than this to open.
        self.costs = measure().ok();
        while !self.stopped {
            self.writer.wait(WAIT);
            self.round();
        }
    }

    /// Whether the thread would run now, for a test without it.
    #[cfg(test)]
    pub fn is_awake(&self) -> bool {
        self.writer.is_awake()
    }

    /// Does everything that there is to do. Nothing in here allocates, locks or waits.
    pub fn round(&mut self) {
        let start = self.backend.now();
        // In this order: levels for the users of a new connection come after the end of the old one.
        self.receive();
        while let Some(order) = self.orders.next() {
            self.obey(order);
        }

        let heard_at = self.writer.heard_at();
        let budget = self.budget();
        let now = self.clocks.client(start);
        let (playout, board) = (&mut self.playout, &self.board);
        let count = self.writer.fill(|out| {
            let budget = budget(out.len());
            playout.render_with(out, now, budget, &mut |event| note(board, event));
        });
        if count > 0 {
            self.rendered = start;
            self.note_delay(now + samples(count));
            self.board
                .round
                .note(self.backend.now().saturating_sub(start));
            if let Some(heard_at) = heard_at {
                self.board.loudspeaker.note(heard_at.saturating_sub(start));
            }
        } else {
            self.go_on(start);
        }
        self.board.put_played(self.playout.counters());
    }

    fn receive(&mut self) {
        while let Some(incoming) = self.voice.recv_all() {
            match incoming {
                Incoming::Voice(packet) => {
                    // The end of the connection before can have been lost in a full queue.
                    if self.connection != Some(packet.connection) {
                        self.connection = Some(packet.connection);
                        self.playout.clear();
                    }
                    let arrived = self.playout.insert(&Received {
                        talker: packet.speaker,
                        sequence: packet.sequence,
                        last: packet.last,
                        opus: packet.opus(),
                        arrival: packet.arrival,
                    });
                    if arrived == Arrived::Stored && !packet.opus().is_empty() {
                        self.arrivals
                            .put(packet.speaker, packet.sequence, packet.arrival);
                    }
                }
                Incoming::Left(speaker) => self.playout.remove(speaker),
                Incoming::Ended => self.playout.clear(),
            }
        }
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Deafen(deaf) => {
                self.playout.set_deafened(deaf);
                self.board.deafened.store(deaf, Relaxed);
            }
            Order::Volume(volume) => self.playout.set_volume(volume),
            // More than a thousand users with a level of their own: the rest keeps the usual one.
            Order::Level(talker, level) => drop(self.playout.set_level(talker, level)),
            Order::Stop => self.stopped = true,
        }
    }

    /// How much deep concealment fits in a round of a given length.
    fn budget(&self) -> impl Fn(usize) -> Budget + use<> {
        let info = self.writer.info();
        let period = info.map_or(DEADLINE, |info| info.time(info.period as usize));
        // Half, because the other thread and everything else on this computer need time too.
        let time = period.min(DEADLINE) / 2;
        let talkers = self.board.talking().count().max(1);
        let costs = self.costs;
        move |length| {
            let voices = talkers * length.div_ceil(FRAME_SAMPLES);
            costs.map_or(Budget::NONE, |costs| Budget::fit(time, voices, &costs))
        }
    }

    /// Lets time pass for the talkers while there is no device that takes their sound.
    fn go_on(&mut self, now: Time) {
        let period = self
            .writer
            .info()
            .map(|info| info.time(info.longest as usize));
        if now.saturating_sub(self.rendered) < AWAY.max(3 * period.unwrap_or_default()) {
            return;
        }
        let mut nobody = [0.0; FRAME_SAMPLES];
        // Not more at once than a few packets, also after the computer has slept.
        for _ in 0..10 {
            if self.rendered + FRAME > now {
                return;
            }
            self.rendered += FRAME;
            let (time, board) = (self.clocks.client(now), &self.board);
            self.playout
                .render_with(&mut nobody, time, Budget::NONE, &mut |event| {
                    note(board, event)
                });
        }
        self.rendered = now;
    }

    /// Notes how long the packets waited that began to play in this round. `end` is when it ends, if
    /// its first sample goes to the device now.
    fn note_delay(&mut self, end: Time) {
        for talker in self.board.talking() {
            if let Some(head) = self.playout.playhead(talker)
                && let Some(arrival) = self.arrivals.take(talker, head.sequence)
            {
                let begun = end.saturating_sub(samples(head.samples));
                self.board.buffered.note(begun.saturating_sub(arrival));
            }
        }
    }
}

fn note(board: &Board, event: Event) {
    match event {
        Event::Started { talker, .. } => board.set_talking(talker, true),
        Event::Stopped { talker, .. } => board.set_talking(talker, false),
        _ => {}
    }
}

/// A number of samples as time.
fn samples(count: usize) -> Duration {
    Duration::from_nanos(count as u64 * 1_000_000 / 48)
}

/// The thread by hand, on a computer whose clock only moves when the test says so.
#[cfg(test)]
mod tests {
    use brmble_device::fake::{Fake, Spec};
    use brmble_device::{DeviceId, Direction, Driver, Selection, StreamConfig, playback};
    use brmble_engine::codec::{Encoder, EncoderConfig, MAX_PACKET_BYTES};
    use brmble_engine::playout::PlayoutConfig;
    use brmble_proto::ReceivedVoice;
    use rtrb::Producer;

    use super::*;
    use crate::Route;
    use crate::call::orders::{Orders, orders};
    use crate::voice::{VoicePacket, incoming_queue};

    const STEP: Duration = Duration::from_millis(1);

    struct ByHand {
        fake: Arc<Fake>,
        device: DeviceId,
        driver: Driver,
        playing: Playing,
        orders: Orders<Order>,
        network: Producer<Incoming>,
        encoder: Encoder,
        /// Packets that ben has sent.
        sequence: u64,
        connection: u32,
    }

    fn ms(count: u64) -> Duration {
        Duration::from_millis(count)
    }

    const BEN: u32 = 7;

    impl ByHand {
        fn new() -> Self {
            let fake = Fake::new(1);
            let device = fake.add(Direction::Playback, "speaker", Spec::default());
            let config = StreamConfig {
                device: Selection::Fixed(device.clone()),
                ..StreamConfig::default()
            };
            let (driver, writer) = playback(fake.clone(), config, |_| {});
            let (orders, received) = orders(writer.waker());
            let (network, voice) = incoming_queue();
            let config = PlayoutConfig {
                talkers: 4,
                ..PlayoutConfig::default()
            };
            let playing = Playing::new(
                fake.clone(),
                Clocks::SAME,
                writer,
                Playout::new(config).unwrap(),
                voice,
                received,
                Arc::default(),
            );
            Self {
                fake,
                device,
                driver,
                playing,
                orders,
                network,
                encoder: Encoder::new(EncoderConfig::new(72_000)).unwrap(),
                sequence: 0,
                connection: 1,
            }
        }

        /// 10 ms of a tone from ben, who can stop after it.
        fn say(&mut self, last: bool) {
            let sound: [f32; FRAME_SAMPLES] =
                std::array::from_fn(|n| 0.3 * (n as f32 / 24.0 * std::f32::consts::PI).sin());
            let mut buffer = [0; MAX_PACKET_BYTES];
            let voice = ReceivedVoice {
                speaker: BEN,
                target: 0,
                sequence: self.sequence,
                last,
                opus: self.encoder.encode(&sound, &mut buffer).unwrap().to_vec(),
            };
            self.sequence += 1;
            let now = self.fake.now();
            let packet = VoicePacket::new(&voice, self.connection, Route::Udp, now).unwrap();
            self.network.push(Incoming::Voice(packet)).unwrap();
        }

        /// Ben speaks, or not.
        fn run(&mut self, time: Duration, speaks: bool) {
            let end = self.fake.now() + time;
            let mut next = self.fake.now();
            while self.fake.now() < end {
                if speaks && self.fake.now() >= next {
                    next += FRAME;
                    self.say(next >= end);
                }
                self.driver.step(self.fake.now());
                self.fake.advance(self.fake.now() + STEP);
                // Both threads of the device run when they are called.
                self.playing.round();
                self.fake.advance(self.fake.now());
            }
        }

        /// How many samples were not silent since the last time.
        fn heard(&self) -> usize {
            let played = self.fake.take_heard(&self.device);
            let samples = played.iter().flat_map(|played| &played.samples);
            samples.filter(|sample| sample.abs() > 0.01).count()
        }

        fn talking(&self) -> Vec<u32> {
            self.playing.board.talking().collect()
        }
    }

    #[test]
    fn a_voice_is_heard_and_shown() {
        let mut anna = ByHand::new();
        anna.run(ms(200), false);
        assert_eq!((anna.heard(), anna.talking()), (0, vec![]));
        anna.run(ms(490), true);
        assert_eq!(anna.talking(), [BEN]);
        anna.run(ms(10), true);
        anna.run(ms(200), false);
        assert!(anna.talking().is_empty());
        let heard = anna.heard();
        assert!((22_000..=24_300).contains(&heard), "{heard}");

        let (buffered, loudspeaker) = (
            anna.playing.board.buffered.read(),
            anna.playing.board.loudspeaker.read(),
        );
        assert!((48..=50).contains(&buffered.count), "{buffered}");
        assert!(buffered.p50 < ms(16), "{buffered}");
        assert!((ms(1)..ms(12)).contains(&loudspeaker.p50), "{loudspeaker}");
        assert_eq!(anna.playing.board.played().from_packets, 50 * 480);
    }

    /// What was said while there was no loudspeaker is not heard afterwards.
    #[test]
    fn sound_goes_on_without_a_loudspeaker() {
        let mut anna = ByHand::new();
        let device = anna.device.clone();
        anna.run(ms(300), true);
        anna.fake.unplug(&device);
        anna.run(ms(3000), true);
        assert!(anna.playing.voice.recv_all().is_none());
        let before = anna.playing.board.played();
        assert!(before.from_packets > 300 * 480, "{before:?}");
        anna.heard();
        anna.fake.plug_in(&device);
        anna.run(ms(1000), false);
        let heard = anna.heard();
        assert!(heard < 48 * 150, "{heard}");
        anna.run(ms(300), true);
        let heard = anna.heard();
        assert!(heard > 48 * 200, "{heard}");
    }

    #[test]
    fn who_left_is_silent_and_the_next_one_with_the_same_id_is_new() {
        let mut anna = ByHand::new();
        anna.run(ms(300), true);
        anna.network.push(Incoming::Left(BEN)).unwrap();
        anna.run(ms(60), false);
        assert!(anna.talking().is_empty());
        anna.heard();
        anna.run(ms(100), false);
        assert_eq!((anna.heard(), anna.playing.playout.talkers()), (0, 0));
        anna.sequence = 5;
        anna.run(ms(300), true);
        assert!(anna.heard() > 48 * 200);
    }

    /// The levels belong to a connection. Those of the next one count, although the end of the one
    /// before is still in the queue when the user chooses them.
    #[test]
    fn levels_are_those_of_the_present_connection() {
        let muted = Level {
            muted: true,
            ..Level::default()
        };
        let mut anna = ByHand::new();
        anna.orders.give(Order::Level(BEN, muted));
        anna.run(ms(300), true);
        assert_eq!(anna.heard(), 0);
        for (ended, is_muted) in [(true, false), (true, true), (false, false)] {
            anna.connection += 1;
            anna.sequence = 0;
            if ended {
                anna.network.push(Incoming::Ended).unwrap();
            }
            if is_muted {
                anna.orders.give(Order::Level(BEN, muted));
            }
            anna.run(ms(300), true);
            assert_eq!(anna.heard() == 0, is_muted);
            anna.run(ms(100), false);
            anna.heard();
        }
    }

    #[test]
    fn deafened_is_shown_when_nothing_is_heard() {
        let mut anna = ByHand::new();
        anna.run(ms(300), true);
        anna.orders.give(Order::Deafen(true));
        assert!(!anna.playing.board.deafened.load(Relaxed));
        anna.playing.round();
        assert!(anna.playing.board.deafened.load(Relaxed));
        anna.run(ms(100), true);
        anna.heard();
        anna.run(ms(300), true);
        assert_eq!(anna.heard(), 0);
        anna.orders.give(Order::Deafen(false));
        anna.run(ms(300), true);
        assert!(anna.heard() > 48 * 200);
    }

    #[test]
    fn a_clock_that_is_behind_or_ahead_is_corrected() {
        let clocks = |ahead, behind| Clocks {
            ahead: ms(ahead),
            behind: ms(behind),
        };
        assert_eq!(clocks(300, 0).client(ms(1000)), ms(1300));
        assert_eq!(clocks(0, 300).client(ms(1000)), ms(700));
        assert_eq!(clocks(0, 300).client(ms(100)), ms(0));
    }
}
