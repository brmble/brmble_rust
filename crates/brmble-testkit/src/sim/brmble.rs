//! Our own engine as a receiver.

use std::time::Duration;

use brmble_engine::codec::{Error, FRAME_SAMPLES};
use brmble_engine::playout::{Budget, Event, Playout, PlayoutConfig, Received, Source};

use super::{Kind, Log, Packet, Receiver};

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
            over_budget: 0,
            made_to: Vec::new(),
        })
    }
}

impl Receiver for Brmble {
    fn lead(&self) -> Duration {
        self.lead
    }

    fn insert(&mut self, talker: usize, packet: &Packet, arrival: Duration) {
        self.playout.insert(&Received {
            talker: talker as u32,
            sequence: packet.sequence,
            last: packet.last,
            opus: &packet.opus,
            arrival,
        });
    }

    fn render(&mut self, out: &mut [f32], now: Duration, log: &mut Log) {
        let waited = self.playout.counters().over_budget > self.over_budget;
        self.over_budget = self.playout.counters().over_budget;
        let mut budget = self.budget;
        if self.start_late && !waited {
            budget.starts = 0;
        }
        self.made_to.resize(log.talkers(), 0);
        let made_to = &mut self.made_to;
        self.playout
            .render_with(out, now, budget, &mut |event| note(log, made_to, event));
        for (talker, made_to) in self.made_to.iter().enumerate() {
            if let Some(playhead) = self.playout.playhead(talker as u32) {
                let start = playhead.sequence as i64 * FRAME_SAMPLES as i64;
                let position = start + playhead.samples as i64;
                log.playing(talker, position as f64, out.len());
                log.mixed_all_but(talker, (made_to - position).max(0) as usize);
            }
        }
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
            log.mixed_all_but(talker as usize, 0);
        }
        Event::Stretched { talker, samples } => {
            log.stretched(talker as usize, i64::from(samples));
        }
    }
}
