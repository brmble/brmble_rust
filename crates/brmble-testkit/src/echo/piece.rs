//! What the canceller gets: the reference and the microphone, whose parts are known.

use super::RATE;
use super::room::{Room, between};
use super::sound::{convolve, game, loudspeaker, noise, set_level, talk};

pub const LENGTH: usize = 21 * RATE;
/// When the far voice begins, and the near voice of a headset.
pub const BEGIN: usize = RATE;
/// When the near voice begins or the delay jumps.
pub const MIDDLE: usize = 11 * RATE;

/// How loud the echo is in the rows without a near voice.
pub const ECHO: f64 = -30.0;
const REFERENCE: f64 = -20.0;
const VOICE: f64 = -30.0;

pub struct Piece {
    pub reference: Vec<f32>,
    /// The near voice alone.
    pub voice: Vec<f32>,
    /// With the noise of the microphone.
    pub near: Vec<f32>,
    pub echo: Vec<f32>,
}

/// What a far voice is at the microphone in one room, before the delay.
pub struct Far {
    reference: Vec<f32>,
    echo: Vec<f32>,
}

/// Samples of so many milliseconds.
pub fn ms(time: usize) -> usize {
    time * RATE / 1000
}

impl Far {
    pub fn new(sentences: &[Vec<f32>], room: &Room) -> Self {
        let mut reference = vec![0.0; BEGIN];
        reference.extend(talk(sentences, LENGTH - BEGIN));
        set_level(&mut reference, REFERENCE);
        let echo = convolve(&loudspeaker(&reference), &room.answer());
        Self { reference, echo }
    }

    /// The echo, first heard so many samples after the reference.
    fn echo(&self, delay: impl Fn(usize) -> usize, level: f64) -> Vec<f32> {
        let at = |n: usize| (n + Room::DIRECT).checked_sub(delay(n));
        let echo = (0..LENGTH).map(|n| at(n).map_or(0.0, |n| self.echo[n]));
        let mut echo: Vec<f32> = echo.collect();
        set_level(&mut echo, level);
        echo
    }

    /// Rows 1 to 6: the far voice, and later the near one too.
    pub fn talks_with(&self, near: &[Vec<f32>], delay: usize, level: f64, seed: u64) -> Piece {
        let mut voice = vec![0.0; MIDDLE];
        voice.extend(talk(near, LENGTH - MIDDLE));
        set_level(&mut voice, VOICE);
        Piece::new(
            self.reference.clone(),
            voice,
            self.echo(|_| delay, level),
            seed,
        )
    }

    /// Row 7: the far voice alone, and the delay jumps.
    pub fn jumps(&self, before: usize, after: usize, seed: u64) -> Piece {
        let delay = |n| if n < MIDDLE { before } else { after };
        let echo = self.echo(delay, ECHO);
        Piece::new(self.reference.clone(), vec![0.0; LENGTH], echo, seed)
    }

    /// Shown: the far voice alone, and in the middle the echo comes from another room.
    pub fn moves(&self, other: &Self, delay: usize, seed: u64) -> Piece {
        let mut echo = self.echo(|_| delay, ECHO);
        echo[MIDDLE..].copy_from_slice(&other.echo(|_| delay, ECHO)[MIDDLE..]);
        Piece::new(self.reference.clone(), vec![0.0; LENGTH], echo, seed)
    }
}

impl Piece {
    fn new(reference: Vec<f32>, voice: Vec<f32>, echo: Vec<f32>, seed: u64) -> Self {
        let noise = noise(seed, LENGTH);
        let near = voice
            .iter()
            .zip(&noise)
            .map(|(voice, noise)| voice + noise)
            .collect();
        Self {
            reference,
            voice,
            near,
            echo,
        }
    }

    /// The same reference with its echo from a room, for a filter that is wrong afterwards.
    pub(super) fn in_a_room(&self) -> Self {
        let far = Far {
            reference: self.reference.clone(),
            echo: convolve(&loudspeaker(&self.reference), &Room::new(1).answer()),
        };
        let echo = far.echo(|_| ms(20), ECHO);
        Self {
            echo,
            reference: far.reference,
            voice: self.voice.clone(),
            near: self.near.clone(),
        }
    }

    /// Rows 8 and 9: a game in the headset, and no echo. Without `near` nobody talks.
    pub fn headset(near: Option<&[Vec<f32>]>, game_seed: u64, seed: u64) -> Self {
        let mut voice = vec![0.0; LENGTH];
        if let Some(near) = near {
            voice[BEGIN..].copy_from_slice(&talk(near, LENGTH - BEGIN));
            set_level(&mut voice, VOICE);
        }
        Self::new(game(game_seed, LENGTH), voice, vec![0.0; LENGTH], seed)
    }

    /// Shown: the clock of the reference is faster by so many millionths, so the echo comes later and later.
    pub fn with_a_fast_reference(self, millionths: u32) -> Self {
        let step = 1.0 + f64::from(millionths) * 1e-6;
        let reference =
            (0..self.reference.len()).map(|n| between(&self.reference, n as f64 * step));
        Self {
            reference: reference.collect(),
            ..self
        }
    }

    /// Shown: only one of eight channels has the sound, and both cancellers get the mean of all eight.
    pub fn with_one_of_eight_channels(mut self) -> Self {
        self.reference.iter_mut().for_each(|x| *x /= 8.0);
        self
    }

    /// The same without the noise of the microphone, for ViSQOL in row 8.
    pub fn without_noise(self) -> Self {
        Self {
            near: self.voice.clone(),
            ..self
        }
    }
}
