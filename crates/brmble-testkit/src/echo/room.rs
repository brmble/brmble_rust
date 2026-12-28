//! Rooms by the image method: every way of the sound along the walls comes from its own mirrored loudspeaker.
//! After Allen and Berkley, "Image method for efficiently simulating small-room acoustics", 1979.

use std::f64::consts::{PI, TAU};

use super::RATE;
use super::sound::Draws;

/// Metres per second.
const SPEED: f64 = 343.0;
/// Samples of the windowed sinc to each side.
const SIDE: usize = 32;
/// What each wall takes of the treble: `y = 0.88 x + 0.12 y'`.
const DULL: f32 = 0.12;

#[derive(Debug, Clone, PartialEq)]
pub struct Room {
    pub size: [f64; 3],
    /// Until the sound is 60 dB weaker, in seconds.
    pub time: f64,
    /// How much of the sound comes back from each wall: length, width and height, the one at 0 first.
    walls: [[f64; 2]; 3],
    pub microphone: [f64; 3],
    pub loudspeaker: [f64; 3],
}

impl Room {
    /// The room of this seed. The order of the draws is part of the rule.
    pub fn new(seed: u64) -> Self {
        let ranges = match (seed - 1) % 3 {
            0 => [(2.5, 3.5), (2.5, 4.0), (2.3, 2.6), (0.25, 0.35)],
            1 => [(4.0, 5.0), (3.5, 5.0), (2.4, 2.7), (0.35, 0.5)],
            _ => [(6.0, 8.0), (5.0, 7.0), (2.6, 3.2), (0.5, 0.8)],
        };
        let mut draws = Draws::new(seed);
        let [length, width, height, time] = ranges.map(|(low, high)| draws.between(low, high));
        let volume = length * width * height;
        let surface = 2.0 * (length * width + length * height + width * height);
        let absorbed = 1.0 - (-0.161 * volume / (surface * time)).exp();
        let walls = [[(); 2]; 3].map(|pair| {
            pair.map(|()| (1.0 - (absorbed * draws.between(0.8, 1.2)).min(0.98)).sqrt())
        });
        let microphone = [
            draws.between(0.8, length - 0.8),
            draws.between(0.8, width - 0.8),
            draws.between(0.7, 1.1),
        ];
        let loudspeaker = loop {
            let away = draws.between(0.3, 1.2);
            let direction = TAU * draws.unit();
            let height = draws.between(0.7, 1.2);
            let x = microphone[0] + away * direction.cos();
            let y = microphone[1] + away * direction.sin();
            if (0.2..=length - 0.2).contains(&x) && (0.2..=width - 0.2).contains(&y) {
                break [x, y, height];
            }
        };
        Self {
            size: [length, width, height],
            time,
            walls,
            microphone,
            loudspeaker,
        }
    }

    /// The answer of the room to one click. The middle of the direct sound is at [`Room::DIRECT`].
    pub fn answer(&self) -> Vec<f32> {
        let length = Self::DIRECT + (self.time * RATE as f64) as usize;
        let direct = distance(self.loudspeaker, self.microphone);
        // The images of one axis: how far, how often on a wall, and what is left of it.
        let reach = direct + self.time * SPEED;
        let axes: [Vec<(f64, usize, f64)>; 3] = std::array::from_fn(|axis| {
            let (size, [near, far]) = (self.size[axis], self.walls[axis]);
            let count = (reach / (2.0 * size)).ceil() as i32 + 1;
            let mut images = Vec::new();
            for n in -count..=count {
                for mirrored in [0, 1] {
                    let place = f64::from(1 - 2 * mirrored) * self.loudspeaker[axis];
                    let way = place + 2.0 * f64::from(n) * size - self.microphone[axis];
                    let (on_near, on_far) = ((n - mirrored).unsigned_abs(), n.unsigned_abs());
                    let left = near.powi(on_near as i32) * far.powi(on_far as i32);
                    images.push((way * way, (on_near + on_far) as usize, left));
                }
            }
            images
        });
        // By how often it was on a wall, because each time takes some treble.
        let mut by_touches: Vec<Vec<f32>> = Vec::new();
        for (x, one, left_x) in &axes[0] {
            for (y, two, left_y) in &axes[1] {
                if x + y > reach * reach {
                    continue;
                }
                for (z, three, left_z) in &axes[2] {
                    let way = (x + y + z).sqrt();
                    if way > reach {
                        continue;
                    }
                    let place = Self::DIRECT as f64 + (way - direct) / SPEED * RATE as f64;
                    let touches = one + two + three;
                    if by_touches.len() <= touches {
                        by_touches.resize(touches + 1, vec![0.0; length]);
                    }
                    put(
                        &mut by_touches[touches],
                        place,
                        left_x * left_y * left_z / (4.0 * PI * way),
                    );
                }
            }
        }
        let mut answer = vec![0.0f32; length];
        for touches in by_touches.iter().rev() {
            let mut last = 0.0f32;
            for (sum, new) in answer.iter_mut().zip(touches) {
                last = (1.0 - DULL) * *sum + DULL * last;
                *sum = last + new;
            }
        }
        answer
    }

    pub const DIRECT: usize = SIDE;
}

/// A sound at a place between two samples, with the same sinc as the clicks of a room.
pub(super) fn between(sound: &[f32], place: f64) -> f32 {
    let middle = place.floor() as isize;
    let near = middle + 1 - SIDE as isize..=middle + SIDE as isize;
    let sum = near.filter_map(|n| {
        let x = sound.get(usize::try_from(n).ok()?)?;
        Some(f64::from(*x) * click(n as f64 - place))
    });
    sum.sum::<f64>() as f32
}

fn distance(one: [f64; 3], two: [f64; 3]) -> f64 {
    let squares = one.iter().zip(two).map(|(one, two)| (one - two).powi(2));
    squares.sum::<f64>().sqrt()
}

/// A click with nothing above half the sample rate, so far from its middle.
fn click(off: f64) -> f64 {
    let sinc = if off.abs() < 1e-9 {
        1.0
    } else {
        (PI * off).sin() / (PI * off)
    };
    sinc * (0.5 + 0.5 * (PI * off / SIDE as f64).cos())
}

/// Adds a click between two samples. What goes past the end is cut off.
fn put(sound: &mut [f32], place: f64, loud: f64) {
    let first = place.floor() as usize + 1 - SIDE;
    for (n, x) in sound[first..].iter_mut().take(2 * SIDE).enumerate() {
        let off = (first + n) as f64 - place;
        *x += (loud * click(off)) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::super::sound::band;
    use super::*;

    #[test]
    fn a_sound_between_two_samples_is_on_the_same_wave() {
        let wave = |place: f64| (place * 0.3).sin();
        let sound: Vec<f32> = (0..1_000).map(|n| wave(f64::from(n)) as f32).collect();
        for place in [100.0, 200.25, 300.5, 400.875] {
            let off = f64::from(between(&sound, place)) - wave(place);
            assert!(off.abs() < 1e-3, "{off} at {place}");
        }
        // Past the end there is nothing.
        assert_eq!(between(&sound, 2_000.0), 0.0);
    }

    fn energy(sound: &[f32]) -> f64 {
        sound.iter().map(|x| f64::from(*x).powi(2)).sum()
    }

    #[test]
    fn a_seed_always_gives_the_same_room_and_its_size() {
        for seed in 1..=12 {
            let room = Room::new(seed);
            assert_eq!(room, Room::new(seed));
            let small = room.size[0] < 3.6;
            assert_eq!(small, (seed - 1) % 3 == 0, "{room:?}");
            for axis in 0..2 {
                assert!((0.8..=room.size[axis] - 0.8).contains(&room.microphone[axis]));
            }
            assert!((0.3..1.4).contains(&distance(room.microphone, room.loudspeaker)));
        }
        assert_ne!(Room::new(1), Room::new(4));
    }

    #[test]
    fn the_direct_sound_is_first_and_the_rest_fades_as_fast_as_it_should() {
        for seed in [1, 2] {
            let room = Room::new(seed);
            let answer = room.answer();
            let direct = 1.0 / (4.0 * PI * distance(room.microphone, room.loudspeaker));
            let loudest = answer[..Room::DIRECT + 3]
                .iter()
                .fold(0.0f32, |most, x| most.max(x.abs()));
            assert!(
                (f64::from(loudest) / direct - 1.0).abs() < 0.05,
                "{loudest} {direct}"
            );
            assert!(energy(&answer[..Room::DIRECT - 8]) < 1e-4 * energy(&answer));
            // Only what the loudspeaker plays: below that the clicks of this method, which all go up, pile up.
            let answer = band(&answer, 150.0, 24_000.0);
            // Schroeder: what is still to come, at a fifth and at three fifths of the time.
            let at = |part: f64| energy(&answer[(part * answer.len() as f64) as usize..]);
            let fell = 10.0 * (at(0.2) / at(0.6)).log10();
            assert!(
                (16.0..34.0).contains(&fell),
                "room {seed}: {fell} dB in place of about 24"
            );
        }
    }
}
