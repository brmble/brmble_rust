//! What the talkers say, as packets.

use std::ops::Range;
use std::time::Duration;

use brmble_engine::codec::{
    Encoder, EncoderConfig, Error, FRAME_SAMPLES, MAX_PACKET_BYTES, SAMPLE_RATE,
};

/// One Opus packet with its place in the speech of its talker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    /// The how-many-eth packet of this talker, from 0. Mumble does not send it.
    pub number: u64,
    /// Position of its first sample in units of 10 ms, as Mumble counts: on through silence.
    pub sequence: u64,
    /// Length in the same units.
    pub units: usize,
    pub last: bool,
    pub opus: Vec<u8>,
    /// When it leaves.
    pub sent: Duration,
}

/// When a talker began, and how much faster their clock runs than that of the listener.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Clock {
    pub begin: Duration,
    pub ppm: f64,
}

impl Clock {
    /// When so many seconds of speech were recorded, in seconds of the listener.
    pub fn at(&self, seconds: f64) -> f64 {
        self.begin.as_secs_f64() + seconds / (1.0 + self.ppm / 1e6)
    }

    pub(super) fn moment(&self, unit: usize) -> Duration {
        if *self == Self::default() {
            return Duration::from_millis(10 * unit as u64);
        }
        Duration::from_secs_f64(self.at(unit as f64 / 100.0))
    }

    /// Somebody who has nothing to do with the others: up to 10 ms later, and up to 50 ppm faster or slower.
    pub fn of_somebody(number: usize) -> Clock {
        // The golden ratio spreads them evenly, whatever their count.
        let share = |start: f64| (start + number as f64 * 0.618_034).fract();
        Clock {
            begin: Duration::from_secs_f64(0.01 * share(0.31)),
            ppm: 100.0 * share(0.77) - 50.0,
        }
    }
}

/// One talker with everything they sent.
pub struct Talker {
    pub clock: Clock,
    pub packets: Vec<Packet>,
    /// What they said, for comparison. As long as the call.
    pub speech: Vec<f32>,
    /// How far the encoder looks ahead, so how much later than its packets the sound is.
    pub codec_delay: Duration,
}

impl Talker {
    /// Encodes `speech`, but only the parts in `spurts`, which count units of 10 ms.
    ///
    /// Like official Mumble, every part starts with a fresh encoder and ends with a packet that is
    /// marked as the last. A packet leaves at the moment its last sample was recorded.
    pub fn new(
        speech: Vec<f32>,
        spurts: &[Range<usize>],
        config: EncoderConfig,
        units: usize,
    ) -> Result<Talker, Error> {
        let mut encoder = Encoder::new(config)?;
        let mut buffer = [0; MAX_PACKET_BYTES];
        let mut packets = Vec::new();
        for spurt in spurts {
            encoder.reset()?;
            let audio = &speech[spurt.start * FRAME_SAMPLES..spurt.end * FRAME_SAMPLES];
            let parts = audio.chunks_exact(units * FRAME_SAMPLES);
            let count = parts.len();
            for (n, part) in parts.enumerate() {
                let end = spurt.start + (n + 1) * units;
                packets.push(Packet {
                    number: packets.len() as u64,
                    sequence: (spurt.start + n * units) as u64,
                    units,
                    last: n + 1 == count,
                    opus: encoder.encode(part, &mut buffer)?.to_vec(),
                    sent: Duration::from_millis(10 * end as u64),
                });
            }
        }
        Ok(Talker {
            clock: Clock::default(),
            packets,
            speech,
            codec_delay: Self::codec_delay(&encoder),
        })
    }

    pub(super) fn codec_delay(encoder: &Encoder) -> Duration {
        let look_ahead = encoder.look_ahead() as u64;
        Duration::from_nanos(look_ahead * 1_000_000_000 / u64::from(SAMPLE_RATE))
    }
}

/// How the talkers of a call speak.
#[derive(Debug, Clone)]
pub struct Speech {
    /// 48 kHz, one channel. Repeated until it is long enough.
    pub audio: Vec<f32>,
    pub length: Duration,
    pub config: EncoderConfig,
    /// Length of the packets in units of 10 ms: 1, 2, 4 or 6.
    pub units: usize,
    /// Send only while somebody speaks. Otherwise the talker sends all the time, silence included.
    pub voice_activity: bool,
}

impl Speech {
    pub fn new(audio: Vec<f32>, length: Duration) -> Speech {
        Speech {
            audio,
            length,
            config: EncoderConfig::mumble(40_000),
            units: 1,
            voice_activity: false,
        }
    }

    /// `count` people who all say this, each starting 7.3 s further into it than the one before.
    pub fn talkers(&self, count: usize) -> Result<Vec<Talker>, Error> {
        (0..count).map(|number| self.talker(number)).collect()
    }

    fn talker(&self, number: usize) -> Result<Talker, Error> {
        let (audio, spurts) = self.said_by(number);
        Talker::new(audio, &spurts, self.config, self.units)
    }

    /// The sound of a talker, and where they speak.
    pub(super) fn said_by(&self, number: usize) -> (Vec<f32>, Vec<Range<usize>>) {
        let units = self.length.as_millis() as usize / 10 / self.units * self.units;
        let start = number * 73 * SAMPLE_RATE as usize / 10;
        let audio = self.audio.iter().cycle();
        let audio: Vec<f32> = audio
            .skip(start % self.audio.len().max(1))
            .take(units * FRAME_SAMPLES)
            .copied()
            .collect();
        let spurts = if self.voice_activity {
            spurts(&audio, self.units)
        } else {
            std::iter::once(0..units).collect()
        };
        (audio, spurts)
    }
}

/// Where somebody speaks, in units of 10 ms: from the first frame above -45 dBFS until 200 ms after
/// the last one, which is how long Mumble keeps sending. Lengths are multiples of `units`.
pub fn spurts(audio: &[f32], units: usize) -> Vec<Range<usize>> {
    const LOUD: f32 = 3.2e-5;
    const HOLD: usize = 20;
    let frames = audio.len() / FRAME_SAMPLES / units * units;
    let mut spurts: Vec<Range<usize>> = Vec::new();
    for (n, frame) in audio.as_chunks::<FRAME_SAMPLES>().0.iter().enumerate() {
        let power = frame.iter().map(|s| s * s).sum::<f32>() / FRAME_SAMPLES as f32;
        if n >= frames || power < LOUD {
            continue;
        }
        let end = (n + 1 + HOLD).next_multiple_of(units).min(frames);
        match spurts.last_mut() {
            Some(last) if n < last.end => last.end = end,
            _ => spurts.push(n / units * units..end),
        }
    }
    spurts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spurts_follow_the_speech() {
        let mut audio = vec![0.0; 3 * 48_000];
        audio[48_000..48_000 + 4800].fill(0.1);
        audio[2 * 48_000 + 480 * 5..2 * 48_000 + 480 * 6].fill(0.1);
        assert_eq!(spurts(&audio, 1), [100..130, 205..226]);
        assert_eq!(spurts(&audio, 2), [100..130, 204..226]);
        assert_eq!(spurts(&[0.0; 4800], 1), []);
    }

    #[test]
    fn packets_keep_their_place_through_silence() {
        let audio = vec![0.1; 4800];
        let config = EncoderConfig::mumble(40_000);
        let talker = Talker::new(audio, &[0..2, 6..10], config, 2).unwrap();
        let places: Vec<_> = talker
            .packets
            .iter()
            .map(|p| (p.sequence, p.last))
            .collect();
        assert_eq!(places, [(0, true), (6, false), (8, true)]);
        assert_eq!(talker.packets[1].sent, Duration::from_millis(80));
    }
}
