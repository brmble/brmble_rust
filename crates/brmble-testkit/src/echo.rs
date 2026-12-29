//! Echo cancellation beside that of official Mumble, on rooms that are made. For the choice of milestone 6.
//!
//! `echo/rule.md` in this crate has the rule, written before any number: what counts as Mumble, the rooms, and
//! what each row of [`measure::Row`] measures. `examples/echo.rs` runs it on real speech.

pub mod measure;
pub mod mumble;
pub mod ours;
pub mod piece;
pub mod room;
pub mod sound;
pub mod trial;

/// 10 ms.
pub const BLOCK: usize = 480;
pub const RATE: usize = 48_000;

/// What a canceller made of a piece. Everything lies on the sound that went in: the delay is taken out.
pub struct Parts {
    /// What came out: what the others hear, without automatic gain.
    pub heard: Vec<f32>,
    /// The near voice and the noise of the microphone in it.
    pub near: Vec<f32>,
    /// What is left of the echo in it. Without echo, all that comes from the reference.
    pub echo: Vec<f32>,
    /// The mean power by which the decisions that were used on the parts are not those of the run, as far as the
    /// canceller can tell. See [`Parts::fit`].
    pub error: f64,
}

impl Parts {
    /// Without any canceller. This has to pass rows 8 and 9, and no other row about echo.
    pub fn untouched(piece: &piece::Piece) -> Self {
        let (near, echo) = (piece.near.clone(), piece.echo.clone());
        let heard = near
            .iter()
            .zip(&echo)
            .map(|(near, echo)| near + echo)
            .collect();
        Self {
            heard,
            near,
            echo,
            error: 0.0,
        }
    }

    /// The same with [`Fault::Leaks`] or [`Fault::CutsTreble`]. They are not planted in the chain of Mumble,
    /// because that does not pass row 8 by itself.
    fn spoiled(piece: &piece::Piece, fault: Fault) -> Self {
        let mut parts = Self::untouched(piece);
        if fault == Fault::Leaks {
            let leak = 10f32.powf(-30.0 / 20.0);
            let leaks = piece.reference.iter().map(|x| leak * x);
            parts
                .echo
                .iter_mut()
                .zip(leaks)
                .for_each(|(x, leak)| *x += leak);
        } else {
            for part in [&mut parts.near, &mut parts.echo] {
                *part = sound::band(part, 0.0, 16_000.0);
            }
        }
        let all = parts.near.iter().zip(&parts.echo);
        parts.heard = all.map(|(near, echo)| near + echo).collect();
        parts
    }

    /// Whether both parts, added up, are what came out: with an error at least 60 dB below the microphone, or
    /// below -90 dBFS.
    pub fn fit(&self, piece: &piece::Piece) -> bool {
        let microphone = piece.near.iter().zip(&piece.echo);
        let power = microphone.map(|(near, echo)| f64::from(near + echo).powi(2));
        let mean = power.sum::<f64>() / piece.near.len() as f64;
        let sum = self
            .near
            .iter()
            .zip(&self.echo)
            .map(|(near, echo)| near + echo);
        let wrong = sum
            .zip(&self.heard)
            .map(|(sum, heard)| f64::from(sum - heard).powi(2));
        let wrong = wrong.sum::<f64>() / piece.near.len() as f64;
        // Also not if one of them is not a number.
        wrong + self.error <= (mean * 1e-6).max(1e-9)
    }
}

/// Deliberate faults of a canceller. Each has to fail its row, but for what is said at the second one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Row 1, only in our own canceller: the filter learns nothing before the end of the 2 s that this row looks at.
    LearnsNothing,
    /// Row 1 as well: only a quarter of what it learns counts. Ours passes the row with it, so there it is only shown.
    LearnsSlower,
    /// Row 2: the filter is fixed 5 s after the far voice began, and from then on the reference comes 10 ms late.
    LateReference,
    /// Rows 3, 4 and 5: every gain counts twice, in dB.
    SuppressesTwice,
    /// Row 6: learns at full speed while both talk.
    LearnsFromNear,
    /// Row 7: learns nothing more after the delay jumped.
    KeepsOldDelay,
    /// Row 8: the reference gets into the voice, 30 dB weaker.
    Leaks,
    /// Row 8: nothing above 16 kHz is left.
    CutsTreble,
    /// Row 9: a filter from a room, which stays.
    WrongFilter,
}

impl Fault {
    /// All but the one that is only planted in ours.
    pub const ALL: [Self; 8] = [
        Self::LearnsSlower,
        Self::LateReference,
        Self::SuppressesTwice,
        Self::LearnsFromNear,
        Self::KeepsOldDelay,
        Self::Leaks,
        Self::CutsTreble,
        Self::WrongFilter,
    ];
}

impl Fault {
    /// The rows that it has to fail.
    pub fn rows(self) -> &'static [usize] {
        match self {
            Self::LearnsNothing | Self::LearnsSlower => &[1],
            Self::LateReference => &[2],
            Self::SuppressesTwice => &[3, 4, 5],
            Self::LearnsFromNear => &[6],
            Self::KeepsOldDelay => &[7],
            Self::Leaks | Self::CutsTreble => &[8],
            Self::WrongFilter => &[9],
        }
    }
}

/// Never less than -300 dB. What is not a number stays so: `max` would make it the softest sound there is.
fn db(power: f64) -> f64 {
    if power.is_nan() {
        return power;
    }
    10.0 * power.max(1e-30).log10()
}
