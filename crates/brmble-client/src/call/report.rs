//! What the audio threads tell the rest of the program.
//!
//! Everything goes through atomics: the audio side only writes, never waits, and does not care
//! whether anybody reads. Numbers of one moment can be mixed with those of the next.

use std::fmt;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, fence};
use std::time::Duration;

use brmble_device::{Stats, Status, Time};
use brmble_engine::capture::{self, Format, Meter, Microphone};
use brmble_engine::playout;

use super::key::Lease;

/// Talkers that can be shown at the same time.
const TALKING: usize = 64;

/// Steps of a [`Histogram`]: how many there are, and how long each is in nanoseconds. The first ones
/// are for what cannot be, the next ones are fine because most of our own times are far below 1 ms.
const STEPS: [(usize, i64); 3] = [(BELOW, 250_000), (200, 10_000), (392, 250_000)];
/// Steps for times below zero.
const BELOW: usize = 80;
const ALL_STEPS: usize = BELOW + 200 + 392;
/// The clocks of devices count in 100 ns, so this much below zero is still zero.
const ROUNDED: i64 = 1_000;

/// How long things took, sorted into steps up to 100 ms.
///
/// **It keeps the sign.** A block of the microphone that came before it was recorded shows that the
/// device tells the wrong time, and then nothing that builds on that time is right.
pub(crate) struct Histogram {
    steps: [AtomicU64; ALL_STEPS],
    sum: AtomicI64,
    least: AtomicI64,
    most: AtomicI64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            steps: [const { AtomicU64::new(0) }; ALL_STEPS],
            sum: AtomicI64::new(0),
            least: AtomicI64::new(i64::MAX),
            most: AtomicI64::new(i64::MIN),
        }
    }
}

impl Histogram {
    pub fn note(&self, from: Time, to: Time) {
        let nanos = |time: Time| i64::try_from(time.as_nanos()).unwrap_or(i64::MAX);
        let took = nanos(to) - nanos(from);
        let took = if (-ROUNDED..0).contains(&took) {
            0
        } else {
            took
        };
        self.steps[step(took)].fetch_add(1, Relaxed);
        self.sum.fetch_add(took, Relaxed);
        self.least.fetch_min(took, Relaxed);
        self.most.fetch_max(took, Relaxed);
    }

    pub fn read(&self) -> Times {
        let steps = self.steps.each_ref().map(|step| step.load(Relaxed));
        let count: u64 = steps.iter().sum();
        if count == 0 {
            return Times::default();
        }
        let ms = |nanos: i64| nanos as f64 / 1e6;
        let most = self.most.load(Relaxed);
        let at = |share: f64| {
            let wanted = ((count as f64 * share).ceil() as u64).max(1);
            let mut seen = 0;
            let step = steps.iter().position(|step| {
                seen += step;
                seen >= wanted
            });
            ms(step.map_or(most, |step| end(step).min(most)))
        };
        Times {
            count,
            impossible: steps[..BELOW].iter().sum(),
            mean: ms(self.sum.load(Relaxed)) / count as f64,
            least: ms(self.least.load(Relaxed)),
            p50: at(0.5),
            p95: at(0.95),
            p99: at(0.99),
            most: ms(most),
        }
    }
}

/// The step for a time in nanoseconds.
fn step(took: i64) -> usize {
    let mut first = 0;
    let mut start = -(BELOW as i64) * STEPS[0].1;
    for (count, width) in STEPS {
        let place = ((took - start).max(0) / width) as usize;
        if place < count {
            return first + place;
        }
        first += count;
        start += count as i64 * width;
    }
    ALL_STEPS - 1
}

/// Where a step ends, so that nothing is ever shown too short. Beyond the last one only the longest
/// time is known.
fn end(step: usize) -> i64 {
    let mut first = 0;
    let mut start = -(BELOW as i64) * STEPS[0].1;
    for (count, width) in STEPS {
        if step < first + count && step + 1 < ALL_STEPS {
            return start + (step - first + 1) as i64 * width;
        }
        first += count;
        start += count as i64 * width;
    }
    i64::MAX
}

/// How long something took, since the start, in milliseconds. The percentiles are rounded up: to
/// 0.01 ms, and to 0.25 ms from 2 ms on. The rest is exact.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Times {
    pub count: u64,
    /// How many of them were below zero. That cannot be. A microphone then tells the wrong time, and
    /// the others can be wrong by the same. For a loudspeaker it is a moment for which our sound came
    /// too late.
    pub impossible: u64,
    pub mean: f64,
    pub least: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub most: f64,
}

impl fmt::Display for Times {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.count == 0 {
            return f.write_str("nothing yet");
        }
        if self.impossible > 0 {
            write!(
                f,
                "NOT RIGHT, {} of {} are below zero, from {:.2} ms: ",
                self.impossible, self.count, self.least
            )?;
        }
        write!(
            f,
            "mean {:.2} ms, p50 {:.2}, p95 {:.2}, p99 {:.2}, most {:.2}",
            self.mean, self.p50, self.p95, self.p99, self.most
        )
    }
}

/// Numbers that are replaced all the time.
struct Latest<const N: usize>([AtomicU64; N]);

impl<const N: usize> Default for Latest<N> {
    fn default() -> Self {
        Self([const { AtomicU64::new(0) }; N])
    }
}

impl<const N: usize> Latest<N> {
    fn put(&self, values: [u64; N]) {
        for (place, value) in self.0.iter().zip(values) {
            place.store(value, Relaxed);
        }
    }

    fn get(&self) -> [u64; N] {
        self.0.each_ref().map(|place| place.load(Relaxed))
    }
}

/// Late packets that are kept until somebody looks.
const LATE: usize = 16;
/// Packets of ours of which the time is kept: about 5 seconds of 10 ms each.
const HANDED: usize = 512;

/// A packet of somebody else that came too late to be played. To find out where it lost its time.
///
/// All times are on the clock of the audio devices. That is the same one for every call of a program with
/// the same devices, so they can be compared with [`Call::handed_over`](super::Call::handed_over) of the
/// speaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LatePacket {
    /// Session id.
    pub speaker: u32,
    /// Its number, in units of 10 ms.
    pub sequence: u64,
    /// When it would have come in the rhythm of 10 ms for each number, reckoned from the packet of the second
    /// before it that was earliest in that rhythm. `None` if there was none. A speaker who sends unevenly
    /// makes a difference with this too, and not only the way.
    pub due: Option<Time>,
    /// When our network thread took it out of the socket.
    pub arrival: Time,
    /// When the thread that plays took it.
    pub taken: Time,
}

/// The newest late packets. One thread writes and never waits, others read.
#[derive(Default)]
struct LatePackets {
    places: [Latest<5>; LATE],
    count: AtomicU64,
}

impl LatePackets {
    fn put(&self, packet: LatePacket) {
        let count = self.count.load(Relaxed);
        // Whoever reads a number from below also sees that the count has reached its place.
        fence(Release);
        self.places[count as usize % LATE].put([
            packet.speaker.into(),
            packet.sequence,
            packet.due.map_or(0, |due| due.as_nanos() as u64),
            packet.arrival.as_nanos() as u64,
            packet.taken.as_nanos() as u64,
        ]);
        self.count.store(count + 1, Release);
    }

    fn since(&self, seen: &mut u64) -> Vec<LatePacket> {
        let count = self.count.load(Acquire);
        let first = (*seen).max(count.saturating_sub(LATE as u64));
        let read = |number: u64| (number, self.places[number as usize % LATE].get());
        let found: Vec<_> = (first..count).map(read).collect();
        *seen = count;
        fence(Acquire);
        // What the other thread may have replaced meanwhile is a mix of two packets.
        let newest = self.count.load(Relaxed);
        let whole = found
            .into_iter()
            .filter(|(number, _)| number + LATE as u64 > newest);
        whole
            .map(|(_, [speaker, sequence, due, arrival, taken])| LatePacket {
                speaker: speaker as u32,
                sequence,
                due: (due > 0).then(|| Time::from_nanos(due)),
                arrival: Time::from_nanos(arrival),
                taken: Time::from_nanos(taken),
            })
            .collect()
    }
}

/// When our last packets went to the network thread.
struct Handed([Latest<2>; HANDED]);

impl Default for Handed {
    fn default() -> Self {
        Self(std::array::from_fn(|_| Latest::default()))
    }
}

impl Handed {
    fn put(&self, sequence: u64, now: Time) {
        let [number, time] = &self.0[sequence as usize % HANDED].0;
        number.store(0, Relaxed);
        fence(Release);
        time.store(now.as_nanos() as u64, Relaxed);
        number.store(sequence.wrapping_add(1), Release);
    }

    fn get(&self, sequence: u64) -> Option<Time> {
        let [number, time] = &self.0[sequence as usize % HANDED].0;
        let is_it = |number: u64| number != 0 && number == sequence.wrapping_add(1);
        let before = number.load(Acquire);
        let time = time.load(Relaxed);
        fence(Acquire);
        (is_it(before) && is_it(number.load(Relaxed))).then(|| Time::from_nanos(time))
    }
}

/// Where both audio threads leave their numbers.
#[derive(Default)]
pub(super) struct Board {
    /// The engine lets out what the user allows. While this is not set, nothing that is recorded
    /// leaves.
    pub open: AtomicBool,
    /// The engine plays nothing, because the user wants that.
    pub deafened: AtomicBool,
    meter: Latest<7>,
    /// Highest sample since somebody looked.
    peak: AtomicU32,
    /// When somebody spoke last, in nanoseconds.
    heard: AtomicU64,
    /// Of the talk key.
    pub lease: Lease,
    /// When the microphone thread closed the microphone by itself, in nanoseconds. 0 when the thread of
    /// the loudspeaker knows it.
    closed: AtomicU64,
    sent: Latest<8>,
    format: Latest<3>,
    /// Packets that the network thread had no room for.
    pub refused: AtomicU64,
    /// Utterances that ended because the microphone gave nothing any more.
    pub broken_off: AtomicU64,
    /// From the end of a block in the device until we have it.
    pub microphone: Histogram,
    /// From the end of a packet in the device until it is handed to the network thread.
    pub waited: Histogram,

    played: Latest<21>,
    /// Session ids of who is talking, plus one. 0 is a free place.
    talking: Latest<TALKING>,
    /// From the arrival of a packet until its first sample goes to the device.
    pub buffered: Histogram,
    /// From there until it is heard.
    pub loudspeaker: Histogram,
    /// Work of one round of the playout thread.
    pub round: Histogram,
    /// Samples of others that came while there was no loudspeaker.
    pub unheard: AtomicU64,
    late: LatePackets,
    handed: Handed,
}

impl Board {
    /// The user has to hear that nobody hears him any more.
    pub fn ask_for_notice(&self, now: Time) {
        let now = (now.as_nanos() as u64).max(1);
        self.closed.store(now, Release);
    }

    /// Since when somebody waits for that, once.
    pub fn take_notice(&self) -> Option<Time> {
        // Usually there is nothing, and reading costs less.
        if self.closed.load(Relaxed) == 0 {
            return None;
        }
        Some(self.closed.swap(0, Acquire))
            .filter(|closed| *closed > 0)
            .map(Time::from_nanos)
    }

    pub fn put_meter(&self, meter: Meter) {
        self.meter.put([
            meter.level.to_bits().into(),
            meter.noise.to_bits().into(),
            meter.clearness.to_bits().into(),
            meter.speech.into(),
            meter.sending.into(),
            meter.microphone as u64,
            1,
        ]);
        // Positive floats have the order of their bits.
        self.peak.fetch_max(meter.peak.max(0.0).to_bits(), Relaxed);
    }

    pub fn meter(&self) -> Meter {
        let [level, noise, clearness, speech, sending, microphone, known] = self.meter.get();
        let float = |bits: u64| {
            if known == 0 {
                f32::NEG_INFINITY
            } else {
                f32::from_bits(bits as u32)
            }
        };
        Meter {
            level: float(level),
            noise: float(noise),
            peak: f32::from_bits(self.peak.swap(0, Relaxed)),
            clearness: float(clearness).max(0.0),
            speech: speech != 0,
            sending: sending != 0,
            microphone: match microphone {
                n if n == Microphone::Dead as u64 => Microphone::Dead,
                n if n == Microphone::Weak as u64 => Microphone::Weak,
                n if n == Microphone::Good as u64 => Microphone::Good,
                _ => Microphone::Unknown,
            },
        }
    }

    /// Whether sound of ours leaves at this moment. Unlike [`Board::meter`] it leaves the peak alone.
    pub fn is_sending(&self) -> bool {
        self.meter.0[4].load(Relaxed) != 0
    }

    /// Somebody speaks now, whether it is sent or not.
    pub fn hear(&self, now: Time) {
        self.heard.store(now.as_nanos() as u64, Relaxed);
    }

    /// When somebody spoke last.
    pub fn heard(&self) -> Time {
        Duration::from_nanos(self.heard.load(Relaxed))
    }

    pub fn put_late(&self, packet: LatePacket) {
        self.late.put(packet);
    }

    /// The late packets after the first `seen`, at most the newest 15.
    pub fn late_since(&self, seen: &mut u64) -> Vec<LatePacket> {
        self.late.since(seen)
    }

    pub fn put_handed(&self, sequence: u64, now: Time) {
        self.handed.put(sequence, now);
    }

    pub fn handed(&self, sequence: u64) -> Option<Time> {
        self.handed.get(sequence)
    }

    pub fn put_sent(&self, counters: capture::Counters) {
        let capture::Counters {
            frames,
            utterances,
            packets,
            copies,
            lost,
            caught_up,
            aligned,
            failed,
        } = counters;
        let all = [
            frames, utterances, packets, copies, lost, caught_up, aligned, failed,
        ];
        self.sent.put(all);
    }

    pub fn sent(&self) -> capture::Counters {
        let [
            frames,
            utterances,
            packets,
            copies,
            lost,
            caught_up,
            aligned,
            failed,
        ] = self.sent.get();
        capture::Counters {
            frames,
            utterances,
            packets,
            copies,
            lost,
            caught_up,
            aligned,
            failed,
        }
    }

    pub fn put_format(&self, format: Format) {
        self.format.put([
            format.bitrate.into(),
            format.frames_per_packet.into(),
            format.copies.into(),
        ]);
    }

    pub fn format(&self) -> Format {
        let [bitrate, frames_per_packet, copies] = self.format.get();
        Format {
            bitrate: bitrate as u32,
            frames_per_packet: frames_per_packet as u32,
            copies: copies != 0,
        }
    }

    pub fn put_played(&self, counters: &playout::Counters) {
        let playout::Counters {
            packets,
            copies,
            late,
            duplicates,
            strays,
            invalid,
            no_room,
            discarded,
            spurts,
            from_packets,
            from_fec,
            deep,
            plain,
            stretched,
            taken_back,
            faster,
            slower,
            speed_changes,
            over_budget,
            limited,
            clipped,
        } = *counters;
        self.played.put([
            packets,
            copies,
            late,
            duplicates,
            strays,
            invalid,
            no_room,
            discarded,
            spurts,
            from_packets,
            from_fec,
            deep,
            plain,
            stretched,
            taken_back,
            faster,
            slower,
            speed_changes,
            over_budget,
            limited,
            clipped,
        ]);
    }

    pub fn played(&self) -> playout::Counters {
        let [
            packets,
            copies,
            late,
            duplicates,
            strays,
            invalid,
            no_room,
            discarded,
            spurts,
            from_packets,
            from_fec,
            deep,
            plain,
            stretched,
            taken_back,
            faster,
            slower,
            speed_changes,
            over_budget,
            limited,
            clipped,
        ] = self.played.get();
        playout::Counters {
            packets,
            copies,
            late,
            duplicates,
            strays,
            invalid,
            no_room,
            discarded,
            spurts,
            from_packets,
            from_fec,
            deep,
            plain,
            stretched,
            taken_back,
            faster,
            slower,
            speed_changes,
            over_budget,
            limited,
            clipped,
        }
    }

    /// Only for the playout thread.
    pub fn set_talking(&self, talker: u32, talks: bool) {
        let name = u64::from(talker) + 1;
        let find = |wanted: u64| {
            let mut places = self.talking.0.iter();
            places.position(|place| place.load(Relaxed) == wanted)
        };
        match (find(name), talks) {
            (None, true) => {
                // With more talkers than places the rest is heard, but not shown.
                if let Some(place) = find(0) {
                    self.talking.0[place].store(name, Relaxed);
                }
            }
            (Some(place), false) => self.talking.0[place].store(0, Relaxed),
            _ => {}
        }
    }

    pub fn talking(&self) -> impl Iterator<Item = u32> {
        let places = self.talking.0.iter().map(|place| place.load(Relaxed));
        places
            .filter(|name| *name > 0)
            .map(|name| (name - 1) as u32)
    }
}

/// How a call goes, since its start.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub sending: SendingReport,
    pub receiving: ReceivingReport,
    /// `None` if the call has no microphone, or no loudspeaker.
    pub microphone: Option<(Status, Stats)>,
    pub loudspeaker: Option<(Status, Stats)>,
}

/// The delay of our voice is: one packet, plus `waited` and `queued`, plus the look-ahead of the codec.
///
/// `microphone` is a part of `waited`. All of this starts at the time that the device gives for its
/// sound. If `microphone` has times below zero, that is wrong, and `waited` is too short.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SendingReport {
    pub counters: capture::Counters,
    /// What the encoder makes now, after the limit of the server.
    pub format: Format,
    /// From the end of a block in the microphone until we have it.
    pub microphone: Times,
    /// From the end of a packet in the microphone until the network thread has it, with all that is
    /// in between: the time above, the wait for the rest of a frame, and the encoder. More than a
    /// block at the start of an utterance, when the sound is behind. Without the last packet of each
    /// utterance, because the end of that is only a filling.
    pub waited: Times,
    /// From there until the system has taken the packet to send it over UDP. Over the tunnel it only
    /// goes to the thread of that connection, and what waits there is not in here. Packets that
    /// did not leave because voice was not possible do not count.
    pub queued: Times,
    /// Packets that were lost because the network thread was over 300 ms behind.
    pub refused: u64,
    /// Utterances that ended because the microphone gave nothing any more.
    pub broken_off: u64,
}

/// The delay of the voices of others is the sum of the first two times.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReceivingReport {
    pub counters: playout::Counters,
    /// From the arrival of a packet until its first sample goes to the loudspeaker.
    pub buffered: Times,
    /// From there until it is heard, as far as the system knows.
    pub loudspeaker: Times,
    /// Work of one round of the playout thread. The sound has to be there within 5 ms.
    pub round: Times,
    /// Samples of others that nobody heard, because there was no loudspeaker that ran then. The
    /// counters have them as well, as if they were played.
    pub unheard: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Notes a time of so many microseconds.
    fn note(times: &Histogram, micros: i64) {
        let from = Time::from_secs(10);
        let to = Time::from_micros((10_000_000 + micros) as u64);
        times.note(from, to);
    }

    fn late(number: u64) -> LatePacket {
        LatePacket {
            speaker: number as u32,
            sequence: number,
            due: Some(Time::from_nanos(number)),
            arrival: Time::from_nanos(number),
            taken: Time::from_nanos(number),
        }
    }

    #[test]
    fn late_packets_are_told_once_and_the_newest_of_many() {
        let packets = LatePackets::default();
        let mut seen = 0;
        assert_eq!(packets.since(&mut seen), []);
        packets.put(late(1));
        packets.put(LatePacket {
            due: None,
            ..late(2)
        });
        assert_eq!(
            packets.since(&mut seen)[..],
            [
                late(1),
                LatePacket {
                    due: None,
                    ..late(2)
                }
            ]
        );
        assert_eq!((packets.since(&mut seen), seen), (vec![], 2));
        (3..=30).for_each(|number| packets.put(late(number)));
        // The oldest of the 16 can be replaced at any moment, so that one is left out.
        assert_eq!(
            packets.since(&mut seen),
            (16..=30).map(late).collect::<Vec<_>>()
        );
        assert_eq!(seen, 30);
    }

    #[test]
    fn nobody_reads_a_mix_of_two_late_packets() {
        let packets = LatePackets::default();
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| (1..=300_000).for_each(|number| packets.put(late(number))));
            let (mut seen, mut last) = (0, 0);
            while !writer.is_finished() || last < 300_000 {
                for packet in packets.since(&mut seen) {
                    assert_eq!(packet, late(packet.sequence));
                    assert!(packet.sequence > last);
                    last = packet.sequence;
                }
            }
        });
    }

    #[test]
    fn the_time_of_sending_is_that_of_this_packet() {
        let handed = Handed::default();
        assert_eq!(handed.get(0), None);
        handed.put(0, Time::from_nanos(5));
        assert_eq!(
            (handed.get(0), handed.get(HANDED as u64)),
            (Some(Time::from_nanos(5)), None)
        );
        handed.put(HANDED as u64, Time::from_nanos(6));
        assert_eq!(
            (handed.get(0), handed.get(HANDED as u64)),
            (None, Some(Time::from_nanos(6)))
        );
        handed.put(u64::MAX, Time::from_nanos(7));
        assert_eq!(handed.get(u64::MAX), None);
    }

    #[test]
    fn times_are_never_shown_too_short() {
        let times = Histogram::default();
        assert_eq!(times.read(), Times::default());
        for ms in 1..=100 {
            note(&times, ms * 1000);
        }
        note(&times, 3_000_000);
        let read = times.read();
        assert_eq!((read.count, read.impossible), (101, 0));
        assert_eq!((read.least, read.most), (1.0, 3000.0));
        for (shown, right) in [(read.p50, 51.0), (read.p95, 96.0), (read.mean, 79.7)] {
            assert!((right - 0.1..right + 0.3).contains(&shown), "{shown}");
        }
        // Beyond the last step only the longest is known.
        assert_eq!(read.p99, 3000.0);
    }

    #[test]
    fn every_time_has_its_step() {
        for micros in (-25_000..105_000).step_by(3) {
            let nanos = micros * 1000;
            let end = end(step(nanos));
            let width = if (0..2_000_000).contains(&nanos) {
                10_000
            } else {
                250_000
            };
            assert!(end > nanos, "{micros}");
            assert!(
                end - nanos <= width || !(-20_000..99_750).contains(&micros),
                "{micros}"
            );
        }
    }

    /// 10 ms of sound that came right after its first sample: the end was 10 ms later than that.
    #[test]
    fn a_time_below_zero_is_not_hidden() {
        let times = Histogram::default();
        for micros in [-9_900, -9_700, -9_600] {
            note(&times, micros);
        }
        let read = times.read();
        assert_eq!((read.count, read.impossible), (3, 3));
        assert_eq!((read.least, read.most), (-9.9, -9.6));
        assert!((read.mean + 9.733).abs() < 0.001 && read.p50 < -9.4);
        let shown = read.to_string();
        assert!(shown.starts_with("NOT RIGHT, 3 of 3") && shown.contains("from -9.90 ms"));
        assert!(shown.ends_with("most -9.60"), "{shown}");

        // One is enough, because then the others can be wrong as well.
        let times = Histogram::default();
        note(&times, -300);
        (0..1000).for_each(|_| note(&times, 200));
        assert!(times.read().to_string().starts_with("NOT RIGHT, 1 of 1001"));
        // This is only the rounding of the clocks.
        let times = Histogram::default();
        times.note(Time::from_nanos(900), Time::from_nanos(100));
        assert_eq!((times.read().impossible, times.read().least), (0, 0.0));
    }

    #[test]
    fn who_talks_is_shown_until_it_ends() {
        let board = Board::default();
        for talker in [7, 0, u32::MAX, 7] {
            board.set_talking(talker, true);
        }
        assert_eq!(board.talking().collect::<Vec<_>>(), [7, 0, u32::MAX]);
        board.set_talking(7, false);
        board.set_talking(8, false);
        assert_eq!(board.talking().collect::<Vec<_>>(), [0, u32::MAX]);
        for talker in 0..200 {
            board.set_talking(talker, true);
        }
        assert_eq!(board.talking().count(), TALKING);
    }

    #[test]
    fn the_meter_keeps_the_highest_peak_until_it_is_read() {
        let board = Board::default();
        assert_eq!(board.meter().level, f32::NEG_INFINITY);
        let meter = |peak| Meter {
            level: -30.0,
            noise: -60.0,
            peak,
            clearness: 1.5,
            speech: true,
            sending: false,
            microphone: Microphone::Weak,
        };
        board.put_meter(meter(0.5));
        board.put_meter(meter(0.1));
        assert_eq!(board.meter(), meter(0.5));
        assert_eq!(board.meter().peak, 0.0);
    }
}
