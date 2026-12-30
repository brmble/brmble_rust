//! Makes a soft talker as loud as a loud one.
//!
//! It is the last thing before the encoder and works on whole packets, when they leave. **It hears nothing
//! else**, so what it does depends on the sent sound alone. What was said while muted cannot change it, and
//! sound that is taken back never got here. A packet can still be thrown away after that, so a mute goes back
//! to before all that may not have left. The detector that opens the microphone hears everything and
//! remembers it for seconds, so it has no say in here: there is a second one that only hears what leaves.
//!
//! 1. **The level** is an average of the power of speech that fades with 10 s of speech. What is older counts less and
//!    less, but never for exactly nothing. It is steady on purpose: a gain that follows every word makes the noise
//!    between the words go up and down.
//! 2. **A change that lasts** cannot wait for that. If somebody is much louder for half a second, or softer for
//!    one and a half, the level starts anew from there. If it was only a shout, or somebody else in the room,
//!    the level from before comes back. Speech that is very much softer takes longer to count, but
//!    not if it is near that level.
//! 3. **The gain** goes to where the level wants it, with a limited speed, and up only while somebody speaks.
//! 4. **A guard against peaks** has the whole packet in hand, so it can turn down before a peak comes. That
//!    costs no delay. A peak right at the start of a packet leaves little time for it: then the guard goes
//!    straight down to it, but never in a step, because that is a click. What is still too high gets a flat top.
//!
//! Steady sounds, short ones such as clicks, and frames that are silent in part say nothing about a voice, so they
//! do not count.

use super::detector::Detector;
use super::{MAX_FRAMES, decibels};
use crate::codec::{FRAME_SAMPLES, SAMPLE_RATE};

/// Where the mean power of speech goes, in dB of full scale. As active speech level (ITU-T P.56) that is
/// about -18.7 dBFS. Mumble 1.5.939 makes about -18.4 of the same voices.
const TARGET: f32 = -17.0;
/// Limits of the gain in dB. The highest is that of Mumble.
const MOST: f32 = 29.0;
const LEAST: f32 = -20.0;
/// How fast the gain moves, in dB per frame: up, up when the level is new or known from before, and down.
const UP: f32 = 0.12;
const QUICK: f32 = 0.6;
const DOWN: f32 = 0.6;

/// Frames of speech with which the level fades: 10 s. After that time a frame counts for a third of what it did.
const MEMORY: u32 = 1000;
/// The level says enough to move the gain after this many frames of speech, and is steady after this many.
const ENOUGH: u32 = 10;
const STEADY: u32 = 50;
/// Speech this many times weaker than the level is a pause between words (16 dB), and louder than this many
/// times it counts only so much (10 dB).
const PAUSE: f32 = 40.0;
const SHOUT: f32 = 10.0;

/// Frames of speech after which somebody is louder, and by how many times: 6 dB.
const LOUDER: usize = 50;
const LOUD: f32 = 4.0;
/// The level from before comes back if somebody is this near to it again: 3 dB.
const NEAR: f32 = 2.0;
/// Within so short a time a voice can also be this much softer than that: 8 dB.
const AROUND: f32 = 6.3;
/// Frames of speech after which somebody is softer, in both halves by this many times: 4 dB.
const SOFTER: usize = 150;
const SOFT: f32 = 2.5;
/// Speech that is as soft as a pause between words is often of somebody else in the room. So if the level is known
/// from this many frames, it takes so many more before that counts. Not if it is near the level from before: that
/// comes back after [`LOUDER`] frames.
const KNOWN: u32 = 300;
const FAR: u32 = 500;
/// A new level is the usual one after this many frames of speech. Until then the one before it can come back.
const USUAL: u32 = 1500;

/// Frames of which the level is compared, to know a steady sound, and by how many dB speech varies in them.
const LATELY: usize = 40;
const VARIES: f32 = 3.0;
/// Those that must be there for it.
const SOME: usize = 20;
/// Frames without speech after which it has to begin again.
const ENDED: u32 = 8;
/// Frames of speech without such an end that make it speech. A click of a key or a button is shorter: at most 125 ms
/// in the only recording so far. It matters for microphones that give silence between sounds, where every click
/// stands out.
const LASTS: usize = 15;
/// A frame has this many parts, and is silent in part if one is this many times weaker than another: 30 dB.
const PARTS: usize = 4;
const SILENT: f32 = 1000.0;

/// No sample gets above this: -1 dB of full scale. Opus makes some peaks higher.
const TOP: f32 = 0.891;
/// The guard goes down by this factor per sample before a peak (20 dB in 20 ms), and comes back by this one
/// after it (20 dB per second). Faster than that bends the voice more.
const BEFORE: f32 = 0.9976;
const AFTER: f32 = 1.000_048;
/// By this factor at most if a peak comes too early in a packet for that: 20 dB in 1 ms.
const LATE: f32 = 0.9532;
/// It comes back by this one when the volume is off, as fast as the gain goes to 0 dB (60 dB per second).
const OFF: f32 = 1.000_144;

/// The volume, and what it knew when a packet had left for certain.
///
/// It hears a packet when that is made. After that the packet can still be thrown away, because the user mutes while it
/// waits for the network. So after a mute the volume goes back to before all that may not have left.
pub(super) struct Volume {
    now: State,
    /// As it was after a packet that has left, like all before it.
    sure: Box<State>,
    /// As it was after packet number `waits`. When that has left, this takes the place of `sure`.
    next: Box<State>,
    waits: Option<u64>,
    /// Packets so far.
    made: u64,
    #[cfg(feature = "faults")]
    faults: super::Faults,
}

#[derive(Clone)]
struct State {
    is_on: bool,
    /// In dB, and as the factor at the end of the last frame.
    gain: f32,
    factor: f32,
    /// What the guard leaves of a sample. 1 is all.
    guard: f32,
    /// What it kept the end of the last packet below: [`TOP`], or 1 while it is off.
    top: f32,
    gate: Detector,
    /// Frames since the last speech.
    quiet: u32,
    /// Levels of the last frames, in dB.
    lately: Ring<LATELY>,
    /// Powers of the last frames with speech.
    speech: Ring<SOFTER>,
    /// Those that began it, and how many there are. They do not count yet.
    first: [f32; LASTS],
    short: usize,
    voice: Voice,
    #[cfg(feature = "faults")]
    faults: super::Faults,
}

/// How loud somebody is.
#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    /// Mean power of the speech, from so many frames.
    level: f32,
    frames: u32,
    /// What it was before somebody became louder or softer.
    before: Option<Before>,
    /// Frames of speech that could be of somebody else, further away.
    far: u32,
    /// The gain may be quick, because it goes to a level that is new or was known.
    hurries: bool,
}

/// A level from before, from so many frames, and how many frames of speech came since.
#[derive(Debug, Clone, Copy)]
struct Before {
    level: f32,
    frames: u32,
    since: u32,
}

impl Volume {
    /// `above_noise` is for the gate, see [`VoiceConfig`](super::VoiceConfig).
    pub(super) fn new(is_on: bool, above_noise: f32) -> Self {
        let now = State::new(is_on, above_noise);
        Self {
            sure: Box::new(now.clone()),
            next: Box::new(now.clone()),
            now,
            waits: None,
            made: 0,
            #[cfg(feature = "faults")]
            faults: super::Faults::default(),
        }
    }

    #[cfg(feature = "faults")]
    pub(super) fn set_faults(&mut self, faults: super::Faults) {
        self.faults = faults;
        self.now.faults = faults;
    }

    fn all(&mut self) -> [&mut State; 3] {
        [&mut self.now, &mut self.sure, &mut self.next]
    }

    /// Counts at once. The gain moves to where it has to be, so that makes no click.
    pub(super) fn switch(&mut self, is_on: bool) {
        for state in self.all() {
            state.switch(is_on);
        }
    }

    pub(super) fn set_above_noise(&mut self, above_noise: f32) {
        for state in self.all() {
            state.gate.set_above_noise(above_noise);
        }
    }

    /// Another microphone. Between two utterances.
    pub(super) fn restart(&mut self) {
        for state in self.all() {
            state.restart();
        }
    }

    /// In dB.
    pub(super) fn gain(&self) -> f32 {
        self.now.gain
    }

    /// Changes a packet that leaves now.
    pub(super) fn run(&mut self, packet: &mut [f32]) {
        self.now.run(packet);
        self.made += 1;
        if self.waits.is_none() {
            *self.next = self.now.clone();
            self.waits = Some(self.made);
        }
    }

    /// See [`Capture::all_left_but`](super::Capture::all_left_but).
    pub(super) fn all_left_but(&mut self, packets: u64) {
        let left = self.made.saturating_sub(packets);
        if self.waits.is_some_and(|number| number <= left) {
            std::mem::swap(&mut self.sure, &mut self.next);
            self.waits = None;
        }
    }

    /// Forgets all packets that may not have left. Between two utterances.
    pub(super) fn go_back(&mut self) {
        #[cfg(feature = "faults")]
        if self.faults.volume_keeps_unsent {
            return;
        }
        self.now.clone_from(&self.sure);
        self.waits = None;
    }

    /// For a deliberate fault: sound that does not leave.
    #[cfg(feature = "faults")]
    pub(super) fn hear(&mut self, frame: &[f32; FRAME_SAMPLES]) {
        self.now.hear(frame);
    }

    /// For a deliberate fault: goes back a bit in a frame in which the microphone hears no speech.
    #[cfg(feature = "faults")]
    pub(super) fn relax(&mut self) {
        self.now.gain *= 0.999;
    }
}

impl State {
    fn new(is_on: bool, above_noise: f32) -> Self {
        Self {
            is_on,
            gain: 0.0,
            factor: 1.0,
            guard: 1.0,
            top: TOP,
            gate: Detector::new(above_noise),
            quiet: ENDED,
            lately: Ring::new(),
            speech: Ring::new(),
            first: [0.0; LASTS],
            short: 0,
            voice: Voice::default(),
            #[cfg(feature = "faults")]
            faults: super::Faults::default(),
        }
    }

    fn switch(&mut self, is_on: bool) {
        if is_on && !self.is_on {
            self.forget();
        }
        self.is_on = is_on;
    }

    fn restart(&mut self) {
        self.forget();
        (self.gain, self.factor, self.guard, self.top) = (0.0, 1.0, 1.0, TOP);
    }

    fn forget(&mut self) {
        self.gate.restart();
        self.quiet = ENDED;
        self.lately = Ring::new();
        self.speech = Ring::new();
        self.short = 0;
        self.voice = Voice::default();
    }

    fn run(&mut self, packet: &mut [f32]) {
        let is_off = !self.is_on && self.factor == 1.0;
        for frame in packet.as_chunks_mut::<FRAME_SAMPLES>().0 {
            #[cfg(feature = "faults")]
            if self.faults.gain_per_frame {
                gain_per_frame(frame);
                continue;
            }
            #[cfg(feature = "faults")]
            let hears = self.is_on && !self.faults.volume_hears_all;
            #[cfg(not(feature = "faults"))]
            let hears = self.is_on;
            if hears {
                self.hear(frame);
            }
            self.turn();
            self.amplify(frame);
        }
        #[cfg(feature = "faults")]
        if self.faults.gain_per_frame {
            return;
        }
        if is_off {
            self.let_go(packet);
        } else {
            self.protect(packet);
        }
    }

    /// Learns from a frame how loud somebody is.
    fn hear(&mut self, frame: &[f32; FRAME_SAMPLES]) {
        let power = power(frame);
        // The gate does not hear silence, not even as noise: after it every sound stands out.
        let speaks = power.is_some() && {
            let heard = self.gate.hear(frame);
            heard.began.is_some() || (self.quiet < ENDED && heard.speech)
        };
        self.quiet = if speaks {
            0
        } else {
            self.quiet.saturating_add(1)
        };
        if self.quiet >= ENDED {
            self.short = 0;
        }
        if let Some(power) = power {
            self.lately.push(decibels(power));
            if speaks && self.lately.varies() {
                self.count(power);
            }
        }
    }

    /// One more frame of speech. The first ones count when it turns out to last.
    fn count(&mut self, power: f32) {
        let Some(place) = self.first.get_mut(self.short) else {
            self.speech.push(power);
            self.voice.learn(power, &self.speech);
            return;
        };
        *place = power;
        self.short += 1;
        if self.short == LASTS {
            for power in self.first {
                self.speech.push(power);
                self.voice.learn(power, &self.speech);
            }
        }
    }

    fn speaks(&self) -> bool {
        self.quiet == 0
    }

    /// Moves the gain by one frame.
    fn turn(&mut self) {
        let wanted = if !self.is_on {
            0.0
        } else if self.voice.frames < ENOUGH {
            self.gain
        } else {
            (TARGET - decibels(self.voice.level)).clamp(LEAST, MOST)
        };
        let up = match (self.is_on, self.speaks()) {
            (true, true) if !self.voice.hurries => UP,
            (true, false) => 0.0,
            _ => QUICK,
        };
        let step = (wanted - self.gain).clamp(-DOWN, up);
        self.gain += step;
        if self.gain == wanted && self.voice.frames >= STEADY {
            self.voice.hurries = false;
        }
    }

    fn amplify(&mut self, frame: &mut [f32; FRAME_SAMPLES]) {
        let (from, to) = (self.factor, 10f32.powf(self.gain / 20.0));
        self.factor = to;
        // Off means that every sample stays as it is.
        if from == 1.0 && to == 1.0 {
            return;
        }
        for (n, sample) in frame.iter_mut().enumerate() {
            *sample *= from + (to - from) * (n + 1) as f32 / FRAME_SAMPLES as f32;
        }
    }

    /// Keeps the peaks of a packet below [`TOP`].
    fn protect(&mut self, packet: &mut [f32]) {
        let peak = packet.iter().fold(0f32, |peak, s| peak.max(s.abs()));
        // Just switched on, a sound at full scale has to come down evenly.
        let from = if self.top > TOP {
            peak.max(self.top)
        } else {
            TOP
        };
        self.top = TOP;
        if peak <= TOP && self.guard == 1.0 {
            return;
        }
        // From the back, so that it is down when the peak comes.
        let mut room = [1.0; MAX_FRAMES * FRAME_SAMPLES];
        let mut next = 1.0;
        for (n, (room, sample)) in room.iter_mut().zip(packet.iter()).enumerate().rev() {
            let top = top(from, n);
            next = (next / BEFORE).min(top / sample.abs().max(top));
            *room = next;
        }
        let down = self.way_down(packet, from);
        for (n, (sample, room)) in packet.iter_mut().zip(room).enumerate() {
            let (back, top) = ((self.guard * AFTER).min(1.0), top(from, n));
            self.guard = back.min(room.max(self.guard * down));
            *sample = (*sample * self.guard).clamp(-top, top);
        }
    }

    /// How fast the guard may go down in this packet, as a factor per sample. The packet before it has left, so at the
    /// edge it can still be too high. Then it goes evenly to the peak that asks most of it.
    fn way_down(&self, packet: &[f32], from: f32) -> f32 {
        let samples = packet.iter().enumerate();
        let needs = samples.map(|(n, sample)| (n, top(from, n) / (sample.abs() * self.guard)));
        let needs = needs.filter(|(_, need)| *need < 1.0);
        let ways = needs.map(|(n, need)| need.powf(1.0 / (n + 1) as f32));
        ways.fold(BEFORE, f32::min).max(LATE)
    }

    /// Nothing is made louder, so there is nothing to guard. It only comes back from where it is.
    fn let_go(&mut self, packet: &mut [f32]) {
        self.top = 1.0;
        for sample in packet {
            if self.guard == 1.0 {
                return;
            }
            self.guard = (self.guard * OFF).min(1.0);
            *sample *= self.guard;
        }
    }
}

impl Voice {
    /// One more frame of speech. It is the newest one in `speech` already.
    fn learn(&mut self, power: f32, speech: &Ring<SOFTER>) {
        if self.frames == 0 {
            self.level = power;
            self.hurries = true;
        }
        if power * PAUSE > self.level {
            self.frames = self.frames.saturating_add(1);
            let most = if self.frames > STEADY {
                self.level * SHOUT
            } else {
                f32::INFINITY
            };
            self.level += (power.min(most) - self.level) / self.frames.min(MEMORY) as f32;
        }
        if let Some(before) = &mut self.before {
            before.since += 1;
            if before.since > USUAL {
                self.before = None;
            }
        }
        if self.frames < STEADY {
            return;
        }

        let Some(newest) = speech.mean(0, LOUDER) else {
            return;
        };
        // All of it counts here. One loud syllable after a pause is no louder voice.
        let whole = speech.some(0, LOUDER).sum::<f32>() / LOUDER as f32;
        if whole > self.level * LOUD {
            match self.before {
                // The softer one was somebody else, or a word aside.
                Some(before) if newest * NEAR > before.level && newest < before.level * NEAR => {
                    self.goes_back(before);
                }
                _ => self.starts_anew(newest),
            }
            return;
        }
        if let Some(before) = self.before
            && before.level < self.level
        {
            // The end of a sentence fades through that level. Who is back stays near it.
            let half = LOUDER / 2;
            let is_back = [speech.mean(0, half), speech.mean(half, half)]
                .into_iter()
                .flatten()
                .all(|part| part < before.level * NEAR && part * AROUND > before.level);
            if is_back && newest * LOUD < self.level {
                // It was only a shout.
                self.goes_back(before);
                return;
            }
            if before.since < LOUDER as u32 && newest > self.level {
                // The first ones still had something of the softer voice.
                self.level = newest;
                return;
            }
        }

        let half = SOFTER / 2;
        let (Some(newer), Some(older)) = (speech.mean(0, half), speech.mean(half, half)) else {
            return;
        };
        // The end of a sentence is soft too, but then a loud frame is not long ago.
        let is_loud = |power: f32| power > self.level;
        if newer.max(older) * SOFT > self.level || speech.some(0, SOFTER).any(is_loud) {
            self.far = 0;
        } else if newer.min(older) * PAUSE < self.level && self.frames >= KNOWN && self.far < FAR {
            self.far += 1;
        } else {
            // The older half can still have something of the louder voice.
            self.starts_anew(newer);
        }
    }

    fn starts_anew(&mut self, level: f32) {
        // If it changes again soon, the one from before all that is what it can go back to.
        let before = self.before.unwrap_or(Before {
            level: self.level,
            frames: self.frames,
            since: 0,
        });
        self.before = Some(Before { since: 0, ..before });
        (self.level, self.frames, self.far) = (level, STEADY, 0);
    }

    fn goes_back(&mut self, before: Before) {
        (self.level, self.frames, self.far) = (before.level, before.frames, 0);
        self.before = None;
        self.hurries = true;
    }
}

/// Mean power of a frame, or nothing if it is silent, or silent in part. A part that may not leave, that was
/// lost or that fades out would look like a softer voice.
fn power(frame: &[f32; FRAME_SAMPLES]) -> Option<f32> {
    let mut parts = [0f32; PARTS];
    for (part, sound) in parts.iter_mut().zip(frame.chunks(FRAME_SAMPLES / PARTS)) {
        *part = sound.iter().map(|sample| sample * sample).sum();
    }
    let loudest = parts.iter().copied().fold(0.0, f32::max);
    let softest = parts.iter().copied().fold(f32::INFINITY, f32::min);
    let whole = softest * SILENT > loudest;
    whole.then(|| parts.iter().sum::<f32>() / FRAME_SAMPLES as f32)
}

/// What sample `n` of a packet has to stay below: [`TOP`], and in the first frame on the way from `from` to there.
fn top(from: f32, n: usize) -> f32 {
    let way = ((n + 1) as f32 / FRAME_SAMPLES as f32).min(1.0);
    from + (TOP - from) * way
}

/// The last `N` numbers.
#[derive(Clone)]
struct Ring<const N: usize> {
    numbers: [f32; N],
    /// Place of the next one, and how many there are.
    next: usize,
    filled: usize,
}

impl<const N: usize> Ring<N> {
    fn new() -> Self {
        Self {
            numbers: [0.0; N],
            next: 0,
            filled: 0,
        }
    }

    fn push(&mut self, number: f32) {
        self.numbers[self.next] = number;
        self.next = (self.next + 1) % N;
        self.filled = (self.filled + 1).min(N);
    }

    /// `count` of them, after the newest `skip`.
    fn some(&self, skip: usize, count: usize) -> impl Iterator<Item = f32> {
        (skip..skip + count).map(|back| self.numbers[(self.next + 2 * N - 1 - back) % N])
    }

    /// Mean power of speech in them without the pauses, or nothing if they are not all there.
    fn mean(&self, skip: usize, count: usize) -> Option<f32> {
        if self.filled < skip + count {
            return None;
        }
        let all = self.some(skip, count).sum::<f32>() / count as f32;
        let loud = self.some(skip, count).filter(|power| power * PAUSE > all);
        let (sum, count) = loud.fold((0.0, 0), |(sum, count), power| (sum + power, count + 1));
        Some(sum / count.max(1) as f32)
    }

    /// Speech goes up and down with every syllable. A fan does not, and a held tone neither.
    fn varies(&self) -> bool {
        if self.filled < SOME {
            return false;
        }
        let count = self.filled as f32;
        let mean = self.some(0, self.filled).sum::<f32>() / count;
        let away = self
            .some(0, self.filled)
            .map(|level| (level - mean).powi(2));
        away.sum::<f32>() / count > VARIES * VARIES
    }
}

/// A deliberate fault: every frame gets the gain that it needs by itself, as in the first Brmble.
#[cfg(feature = "faults")]
fn gain_per_frame(frame: &mut [f32; FRAME_SAMPLES]) {
    let power = frame.iter().map(|sample| sample * sample).sum::<f32>() / FRAME_SAMPLES as f32;
    let gain = (0.046 / power.sqrt().max(1e-9)).clamp(1.0, 4.0);
    for sample in frame {
        *sample = (*sample * gain).clamp(-1.0, 1.0);
    }
}

const _: () = assert!(
    SAMPLE_RATE as usize == 100 * FRAME_SAMPLES,
    "the speeds are per 10 ms"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guard_is_as_fast_as_the_text_says() {
        // 20 dB in 20 ms and in 1 ms, and per second 20 dB and 60 dB back.
        let rows = [
            (BEFORE, 960, -20.0),
            (LATE, 48, -20.0),
            (AFTER, 48_000, 20.0),
            (OFF, 48_000, 60.0),
        ];
        let change =
            |factor: f32, samples: u32| f64::from(factor).log10() * 20.0 * f64::from(samples);
        for (factor, samples, wanted) in rows {
            let change = change(factor, samples);
            assert!((change - wanted).abs() < 0.2, "{factor}: {change}");
        }
        assert!(change(LATE, 48) >= -20.0, "at most");
    }
}
