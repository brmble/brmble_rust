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
/// The loudest that a microphone records, of full scale. What is louder is turned down to this.
const LOUDEST: f32 = 0.98;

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
        let mut piece = Self {
            reference,
            voice,
            near,
            echo,
        };
        piece.turn_down();
        piece
    }

    /// Makes everything at the microphone softer by the same factor, if it is louder than that can record.
    fn turn_down(&mut self) {
        let microphone = self.near.iter().zip(&self.echo);
        let peak = microphone
            .map(|(near, echo)| (near + echo).abs())
            .fold(0.0, f32::max);
        if peak > LOUDEST {
            let factor = LOUDEST / peak;
            for sound in [&mut self.voice, &mut self.near, &mut self.echo] {
                sound.iter_mut().for_each(|x| *x *= factor);
            }
        }
    }

    /// The same reference with its echo from a room, for a filter that is wrong afterwards.
    pub(super) fn in_a_room(&self) -> Self {
        let far = Far {
            reference: self.reference.clone(),
            echo: convolve(&loudspeaker(&self.reference), &Room::new(1).answer()),
        };
        let echo = far.echo(|_| ms(20), ECHO);
        let mut piece = Self {
            echo,
            reference: far.reference,
            voice: self.voice.clone(),
            near: self.near.clone(),
        };
        piece.turn_down();
        piece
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A piece whose microphone goes up to `peak`, with voice and echo of the same sign there.
    fn piece(peak: f32) -> Piece {
        let sound = |loud: f32| {
            let mut sound = vec![0.01; LENGTH];
            sound[MIDDLE] = loud;
            sound
        };
        Piece::new(sound(3.0), sound(peak * 0.25), sound(peak * 0.75), 1)
    }

    fn peak(piece: &Piece) -> f32 {
        let microphone = piece.near.iter().zip(&piece.echo);
        microphone
            .map(|(near, echo)| (near + echo).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn what_is_too_loud_for_a_microphone_is_turned_down_all_alike() {
        let (loud, soft) = (piece(1.9), piece(0.95));
        assert!((peak(&loud) - LOUDEST).abs() < 1e-6, "{}", peak(&loud));
        // Half of it is not too loud, and stays as it is.
        assert_eq!(soft.voice[MIDDLE], 0.95 * 0.25);
        assert_eq!(soft.echo[0], 0.01);
        // The three are as far from each other as they were, and the reference is not touched.
        let factor = loud.echo[0] / 0.01;
        assert!(factor < 0.6 && factor > 0.4, "{factor}");
        assert!((loud.voice[0] / 0.01 - factor).abs() < 1e-6);
        assert!((loud.voice[MIDDLE] / loud.echo[MIDDLE] - 1.0 / 3.0).abs() < 1e-6);
        let noise = |piece: &Piece| piece.near[5] - piece.voice[5];
        assert!((noise(&loud) / noise(&soft) - factor).abs() < 1e-3);
        assert_eq!(loud.reference, soft.reference);
        // Without the noise the factor stays, though the peak is another one.
        let voice = loud.voice.clone();
        let quiet = loud.without_noise();
        assert_eq!((&quiet.near, &quiet.voice), (&voice, &voice));
        assert_eq!(quiet.echo[0] / 0.01, factor);
    }
}
