//! The whole path of a voice: from the microphone of one user to the loudspeaker of another, with
//! complete calls, all their threads and real sockets, but without a sound card.
//!
//! A [`Stage`] is an imagined computer whose clock follows the real one. Everybody on it has a
//! microphone and a loudspeaker of their own, all on one clock. So what was said and what was heard
//! can be compared to the sample, see [`compare`].

use std::io;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use brmble_client::call::{Call, CallConfig, StartedCall};
use brmble_client::{ClientConfig, Event, Events};
use brmble_device::fake::{Fake, Played, RealTime, Spec};
use brmble_device::{Backend, DeviceId, Direction, Selection};

const RATE: f64 = 48_000.0;

/// An imagined computer for everybody in a test.
pub struct Stage {
    pub fake: Arc<Fake>,
    _clock: RealTime,
}

impl Stage {
    pub fn new() -> io::Result<Self> {
        let fake = Fake::new(1);
        let clock = fake.follow_real_time()?;
        Ok(Self {
            fake,
            _clock: clock,
        })
    }

    /// Starts a call with devices of its own, and connects. The devices in `config` do not count.
    pub fn enter(
        &self,
        client: ClientConfig,
        mut config: CallConfig,
        microphone: Spec,
        speaker: Spec,
    ) -> io::Result<Person> {
        let name = client.credentials.username.clone();
        let add = |direction, kind: &str, spec| {
            self.fake.add(direction, &format!("{kind} of {name}"), spec)
        };
        let microphone = add(Direction::Capture, "microphone", microphone);
        let speaker = add(Direction::Playback, "speaker", speaker);
        if let Some(stream) = &mut config.microphone {
            stream.device = Selection::Fixed(microphone.clone());
        }
        if let Some(stream) = &mut config.loudspeaker {
            stream.device = Selection::Fixed(speaker.clone());
        }
        let StartedCall {
            call,
            events,
            devices,
            ..
        } = Call::start(self.fake.clone(), client, config)?;
        call.connect();
        Ok(Person {
            name,
            call,
            events,
            devices,
            microphone,
            speaker,
            fake: self.fake.clone(),
        })
    }
}

/// Somebody on a [`Stage`] with a complete call.
pub struct Person {
    pub name: String,
    pub call: Call,
    pub events: Events,
    pub devices: Receiver<(Direction, brmble_device::Event)>,
    pub microphone: DeviceId,
    pub speaker: DeviceId,
    pub fake: Arc<Fake>,
}

impl Person {
    /// Waits for an event. Returns nothing if it does not come in time.
    pub fn wait(&mut self, time: Duration, wanted: impl Fn(&Event) -> bool) -> Option<Event> {
        let deadline = Instant::now() + time;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left)?;
            if wanted(&event) {
                return Some(event);
            }
        }
    }

    /// Speaks from now on, over and over again if it is to be `repeated`. Returns when it begins.
    pub fn say(&self, sound: impl Into<Arc<[f32]>>, repeated: bool) -> Duration {
        // The microphone records a period before anybody asks for it.
        let start = self.fake.now() + Duration::from_millis(20);
        let (sound, begin) = (sound.into(), start.as_secs_f64());
        self.fake.set_room(&self.microphone, move |time| {
            let place = (time - begin) * RATE;
            if place < -0.5 || sound.is_empty() {
                return 0.0;
            }
            // A device with a clock of its own hears what is between two samples.
            let (first, part) = (place.max(0.0).floor(), place.max(0.0).fract());
            let at = |index: usize| match repeated {
                true => sound[index % sound.len()],
                false => sound.get(index).copied().unwrap_or(0.0),
            };
            let first = first as usize;
            at(first) * (1.0 - part as f32) + at(first + 1) * part as f32
        });
        start
    }

    /// What came out of the loudspeaker since the last time.
    pub fn heard(&self) -> Vec<Played> {
        self.fake.take_heard(&self.speaker)
    }
}

/// Puts what was heard on a line of `length` samples at 48 kHz that starts at `start`. The device must
/// run at that rate; its own clock may be off.
pub fn line_up(heard: &[Played], start: Duration, length: usize) -> Vec<f32> {
    let mut line = vec![0.0; length];
    for played in heard {
        for (index, sample) in played.samples.iter().enumerate() {
            let time = played.time(index).as_secs_f64() - start.as_secs_f64();
            let place = (time * RATE).round();
            if place >= 0.0
                && let Some(place) = line.get_mut(place as usize)
            {
                *place = *sample;
            }
        }
    }
    line
}

/// A piece of what was said, found back in what was heard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    /// Its first sample.
    pub at: usize,
    /// Samples between the two.
    pub delay: usize,
    /// How much they are alike, from 0 to 1.
    pub likeness: f32,
}

/// Looks for every piece of `length` samples of `said` in `heard`, up to `most` samples later. Skips
/// pieces that are nearly silent. One that is nowhere to be heard has a likeness of 0.
pub fn compare(said: &[f32], heard: &[f32], length: usize, most: usize) -> Vec<Found> {
    // First on every eighth part of the time, then near the best ones on all samples.
    const COARSE: usize = 8;
    let rough = |sound: &[f32]| -> Vec<f32> {
        let parts = sound.as_chunks::<COARSE>().0.iter();
        parts.map(|part| part.iter().sum()).collect()
    };
    let (rough_said, rough_heard) = (rough(said), rough(heard));
    let mut found = Vec::new();
    for at in (0..(said.len() + 1).saturating_sub(length)).step_by(length) {
        let piece = &said[at..at + length];
        let power = piece.iter().map(|sample| sample * sample).sum::<f32>() / length as f32;
        if power < 1e-5 {
            continue;
        }
        let small = &rough_said[at / COARSE..(at + length) / COARSE];
        let score = |delay: usize| {
            let from = at / COARSE + delay;
            likeness(small, rough_heard.get(from..from + small.len())?)
        };
        let best = (0..=most / COARSE).filter_map(|delay| Some((score(delay)?, delay)));
        let best = best.max_by(|a, b| a.0.total_cmp(&b.0));
        let best = best.map_or(0, |(_, delay)| delay * COARSE);
        let near = best.saturating_sub(COARSE)..=best + COARSE;
        let exact = near.filter_map(|delay| {
            let sound = heard.get(at + delay..at + delay + length)?;
            Some((likeness(piece, sound)?, delay))
        });
        let (likeness, delay) = exact.max_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or_default();
        found.push(Found {
            at,
            delay,
            likeness: likeness.max(0.0),
        });
    }
    found
}

/// Length of a piece in a [`LongCheck`], and how much later it may be heard.
const PIECE: usize = 9600;
const MOST_DELAY: usize = 9600;

/// Compares all that somebody says with all that is heard, for as long as it takes. No sample is
/// left out: what cannot be compared yet waits for the next time.
pub struct LongCheck {
    voice: Arc<[f32]>,
    /// When the voice began, and the first sample since then that was not compared.
    begin: Duration,
    next: usize,
    /// What was heard from there on. Silent where nothing came.
    line: Vec<f32>,
}

impl LongCheck {
    /// Somebody says `voice` from `begin` on, over and over again. What was said before `from` does not
    /// count.
    pub fn new(voice: impl Into<Arc<[f32]>>, begin: Duration, from: Duration) -> Self {
        let next = from.saturating_sub(begin).as_secs_f64() * RATE;
        Self {
            voice: voice.into(),
            begin,
            next: next.ceil() as usize,
            line: Vec::new(),
        }
    }

    /// Takes what was heard since the last time. Returns every piece of 200 ms that is complete now
    /// and was not returned before, except where the voice itself is silent.
    pub fn hear(&mut self, heard: &[Played]) -> Vec<Found> {
        for played in heard {
            for (index, sample) in played.samples.iter().enumerate() {
                let time = played.time(index).as_secs_f64() - self.begin.as_secs_f64();
                let place = (time * RATE).round() - self.next as f64;
                if place >= 0.0 {
                    let place = place as usize;
                    if self.line.len() <= place {
                        self.line.resize(place + 1, 0.0);
                    }
                    self.line[place] = *sample;
                }
            }
        }
        let pieces = self.line.len().saturating_sub(MOST_DELAY) / PIECE;
        let length = pieces * PIECE;
        let said: Vec<f32> = (self.next..self.next + length)
            .map(|n| self.voice[n % self.voice.len()])
            .collect();
        let mut found = compare(&said, &self.line, PIECE, MOST_DELAY);
        for piece in &mut found {
            piece.at += self.next;
        }
        self.line.drain(..length);
        self.next += length;
        found
    }

    /// Until when everything was compared, since the voice began.
    pub fn checked(&self) -> Duration {
        Duration::from_secs_f64(self.next as f64 / RATE)
    }
}

/// The correlation of two pieces of the same length. Nothing if one is silent.
fn likeness(a: &[f32], b: &[f32]) -> Option<f32> {
    let (mut product, mut power_a, mut power_b) = (0.0f64, 0.0f64, 0.0f64);
    for (a, b) in a.iter().zip(b) {
        let (a, b) = (f64::from(*a), f64::from(*b));
        product += a * b;
        power_a += a * a;
        power_b += b * b;
    }
    (power_a > 1e-9 && power_b > 1e-9).then(|| (product / (power_a * power_b).sqrt()) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(length: usize) -> Vec<f32> {
        let mut state = 1u32;
        let mut low = 0.0;
        std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            low += 0.2 * ((state >> 16) as f32 / 65_536.0 - 0.5 - low);
            low
        })
        .take(length)
        .collect()
    }

    #[test]
    fn a_piece_is_found_where_it_is() {
        let said = noise(48_000);
        let mut heard = vec![0.0; 1234];
        heard.extend(&said);
        // From the middle on it comes 100 samples later, and a part is missing.
        heard.splice(24_000..24_000, [0.0; 100]);
        heard[40_000..45_000].fill(0.0);
        let found = compare(&said, &heard, 2400, 4800);
        assert_eq!(found.len(), 20);
        for piece in &found {
            let (at, right) = (piece.at, piece.likeness > 0.95);
            match at {
                ..=20_000 => assert!(right && piece.delay == 1234, "{piece:?}"),
                24_000..=36_000 => assert!(right && piece.delay == 1334, "{piece:?}"),
                38_400..=43_000 => assert!(!right, "{piece:?}"),
                _ => {}
            }
        }
    }

    /// Whatever the parts are in which it comes, every piece is looked at once.
    #[test]
    fn nothing_that_is_missing_escapes_a_long_comparison() {
        let voice = noise(48_000);
        let begin = Duration::from_millis(500);
        let length = 480_000;
        for missing in (0..length - 9600).step_by(33_333) {
            let mut line: Vec<f32> = (0..length).map(|n| voice[n % 48_000]).collect();
            line[missing..missing + 9600].fill(0.0);
            let mut check = LongCheck::new(voice.clone(), begin, begin);
            let (mut found, mut at) = (Vec::new(), 0);
            for size in [1, 700, 30_000, 5, 100_000, 48_000].into_iter().cycle() {
                let end = (at + size).min(length);
                // 10 ms later than it was said.
                let start = begin + Duration::from_secs_f64((at + 480) as f64 / RATE);
                found.extend(check.hear(&[Played {
                    start,
                    rate: RATE,
                    samples: line[at..end].to_vec(),
                    starved: 0,
                }]));
                at = end;
                if at == length {
                    break;
                }
            }
            let places: Vec<usize> = found.iter().map(|piece| piece.at).collect();
            let all: Vec<usize> = (0..places.len()).map(|n| n * PIECE).collect();
            assert_eq!(places, all);
            assert_eq!(
                check.checked(),
                Duration::from_millis(200) * all.len() as u32
            );
            assert!(length - all.len() * PIECE < 2 * PIECE + MOST_DELAY);
            let wrong = found.iter().filter(|piece| piece.likeness < 0.9).count();
            assert!((1..=2).contains(&wrong), "{missing}: {wrong}");
        }
    }

    #[test]
    fn silence_is_not_looked_for() {
        assert_eq!(compare(&[0.0; 9600], &[0.1; 9600], 2400, 480), []);
        let missing = compare(&noise(4801), &[0.0; 9600], 2400, 480);
        assert_eq!(missing.len(), 2);
        assert!(missing.iter().all(|piece| piece.likeness == 0.0));
    }
}
