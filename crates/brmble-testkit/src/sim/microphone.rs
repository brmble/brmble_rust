//! A talker who uses our own sending side: speech goes through a virtual microphone into
//! [`Capture`], and what comes out are the packets of a [`Talker`].

use std::time::Duration;

use brmble_engine::capture::{Capture, CaptureConfig, Counters, Format, Input, Outgoing};
use brmble_engine::codec::Error;

use super::device::Random;
use super::{Packet, Percentiles, Talker};

/// How the microphone hands over its sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Microphone {
    /// Samples per block, and in the first one. A device that converts its rate begins with less.
    pub block: usize,
    pub first_block: usize,
    /// The thread that reads gets each block up to this much after its last sample.
    pub late: Duration,
    /// Sound that the device loses: from when, and how many samples.
    pub gaps: Vec<(Duration, usize)>,
    pub seed: u64,
}

impl Default for Microphone {
    fn default() -> Self {
        Self {
            block: 480,
            first_block: 480,
            late: Duration::ZERO,
            gaps: Vec::new(),
            seed: 1,
        }
    }
}

/// What the user or the server does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    Press,
    Release,
    Mute,
    Unmute,
    Format(Format),
}

/// Delay of one packet on the sending side, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sent {
    /// When it left.
    pub at: Duration,
    /// Its length: that is how long its first sample had to wait for the last one.
    pub packet: f32,
    /// How long its last sample waited after that: for the end of the block, for the thread, and at
    /// the start of an utterance because the sound was still behind.
    pub waited: f32,
}

/// Everything that the sending side did in a call.
pub struct Recording {
    pub talker: Talker,
    pub sent: Vec<Sent>,
    pub counters: Counters,
}

impl Recording {
    /// Spread of the time that the last sample of each packet waited.
    pub fn waited(&self) -> Percentiles {
        Percentiles::of(&mut self.sent.iter().map(|sent| sent.waited).collect::<Vec<_>>())
    }
}

/// Speaks `speech` into the microphone. `acts` happen in the order given, each before the first
/// block that comes at or after its time.
///
/// The packets have the place that their numbers say. That is right until somebody is silent for
/// more than 5 s, because then the numbers start again.
///
/// # Panics
///
/// If the microphone has blocks without samples: it would never get to the end.
pub fn record(
    speech: Vec<f32>,
    microphone: &Microphone,
    config: CaptureConfig,
    acts: &[(Duration, Act)],
) -> Result<Recording, Error> {
    let sizes = [microphone.block, microphone.first_block];
    assert!(!sizes.contains(&0), "a block needs a sample");
    let time = |samples: usize| Duration::from_nanos(samples as u64 * 1_000_000_000 / 48_000);
    let mut capture = Capture::new(config)?;
    let mut random = Random(microphone.seed);
    let mut acts = acts.iter().peekable();
    let mut gaps = microphone.gaps.iter().peekable();
    let mut packets = Vec::new();
    let mut sent = Vec::new();
    let mut before = Duration::ZERO;
    let (mut start, mut lost) = (0, 0);
    let mut size = microphone.first_block;
    while start < speech.len() {
        if let Some((_, count)) = gaps.next_if(|(at, _)| *at <= time(start)) {
            start = (start + count).min(speech.len());
            lost = *count as u64;
        }
        let end = (start + size).min(speech.len());
        let late = random.below(microphone.late.as_nanos() as u64 + 1);
        let now = (time(end) + Duration::from_nanos(late)).max(before);
        let mut send = |packet: Outgoing<'_>| {
            let length = Duration::from_millis(10 * packet.frames as u64);
            packets.push(Packet {
                number: packets.len() as u64,
                sequence: packet.sequence,
                units: packet.frames,
                last: packet.last,
                opus: packet.opus.to_vec(),
                sent: now,
            });
            let waited = now.saturating_sub(packet.recorded + length);
            sent.push(Sent {
                at: now,
                packet: length.as_secs_f32() * 1e3,
                waited: waited.as_secs_f32() * 1e3,
            });
        };
        while let Some((at, act)) = acts.next_if(|(at, _)| *at <= now) {
            match act {
                Act::Press => capture.press(*at),
                Act::Release => capture.release(*at, &mut send),
                Act::Mute => capture.mute(&mut send),
                Act::Unmute => capture.unmute(*at),
                Act::Format(format) => capture.set_format(*format),
            }
        }
        let input = Input {
            samples: &speech[start..end],
            time: time(start),
            arrived: now,
            lost: std::mem::take(&mut lost),
            first: start == 0,
        };
        capture.push(&input, &mut send);
        (start, before, size) = (end, now, microphone.block);
    }
    Ok(Recording {
        talker: Talker {
            clock: super::Clock::default(),
            packets,
            speech,
            codec_delay: time(capture.look_ahead()),
        },
        sent,
        counters: capture.counters(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_microphone_without_samples_is_refused() {
        for (block, first_block) in [(0, 480), (480, 0)] {
            let microphone = Microphone {
                block,
                first_block,
                ..Microphone::default()
            };
            let call = || record(vec![0.0; 960], &microphone, CaptureConfig::default(), &[]);
            assert!(std::panic::catch_unwind(call).is_err());
        }
    }
}
