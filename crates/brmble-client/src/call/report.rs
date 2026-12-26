//! What the audio threads tell the rest of the program.
//!
//! Everything goes through atomics: the audio side only writes, never waits, and does not care
//! whether anybody reads. Numbers of one moment can be mixed with those of the next.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use brmble_device::{Stats, Status};
use brmble_engine::capture::{self, Format, Meter, Microphone};
use brmble_engine::playout;

/// Width of a step in [`Histogram`].
const STEP: Duration = Duration::from_micros(250);
const STEPS: usize = 400;
/// Talkers that can be shown at the same time.
const TALKING: usize = 64;

/// Times, sorted into steps of 0.25 ms up to 100 ms.
pub(crate) struct Histogram {
    steps: [AtomicU64; STEPS],
    sum: AtomicU64,
    most: AtomicU64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            steps: [const { AtomicU64::new(0) }; STEPS],
            sum: AtomicU64::new(0),
            most: AtomicU64::new(0),
        }
    }
}

impl Histogram {
    pub fn note(&self, time: Duration) {
        let step = (time.as_nanos() / STEP.as_nanos()).min(STEPS as u128 - 1);
        self.steps[step as usize].fetch_add(1, Relaxed);
        let nanos = u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
        self.sum.fetch_add(nanos, Relaxed);
        self.most.fetch_max(nanos, Relaxed);
    }

    pub fn read(&self) -> Times {
        let steps = self.steps.each_ref().map(|step| step.load(Relaxed));
        let count: u64 = steps.iter().sum();
        let most = Duration::from_nanos(self.most.load(Relaxed));
        // The upper end of the step, so never too good.
        let at = |share: f64| {
            let wanted = ((count as f64 * share).ceil() as u64).max(1);
            let mut seen = 0;
            let step = steps.iter().position(|step| {
                seen += step;
                seen >= wanted
            });
            match step {
                Some(step) if step + 1 < STEPS => (STEP * (step as u32 + 1)).min(most),
                _ => most,
            }
        };
        Times {
            count,
            mean: Duration::from_nanos(self.sum.load(Relaxed) / count.max(1)),
            p50: at(0.5),
            p95: at(0.95),
            p99: at(0.99),
            most,
        }
    }
}

/// How long something took, since the start. Percentiles are rounded up to 0.25 ms.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Times {
    pub count: u64,
    pub mean: Duration,
    pub p50: Duration,
    pub p95: Duration,
    pub p99: Duration,
    pub most: Duration,
}

impl fmt::Display for Times {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.count == 0 {
            return f.write_str("nothing yet");
        }
        let ms = |time: Duration| time.as_secs_f64() * 1e3;
        write!(
            f,
            "mean {:.1} ms, p50 {:.1}, p95 {:.1}, p99 {:.1}, most {:.1}",
            ms(self.mean),
            ms(self.p50),
            ms(self.p95),
            ms(self.p99),
            ms(self.most)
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
    sent: Latest<7>,
    format: Latest<2>,
    /// Packets that the network thread had no room for.
    pub refused: AtomicU64,
    /// Utterances that ended because the microphone gave nothing any more.
    pub broken_off: AtomicU64,
    /// From the end of a block in the device until we have it.
    pub microphone: Histogram,
    /// From the last sample of a packet until it is handed to the network thread.
    pub waited: Histogram,

    played: Latest<16>,
    /// Session ids of who is talking, plus one. 0 is a free place.
    talking: Latest<TALKING>,
    /// From the arrival of a packet until its first sample goes to the device.
    pub buffered: Histogram,
    /// From there until it is heard.
    pub loudspeaker: Histogram,
    /// Work of one round of the playout thread.
    pub round: Histogram,
}

impl Board {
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

    pub fn put_sent(&self, counters: capture::Counters) {
        let capture::Counters {
            frames,
            utterances,
            packets,
            lost,
            caught_up,
            aligned,
            failed,
        } = counters;
        let all = [
            frames, utterances, packets, lost, caught_up, aligned, failed,
        ];
        self.sent.put(all);
    }

    pub fn sent(&self) -> capture::Counters {
        let [
            frames,
            utterances,
            packets,
            lost,
            caught_up,
            aligned,
            failed,
        ] = self.sent.get();
        capture::Counters {
            frames,
            utterances,
            packets,
            lost,
            caught_up,
            aligned,
            failed,
        }
    }

    pub fn put_format(&self, format: Format) {
        self.format
            .put([format.bitrate.into(), format.frames_per_packet.into()]);
    }

    pub fn format(&self) -> Format {
        let [bitrate, frames_per_packet] = self.format.get();
        Format {
            bitrate: bitrate as u32,
            frames_per_packet: frames_per_packet as u32,
        }
    }

    pub fn put_played(&self, counters: &playout::Counters) {
        let playout::Counters {
            packets,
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
            over_budget,
            clipped,
        } = *counters;
        self.played.put([
            packets,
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
            over_budget,
            clipped,
            0,
        ]);
    }

    pub fn played(&self) -> playout::Counters {
        let [
            packets,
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
            over_budget,
            clipped,
            _,
        ] = self.played.get();
        playout::Counters {
            packets,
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
            over_budget,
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

/// The delay of our voice is: one packet, plus the three times here, plus the look-ahead of the
/// codec.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SendingReport {
    pub counters: capture::Counters,
    /// What the encoder makes now, after the limit of the server.
    pub format: Format,
    /// From the end of a block in the microphone until we have it.
    pub microphone: Times,
    /// From the last sample of a packet until the network thread has it, with the encoder. More
    /// than a block at the start of an utterance, when the sound is behind.
    pub waited: Times,
    /// From there until the packet left.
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_never_shown_too_short() {
        let times = Histogram::default();
        assert_eq!(times.read(), Times::default());
        for ms in 1..=100 {
            times.note(Duration::from_millis(ms));
        }
        times.note(Duration::from_secs(3));
        let read = times.read();
        assert_eq!((read.count, read.most), (101, Duration::from_secs(3)));
        for (shown, right) in [(read.p50, 51.0), (read.p95, 96.0), (read.mean, 79.7)] {
            let shown = shown.as_secs_f64() * 1e3;
            assert!((right - 0.1..right + 0.3).contains(&shown), "{shown}");
        }
        // Beyond the last step only the longest is known.
        assert_eq!(read.p99, Duration::from_secs(3));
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
