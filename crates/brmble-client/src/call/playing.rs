//! The thread between the network thread and the loudspeaker.
//!
//! It sleeps until the device needs sound. Then it takes everything that has arrived and renders what
//! is missing. The device waits for that, so it has less than 5 ms for all of it.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use brmble_device::{Backend, PlaybackWriter};
use brmble_engine::codec::FRAME_SAMPLES;
use brmble_engine::playout::{Arrived, Budget, Costs, Counters, Event, Playout, Received};

use super::orders;
use super::report::{Board, LatePacket};
use crate::voice::{Incoming, VoiceReceiver};
use crate::{Clock, Time};

/// Time that the device leaves to both threads together, see the README of `brmble-device`.
const DEADLINE: Duration = Duration::from_millis(5);
/// Longest wait for the device, so that sound goes on without one.
pub(super) const WAIT: Duration = Duration::from_millis(20);
/// A device that takes nothing for this long is no better than none. Without one, sound is rendered and
/// thrown away. Otherwise everything that was said meanwhile would be heard afterwards.
///
/// It counts from the end of the sound that the device got last, and not from the last round: until then
/// nothing was missing.
const AWAY: Duration = Duration::from_millis(100);
/// The first rounds of a device come at other moments than all later ones. After this time that is over.
const STARTING: Duration = Duration::from_millis(100);
const FRAME: Duration = Duration::from_millis(10);
/// A packet that came longer ago than this has nothing to do with one that is late now.
const RECENT: Duration = Duration::from_secs(2);
/// Packets whose arrival is remembered, for the statistics.
const REMEMBERED: usize = 512;

pub(super) enum Order {
    Deafen(bool),
    Volume(f32),
    /// The microphone was closed at this moment, and the user did not do that. He hears a short sound.
    Closed(Time),
}

/// A short, soft sound that tells the user that nobody hears him any more: two notes, the second one
/// lower. It never leaves: it waits until nothing is sent, and stops when something is.
struct Notice {
    /// When somebody asked for it, and after its first sample when that was.
    since: Time,
    /// Samples that were heard.
    place: usize,
}

impl Notice {
    /// Pitch, and number of samples.
    const NOTES: [(f32, usize); 2] = [(784.0, 80 * 48), (523.25, 120 * 48)];
    /// About 24 dB below full scale.
    const LOUDNESS: f32 = 0.06;
    /// So that the notes begin and end without a click.
    const EDGE: usize = 10 * 48;
    /// After this long the user knows, or it says nothing any more.
    const LATEST: Duration = Duration::from_secs(1);

    fn new(asked: Time) -> Self {
        Self {
            since: asked,
            place: 0,
        }
    }

    fn mix(&mut self, out: &mut [f32]) {
        for sample in out {
            *sample = (*sample + Self::at(self.place)).clamp(-1.0, 1.0);
            self.place += 1;
        }
    }

    fn at(mut place: usize) -> f32 {
        for (pitch, length) in Self::NOTES {
            if place < length {
                let edge = place.min(length - 1 - place).min(Self::EDGE);
                let edge = edge as f32 / Self::EDGE as f32;
                let wave = (std::f32::consts::TAU * pitch * place as f32 / 48_000.0).sin();
                return Self::LOUDNESS * edge * wave;
            }
            place -= length;
        }
        0.0
    }

    fn is_over(&self) -> bool {
        self.place >= Self::NOTES.iter().map(|(_, length)| length).sum()
    }
}

/// Turns the clock of the audio devices into the one of the client, and back.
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

    fn device(&self, client: Time) -> Time {
        (client + self.behind).saturating_sub(self.ahead)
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
    /// The newest connection that a packet or a level belonged to.
    connection: u32,
    arrivals: Arrivals,
    /// Everything up to this moment was rendered.
    rendered: Time,
    /// Nobody takes the sound at the moment, and time passes for the talkers without that.
    away: bool,
    notice: Option<Notice>,
    /// The device is still starting, and has rounds as usual from this moment on.
    regular: Option<Time>,
    rhythm: Rhythm,
}

/// When rounds come, compared to the sound that was made for them. Without a hold-up that stays the same, and
/// the network has no part in it.
#[derive(Default)]
struct Rhythm {
    /// Samples made since this began.
    made: i64,
    /// Time in samples minus `made`, for a round that waited for nothing.
    usual: Option<i64>,
    /// Rounds in a row that came later than that, and by how much at least.
    late: (u32, i64),
}

impl Rhythm {
    /// Less than 5 ms can be the way in which a device asks.
    const LATE: i64 = 240;
    /// After so many late rounds in a row it is no single one that had to wait: it is the new rhythm.
    const SURE: u32 = 3;

    /// Notes a round. Returns how late it is, and how much later all are from the next one on.
    fn note(&mut self, start: Time, count: usize) -> (i64, i64) {
        self.made += count as i64;
        let place = (start.as_nanos() * 48 / 1_000_000) as i64 - self.made;
        let usual = *self.usual.get_or_insert(place);
        let late = place - usual;
        if late < Self::LATE {
            self.late = (0, 0);
            // Nothing makes a round too early, so this counts at once. Otherwise it follows the clock of the
            // device, which is a bit different.
            let earlier = late <= -Self::LATE;
            self.usual = Some(place.min(usual + 1));
            return (0, if earlier { late } else { 0 });
        }
        let (rounds, least) = self.late;
        let least = if rounds == 0 { late } else { least.min(late) };
        if rounds + 1 < Self::SURE {
            self.late = (rounds + 1, least);
            return (late, 0);
        }
        self.late = (0, 0);
        self.usual = Some(usual + least);
        (late, least)
    }
}

/// When a packet came in, and whether its sound was made.
#[derive(Clone, Copy)]
struct Came {
    talker: u32,
    sequence: u64,
    arrival: Time,
    made: bool,
}

/// When packets came in. Old ones make place for new ones. If those were lost, the old ones are still here,
/// and somebody who starts to count again uses the same numbers.
struct Arrivals(Box<[Option<Came>; REMEMBERED]>);

impl Arrivals {
    fn place(talker: u32, sequence: u64) -> usize {
        // Neighbours in time and talkers with ids close to each other do not share a place.
        (talker as usize)
            .wrapping_mul(67)
            .wrapping_add(sequence as usize)
            % REMEMBERED
    }

    fn put(&mut self, talker: u32, sequence: u64, arrival: Time) {
        self.0[Self::place(talker, sequence)] = Some(Came {
            talker,
            sequence,
            arrival,
            made: false,
        });
    }

    /// Each only once.
    fn take(&mut self, talker: u32, sequence: u64) -> Option<Time> {
        let came = self.0[Self::place(talker, sequence)].as_mut()?;
        if (came.talker, came.sequence, came.made) != (talker, sequence, false) {
            return None;
        }
        came.made = true;
        Some(came.arrival)
    }

    /// When a packet that came at `arrival` would have come in the rhythm of the second before it.
    fn due(&self, talker: u32, sequence: u64, arrival: Time) -> Option<Time> {
        let came = |back: u64| {
            let before = sequence.checked_sub(back)?;
            let came = self.0[Self::place(talker, before)]?;
            let is_it = (came.talker, came.sequence) == (talker, before);
            let is_recent = arrival.saturating_sub(came.arrival) < RECENT;
            (is_it && is_recent).then(|| came.arrival + FRAME * back as u32)
        };
        (1..=100).filter_map(came).min()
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
            away: false,
            notice: None,
            regular: Some(rendered + STARTING),
            rhythm: Rhythm::default(),
            connection: 0,
            arrivals: Arrivals(Box::new([None; REMEMBERED])),
            rendered,
        }
    }

    /// Runs until [`Orders::stop`](orders::Orders::stop).
    /// `measure` says how fast this computer is. It runs first, and on this thread.
    pub fn run(mut self, measure: impl FnOnce() -> Option<Costs>) {
        let _priority = self.backend.raise_priority();
        self.costs = measure();
        while !self.orders.stopped() {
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
        while let Some(order) = self.orders.next() {
            self.obey(order);
        }
        self.receive();

        // Before the device gets anything: it can be back at any moment, and this thread can have been held
        // up. Then sound has to go on from where it is by now.
        self.away |= !self.writer.is_open();
        self.go_on(start);
        let heard_at = self.writer.heard_at();
        let budget = self.budget();
        let now = self.clocks.client(start);
        let sending = self.board.is_sending();
        if let Some(asked) = self.board.take_notice() {
            self.notice = Some(Notice::new(asked));
        }
        self.notice.take_if(|notice| {
            let late = start.saturating_sub(notice.since) > Notice::LATEST;
            let begun = notice.place > 0;
            notice.is_over() || late || begun && sending
        });
        let mut notice = self.notice.as_mut().filter(|_| !sending);
        let (playout, board, away) = (&mut self.playout, &self.board, self.away);
        let other_rounds = self.away || self.regular.is_some_and(|regular| start >= regular);
        if other_rounds {
            self.rhythm = Rhythm::default();
        }
        let (rhythm, starting) = (&mut self.rhythm, self.regular.is_some());
        let info = self.writer.info();
        let period = info.map(|info| info.time(info.period as usize));
        if let Some(period) = period {
            // In every round: a new device can take over without a round in which there was none.
            playout.fit(period);
        }
        let count = self.writer.fill(|out| {
            if away {
                playout.resume(&mut |event| note(board, event));
            }
            if other_rounds {
                playout.new_rounds();
            }
            let budget = budget(out.len());
            let (late, later) = if starting {
                (0, 0)
            } else {
                rhythm.note(start, out.len())
            };
            // Packets count for the round in which they would have been needed. Otherwise those of a
            // hold-up seem to be late.
            let due = now.saturating_sub(samples(late as usize));
            playout.render_with(out, due, budget, &mut |event| note(board, event));
            if later != 0 {
                playout.shift_rounds(later);
            }
            if let Some(notice) = &mut notice {
                if notice.place == 0 {
                    notice.since = start;
                }
                notice.mix(out);
            }
        });
        if count > 0 {
            self.rendered = start + samples(count);
            if other_rounds {
                self.regular = self.away.then(|| start + STARTING);
            }
            self.away = false;
            self.note_delay(now + samples(count));
            self.board.round.note(start, self.backend.now());
            if let Some(heard_at) = heard_at {
                self.board.loudspeaker.note(start, heard_at);
            }
        }
        self.board.put_played(self.playout.counters());
    }

    fn receive(&mut self) {
        while let Some(incoming) = self.voice.recv_all() {
            match incoming {
                Incoming::Voice(packet) => {
                    if !self.is_present(packet.connection) {
                        continue;
                    }
                    let arrived = self.playout.insert(&Received {
                        talker: packet.speaker,
                        sequence: packet.sequence,
                        last: packet.last,
                        opus: packet.opus(),
                        arrival: packet.arrival,
                    });
                    let (speaker, sequence, arrival) =
                        (packet.speaker, packet.sequence, packet.arrival);
                    match arrived {
                        Arrived::Stored if !packet.opus().is_empty() => {
                            self.arrivals.put(speaker, sequence, arrival);
                        }
                        Arrived::Late => {
                            let due = self.arrivals.due(speaker, sequence, arrival);
                            self.board.put_late(LatePacket {
                                speaker,
                                sequence,
                                due: due.map(|due| self.clocks.device(due)),
                                arrival: self.clocks.device(arrival),
                                taken: self.backend.now(),
                            });
                        }
                        _ => {}
                    }
                }
                // More than a thousand users with a level of their own: the rest keeps the usual one.
                Incoming::Level {
                    connection,
                    session,
                    level,
                } => {
                    if self.is_present(connection) {
                        let _ = self.playout.set_level(session, level);
                    }
                }
                Incoming::Left(speaker) => self.playout.remove(speaker),
                Incoming::Ended => self.playout.clear(),
            }
        }
    }

    /// Whether something belongs to the present connection. The first of a new one lets everybody of
    /// the one before go, whether [`Incoming::Ended`] came or not.
    ///
    /// This may only happen once for each connection: the user can choose levels long before the first
    /// packet comes, and everything that is let go forgets them.
    fn is_present(&mut self, connection: u32) -> bool {
        let newer = connection.wrapping_sub(self.connection).cast_signed();
        if newer > 0 {
            self.connection = connection;
            self.playout.clear();
        }
        newer >= 0
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Deafen(deaf) => {
                self.playout.set_deafened(deaf);
                self.board.deafened.store(deaf, Relaxed);
                self.notice = None;
            }
            Order::Volume(volume) => self.playout.set_volume(volume),
            Order::Closed(asked) => self.notice = Some(Notice::new(asked)),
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
        let patience = AWAY.max(3 * period.unwrap_or_default());
        self.away |= now.saturating_sub(self.rendered) >= patience;
        if !self.away {
            return;
        }
        // From here on in every round. What waits when the device comes back is heard late.
        let before = voiced(self.playout.counters());
        let mut nobody = [0.0; FRAME_SAMPLES];
        // Not more at once than a few packets, also after the computer has slept.
        for _ in 0..10 {
            let left = now.saturating_sub(self.rendered).min(FRAME);
            let count = (left.as_nanos() * 48 / 1_000_000) as usize;
            if count == 0 {
                break;
            }
            // As a device would have asked for it. With the present time for all of it, sound would be
            // needed before it can be there, and would be guessed.
            let (time, board) = (self.clocks.client(self.rendered), &self.board);
            self.rendered += samples(count);
            let nobody = &mut nobody[..count];
            self.playout
                .render_with(nobody, time, Budget::NONE, &mut |event| note(board, event));
        }
        // Also less than a packet: what does not pass here would be delay afterwards.
        let left = now.saturating_sub(self.rendered).as_nanos() * 48 / 1_000_000;
        if left > 0 {
            let (time, board) = (self.clocks.client(self.rendered), &self.board);
            self.playout
                .skip(time, left as usize, &mut |event| note(board, event));
            self.rendered = now;
        }
        let unheard = voiced(self.playout.counters()) - before;
        self.board.unheard.fetch_add(unheard, Relaxed);
    }

    /// Notes how long the packets waited that began to play in this round. `end` is when it ends, if
    /// its first sample goes to the device now.
    fn note_delay(&mut self, end: Time) {
        for talker in self.board.talking() {
            if let Some(head) = self.playout.playhead(talker)
                && let Some(arrival) = self.arrivals.take(talker, head.sequence)
            {
                let begun = end.saturating_sub(samples(head.samples));
                self.board.buffered.note(arrival, begun);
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

/// Samples of others that came out of the playout so far.
fn voiced(counters: &Counters) -> u64 {
    counters.from_packets + counters.from_fec + counters.deep + counters.plain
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
    use brmble_engine::playout::{Level, PlayoutConfig};
    use brmble_proto::ReceivedVoice;

    use super::*;
    use crate::Route;
    use crate::call::orders::{Orders, orders};
    use crate::voice::{IncomingSender, VoicePacket, incoming_queue};

    const STEP: Duration = Duration::from_millis(1);

    struct ByHand {
        fake: Arc<Fake>,
        device: DeviceId,
        driver: Driver,
        playing: Playing,
        orders: Orders<Order>,
        network: IncomingSender,
        encoder: Encoder,
        /// Packets that ben has sent.
        sequence: u64,
        connection: u32,
        /// When our thread ran the last time.
        round: Time,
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
                round: Time::ZERO,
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
            let now = self.playing.clocks.client(self.fake.now());
            let packet = VoicePacket::new(&voice, self.connection, Route::Udp, now).unwrap();
            assert!(self.network.give(Incoming::Voice(packet)));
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
                // Both threads of the device run when they are called. Without a device ours only
                // runs when it has waited long enough.
                if self.playing.is_awake() || self.fake.now() >= self.round + WAIT {
                    self.round = self.fake.now();
                    self.playing.round();
                }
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

        /// The user mutes ben, or not.
        fn mute(&mut self, connection: u32, muted: bool) {
            self.network.give(Incoming::Level {
                connection,
                session: BEN,
                level: Level {
                    muted,
                    ..Level::default()
                },
            });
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
        assert!(buffered.p50 < 16.0, "{buffered}");
        assert!((1.0..12.0).contains(&loudspeaker.p50), "{loudspeaker}");
        assert_eq!(anna.playing.board.played().from_packets, 50 * 480);
        assert_eq!(anna.playing.board.unheard.load(Relaxed), 0);
    }

    #[test]
    fn a_late_packet_is_not_compared_with_the_same_numbers_of_long_ago() {
        let mut arrivals = Arrivals(Box::new([None; REMEMBERED]));
        for number in 0..50 {
            arrivals.put(BEN, number, ms(10 * number));
        }
        assert_eq!(arrivals.due(BEN, 50, ms(560)), Some(ms(500)));
        // He connects again and starts from the beginning. One packet is lost.
        assert_eq!(arrivals.due(BEN, 40, ms(10_460)), None);
        for number in (0..40).filter(|number| *number != 30) {
            arrivals.put(BEN, number, ms(10_000 + 10 * number));
        }
        assert_eq!(arrivals.due(BEN, 40, ms(10_460)), Some(ms(10_400)));
    }

    /// Two calls with clients that started at other moments have only the clock of the devices together.
    #[test]
    fn a_late_packet_is_told_on_the_clock_of_the_devices() {
        for (ahead, behind) in [(0, 0), (300, 0), (0, 300)] {
            let mut anna = ByHand::new();
            anna.run(ms(1000), false);
            (anna.playing.clocks.ahead, anna.playing.clocks.behind) = (ms(ahead), ms(behind));
            anna.run(ms(500), true);
            let (missing, due) = (anna.sequence, anna.fake.now());
            anna.sequence += 1;
            anna.run(ms(60), true);
            let next = std::mem::replace(&mut anna.sequence, missing);
            let arrival = anna.fake.now();
            anna.say(false);
            anna.sequence = next;
            anna.run(ms(20), true);
            let late = anna.playing.board.late_since(&mut 0);
            let [packet] = late[..] else {
                panic!("{late:?}");
            };
            assert_eq!((packet.speaker, packet.sequence), (BEN, missing));
            assert_eq!((packet.due, packet.arrival), (Some(due), arrival));
            assert!(
                (arrival..arrival + ms(11)).contains(&packet.taken),
                "{packet:?}"
            );
        }
    }

    /// A loudspeaker that comes back plays what is said then, and not what waited for it.
    #[test]
    fn nothing_waits_for_a_loudspeaker_that_was_away() {
        // It is tried again 50 ms after it went, so that is the shortest.
        for away in (1..200).step_by(7).chain((2000..2100).step_by(9)) {
            let mut anna = ByHand::new();
            let device = anna.device.clone();
            anna.run(ms(500), true);
            let usual = anna.playing.board.buffered.read().most;
            anna.fake.unplug(&device);
            anna.run(ms(away), true);
            anna.fake.plug_in(&device);
            anna.run(ms(1000), true);
            let buffered = anna.playing.board.buffered.read();
            assert!(buffered.count > 120, "{buffered}");
            // Right after a short break it can be a period of the device and a packet more, and the
            // playout takes that back within a second.
            let more = if away < 200 { 20.0 } else { 10.0 };
            assert!(buffered.most < usual + more, "{away}: {usual}, {buffered}");
        }
    }

    /// All of the time that this thread was held up passes for the talkers, also what is less than a packet.
    /// Otherwise that is delay afterwards.
    #[test]
    fn no_rest_of_a_hold_up_stays() {
        for held in 100..130 {
            let mut anna = ByHand::new();
            anna.run(ms(300), true);
            let now = anna.playing.rendered + ms(held);
            anna.playing.go_on(now);
            let left = now - anna.playing.rendered;
            assert!(left < samples(1), "{held} ms: {left:?}");
        }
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
        // Said, and never heard. Up to two frames were still waiting when the loudspeaker went.
        let unheard = anna.playing.board.unheard.load(Relaxed);
        assert!((280 * 480..=302 * 480).contains(&unheard), "{unheard}");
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
        anna.network.give(Incoming::Left(BEN));
        anna.run(ms(60), false);
        assert!(anna.talking().is_empty());
        anna.heard();
        anna.run(ms(100), false);
        assert_eq!((anna.heard(), anna.playing.playout.talkers()), (0, 0));
        anna.sequence = 5;
        anna.run(ms(300), true);
        assert!(anna.heard() > 48 * 200);
    }

    /// Whatever happened to a level, it goes with the user that it was for.
    #[test]
    fn nobody_inherits_the_level_of_somebody_else() {
        for waits in 0..30 {
            let mut anna = ByHand::new();
            anna.run(ms(300), true);
            assert!(anna.heard() > 48 * 200);
            // The level can be obeyed before that user leaves, or wait together with it.
            anna.mute(1, true);
            anna.run(ms(waits), true);
            anna.network.give(Incoming::Left(BEN));
            anna.run(ms(100), false);
            anna.heard();
            anna.sequence = 0;
            anna.run(ms(300), true);
            assert!(anna.heard() > 48 * 200, "{waits}");
        }
    }

    /// Who was muted says something and leaves, and nothing of that was played yet.
    #[test]
    fn somebody_muted_is_not_heard_while_leaving() {
        for (spoken, before) in (0..40).flat_map(|spoken| [(spoken, true), (spoken, false)]) {
            let mut anna = ByHand::new();
            if before {
                anna.mute(1, true);
            }
            anna.run(ms(105), false);
            anna.say(false);
            anna.run(ms(spoken), true);
            if before || anna.talking().is_empty() {
                anna.mute(1, true);
                anna.network.give(Incoming::Left(BEN));
                anna.run(ms(200), false);
                assert_eq!(anna.heard(), 0, "{spoken} {before}");
            }
        }
    }

    /// So much happens at once that the network thread can no longer tell who left. What the user chose
    /// for somebody who is still there goes on.
    #[test]
    fn who_stays_keeps_the_level_when_very_many_leave() {
        for (muted, speaks) in [(true, true), (true, false), (false, true)] {
            let mut anna = ByHand::new();
            anna.mute(1, muted);
            anna.run(ms(200), speaks);
            // Our thread does not run for a while. 512 of them fit in the queue.
            for session in 1000..1000 + 512 + 300 {
                anna.network.give(Incoming::Left(session));
            }
            anna.run(ms(50), false);
            anna.run(ms(300), true);
            assert_eq!(anna.heard() == 0, muted, "{speaks}");
        }
    }

    /// The levels belong to a connection. Those of the next one count, although the end of the one
    /// before is still in the queue when the user chooses them.
    #[test]
    fn levels_are_those_of_the_present_connection() {
        let mut anna = ByHand::new();
        anna.mute(1, true);
        anna.run(ms(300), true);
        assert_eq!(anna.heard(), 0);
        for (ended, is_muted) in [(true, false), (true, true), (false, false)] {
            anna.connection += 1;
            anna.sequence = 0;
            if ended {
                anna.network.give(Incoming::Ended);
            }
            if is_muted {
                anna.mute(anna.connection, true);
            }
            anna.run(ms(300), true);
            assert_eq!(anna.heard() == 0, is_muted);
            anna.run(ms(100), false);
            anna.heard();
        }
    }

    /// Whoever was muted before saying anything is not heard, in every connection.
    #[test]
    fn a_level_counts_for_somebody_who_speaks_much_later() {
        let mut anna = ByHand::new();
        for (connection, ended) in [(1, true), (2, true), (3, false), (4, false)] {
            anna.connection = connection;
            anna.sequence = 0;
            anna.mute(connection, true);
            anna.run(ms(200), false);
            anna.run(ms(300), true);
            assert_eq!(anna.heard(), 0, "{connection}");
            anna.mute(connection, false);
            anna.run(ms(300), true);
            assert!(anna.heard() > 48 * 200, "{connection}");
            anna.run(ms(100), false);
            anna.heard();
            if ended {
                anna.network.give(Incoming::Ended);
            }
        }
        // Somebody else had this id in the connection before.
        anna.mute(3, true);
        anna.run(ms(300), true);
        assert!(anna.heard() > 48 * 200);
    }

    /// The user mutes somebody who has just begun, before anything of that is played.
    #[test]
    fn a_level_counts_for_a_packet_that_waits_already() {
        for spoken in 0..40 {
            let mut anna = ByHand::new();
            anna.run(ms(205), false);
            anna.say(false);
            anna.run(ms(spoken), true);
            if anna.talking().is_empty() {
                anna.mute(1, true);
                anna.run(ms(300), true);
                assert_eq!(anna.heard(), 0, "{spoken}");
            }
        }
    }

    /// Both happened since the last round of this thread.
    #[test]
    fn a_level_is_for_the_new_user_and_not_for_the_one_who_left() {
        let mut anna = ByHand::new();
        anna.run(ms(300), true);
        anna.network.give(Incoming::Ended);
        anna.connection = 2;
        anna.mute(2, true);
        anna.sequence = 0;
        anna.run(ms(100), false);
        anna.heard();
        anna.run(ms(300), true);
        assert_eq!(anna.heard(), 0);
    }

    #[test]
    fn it_stops_although_the_queue_is_full() {
        let anna = ByHand::new();
        while anna.orders.give(Order::Volume(1.0)).is_some() {}
        anna.orders.stop();
        let thread = std::thread::spawn(move || anna.playing.run(|| None));
        let start = std::time::Instant::now();
        while !thread.is_finished() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(STEP);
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
        for clocks in [clocks(300, 0), clocks(0, 300)] {
            assert_eq!(clocks.device(clocks.client(ms(1000))), ms(1000));
        }
    }
}
