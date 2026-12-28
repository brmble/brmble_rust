//! The limits, and how everything is measured. The README of this crate explains both.
//!
//! **The limits were fixed before any suppressor was judged with them.** They are proposals, and only
//! the owner changes them.

use std::f64::consts::FRAC_1_SQRT_2;
use std::ops::Range;

use brmble_engine::codec::SAMPLE_RATE;

use super::clicks::{Click, Dice, LENGTH};
use super::{Kind, part_of_a_mix};

/// A piece is lost if it gets more than this much weaker, in dB.
pub const LOST: f32 = 10.0;
/// The start or the end of a sentence is cut if more than this is lost of it, in ms.
pub const CUT: u32 = 20;
/// Of all starts, of all ends, and of all clicks in a word, at most this part may be cut or hurt.
pub const CUT_SHARE: f32 = 0.01;
/// A click is gone if it is this much weaker, in dB, or not above the noise that is left.
pub const GONE: f32 = 20.0;
/// At least this part of the clicks far from speech has to be gone.
pub const GONE_SHARE: f32 = 0.95;

/// How far the noise is below the voice, in dB. The first is a quiet room, where the clicks are. The limits
/// for starts and ends hold for the first two; the last is only reported.
pub const NOISES: [f32; 3] = [40.0, 15.0, 5.0];

/// Sound is judged in pieces of 5 ms.
const PIECE: usize = 240;
const PIECE_MS: u32 = 5;
const SECOND: usize = SAMPLE_RATE as usize;
/// Level of the voice, in dB of full scale.
const VOICE: f32 = -26.0;
/// Speech is what is at most this much below the level of the voice, and so much above the noise. A
/// suppressor is right to take out what is below the noise.
const SOFTEST: f32 = 30.0;
const CLEAR: f32 = 6.0;
/// The first and the last 100 ms of a sentence.
const EDGE: usize = 20;
/// Silence between the sentences, on top of what the recordings have.
const PAUSE: usize = SECOND;
/// The clicks far from speech begin this long before a sentence, so 0.3 s are free on both sides.
const EARLY: [f32; 2] = [0.5, 0.7];
/// One in so many sentences has a click before it, and another one in so many has one in a word.
const EVERY: usize = 6;
/// Sound that is sent after the end of a sentence.
const AFTER: usize = SECOND / 5;

/// Power in dB.
pub fn decibels(power: f32) -> f32 {
    10.0 * power.max(1e-14).log10()
}

fn power(decibels: f32) -> f32 {
    10.0f32.powf(decibels / 10.0)
}

fn mean(powers: impl IntoIterator<Item = f32>) -> f32 {
    let (sum, count) = powers
        .into_iter()
        .fold((0.0f64, 0u32), |(sum, count), power| {
            (sum + f64::from(power), count + 1)
        });
    (sum / f64::from(count.max(1))) as f32
}

/// Filters of the second order in a row, each with its state.
struct Filter(Vec<([f64; 5], [f64; 2])>);

impl Filter {
    /// Without rumble, which a suppressor may take out.
    fn audible() -> Self {
        Self(vec![section(100.0, FRAC_1_SQRT_2, true)])
    }

    fn above(frequency: f64) -> Self {
        Self(vec![
            section(frequency, 0.5412, true),
            section(frequency, 1.3066, true),
        ])
    }

    fn between(low: f64, high: f64) -> Self {
        let mut filter = Self::above(low);
        filter.0.push(section(high, 0.5412, false));
        filter.0.push(section(high, 1.3066, false));
        filter
    }

    fn run(mut self, sound: &[f32]) -> Vec<f32> {
        let run = |sample: &f32| {
            let mut now = f64::from(*sample);
            for ([b0, b1, b2, a1, a2], state) in &mut self.0 {
                let out = *b0 * now + state[0];
                state[0] = *b1 * now - *a1 * out + state[1];
                state[1] = *b2 * now - *a2 * out;
                now = out;
            }
            now as f32
        };
        sound.iter().map(run).collect()
    }
}

/// One section after the cookbook of Bristow-Johnson.
fn section(frequency: f64, quality: f64, high: bool) -> ([f64; 5], [f64; 2]) {
    let angle = std::f64::consts::TAU * frequency / f64::from(SAMPLE_RATE);
    let (alpha, cosine) = (angle.sin() / (2.0 * quality), angle.cos());
    let sign = if high { -1.0 } else { 1.0 };
    let middle = sign * (1.0 + sign * -cosine);
    let edge = sign * middle / 2.0;
    let whole = 1.0 + alpha;
    let parts = [edge, middle, edge, -2.0 * cosine, 1.0 - alpha];
    (parts.map(|part| part / whole), [0.0; 2])
}

/// Mean power of every piece of 5 ms.
fn pieces(sound: &[f32]) -> Vec<f32> {
    let pieces = sound.as_chunks::<PIECE>().0.iter();
    pieces
        .map(|piece| mean(piece.iter().map(|sample| sample * sample)))
        .collect()
}

/// The loudest 5 ms in this part, wherever they begin.
fn loudest(sound: &[f32], part: Range<usize>) -> f32 {
    let sound = &sound[part.start.min(sound.len())..part.end.min(sound.len())];
    let square = |sample: &f32| f64::from(*sample) * f64::from(*sample);
    let mut sum = 0.0;
    let mut most = 0.0f64;
    for (n, sample) in sound.iter().enumerate() {
        sum += square(sample);
        if n >= PIECE {
            sum -= square(&sound[n - PIECE]);
        }
        if n + 1 >= PIECE {
            most = most.max(sum);
        }
    }
    (most / PIECE as f64) as f32
}

/// Whether a suppressor hears everything, or only what may leave.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hears {
    Everything,
    /// From so long before each sentence, in ms, until 200 ms after it. As with a talk key.
    FromTheKey(u32),
}

/// What is judged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Way {
    pub kind: Kind,
    pub hears: Hears,
}

impl Way {
    pub fn name(self) -> String {
        match self.hears {
            Hears::Everything => self.kind.name(),
            Hears::FromTheKey(lead) => format!("{}-key{lead}", self.kind.name()),
        }
    }
}

/// Sentences of one speaker, with pauses, noise and clicks.
pub struct Trial {
    speech: Vec<f32>,
    /// Steady noise with the level of the voice.
    noise: Vec<f32>,
    /// From the first to the last sound of each sentence, as pieces.
    sentences: Vec<Range<usize>>,
    /// Pieces with speech, for each of the [`NOISES`].
    active: [Vec<bool>; NOISES.len()],
    far: Vec<(usize, Click)>,
    inside: Vec<(usize, Click)>,
}

#[derive(Clone, Copy)]
enum Place {
    Before,
    After,
}

/// What was found for one sentence at one level of noise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Lost {
    /// Of the first and of the last 100 ms, in ms.
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct ClickLeft {
    /// Above the noise of the room before the suppressor, in dB.
    pub loud: f32,
    /// How much weaker it became, in dB.
    pub weaker: f32,
    /// Above the noise that is left after the suppressor, in dB.
    pub left: f32,
}

impl ClickLeft {
    pub fn is_gone(&self) -> bool {
        self.weaker >= GONE || self.left <= 0.0
    }
}

/// What is lost when the filter gets the speech alone, with the gains that the network finds in the mix. Then
/// nothing has to be the same in a second run. But the filter also looks for the pitch in what it gets, and the
/// speech alone can have another one. So the parts do not add up to the whole exactly.
#[derive(Debug, Clone, Default)]
pub struct ByGains {
    pub lost: [Vec<Lost>; NOISES.len()],
    /// What the filter makes of the speech and of the noise, minus what it makes of both together: its level in
    /// speech, against that of the speech, in dB.
    pub rest: [f32; NOISES.len()],
}

/// Everything about one way and one speaker.
pub struct Found {
    /// For each of the [`NOISES`], and each sentence.
    pub lost: [Vec<Lost>; NOISES.len()],
    /// The same in another way, only for the engine.
    pub by_gains: Option<ByGains>,
    /// Presses and releases far from speech. Empty if the key was up then.
    pub clicks: Vec<ClickLeft>,
    /// Speech that is lost around a click in a word, but not without the click, in ms.
    pub hurt: Vec<u32>,
    /// What is left of those clicks. Only for information.
    pub in_words: Vec<ClickLeft>,
    /// How much weaker the noise is before a sentence, for each of the [`NOISES`], in dB. 0 if the key
    /// was up then.
    pub quieter: [f32; NOISES.len()],
    /// The same just after a sentence, where every way can be compared. Some of it is the room of the
    /// recording.
    pub quieter_after: [f32; NOISES.len()],
    /// The noise that is left in both places, in dB of full scale from 100 Hz on. The voice is at -26. Only for
    /// information: less noise says little where nobody hears it.
    pub noise_left: [f32; NOISES.len()],
    pub noise_left_after: [f32; NOISES.len()],
    /// Change of the speech in the quiet room, from 100 Hz on and from 8 to 16 kHz, in dB.
    pub voice: f32,
    pub treble: f32,
    /// The speech in the quiet room.
    pub room: Vec<f32>,
    /// The speech without any noise added, for ViSQOL. In noise, what a suppressor takes out of that would
    /// make up for speech that it damages.
    pub clean: Vec<f32>,
}

impl Trial {
    /// Every sentence is brought to the same level. `None` if there is no speech in one.
    pub fn new(sentences: &[Vec<f32>], seed: u64) -> Option<Self> {
        let mut speech = vec![0.0; PAUSE];
        let mut found = Vec::new();
        for sentence in sentences {
            // So that a sentence begins with a piece.
            speech.resize(speech.len().next_multiple_of(PIECE), 0.0);
            let from = speech.len() / PIECE;
            let levels = pieces(&Filter::audible().run(sentence));
            let voice = voice_level(&levels);
            let gain = (power(VOICE) / voice).sqrt();
            speech.extend(sentence.iter().map(|sample| sample * gain));
            speech.resize(speech.len() + PAUSE, 0.0);
            let spoken = spoken(&active(&levels, voice / power(SOFTEST)))?;
            found.push(from + spoken.start..from + spoken.end);
        }
        let mut dice = Dice::new(seed);
        let noise = steady_noise(speech.len(), &mut dice);
        let levels = pieces(&Filter::audible().run(&speech));
        let active = NOISES.map(|below| {
            let softest = power(VOICE - SOFTEST).max(power(VOICE - below + CLEAR));
            active(&levels, softest)
        });
        let (mut far, mut inside) = (Vec::new(), Vec::new());
        for (number, sentence) in found.iter().enumerate() {
            let (start, end) = (sentence.start * PIECE, sentence.end * PIECE);
            if number % EVERY == EVERY / 2 {
                let early = dice.between(EARLY[0], EARLY[1]) * SECOND as f32;
                far.push((start - early as usize, Click::new(&mut dice)));
            } else if number % EVERY == 0 {
                let click = Click::new(&mut dice);
                let room = (end - start).checked_sub(click.length())?;
                let place = start + (room as f32 * dice.between(0.2, 0.8)) as usize;
                // In a word, and not between two.
                let piece = (place / PIECE..sentence.end).find(|piece| active[0][*piece])?;
                inside.push((piece * PIECE, click));
            }
        }
        Some(Self {
            speech,
            noise,
            sentences: found,
            active,
            far,
            inside,
        })
    }

    /// The speech without anything else, and where each sentence is, in samples.
    pub fn speech(&self) -> (&[f32], Vec<Range<usize>>) {
        let samples = |pieces: &Range<usize>| pieces.start * PIECE..pieces.end * PIECE;
        (&self.speech, self.sentences.iter().map(samples).collect())
    }

    /// `sign` is 1, or -1 for the same speech upside down.
    fn in_noise(&self, below: f32, sign: f32) -> Vec<f32> {
        let gain = power(-below).sqrt();
        let both = self.speech.iter().zip(&self.noise);
        both.map(|(speech, noise)| sign * speech + gain * noise)
            .collect()
    }

    fn with_clicks(&self, sound: &[f32], clicks: &[(usize, Click)], sign: f32) -> Vec<f32> {
        let mut sound = sound.to_vec();
        for (at, click) in clicks {
            click.add(&mut sound, *at, sign);
        }
        sound
    }

    /// The parts that may leave.
    fn open(&self, lead: u32) -> Vec<Range<usize>> {
        let lead = lead as usize * SECOND / 1000;
        let parts = self.sentences.iter();
        parts
            .map(|part| part.start * PIECE - lead..part.end * PIECE + AFTER)
            .collect()
    }

    fn pass(&self, way: Way, sound: &[f32]) -> Vec<f32> {
        match way.hears {
            Hears::Everything => way.kind.run(sound),
            Hears::FromTheKey(lead) => way.kind.run_behind_the_gate(sound, &self.open(lead)),
        }
    }

    pub fn judge(&self, way: Way) -> Found {
        let mut found = self.judge_with(way.hears, |sound| self.pass(way, sound));
        if way.kind == Kind::Engine {
            let open = match way.hears {
                Hears::Everything => None,
                Hears::FromTheKey(lead) => Some(self.open(lead)),
            };
            found.by_gains = Some(self.by_gains(open.as_deref()));
        }
        found
    }

    fn by_gains(&self, open: Option<&[Range<usize>]>) -> ByGains {
        let levels = |sound: &[f32]| pieces(&Filter::audible().run(sound));
        let before = levels(&self.speech);
        let mut found = ByGains::default();
        for (n, below) in NOISES.into_iter().enumerate() {
            let mix = self.in_noise(below, 1.0);
            let noise: Vec<f32> = mix.iter().zip(&self.speech).map(|(m, s)| m - s).collect();
            let [speech, noise, both] =
                [&self.speech, &noise, &mix].map(|part| part_of_a_mix(&mix, part, open));
            let parts = speech.iter().zip(&noise).zip(&both);
            let rest: Vec<f32> = parts.map(|((s, n), both)| s + n - both).collect();
            let after = levels(&speech);
            found.lost[n] = self.lost(&self.active[n], &before, &after);
            found.rest[n] =
                decibels(self.of_speech(&levels(&rest))) - decibels(self.of_speech(&after));
        }
        found
    }

    /// The same for anything else that changes the sound, for the tests of this measure.
    pub fn judge_with(&self, hears: Hears, pass: impl Fn(&[f32]) -> Vec<f32>) -> Found {
        // The key is down before the clicks that are far from speech, or they do not leave at all.
        let clicks_leave = match hears {
            Hears::Everything => true,
            Hears::FromTheKey(lead) => lead as f32 >= EARLY[1] * 1000.0 + 50.0,
        };
        let mut lost: [Vec<Lost>; NOISES.len()] = Default::default();
        let mut quieter = [0.0; NOISES.len()];
        let mut quieter_after = [0.0; NOISES.len()];
        let (mut noise_left, mut noise_left_after) = (quieter, quieter);
        let mut quiet_room = None;
        let speech = pieces(&Filter::audible().run(&self.speech));
        for (n, below) in NOISES.into_iter().enumerate() {
            let given = self.in_noise(below, 1.0);
            let got = pass(&given);
            // Without the noise: a piece of speech just above it could go completely, and the noise that
            // stays would hide that. This is only right if the gains are the same in both runs, see the README.
            let other = pass(&self.in_noise(below, -1.0));
            let both = got.iter().zip(&other);
            let left: Vec<f32> = both.map(|(got, other)| (got - other) / 2.0).collect();
            let left = pieces(&Filter::audible().run(&left));
            lost[n] = self.lost(&self.active[n], &speech, &left);
            let before = pieces(&Filter::audible().run(&given));
            let after = pieces(&Filter::audible().run(&got));
            let less = |place| self.noise(&before, place) - self.noise(&after, place);
            if clicks_leave {
                quieter[n] = less(Place::Before);
            }
            quieter_after[n] = less(Place::After);
            noise_left[n] = self.noise(&after, Place::Before);
            noise_left_after[n] = self.noise(&after, Place::After);
            quiet_room.get_or_insert((given, got, before, after));
        }
        let (given, got, before, after) = quiet_room.expect("there is at least one level of noise");

        let treble = |sound: &[f32]| pieces(&Filter::between(8000.0, 16_000.0).run(sound));
        let change = |before: &[f32], after: &[f32]| {
            decibels(self.of_speech(after)) - decibels(self.of_speech(before))
        };
        let clicks = if clicks_leave {
            self.left(&self.far, &given, &got, &pass)
        } else {
            Vec::new()
        };
        Found {
            lost,
            by_gains: None,
            clicks,
            hurt: self.hurt(&given, &before, &after, &pass),
            in_words: self.left(&self.inside, &given, &got, &pass),
            quieter,
            quieter_after,
            noise_left,
            noise_left_after,
            voice: change(&before, &after),
            treble: change(&treble(&given), &treble(&got)),
            room: got,
            clean: pass(&self.speech),
        }
    }

    fn of_speech(&self, levels: &[f32]) -> f32 {
        let active = levels.iter().zip(&self.active[0]);
        mean(
            active
                .filter(|(_, active)| **active)
                .map(|(level, _)| *level),
        )
    }

    /// Mean level in dB from 0.75 to 0.1 s before the sentences, or from 0.05 to 0.19 s after them.
    fn noise(&self, levels: &[f32], place: Place) -> f32 {
        let of = |part: &Range<usize>| match place {
            Place::Before => part.start - 150..part.start - 20,
            Place::After => part.end + 10..part.end + 38,
        };
        let parts = self.sentences.iter().map(of);
        decibels(mean(parts.flat_map(|part| levels[part].iter().copied())))
    }

    fn lost(&self, active: &[bool], before: &[f32], after: &[f32]) -> Vec<Lost> {
        let of = |part: Range<usize>| {
            let lost = part.filter(|n| active[*n] && after[*n] < before[*n] / power(LOST));
            lost.count() as u32 * PIECE_MS
        };
        let parts = self.sentences.iter();
        parts
            .map(|part| Lost {
                start: of(part.start..part.start + EDGE),
                end: of(part.end - EDGE..part.end),
            })
            .collect()
    }

    /// What a click adds to the sound that comes out. This is taken from the run without the click, so
    /// it also has what the suppressor does to everything else because of the click.
    fn left(
        &self,
        clicks: &[(usize, Click)],
        given: &[f32],
        got: &[f32],
        pass: &impl Fn(&[f32]) -> Vec<f32>,
    ) -> Vec<ClickLeft> {
        let high = |sound: &[f32]| Filter::above(1000.0).run(sound);
        let alone = high(&self.with_clicks(&vec![0.0; given.len()], clicks, 1.0));
        let with = pass(&self.with_clicks(given, clicks, 1.0));
        let added: Vec<f32> = with.iter().zip(got).map(|(with, got)| with - got).collect();
        let added = high(&added);
        let (room, noise) = (pieces(&high(given)), pieces(&high(got)));
        let mut found = Vec::new();
        for (at, click) in clicks {
            // Its window can bring it out 20 ms sooner, and the last part of a click has more time.
            let press = at - 960..at + 2 * LENGTH;
            let release = at + click.apart - 960..at + click.apart + 4800;
            let around = (at - 4800) / PIECE..at / PIECE;
            let middle = |levels: &[f32]| {
                let mut levels = levels[around.clone()].to_vec();
                levels.sort_by(f32::total_cmp);
                decibels(levels[levels.len() / 2])
            };
            for part in [press, release] {
                let given = decibels(loudest(&alone, part.clone()));
                let left = decibels(loudest(&added, part));
                found.push(ClickLeft {
                    loud: given - middle(&room),
                    weaker: given - left,
                    left: left - middle(&noise),
                });
            }
        }
        found
    }

    /// What each press takes from the speech, together with its release.
    ///
    /// Half the sum of the runs with a click and with its mirror is the speech without the click, if the gains
    /// are the same in both. The noise is still in it, but in the quiet room it is 10 dB below the softest
    /// speech that counts.
    fn hurt(
        &self,
        given: &[f32],
        before: &[f32],
        after: &[f32],
        pass: &impl Fn(&[f32]) -> Vec<f32>,
    ) -> Vec<u32> {
        let [up, down] = [1.0, -1.0].map(|sign| pass(&self.with_clicks(given, &self.inside, sign)));
        let both = up.iter().zip(&down);
        let speech: Vec<f32> = both.map(|(up, down)| (up + down) / 2.0).collect();
        let speech = pieces(&Filter::audible().run(&speech));
        let clicks = self.inside.iter();
        clicks
            .map(|(at, click)| {
                let part = (at - 960) / PIECE..(at + click.length() + 4800) / PIECE;
                let lost = part.filter(|n| {
                    let limit = before[*n] / power(LOST);
                    self.active[0][*n] && after[*n] >= limit && speech[*n] < limit
                });
                lost.count() as u32 * PIECE_MS
            })
            .collect()
    }
}

/// Mean level of what is loud, from the loudest pieces to 25 dB below them.
fn voice_level(levels: &[f32]) -> f32 {
    let mut sorted = levels.to_vec();
    sorted.sort_by(f32::total_cmp);
    let loud = sorted.get(sorted.len() * 95 / 100).copied();
    let limit = loud.unwrap_or_default() / power(25.0);
    mean(sorted.into_iter().filter(|level| *level > limit)).max(1e-14)
}

fn active(levels: &[f32], softest: f32) -> Vec<bool> {
    levels.iter().map(|level| *level > softest).collect()
}

/// From the first to the last speech. A single sound, such as a breath, does not count.
fn spoken(active: &[bool]) -> Option<Range<usize>> {
    let full = |part: &[bool]| part[0] && part.iter().filter(|active| **active).count() >= 6;
    let start = active.windows(10).position(full)?;
    let mut back = active.to_vec();
    back.reverse();
    let end = active.len() - back.windows(10).position(full)?;
    (end - start >= 3 * EDGE).then_some(start..end)
}

/// Noise as of a fan: the most below 500 Hz, and a hiss. It has the level of the voice.
fn steady_noise(length: usize, dice: &mut Dice) -> Vec<f32> {
    let mut low = 0.0;
    let part = std::f32::consts::TAU * 500.0 / SAMPLE_RATE as f32;
    let sound = (0..length).map(|_| {
        let white = dice.between(-1.0, 1.0);
        low += (white - low) * part;
        low + 0.02 * white
    });
    let mut sound: Vec<f32> = sound.collect();
    let level = mean(pieces(&Filter::audible().run(&sound)));
    let gain = (power(VOICE) / level).sqrt();
    sound.iter_mut().for_each(|sample| *sample *= gain);
    sound
}

/// The results of all speakers together, against the limits.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Verdict {
    /// Cut starts and ends of all, for each of the [`NOISES`].
    pub starts: [(usize, usize); NOISES.len()],
    pub ends: [(usize, usize); NOISES.len()],
    /// Clicks that are gone, of all that were far from speech.
    pub gone: (usize, usize),
    /// Clicks in a word that took speech away.
    pub hurt: (usize, usize),
}

impl Verdict {
    pub fn of<'a>(all: impl IntoIterator<Item = &'a Found>) -> Self {
        let mut verdict = Self::default();
        let count = |to: &mut (usize, usize), yes: bool| {
            to.0 += usize::from(yes);
            to.1 += 1;
        };
        for found in all {
            for (n, lost) in found.lost.iter().enumerate() {
                for lost in lost {
                    count(&mut verdict.starts[n], lost.start > CUT);
                    count(&mut verdict.ends[n], lost.end > CUT);
                }
            }
            for click in &found.clicks {
                count(&mut verdict.gone, click.is_gone());
            }
            for hurt in &found.hurt {
                count(&mut verdict.hurt, *hurt > CUT);
            }
        }
        verdict
    }

    /// Speech in the quiet room and with noise 15 dB below it, and clicks in a word.
    pub fn keeps_speech(&self) -> bool {
        let few = |(cut, all): (usize, usize)| all > 0 && cut as f32 <= CUT_SHARE * all as f32;
        let edges = self.starts[..2].iter().chain(&self.ends[..2]);
        edges.copied().all(few) && few(self.hurt)
    }

    /// `None` if the clicks did not leave.
    pub fn takes_out_clicks(&self) -> Option<bool> {
        let (gone, all) = self.gone;
        (all > 0).then_some(gone as f32 >= GONE_SHARE * all as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frequency: f32) -> Vec<f32> {
        let step = std::f32::consts::TAU * frequency / SAMPLE_RATE as f32;
        (0..SECOND).map(|n| (n as f32 * step).sin()).collect()
    }

    fn level(filter: Filter, frequency: f32) -> f32 {
        let sound = filter.run(&tone(frequency));
        decibels(2.0 * mean(pieces(&sound[SECOND / 2..])))
    }

    #[test]
    fn filters_pass_what_they_should() {
        for (level, low, high) in [
            (level(Filter::audible(), 1000.0), -0.1, 0.1),
            (level(Filter::audible(), 25.0), -30.0, -20.0),
            (level(Filter::above(1000.0), 4000.0), -0.1, 0.1),
            (level(Filter::above(1000.0), 1000.0), -3.1, -2.9),
            (level(Filter::above(1000.0), 250.0), -60.0, -45.0),
            (
                level(Filter::between(8000.0, 16_000.0), 11_000.0),
                -1.0,
                0.1,
            ),
            (
                level(Filter::between(8000.0, 16_000.0), 2000.0),
                -60.0,
                -45.0,
            ),
            (
                level(Filter::between(8000.0, 16_000.0), 22_000.0),
                -90.0,
                -30.0,
            ),
        ] {
            assert!(
                (low..=high).contains(&level),
                "{level} is not {low} to {high}"
            );
        }
    }

    #[test]
    fn a_click_that_is_only_weaker_than_the_loud_room_is_gone_and_one_above_it_is_not() {
        let click = |weaker, left| ClickLeft {
            loud: 30.0,
            weaker,
            left,
        };
        assert!(click(20.0, 10.0).is_gone());
        assert!(click(5.0, -1.0).is_gone());
        assert!(!click(19.0, 1.0).is_gone());
    }

    #[test]
    fn six_of_six_hundred_pass_and_seven_do_not() {
        let verdict = |cut| Verdict {
            starts: [(cut, 600), (0, 600), (600, 600)],
            ends: [(0, 600); 3],
            gone: (190, 200),
            hurt: (1, 100),
        };
        assert!(verdict(6).keeps_speech());
        assert!(!verdict(7).keeps_speech());
        assert_eq!(verdict(0).takes_out_clicks(), Some(true));
        let fewer = Verdict {
            gone: (189, 200),
            hurt: (2, 100),
            ..verdict(0)
        };
        assert!(!fewer.keeps_speech());
        assert_eq!(fewer.takes_out_clicks(), Some(false));
        assert_eq!(Verdict::default().takes_out_clicks(), None);
        assert!(!Verdict::default().keeps_speech());
    }
}
