//! Packets of one talker that have not been decoded yet, and where the speech in them ends. In fixed
//! memory.

use crate::codec::FRAME_SAMPLES;

/// Longest packet that is accepted, in bytes: the largest UDP packet that Mumble allows.
pub const MAX_RECEIVED_BYTES: usize = 1024;

/// Packets that can wait: 640 ms in the shortest ones.
const SLOTS: usize = 64;
/// Units of 10 ms that are remembered, to recognise a second copy. More than the numbers that are
/// accepted at one time.
const MEMORY: usize = 256;

/// Where a packet belongs, in samples since the start of the numbering of its talker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Span {
    pub start: i64,
    pub length: i64,
}

impl Span {
    pub fn end(self) -> i64 {
        self.start + self.length
    }
}

pub(super) struct Store {
    /// A free slot has length 0.
    spans: [Span; SLOTS],
    lengths: [u16; SLOTS],
    bytes: Box<[[u8; MAX_RECEIVED_BYTES]; SLOTS]>,
    seen: Box<[Seen; MEMORY]>,
    /// Packets that nobody will hear, since the last [`unplayed`](Self::unplayed).
    unplayed: u64,
}

/// What came for a unit of 10 ms.
#[derive(Clone, Copy)]
struct Seen {
    unit: i64,
    mark: u32,
}

const UNSEEN: Seen = Seen {
    unit: i64::MIN,
    mark: 0,
};

fn units(span: Span) -> impl Iterator<Item = i64> {
    const UNIT: i64 = FRAME_SAMPLES as i64;
    span.start.div_euclid(UNIT)..span.end().div_euclid(UNIT)
}

fn place(unit: i64) -> usize {
    unit.rem_euclid(MEMORY as i64) as usize
}

/// A short mark of the contents of a packet (FNV-1a).
fn mark(data: &[u8]) -> u32 {
    let add = |mark: u32, byte: &u8| (mark ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
    data.iter().fold(0x811c_9dc5, add)
}

const FREE: Span = Span {
    start: 0,
    length: 0,
};

impl Store {
    pub fn new() -> Self {
        let bytes: Box<[_]> = vec![[0; MAX_RECEIVED_BYTES]; SLOTS].into();
        Self {
            spans: [FREE; SLOTS],
            lengths: [0; SLOTS],
            bytes: bytes.try_into().unwrap_or_else(|_| unreachable!()),
            seen: Box::new([UNSEEN; MEMORY]),
            unplayed: 0,
        }
    }

    pub fn clear(&mut self) {
        self.drop_before(i64::MAX);
        self.seen.fill(UNSEEN);
    }

    /// Whether the numbers of a packet were used before, for something else. Then the talker started
    /// to count again, because a copy is always the same.
    pub fn is_reused(&self, span: Span, data: &[u8]) -> bool {
        let mark = mark(data);
        units(span).any(|unit| {
            let seen = self.seen[place(unit)];
            seen.unit == unit && seen.mark != mark
        })
    }

    /// Notes that a packet came. False if its audio already did, or is so old that nobody knows.
    pub fn first_time(&mut self, span: Span, data: &[u8]) -> bool {
        let mark = mark(data);
        let mut new = false;
        for unit in units(span) {
            let seen = &mut self.seen[place(unit)];
            if seen.unit < unit {
                *seen = Seen { unit, mark };
                new = true;
            }
        }
        new
    }

    /// Keeps a packet. When all places are taken, the oldest audio makes room: it is the furthest
    /// behind. Returns false if that is this packet.
    pub fn insert(&mut self, span: Span, data: &[u8]) -> bool {
        let slot = match self.spans.iter().position(|span| *span == FREE) {
            Some(free) => free,
            None => {
                let (oldest, start) = (0..SLOTS)
                    .map(|slot| (slot, self.spans[slot].start))
                    .fold((0, i64::MAX), |a, b| if b.1 < a.1 { b } else { a });
                self.unplayed += 1;
                if span.start <= start {
                    return false;
                }
                oldest
            }
        };
        let Some(place) = self.bytes[slot].get_mut(..data.len()) else {
            return false;
        };
        place.copy_from_slice(data);
        self.lengths[slot] = data.len() as u16;
        self.spans[slot] = span;
        true
    }

    /// The packet that holds the sample at `position`.
    pub fn covering(&self, position: i64) -> Option<Span> {
        let holds = |span: &&Span| span.start <= position && position < span.end();
        self.taken().filter(holds).max_by_key(|s| s.start).copied()
    }

    /// The first packet that starts at `position` or later.
    pub fn next(&self, position: i64) -> Option<Span> {
        let later = |span: &&Span| span.start >= position;
        self.taken().filter(later).min_by_key(|s| s.start).copied()
    }

    pub fn data(&self, span: Span) -> &[u8] {
        let slot = self.spans.iter().position(|other| *other == span);
        slot.map_or(&[], |slot| {
            &self.bytes[slot][..usize::from(self.lengths[slot])]
        })
    }

    /// Drops every packet that ends at `position` or before.
    pub fn drop_before(&mut self, position: i64) {
        for span in &mut self.spans {
            if span.length > 0 && span.end() <= position {
                *span = FREE;
                self.unplayed += 1;
            }
        }
    }

    /// Lets a packet go that was decoded.
    pub fn remove(&mut self, played: Span) {
        if let Some(slot) = self.spans.iter().position(|span| *span == played) {
            self.spans[slot] = FREE;
        }
    }

    /// Counts a packet that is too late to keep.
    pub fn refuse(&mut self) {
        self.unplayed += 1;
    }

    /// How many packets were dropped or refused since the last time.
    pub fn unplayed(&mut self) -> u64 {
        std::mem::take(&mut self.unplayed)
    }

    fn taken(&self) -> impl Iterator<Item = &Span> {
        self.spans.iter().filter(|span| span.length > 0)
    }
}

/// Where pieces of speech end. After a stall more than one can wait.
pub(super) struct Ends {
    positions: [i64; SLOTS],
    count: usize,
}

impl Ends {
    pub fn new() -> Self {
        Self {
            positions: [0; SLOTS],
            count: 0,
        }
    }

    pub fn clear(&mut self) {
        self.count = 0;
    }

    pub fn add(&mut self, position: i64) {
        if self.waiting().contains(&position) {
            return;
        }
        // Every packet in a full store would have to be a last one. Then one end is lost, and the
        // concealment after it fades out as it does without an end.
        if let Some(free) = self.positions.get_mut(self.count) {
            *free = position;
            self.count += 1;
        }
    }

    /// The first one.
    pub fn next(&self) -> Option<i64> {
        self.waiting().iter().min().copied()
    }

    /// The last one at `position` or before.
    pub fn last_until(&self, position: i64) -> Option<i64> {
        let over = self.waiting().iter().filter(|end| **end <= position);
        over.max().copied()
    }

    /// Forgets those at `position` or before.
    pub fn drop_until(&mut self, position: i64) {
        let mut kept = 0;
        for n in 0..self.count {
            if self.positions[n] > position {
                self.positions[kept] = self.positions[n];
                kept += 1;
            }
        }
        self.count = kept;
    }

    fn waiting(&self) -> &[i64] {
        &self.positions[..self.count]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(unit: i64) -> Span {
        Span {
            start: unit * 480,
            length: 480,
        }
    }

    #[test]
    fn packets_are_found_by_position_in_any_order_of_arrival() {
        let mut store = Store::new();
        for unit in [5, 3, 4, 9] {
            assert!(store.insert(span(unit), &[unit as u8; 7]));
        }
        assert_eq!(store.covering(4 * 480 + 479), Some(span(4)));
        assert_eq!(store.covering(6 * 480), None);
        assert_eq!(store.next(5 * 480 + 1), Some(span(9)));
        assert_eq!(store.next(0), Some(span(3)));
        assert_eq!(store.data(span(9)), [9; 7]);
        assert_eq!(store.data(span(1)), []);
        store.drop_before(5 * 480);
        assert_eq!(store.unplayed(), 2);
        assert_eq!(store.next(0), Some(span(5)));
    }

    #[test]
    fn ends_come_in_order_and_go_when_they_have_passed() {
        let mut ends = Ends::new();
        assert_eq!(ends.next(), None);
        for position in [960, 480, 1920, 480] {
            ends.add(position);
        }
        assert_eq!(ends.next(), Some(480));
        ends.drop_until(480);
        assert_eq!(ends.next(), Some(960));
        ends.drop_until(1919);
        assert_eq!(ends.next(), Some(1920));
        ends.drop_until(1920);
        assert_eq!(ends.next(), None);
        for position in 0..1000 {
            ends.add(position);
        }
        assert_eq!(ends.next(), Some(0));
    }

    #[test]
    fn a_full_store_gives_up_the_oldest_audio() {
        let mut store = Store::new();
        for unit in 10..10 + SLOTS as i64 {
            assert!(store.insert(span(unit), &[1]));
        }
        assert!(!store.insert(span(3), &[1]));
        assert!(store.insert(span(500), &[1]));
        assert_eq!(store.next(0), Some(span(11)));
        assert!(!store.insert(span(501), &[0; MAX_RECEIVED_BYTES + 1]));
    }

    #[test]
    fn a_second_copy_is_recognised_also_after_the_first_was_used() {
        let mut store = Store::new();
        let mut first_time = |unit| store.first_time(span(unit), &[1; 9]);
        assert!(first_time(100));
        assert!(!first_time(100));
        assert!(first_time(99));
        assert!(first_time(101));
        assert!(!first_time(99));
        assert!(first_time(101 - 255));
        assert!(!first_time(101 - 256));
        assert!(first_time(5000));
        assert!(first_time(4999));
        let long = Span {
            start: 5001 * 480,
            length: 4 * 480,
        };
        assert!(store.first_time(long, &[1; 9]));
        assert!(!store.first_time(long, &[1; 9]));
        assert!(!store.first_time(span(5003), &[1; 9]));
    }

    #[test]
    fn a_number_with_other_contents_was_used_again() {
        let mut store = Store::new();
        assert!(!store.is_reused(span(7), &[1, 2]));
        store.first_time(span(7), &[1, 2]);
        assert!(!store.is_reused(span(7), &[1, 2]));
        assert!(store.is_reused(span(7), &[2, 1]));
        assert!(store.is_reused(span(7), &[]));
        assert!(!store.is_reused(span(8), &[2, 1]));
        assert!(!store.is_reused(span(7 + 256), &[2, 1]));
        store.clear();
        assert!(!store.is_reused(span(7), &[2, 1]));
    }
}
