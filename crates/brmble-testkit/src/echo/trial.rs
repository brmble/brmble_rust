//! Which pieces a canceller gets, and the numbers of all of them.

use super::measure::{
    DELAYS, NEAR_TO_ECHO, Number, Row, after_a_jump, game_left, with_a_headset, with_a_room,
};
use super::mumble::{self, Version};
use super::piece::{ECHO, Far, Piece, ms};
use super::room::Room;
use super::{Fault, Parts};

/// Which rooms, and which sentences of each speaker.
#[derive(Debug, Clone, Copy)]
pub struct Set {
    pub rooms: &'static [u64],
    pub delays: &'static [usize],
    /// The seed of the game sound of the first speaker.
    pub games: u64,
    pub far_from: usize,
    pub near_from: usize,
}

/// Settings are only chosen on these.
pub const CHOOSING: Set = Set {
    rooms: &[1, 2, 3, 4, 5, 6],
    delays: &DELAYS,
    games: 1,
    far_from: 0,
    near_from: 15,
};

/// Opened once, with everything fixed. Nothing in this crate runs it yet.
pub const VERDICT: Set = Set {
    rooms: &[101, 102, 103, 104, 105, 106],
    delays: &DELAYS,
    games: 101,
    far_from: 30,
    near_from: 45,
};

/// The sentences of one speaker, 48 kHz.
pub type Speaker = Vec<Vec<f32>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// No canceller.
    Nothing,
    Mumble(Version),
    /// The version that decides, with a fault. It has to fail the row of that fault. In row 8 it is no
    /// canceller, with a fault.
    Faulty(Fault),
}

impl Who {
    pub fn name(self) -> String {
        match self {
            Self::Nothing => "Nothing".to_owned(),
            Self::Mumble(version) => format!("{version:?}"),
            Self::Faulty(fault) => format!("{fault:?}"),
        }
    }

    pub fn run(self, piece: &Piece) -> Parts {
        match self {
            Self::Nothing => Parts::untouched(piece),
            Self::Mumble(version) => mumble::run(piece, version, None),
            Self::Faulty(fault @ (Fault::Leaks | Fault::CutsTreble)) => {
                Parts::spoiled(piece, fault)
            }
            Self::Faulty(fault) => mumble::run(piece, Version::Decides, Some(fault)),
        }
    }

    /// If it is needed for this row. A fault only is for its own.
    fn wants(self, row: usize) -> bool {
        match self {
            Self::Nothing | Self::Mumble(_) => true,
            Self::Faulty(fault) => fault.rows().contains(&row),
        }
    }
}

impl Set {
    /// Every number of one speaker, who is far away with a room and near with a headset. `keep` gets row 8
    /// without the noise of the microphone, for ViSQOL.
    pub fn numbers(
        &self,
        who: Who,
        speakers: &[Speaker],
        speaker: usize,
        mut keep: impl FnMut(&Piece, &Parts),
    ) -> Vec<Number> {
        let mut numbers = Vec::new();
        let mut add = |place: u64, fits: bool, found: Vec<(Row, f64)>| {
            numbers.extend(found.into_iter().map(|(row, value)| Number {
                row,
                speaker,
                place,
                value: fits.then_some(value),
            }));
        };
        let other = (speaker + speakers.len() / 2) % speakers.len();
        let near = &speakers[other][self.near_from..];
        let with_near = (3..=6).any(|row| who.wants(row));
        let with_echo = with_near || who.wants(1) || who.wants(2);
        for &room in self.rooms {
            if !with_echo && !who.wants(7) {
                break;
            }
            let far = Far::new(&speakers[speaker][self.far_from..], &Room::new(room));
            let seed = 1000 * room + speaker as u64;
            for &delay in self.delays.iter().filter(|_| with_echo) {
                for to_echo in NEAR_TO_ECHO {
                    // Rows 1 and 2 are in the piece with both equally loud.
                    if !with_near && to_echo != 0 {
                        continue;
                    }
                    let level = ECHO - f64::from(to_echo);
                    let piece = far.talks_with(near, ms(delay), level, seed);
                    let parts = who.run(&piece);
                    add(
                        room,
                        parts.fit(&piece),
                        with_a_room(&piece, &parts, delay, to_echo),
                    );
                }
            }
            for up in [true, false].into_iter().filter(|_| who.wants(7)) {
                let (before, after) = if up { (20, 80) } else { (80, 20) };
                let piece = far.jumps(ms(before), ms(after), seed);
                let parts = who.run(&piece);
                add(
                    room,
                    parts.fit(&piece),
                    vec![after_a_jump(&piece, &parts, up)],
                );
            }
        }
        let game = self.games + speaker as u64;
        let seed = 1000 * game + speaker as u64;
        if who.wants(8) {
            let near = &speakers[speaker][self.near_from..];
            let piece = Piece::headset(Some(near), game, seed);
            let parts = who.run(&piece);
            add(0, parts.fit(&piece), with_a_headset(&piece, &parts));
            let piece = piece.without_noise();
            keep(&piece, &who.run(&piece));
        }
        if who.wants(9) {
            let piece = Piece::headset(None, game, seed);
            let parts = who.run(&piece);
            add(0, parts.fit(&piece), vec![game_left(&piece, &parts)]);
        }
        numbers
    }
}
