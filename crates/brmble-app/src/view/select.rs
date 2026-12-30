//! What the user selects in the chat, to copy it. GPUI has no text that can be selected: it lays the text out and says
//! which letter is under the mouse, and the rest is here.
//!
//! A selection belongs to the messages and not to their place on the screen, so it stays with its text while others
//! come in above or below it.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Pixels, Point, TextLayout};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::chat::{self, Line, What};

/// What one click takes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Grain {
    #[default]
    Letter,
    Word,
    Message,
}

impl Grain {
    pub fn of(clicks: usize) -> Self {
        match clicks {
            0 | 1 => Self::Letter,
            2 => Self::Word,
            _ => Self::Message,
        }
    }

    /// The piece of this text that `at` is in.
    fn around(self, text: &str, at: usize) -> Range<usize> {
        match self {
            Self::Letter => {
                let at = border(text, at);
                at..at
            }
            Self::Word => {
                let mut words = text.split_word_bound_indices();
                let is_it =
                    |(start, word): &(usize, &str)| (*start..start + word.len()).contains(&at);
                let word = words
                    .find(is_it)
                    .or_else(|| text.split_word_bound_indices().next_back());
                word.map_or(0..0, |(start, word)| start..start + word.len())
            }
            Self::Message => 0..text.len(),
        }
    }
}

/// The start of the letter that this place is in, or the end of the text.
fn border(text: &str, at: usize) -> usize {
    if at >= text.len() {
        return text.len();
    }
    let mut starts = text.grapheme_indices(true).map(|(start, _)| start);
    starts.rfind(|start| *start <= at).unwrap_or(0)
}

/// What somebody wrote, as it is on the screen. `None` for a line that nobody wrote.
pub fn written(line: &Line) -> Option<&str> {
    match &line.what {
        What::Theirs { text, .. } => Some(chat::shown(text)),
        What::Ours { text, .. } => Some(text),
        What::Away | What::Missed(_) | What::Deleted { .. } => None,
    }
}

#[derive(Clone)]
struct End {
    line: Arc<Line>,
    piece: Range<usize>,
}

/// What is selected, in the order of the screen: from a place in one row up to a place in another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marked {
    pub first: (usize, usize),
    pub last: (usize, usize),
}

impl Marked {
    /// The part of the text in this row.
    pub fn part(&self, row: usize, text: &str) -> Range<usize> {
        if row < self.first.0 || row > self.last.0 {
            return 0..0;
        }
        let start = if row == self.first.0 { self.first.1 } else { 0 };
        let end = if row == self.last.0 {
            self.last.1
        } else {
            text.len()
        };
        start..end
    }
}

#[derive(Default)]
pub struct Selection {
    /// What the first click took, and what is under the mouse now.
    ends: Option<(End, End)>,
    grain: Grain,
    /// The button of the mouse is down.
    pub drags: bool,
}

impl Selection {
    pub fn begin(&mut self, line: &Arc<Line>, at: usize, grain: Grain) {
        let Some(text) = written(line) else { return };
        let end = End {
            line: line.clone(),
            piece: grain.around(text, at),
        };
        self.ends = Some((end.clone(), end));
        self.grain = grain;
    }

    pub fn extend(&mut self, line: &Arc<Line>, at: usize) {
        let grain = self.grain;
        if let (Some((_, to)), Some(text)) = (&mut self.ends, written(line)) {
            *to = End {
                line: line.clone(),
                piece: grain.around(text, at),
            };
        }
    }

    pub fn all<'a>(&mut self, lines: impl DoubleEndedIterator<Item = &'a Arc<Line>>) {
        let mut lines = lines.filter_map(|line| {
            let piece = 0..written(line)?.len();
            let line = line.clone();
            Some(End { line, piece })
        });
        let first = lines.next();
        let last = lines.next_back().or_else(|| first.clone());
        self.ends = first.zip(last);
        self.grain = Grain::Message;
    }

    pub fn clear(&mut self) {
        self.ends = None;
        self.drags = false;
    }

    pub fn grain(&self) -> Grain {
        self.grain
    }

    /// Whether there is a start for one that somebody makes longer.
    pub fn has_start(&self) -> bool {
        self.ends.is_some()
    }

    /// `None` if nothing is selected, or if one of its ends is not there any more or says something else now. `row` is
    /// the place of a line on the screen.
    pub fn marked(&self, row: impl Fn(u64) -> Option<(usize, Arc<Line>)>) -> Option<Marked> {
        let (from, to) = self.ends.as_ref()?;
        let place = |end: &End| {
            let (row, line) = row(end.line.number)?;
            (written(&line) == written(&end.line)).then(|| (row, end.piece.clone()))
        };
        let ((one, from), (other, to)) = (place(from)?, place(to)?);
        let (first, last) = match one.cmp(&other) {
            std::cmp::Ordering::Less => (from.start, to.end),
            std::cmp::Ordering::Greater => (to.start, from.end),
            std::cmp::Ordering::Equal => (from.start.min(to.start), from.end.max(to.end)),
        };
        let marked = Marked {
            first: (one.min(other), first),
            last: (one.max(other), last),
        };
        (marked.first != marked.last).then_some(marked)
    }
}

/// The texts of the last picture, by the number of their line.
#[derive(Clone, Default)]
pub struct Drawn(Rc<RefCell<Vec<(u64, TextLayout)>>>);

impl Drawn {
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// Only after GPUI gave it a place.
    pub fn add(&self, line: u64, layout: TextLayout) {
        self.0.borrow_mut().push((line, layout));
    }

    /// The middle of a letter.
    #[cfg(test)]
    pub fn place(&self, wanted: u64, at: usize) -> Option<Point<Pixels>> {
        let drawn = self.0.borrow();
        let (_, layout) = drawn.iter().find(|(line, _)| *line == wanted)?;
        let (left, right) = (
            layout.position_for_index(at)?,
            layout.position_for_index(at + 1)?,
        );
        let half = layout.line_height() / 2.;
        Some(gpui::point(
            left.x + (right.x - left.x).max(gpui::px(0.)) / 2.,
            left.y + half,
        ))
    }

    /// The line and the place in its text for this place on the screen, for a drag. Between two texts it is the end of
    /// the one above it. With `nearest` it is the closest gap between two letters, and otherwise the letter itself.
    pub fn at(&self, position: Point<Pixels>, nearest: bool) -> Option<(u64, usize)> {
        let drawn = self.0.borrow();
        let mut found = None;
        for (line, layout) in drawn.iter() {
            let bounds = layout.bounds();
            if position.y < bounds.top() {
                return found.or(Some((*line, 0)));
            }
            if position.y < bounds.bottom() {
                return Some((*line, letter(layout, position, nearest)));
            }
            found = Some((*line, layout.len()));
        }
        found
    }

    /// The letter at this place, for what takes a whole word or message. Beside a text there is none: what stands above
    /// it can be of somebody else.
    pub fn inside(&self, position: Point<Pixels>) -> Option<(u64, usize)> {
        let drawn = self.0.borrow();
        let mut drawn = drawn.iter();
        let (line, layout) = drawn.find(|(_, layout)| {
            let bounds = layout.bounds();
            let is_in = |from, to, at| from <= at && at < to;
            is_in(bounds.top(), bounds.bottom(), position.y)
                && is_in(bounds.left(), bounds.right(), position.x)
        })?;
        Some((*line, letter(layout, position, false)))
    }
}

/// `position` is between the top and the bottom of this text.
fn letter(layout: &TextLayout, mut position: Point<Pixels>, nearest: bool) -> usize {
    let (bounds, height) = (layout.bounds(), layout.line_height());
    // GPUI takes the edge between two lines for the start of the one above it. The middle of a line is always in it.
    let row = ((position.y - bounds.top()) / height).floor();
    position.y = bounds.top() + height * (row + 0.5);
    let text = layout.text();
    let at = match layout.index_for_position(position) {
        Ok(at) => at,
        // Left or right of a line.
        Err(at) => {
            let at = at.min(text.len());
            let is_right = position.x >= bounds.left();
            return if is_right && !nearest {
                last_letter(&text, at)
            } else {
                at
            };
        }
    };
    let Some(letter) = text.get(at..).and_then(|rest| rest.graphemes(true).next()) else {
        return at;
    };
    let after = at + letter.len();
    let (left, right) = (
        layout.position_for_index(at),
        layout.position_for_index(after),
    );
    match (left, right) {
        // The end of a line that goes on below has its next letter there.
        (Some(left), Some(right))
            if nearest && left.y == right.y && position.x > left.x + (right.x - left.x) / 2. =>
        {
            after
        }
        _ => at,
    }
}

/// The last letter that somebody can see in the line that ends here. `end` itself if there is none.
fn last_letter(text: &str, end: usize) -> usize {
    let line = text.get(..end).unwrap_or_default();
    let line = line.trim_end_matches(|letter: char| letter != '\n' && letter.is_whitespace());
    let last = line.grapheme_indices(true).next_back();
    let last = last.filter(|(_, letter)| !letter.ends_with('\n'));
    last.map_or(end, |(start, _)| start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_what_somebody_means_with_it() {
        let text = "Look at https, or caf\u{e9}\u{301}!";
        let word = |at: usize| &text[Grain::Word.around(text, at)];
        assert_eq!((word(0), word(3), word(4)), ("Look", "Look", " "));
        assert_eq!(word(text.len() - 1), "!");
        assert_eq!(word(text.len() + 5), "!");
        assert_eq!(word(text.find("af").unwrap()), "caf\u{e9}\u{301}");
        assert_eq!(Grain::Word.around("", 0), 0..0);
        assert_eq!(Grain::Message.around(text, 3), 0..text.len());
    }

    /// A family is one letter, and nobody can take half of it.
    #[test]
    fn a_letter_stays_whole() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let text = format!("a{family}b");
        for at in 1..=family.len() {
            assert_eq!(border(&text, at), 1, "{at}");
        }
        assert_eq!(border(&text, 1 + family.len()), 1 + family.len());
        assert_eq!(border(&text, 999), text.len());
    }
}
