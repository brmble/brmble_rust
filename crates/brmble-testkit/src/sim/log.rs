//! What a receiver played, and what that is worth.
//!
//! Every receiver reports the same few things, so their numbers can be compared: which part of the
//! speech it made from what, and what of that reached the mixer. The log keeps a queue of what was
//! made, and all numbers come from what leaves that queue, the delay too. So a receiver that decodes
//! ahead and then throws that away gets no credit for it.

use std::collections::VecDeque;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Duration;

use super::{Clock, Talker};

/// Where a piece of audio came from. Later ones are better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Nothing,
    /// It was there, and was taken out to play faster.
    Cut,
    /// Concealment without neural network, or a repetition of the last sound.
    Plain,
    /// Concealment with the neural network of Opus.
    Deep,
    /// The copy in the next packet.
    Fec,
    Packet,
}

impl Kind {
    /// The speech was not heard, or not as it was said.
    pub fn is_missing(self) -> bool {
        matches!(self, Kind::Nothing | Kind::Plain | Kind::Deep)
    }
}

/// Where a sample comes from.
#[derive(Debug, Clone, Copy)]
enum Origin {
    /// Made for this position in the speech.
    Speech(Kind, i64),
    /// Concealment on top of the speech.
    Extra,
    /// A piece that plays once more, to play slower. It ends before this position.
    Repeat(i64),
    Silence,
}

#[derive(Debug, Clone, Copy)]
struct Piece {
    origin: Origin,
    count: usize,
}

impl Piece {
    /// Takes off the first `count` samples, or all there are.
    fn split(&mut self, count: usize) -> Piece {
        let mut part = *self;
        part.count = self.count.min(count);
        self.count -= part.count;
        match (&mut self.origin, &mut part.origin) {
            (Origin::Speech(_, position), _) => *position += part.count as i64,
            (_, Origin::Repeat(position)) => *position -= self.count as i64,
            _ => {}
        }
        part
    }

    fn end(&self) -> Option<i64> {
        match self.origin {
            Origin::Speech(_, position) => Some(position + self.count as i64),
            Origin::Repeat(position) => Some(position),
            Origin::Extra | Origin::Silence => None,
        }
    }
}

/// Parts of the speech are remembered per millisecond.
const PER_MS: i64 = 48;

struct Track {
    /// Per millisecond: whether it was sent, and the best that was played for it.
    sent: Vec<bool>,
    made: Vec<Kind>,
    /// What was made and is not mixed yet.
    waiting: VecDeque<Piece>,
    /// Concealment that played before its place in the speech, in samples.
    extra: u64,
    repeated: u64,
    /// Time and delay at every callback with sound, in seconds.
    delays: Vec<(f64, f32)>,
    /// Delay of the codec, which comes on top.
    codec: Duration,
    clock: Clock,
}

struct Entry {
    time: Duration,
    talker: usize,
    text: String,
}

pub struct Log {
    now: Duration,
    /// Samples of this callback.
    block: usize,
    tracks: Vec<Track>,
    entries: Vec<Entry>,
}

impl Track {
    /// Takes the first `count` waiting samples off.
    fn split(&mut self, mut count: usize) -> VecDeque<Piece> {
        let mut taken = VecDeque::new();
        while let Some(first) = self.waiting.front_mut().filter(|_| count > 0) {
            let part = first.split(count);
            if first.count == 0 {
                self.waiting.pop_front();
            }
            count -= part.count;
            taken.push_back(part);
        }
        taken
    }

    /// Moves on by `count` samples, which were mixed or `cut` out. Returns where in the speech the
    /// last one ends, if it belongs somewhere.
    fn advance(&mut self, count: usize, cut: bool) -> Option<i64> {
        let mut end = None;
        for piece in self.split(count) {
            end = piece.end();
            self.count(piece, cut);
        }
        end
    }

    fn count(&mut self, piece: Piece, cut: bool) {
        let (kind, position) = match piece.origin {
            Origin::Speech(kind, position) => (kind, position),
            Origin::Extra if !cut => {
                self.extra += piece.count as u64;
                return;
            }
            Origin::Repeat(_) if !cut => {
                self.repeated += piece.count as u64;
                return;
            }
            _ => return,
        };
        // Concealment that is cut out again is still speech that is missing.
        let kind = if cut && !kind.is_missing() {
            Kind::Cut
        } else {
            kind
        };
        // A millisecond belongs to the piece that has its middle.
        let ms = |position: i64| (position + PER_MS / 2).div_euclid(PER_MS);
        for ms in ms(position)..ms(position + piece.count as i64) {
            if let Some(made) = self.made.get_mut(ms as usize) {
                // Speech that plays after its own concealment: that only made the delay longer.
                if kind >= Kind::Fec && matches!(made, Kind::Plain | Kind::Deep) {
                    self.extra += PER_MS as u64;
                }
                *made = kind.max(*made);
            }
        }
    }
}

impl Log {
    pub fn new(talkers: &[Talker]) -> Log {
        let track = |talker: &Talker| {
            let mut sent = vec![false; talker.speech.len() / PER_MS as usize];
            for packet in &talker.packets {
                let start = packet.sequence as usize * 10;
                sent[start..start + packet.units * 10].fill(true);
            }
            Track {
                made: vec![Kind::Nothing; sent.len()],
                sent,
                waiting: VecDeque::new(),
                extra: 0,
                repeated: 0,
                delays: Vec::new(),
                codec: talker.codec_delay,
                clock: talker.clock,
            }
        };
        Log {
            now: Duration::ZERO,
            block: 0,
            tracks: talkers.iter().map(track).collect(),
            entries: Vec::new(),
        }
    }

    pub fn talkers(&self) -> usize {
        self.tracks.len()
    }

    /// A callback for `block` samples begins.
    pub(super) fn at(&mut self, now: Duration, block: usize) {
        self.now = now;
        self.block = block;
    }

    /// Something worth a line in the log.
    pub fn note(&mut self, talker: usize, text: impl Into<String>) {
        self.entries.push(Entry {
            time: self.now,
            talker,
            text: text.into(),
        });
    }

    /// The receiver made `count` samples for the speech at `position`, which counts samples of the
    /// talker from the start of the call.
    ///
    /// They count when they are mixed, so tell that too.
    pub fn made(&mut self, talker: usize, kind: Kind, position: i64, count: usize) {
        self.push(talker, Origin::Speech(kind, position), count);
        if kind != Kind::Packet {
            self.note(talker, format!("{kind:?} {position} {count}"));
        }
    }

    /// The receiver made `count` samples of concealment that take no place in the speech, so the
    /// delay grows.
    pub fn made_extra(&mut self, talker: usize, count: usize) {
        self.push(talker, Origin::Extra, count);
        self.note(talker, format!("Extra {count}"));
    }

    /// The receiver made `count` samples of silence, to wait.
    pub fn made_silence(&mut self, talker: usize, count: usize) {
        self.push(talker, Origin::Silence, count);
    }

    /// The last `count` samples that were made will not be mixed.
    pub fn taken_back(&mut self, talker: usize, mut count: usize) {
        self.note(talker, format!("TakenBack {count}"));
        let waiting = &mut self.tracks[talker].waiting;
        while let Some(last) = waiting.back_mut().filter(|_| count > 0) {
            let part = last.count.min(count);
            last.count -= part;
            count -= part;
            if last.count == 0 {
                waiting.pop_back();
            }
        }
    }

    /// The receiver changed the length of what comes after the next `ahead` samples: it repeated
    /// samples (above 0) or took them out (below 0).
    pub fn stretched(&mut self, talker: usize, ahead: usize, samples: i64) {
        let track = &mut self.tracks[talker];
        let count = samples.unsigned_abs() as usize;
        let mut first = track.split(ahead);
        if samples > 0 {
            let last = first.back().and_then(Piece::end);
            let origin = match track.waiting.front().map(|piece| piece.origin) {
                Some(Origin::Speech(_, next)) => Origin::Repeat(next),
                _ => last.map_or(Origin::Silence, Origin::Repeat),
            };
            track.waiting.push_front(Piece { origin, count });
        } else {
            track.advance(count, true);
        }
        first.append(&mut track.waiting);
        track.waiting = first;
        self.note(talker, format!("Stretched {samples}"));
    }

    /// The next `count` samples of those that were made went to the mixer, the last one at the end
    /// of this callback.
    pub fn mixed(&mut self, talker: usize, count: usize) {
        let track = &mut self.tracks[talker];
        if let Some(position) = track.advance(count, false) {
            let time = self.now.as_secs_f64() + self.block as f64 / 48e3;
            let delay = (time - track.clock.at(position as f64 / 48e3)) as f32;
            track.delays.push((time, delay));
        }
    }

    /// Everything that was made went to the mixer, and nothing comes after it.
    pub fn finished(&mut self, talker: usize) {
        self.tracks[talker].advance(usize::MAX, false);
    }

    /// The receiver throws away what it made and did not mix.
    pub fn dropped(&mut self, talker: usize) {
        self.tracks[talker].waiting.clear();
    }

    /// Everything went to the mixer, except the last `count` samples.
    pub fn mixed_all_but(&mut self, talker: usize, count: usize) {
        let waiting = self.waiting(talker);
        self.mixed(talker, waiting.saturating_sub(count));
    }

    /// Samples that were made and not mixed yet. Those that are left at the end never were.
    pub fn waiting(&self, talker: usize) -> usize {
        self.tracks[talker].waiting.iter().map(|p| p.count).sum()
    }

    fn push(&mut self, talker: usize, origin: Origin, count: usize) {
        self.tracks[talker]
            .waiting
            .push_back(Piece { origin, count });
    }

    /// Delay over time of one talker, in seconds: the packet, the network and the receiver. The
    /// look-ahead of the encoder comes on top, see [`Report::codec_ms`].
    pub fn delays_without_codec(&self, talker: usize) -> &[(f64, f32)] {
        &self.tracks[talker].delays
    }

    /// Everything this talker sent, per millisecond: when it was said, in seconds, and the best that
    /// was played for it.
    pub fn speech(&self, talker: usize) -> impl Iterator<Item = (f64, Kind)> {
        let track = &self.tracks[talker];
        let both = track.sent.iter().zip(&track.made).enumerate();
        both.filter(|(_, (sent, _))| **sent)
            .map(|(ms, (_, made))| (ms as f64 / 1e3, *made))
    }

    /// Lines of time in seconds, talker and event, for a person or a script.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let mut file = BufWriter::new(std::fs::File::create(path)?);
        for entry in &self.entries {
            let time = entry.time.as_secs_f64();
            writeln!(file, "{time:.4}\t{}\t{}", entry.talker, entry.text)?;
        }
        for (talker, track) in self.tracks.iter().enumerate() {
            let codec = track.codec.as_secs_f64() * 1e3;
            writeln!(file, "0.0000\t{talker}\tCodec {codec:.2}")?;
            for (time, delay) in &track.delays {
                writeln!(file, "{time:.4}\t{talker}\tDelay {:.2}", delay * 1e3)?;
            }
        }
        file.flush()
    }

    pub fn report(&self) -> Report {
        Log::report_all(std::slice::from_ref(self))
    }

    /// One report over several calls.
    pub fn report_all(logs: &[Log]) -> Report {
        let mut report = Report::default();
        let mut delays = Vec::new();
        for track in logs.iter().flat_map(|log| &log.tracks) {
            let (mut gap, mut said) = (0, 0);
            for (sent, made) in track.sent.iter().zip(&track.made) {
                if !sent {
                    (gap, said) = (0, 0);
                    continue;
                }
                report.speech_ms += 1;
                report.spurts += u64::from(said == 0);
                said += 1;
                if made.is_missing() {
                    match said {
                        1..=10 => report.first_ms += 1,
                        11..=20 => report.second_ms += 1,
                        _ => {}
                    }
                }
                *match made {
                    Kind::Nothing => &mut report.silent_ms,
                    Kind::Cut => &mut report.cut_ms,
                    Kind::Plain => &mut report.plain_ms,
                    Kind::Deep => &mut report.deep_ms,
                    Kind::Fec => &mut report.fec_ms,
                    Kind::Packet => &mut report.packet_ms,
                } += 1;
                if made.is_missing() {
                    report.gaps += u64::from(gap == 0);
                    gap += 1;
                    report.longest_gap_ms = report.longest_gap_ms.max(gap);
                } else {
                    gap = 0;
                }
            }
            report.extra_ms += track.extra / PER_MS as u64;
            report.repeated_ms += track.repeated / PER_MS as u64;
            for pair in track.delays.windows(2) {
                // Between two pieces of speech the delay may change without anybody hearing it.
                let same_speech = pair[1].0 - pair[0].0 < 0.1;
                let jump = (pair[1].1 - pair[0].1).abs() >= 0.004;
                report.jumps += u64::from(same_speech && jump);
            }
            report.codec_ms = report.codec_ms.max(track.codec.as_secs_f64() * 1e3);
            delays.extend(track.delays.iter().map(|(_, delay)| delay * 1e3));
        }
        report.delay_without_codec = Percentiles::of(&mut delays);
        report
    }
}

/// Spread of a value.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct Percentiles {
    pub mean: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

impl Percentiles {
    pub fn of(values: &mut [f32]) -> Percentiles {
        if values.is_empty() {
            return Percentiles::default();
        }
        values.sort_unstable_by(f32::total_cmp);
        let at = |share: f64| f64::from(values[((values.len() - 1) as f64 * share) as usize]);
        let sum: f64 = values.iter().map(|value| f64::from(*value)).sum();
        Percentiles {
            mean: sum / values.len() as f64,
            p50: at(0.5),
            p95: at(0.95),
            p99: at(0.99),
            max: at(1.0),
        }
    }
}

/// The result of one receiver on one call. Times in milliseconds, added up over all talkers.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct Report {
    /// From the mouth to the moment the device takes the sample. Without the buffers of the devices
    /// themselves, and without the codec.
    pub delay_without_codec: Percentiles,
    /// What the codec adds to that: its encoder looks ahead. The longest of all talkers.
    pub codec_ms: f64,
    /// Everything that was sent. The next six add up to this.
    pub speech_ms: u64,
    pub packet_ms: u64,
    pub fec_ms: u64,
    pub deep_ms: u64,
    pub plain_ms: u64,
    /// Sent, but nothing at all was played for it.
    pub silent_ms: u64,
    /// Taken out to make the delay shorter.
    pub cut_ms: u64,
    /// On top of that: concealment, and speech that was repeated. Both made the delay longer.
    pub extra_ms: u64,
    pub repeated_ms: u64,
    /// Places where speech was concealed or missing, and the longest.
    pub gaps: u64,
    pub longest_gap_ms: u64,
    /// Pieces of speech, and what is missing of the first 10 ms and the second 10 ms of all of them.
    pub spurts: u64,
    pub first_ms: u64,
    pub second_ms: u64,
    /// Changes of the delay by 4 ms or more within speech, between two callbacks.
    pub jumps: u64,
}

impl Report {
    /// Share of the speech that was not played from what was sent, in percent.
    pub fn missing(&self) -> f64 {
        let missing = self.deep_ms + self.plain_ms + self.silent_ms;
        missing as f64 * 100.0 / self.speech_ms.max(1) as f64
    }
}

#[cfg(test)]
mod tests {
    use brmble_engine::codec::EncoderConfig;

    use super::*;

    /// A log of 100 ms of speech, and what it says in the end.
    fn report(tell: impl FnOnce(&mut Log)) -> Report {
        let config = EncoderConfig::mumble(40_000);
        let whole = std::iter::once(0..10).collect::<Vec<_>>();
        let talker = Talker::new(vec![0.1; 4800], &whole, config, 1).unwrap();
        let mut log = Log::new(&[talker]);
        tell(&mut log);
        log.report()
    }

    #[test]
    fn only_what_was_mixed_counts() {
        let report = report(|log| {
            log.made(0, Kind::Packet, 0, 480);
            log.made(0, Kind::Deep, 480, 480);
            log.made(0, Kind::Packet, 960, 960);
            log.mixed(0, 480);
            log.mixed_all_but(0, 480);
            log.taken_back(0, 480);
            log.made(0, Kind::Packet, 1440, 480);
            log.mixed_all_but(0, 0);
            log.made(0, Kind::Packet, 1920, 2880);
        });
        assert_eq!(report.packet_ms, 30);
        assert_eq!(report.deep_ms, 10);
        assert_eq!(report.silent_ms, 60);
        assert_eq!(report.speech_ms, 100);
        assert_eq!(
            (report.spurts, report.first_ms, report.second_ms),
            (1, 0, 10)
        );
    }

    #[test]
    fn the_delay_is_that_of_the_last_sample_of_the_callback() {
        let mut delays = Vec::new();
        report(|log| {
            let mut callback = |log: &mut Log, ms: u64, count| {
                log.at(Duration::from_millis(ms), 480);
                log.mixed(0, count);
                let last = log.delays_without_codec(0).last();
                delays.push(last.map(|(time, delay)| (time * 1e3, delay * 1e3)));
            };
            log.made_silence(0, 240);
            log.made(0, Kind::Packet, 0, 960);
            // Waits 5 ms, plays 5 ms. Then plays 5 ms, leaves out 5, and plays the last 10 again.
            callback(log, 30, 480);
            log.stretched(0, 240, -240);
            log.stretched(0, 240, 480);
            callback(log, 40, 480);
            callback(log, 50, 240);
            // Concealment with no place of its own says nothing about the delay.
            log.made_extra(0, 480);
            callback(log, 60, 720);
        });
        let expected = [(40.0, 35.0), (50.0, 40.0), (60.0, 45.0), (60.0, 45.0)];
        for (n, (time, delay)) in expected.into_iter().enumerate() {
            let (t, d) = delays[n].unwrap();
            assert!((t - time).abs() < 0.01, "{n}: {delays:?}");
            assert!((f64::from(d) - delay).abs() < 0.01, "{n}: {delays:?}");
        }
    }

    #[test]
    fn what_changes_the_delay_counts_apart() {
        let report = report(|log| {
            log.made_silence(0, 480);
            log.made(0, Kind::Packet, 0, 960);
            log.mixed(0, 480);
            // 5 ms go, and 10 ms are played again.
            log.stretched(0, 0, -240);
            log.stretched(0, 0, 480);
            log.mixed(0, 480 + 720);
            // 10 ms before their place, 10 ms in their place, and then the packet after all.
            log.made_extra(0, 480);
            log.made(0, Kind::Plain, 960, 480);
            log.made(0, Kind::Packet, 960, 480);
            // Of concealment, taking out makes no speech.
            log.made(0, Kind::Deep, 1440, 480);
            log.mixed(0, 1440);
            log.stretched(0, 0, -480);
        });
        assert_eq!(report.cut_ms, 5);
        assert_eq!(report.packet_ms, 25);
        assert_eq!(report.repeated_ms, 10);
        assert_eq!(report.extra_ms, 20);
        assert_eq!(report.deep_ms, 10);
        assert_eq!(report.silent_ms, 60);
    }
}
