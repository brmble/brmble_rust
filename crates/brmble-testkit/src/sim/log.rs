//! What a receiver played, and what that is worth.
//!
//! Every receiver reports the same few things, so their numbers can be compared: which part of the
//! speech it made from what, and which sample is playing.

use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Duration;

use super::Talker;

/// Where a piece of audio came from. Later ones are better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Nothing,
    /// Concealment without neural network, or a repetition of the last sound.
    Plain,
    /// Concealment with the neural network of Opus.
    Deep,
    /// The copy in the next packet.
    Fec,
    Packet,
}

/// Parts of the speech are remembered per millisecond.
const PER_MS: i64 = 48;

struct Track {
    /// Per millisecond: whether it was sent, and the best that was played for it.
    sent: Vec<bool>,
    made: Vec<Kind>,
    /// Concealment that played before its place in the speech, in samples.
    extra: u64,
    /// Time and mouth-to-ear delay at every callback with sound, in seconds.
    delays: Vec<(f64, f32)>,
}

struct Entry {
    time: Duration,
    talker: usize,
    text: String,
}

pub struct Log {
    now: Duration,
    tracks: Vec<Track>,
    entries: Vec<Entry>,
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
                extra: 0,
                delays: Vec::new(),
            }
        };
        Log {
            now: Duration::ZERO,
            tracks: talkers.iter().map(track).collect(),
            entries: Vec::new(),
        }
    }

    pub fn talkers(&self) -> usize {
        self.tracks.len()
    }

    pub(super) fn at(&mut self, now: Duration) {
        self.now = now;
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
    pub fn made(&mut self, talker: usize, kind: Kind, position: i64, count: usize) {
        let track = &mut self.tracks[talker];
        // A millisecond belongs to the piece that has its middle.
        let ms = |position: i64| (position + PER_MS / 2).div_euclid(PER_MS);
        let range = ms(position)..ms(position + count as i64);
        for ms in range {
            if let Some(made) = track.made.get_mut(ms as usize) {
                // Speech that plays after its own concealment: that only made the delay longer.
                if kind >= Kind::Fec && matches!(made, Kind::Plain | Kind::Deep) {
                    track.extra += PER_MS as u64;
                }
                *made = kind.max(*made);
            }
        }
        if kind != Kind::Packet {
            self.note(talker, format!("{kind:?} {position} {count}"));
        }
    }

    /// The receiver made `count` samples of concealment that take no place in the speech, so the
    /// delay grows.
    pub fn made_extra(&mut self, talker: usize, count: usize) {
        self.tracks[talker].extra += count as u64;
        self.note(talker, format!("Extra {count}"));
    }

    /// The sample at `position` plays `after` samples past the start of this callback.
    pub fn playing(&mut self, talker: usize, position: f64, after: usize) {
        let time = self.now.as_secs_f64() + after as f64 / 48_000.0;
        let delay = (time - position / 48_000.0) as f32;
        self.tracks[talker].delays.push((time, delay));
    }

    /// Delay over time of one talker, in seconds.
    pub fn delays(&self, talker: usize) -> &[(f64, f32)] {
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
            let mut gap = 0;
            for (sent, made) in track.sent.iter().zip(&track.made) {
                if !sent {
                    gap = 0;
                    continue;
                }
                report.speech_ms += 1;
                *match made {
                    Kind::Nothing => &mut report.silent_ms,
                    Kind::Plain => &mut report.plain_ms,
                    Kind::Deep => &mut report.deep_ms,
                    Kind::Fec => &mut report.fec_ms,
                    Kind::Packet => &mut report.packet_ms,
                } += 1;
                if *made < Kind::Fec {
                    report.gaps += u64::from(gap == 0);
                    gap += 1;
                    report.longest_gap_ms = report.longest_gap_ms.max(gap);
                } else {
                    gap = 0;
                }
            }
            report.extra_ms += track.extra / PER_MS as u64;
            for pair in track.delays.windows(2) {
                // Between two pieces of speech the delay may change without anybody hearing it.
                let same_speech = pair[1].0 - pair[0].0 < 0.1;
                let jump = (pair[1].1 - pair[0].1).abs() >= 0.004;
                report.jumps += u64::from(same_speech && jump);
            }
            delays.extend(track.delays.iter().map(|(_, delay)| delay * 1e3));
        }
        report.delay = Percentiles::of(&mut delays);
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
    /// themselves.
    pub delay: Percentiles,
    /// Everything that was sent. The next five add up to this.
    pub speech_ms: u64,
    pub packet_ms: u64,
    pub fec_ms: u64,
    pub deep_ms: u64,
    pub plain_ms: u64,
    /// Sent, but nothing at all was played for it.
    pub silent_ms: u64,
    /// Concealment on top of that, which made the delay longer.
    pub extra_ms: u64,
    /// Places where speech was concealed or missing, and the longest.
    pub gaps: u64,
    pub longest_gap_ms: u64,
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
