//! What the detector of the microphone said, to say it again in another run. Only for tests.
//!
//! The detector hears everything, also what may not leave. So other forbidden sound can move a start, an end or a cut,
//! and then nobody can say whether a packet is another one by that or by a leak. A run that gets what the detector said
//! in the first one decides the same, whatever it hears. Then every other sample is a leak.
//!
//! One decision comes from the sound that waits to be sent: how much of it is cut out when catching up. It may leave at
//! that moment, but it can be forbidden before it does. So a run can also get the cuts of the first one.

use super::detector::Heard;

/// All that the engine knows from the microphone about one frame, apart from the sound itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Said {
    pub heard: Heard,
    /// Power of the frame, and of the noise in it.
    pub power: f32,
    pub noise: f32,
}

/// What the detector said, frame by frame, and how much each cut took out.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Notes {
    said: Vec<Said>,
    cuts: Vec<usize>,
}

#[derive(Debug, Default)]
pub(super) enum Ears {
    /// The detector counts, and nobody writes it down.
    #[default]
    Own,
    Noted(Notes),
    /// These count. So many were used of what the detector said, and of the cuts if those count too.
    Given(Notes, usize, Option<usize>),
}

impl Ears {
    /// What counts for this frame, if the detector says this.
    pub(super) fn hear(&mut self, said: Said) -> Said {
        match self {
            Self::Own => said,
            Self::Noted(notes) => {
                notes.said.push(said);
                said
            }
            Self::Given(notes, used, _) => {
                *used += 1;
                // With the same blocks there are as many frames.
                *notes
                    .said
                    .get(*used - 1)
                    .expect("a frame more than was noted")
            }
        }
    }

    /// How much the next cut has to take out, if that is given. If there were no more, nothing.
    pub(super) fn cut(&mut self) -> Option<usize> {
        let Self::Given(notes, _, Some(used)) = self else {
            return None;
        };
        *used += 1;
        Some(notes.cuts.get(*used - 1).copied().unwrap_or(0))
    }

    pub(super) fn was_cut(&mut self, count: usize) {
        if let Self::Noted(notes) = self {
            notes.cuts.push(count);
        }
    }

    pub(super) fn into_notes(self) -> Notes {
        match self {
            Self::Own => Notes::default(),
            Self::Noted(notes) | Self::Given(notes, ..) => notes,
        }
    }
}
