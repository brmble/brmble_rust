//! Our own engine as a receiver.

use std::time::Duration;

use brmble_engine::codec::{Error, FRAME_SAMPLES};
use brmble_engine::playout::{
    Budget, COPY, Event, Faults, Playout, PlayoutConfig, Received, Source,
};

use super::{Kind, Log, Packet, Receiver};

/// While more than this share of the last seconds got lost, it is worth it to wait for copies, until less than
/// the other is.
const MUCH_LOSS: f32 = 0.03;
const LITTLE_LOSS: f32 = 0.01;
/// Units of 10 ms over which the loss is a mean: 2 s.
const LOSS_UNITS: f32 = 200.0;
/// More missing units than this are a pause whose last packet got lost, and not half a second of lost speech.
const PAUSE: u64 = 50;

/// How long to wait for copies of lost packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyWait {
    Never,
    /// While packets are being lost.
    WithLoss(Duration),
    Always(Duration),
}

/// What one talker lost of late, as far as a listener can know: from the numbers, the lengths and the ends of
/// speech. What is lost at the start of speech nobody notices. A copy does not make up for a loss.
#[derive(Debug, Clone, Copy, Default)]
struct Loss {
    /// The number that comes next, while somebody speaks.
    next: u64,
    speaks: bool,
    share: f32,
}

impl Loss {
    fn came(&mut self, packet: &Packet) {
        // Late, or twice.
        let Some(missing) = packet.sequence.checked_sub(self.next) else {
            return;
        };
        let units = packet.units as u64;
        let share = units as f32 / LOSS_UNITS;
        if self.speaks && missing <= PAUSE {
            for _ in 0..missing / units {
                self.share += (1.0 - self.share) * share;
            }
        }
        self.share -= self.share * share;
        self.next = packet.sequence + units;
        self.speaks = !packet.last;
    }
}

pub struct Brmble {
    pub playout: Playout,
    /// Deep concealment for one round.
    pub budget: Budget,
    /// How long before the device needs them the samples are made. That is the time the playout
    /// thread has for its work.
    pub lead: Duration,
    /// Deep concealment never begins with the first frame of a gap, as if the budget was always used
    /// up by others.
    pub start_late: bool,
    pub copy_wait: CopyWait,
    waits: bool,
    loss: Vec<Loss>,
    faults: Faults,
    over_budget: u64,
    /// Where the speech ends that was made so far, for each talker.
    made_to: Vec<i64>,
}

impl Brmble {
    pub fn new(config: PlayoutConfig) -> Result<Brmble, Error> {
        Ok(Brmble {
            playout: Playout::new(config)?,
            budget: Budget::UNLIMITED,
            lead: Duration::ZERO,
            start_late: false,
            copy_wait: CopyWait::Never,
            waits: false,
            loss: Vec::new(),
            faults: config.faults,
            over_budget: 0,
            made_to: Vec::new(),
        })
    }

    fn wait(&mut self) {
        let shares = self.loss.iter().map(|loss| loss.share);
        let most = shares.fold(0.0, f32::max);
        self.waits = most > if self.waits { LITTLE_LOSS } else { MUCH_LOSS };
        self.faults.wait = match self.copy_wait {
            CopyWait::Always(wait) => wait,
            CopyWait::WithLoss(wait) if self.waits => wait,
            _ => Duration::ZERO,
        };
        self.playout.set_faults(self.faults);
    }
}

impl Receiver for Brmble {
    fn lead(&self) -> Duration {
        self.lead
    }

    fn insert(&mut self, talker: usize, packet: &Packet, arrival: Duration) {
        if self.loss.len() <= talker {
            self.loss.resize(talker + 1, Loss::default());
        }
        self.loss[talker].came(packet);
        self.playout.insert(&received(talker, packet, arrival));
    }

    fn insert_copy(&mut self, talker: usize, packet: &Packet) {
        self.playout.insert(&received(talker, packet, COPY));
    }

    fn render(&mut self, out: &mut [f32], now: Duration, log: &mut Log) {
        let waited = self.playout.counters().over_budget > self.over_budget;
        self.over_budget = self.playout.counters().over_budget;
        let mut budget = self.budget;
        if self.start_late && !waited {
            budget.starts = 0;
        }
        if self.copy_wait != CopyWait::Never {
            self.wait();
        }
        self.made_to.resize(log.talkers(), 0);
        let made_to = &mut self.made_to;
        self.playout
            .render_with(out, now, budget, &mut |event| note(log, made_to, event));
        for (talker, made_to) in self.made_to.iter().enumerate() {
            if let Some(playhead) = self.playout.playhead(talker as u32) {
                let start = playhead.sequence as i64 * FRAME_SAMPLES as i64;
                let position = start + playhead.samples as i64;
                log.mixed_all_but(talker, (made_to - position).max(0) as usize);
            }
        }
    }
}

fn received(talker: usize, packet: &Packet, arrival: Duration) -> Received<'_> {
    Received {
        talker: talker as u32,
        sequence: packet.sequence,
        last: packet.last,
        opus: &packet.opus,
        arrival,
    }
}

fn note(log: &mut Log, made_to: &mut [i64], event: Event) {
    match event {
        Event::Frame {
            talker,
            source,
            sequence,
            skip,
            samples,
            extra,
        } => {
            let kind = match source {
                Source::Packet => Kind::Packet,
                Source::Fec => Kind::Fec,
                Source::Deep => Kind::Deep,
                Source::Plain => Kind::Plain,
            };
            let position = sequence as i64 * FRAME_SAMPLES as i64 + skip as i64;
            if extra {
                log.made_extra(talker as usize, samples);
            } else {
                log.made(talker as usize, kind, position, samples);
                made_to[talker as usize] = position + samples as i64;
            }
        }
        Event::TakenBack { talker, samples } => {
            log.taken_back(talker as usize, samples);
            made_to[talker as usize] -= samples as i64;
        }
        Event::Started { talker, wait } => {
            log.note(talker as usize, format!("Started {wait}"));
            log.made_silence(talker as usize, wait);
        }
        Event::Stopped { talker, why } => {
            log.note(talker as usize, format!("Stopped {why:?}"));
            log.finished(talker as usize);
        }
        Event::Stretched { talker, samples } => {
            log.stretched(talker as usize, 0, i64::from(samples));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The share that is lost after these packets of 10 ms: number and whether it is the last of the speech.
    fn share(packets: impl IntoIterator<Item = (u64, bool)>) -> f32 {
        let mut loss = Loss::default();
        for (sequence, last) in packets {
            loss.came(&Packet {
                number: 0,
                sequence,
                units: 1,
                last,
                opus: Vec::new(),
                sent: Duration::ZERO,
            });
        }
        loss.share
    }

    fn word(numbers: std::ops::Range<u64>) -> impl Iterator<Item = (u64, bool)> {
        let last = numbers.end - 1;
        numbers.map(move |sequence| (sequence, sequence == last))
    }

    #[test]
    fn what_is_lost_inside_a_word_counts() {
        let lost = share(word(100..200).filter(|(sequence, _)| !(110..120).contains(sequence)));
        let expected = (1.0 - 0.995f32.powi(10)) * 0.995f32.powi(80);
        assert!((lost - expected).abs() < 1e-3, "{lost}, {expected}");
        // The next word came without its first packets, but the end of this one did not come either.
        let open = share(word(100..200).take(99).chain(word(210..220)));
        assert!(open > 0.04, "{open}");
    }

    #[test]
    fn a_listener_cannot_know_what_else_is_lost() {
        assert_eq!(share(word(5000..5100)), 0.0, "the first packets of all");
        assert_eq!(share(word(100..200).chain(word(230..300))), 0.0, "a pause");
        let without_end = word(100..200).take(99);
        assert_eq!(
            share(without_end.chain(word(400..450))),
            0.0,
            "a long pause"
        );
        let twice = word(100..200).take(99).flat_map(|packet| [packet; 2]);
        assert_eq!(share(twice), 0.0, "duplicates");
        let late = [(100, false), (101, false), (100, false), (102, false)];
        assert_eq!(share(late), 0.0, "late");
    }
}
