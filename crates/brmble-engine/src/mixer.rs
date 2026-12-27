//! Volume and mute.
//!
//! The sum of all talkers is made in `f32` and may go beyond full scale without harm. Only
//! [`crate::limiter`] brings it back.

/// Talkers whose level differs from the default, at most.
const PLACES: usize = 1024;

/// How loud somebody is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    /// 1 is unchanged, 0 is silent. At most [`Level::MAX`].
    pub volume: f32,
    pub muted: bool,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

impl Level {
    /// 30 dB, the most that official Mumble can add to one user.
    pub const MAX: f32 = 31.7;
    /// So many talkers can have another level than the usual one.
    pub const MAX_CHOSEN: usize = PLACES;

    pub(crate) fn factor(self) -> f32 {
        if self.muted {
            0.0
        } else {
            Self::limit(self.volume)
        }
    }

    /// The volume that is used for this number.
    pub fn limit(volume: f32) -> f32 {
        if volume.is_nan() {
            0.0
        } else {
            volume.clamp(0.0, Self::MAX)
        }
    }
}

/// More talkers have their own level than can be remembered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyLevels;

impl std::fmt::Display for TooManyLevels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("too many talkers with their own volume")
    }
}

impl std::error::Error for TooManyLevels {}

/// The levels that somebody chose, in fixed memory.
pub(crate) struct Levels {
    chosen: Box<[(u32, Level); PLACES]>,
    count: usize,
}

impl Levels {
    pub(crate) fn new() -> Self {
        Self {
            chosen: Box::new([(0, Level::default()); PLACES]),
            count: 0,
        }
    }

    pub(crate) fn forget(&mut self) {
        self.count = 0;
    }

    pub(crate) fn get(&self, talker: u32) -> Level {
        let place = self.place(talker);
        place.map_or(Level::default(), |place| self.chosen[place].1)
    }

    pub(crate) fn set(&mut self, talker: u32, level: Level) -> Result<(), TooManyLevels> {
        match self.place(talker) {
            Some(place) if level == Level::default() => {
                self.count -= 1;
                self.chosen[place] = self.chosen[self.count];
            }
            Some(place) => self.chosen[place].1 = level,
            None if level == Level::default() => {}
            None => {
                *self.chosen.get_mut(self.count).ok_or(TooManyLevels)? = (talker, level);
                self.count += 1;
            }
        }
        Ok(())
    }

    fn place(&self, talker: u32) -> Option<usize> {
        let chosen = &self.chosen[..self.count];
        chosen.iter().position(|(other, _)| *other == talker)
    }
}

/// A factor that moves to a new value without a click, in about 10 ms.
#[derive(Clone, Copy)]
pub(crate) struct Smooth {
    now: f32,
    goal: f32,
    /// Something was heard with it just now. Without that a change makes no click, so it counts at once.
    heard: bool,
}

impl Smooth {
    pub(crate) fn new(value: f32) -> Self {
        Self {
            now: value,
            goal: value,
            heard: false,
        }
    }

    pub(crate) fn goal(&self) -> f32 {
        self.goal
    }

    pub(crate) fn aim(&mut self, goal: f32) {
        self.goal = goal;
        if !self.heard {
            self.now = goal;
        }
    }

    /// Whether anything was heard in the part that was just made.
    pub(crate) fn hear(&mut self, heard: bool) {
        self.heard = heard;
    }

    pub(crate) fn next(&mut self) -> f32 {
        self.now += (self.goal - self.now) * (1.0 / 150.0);
        if (self.goal - self.now).abs() < 1e-5 {
            self.now = self.goal;
        }
        self.now
    }

    /// Multiplies `voice` by this factor.
    pub(crate) fn scale(&mut self, voice: &mut [f32]) {
        if self.now == self.goal {
            let factor = self.now;
            for sample in voice {
                *sample *= factor;
            }
        } else {
            for sample in voice {
                *sample *= self.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(volume: f32) -> Level {
        Level {
            volume,
            muted: false,
        }
    }

    #[test]
    fn levels_are_remembered_until_they_are_normal_again() {
        let mut levels = Levels::new();
        levels.set(7, level(0.5)).unwrap();
        levels.set(8, level(2.0)).unwrap();
        levels.set(7, Level::default()).unwrap();
        assert_eq!(levels.get(7), Level::default());
        assert_eq!(levels.get(8), level(2.0));
        assert_eq!(levels.count, 1);
        for talker in 100..100 + PLACES as u32 - 1 {
            levels.set(talker, level(0.1)).unwrap();
        }
        assert_eq!(levels.set(5, level(0.1)), Err(TooManyLevels));
        assert_eq!(levels.set(5, Level::default()), Ok(()));
        assert_eq!(levels.set(8, level(3.0)), Ok(()));
        levels.forget();
        assert_eq!(levels.get(8), Level::default());
    }

    #[test]
    fn impossible_volumes_are_made_possible() {
        for (volume, factor) in [(f32::NAN, 0.0), (-1.0, 0.0), (f32::INFINITY, Level::MAX)] {
            assert_eq!(level(volume).factor(), factor);
        }
        let muted = Level {
            volume: 2.0,
            muted: true,
        };
        assert_eq!(muted.factor(), 0.0);
    }

    #[test]
    fn a_change_of_volume_is_smooth_and_complete() {
        let mut factor = Smooth::new(1.0);
        factor.hear(true);
        factor.aim(0.0);
        let mut voice = [1.0; 4800];
        factor.scale(&mut voice);
        assert!(voice.windows(2).all(|w| (w[0] - w[1]).abs() < 0.01));
        assert!(voice[960] < 0.01);
        assert_eq!(voice[4799], 0.0);
    }
}
