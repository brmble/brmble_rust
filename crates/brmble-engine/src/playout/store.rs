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
    /// Which ones did not come by themselves, but in a later packet.
    copies: [bool; SLOTS],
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
    /// So far only as a copy in a later packet.
    as_copy: bool,
}

const UNSEEN: Seen = Seen {
    unit: i64::MIN,
    mark: 0,
    as_copy: false,
};

/// How a packet came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Came {
    First,
    /// A copy of it in a later packet was faster.
    AfterCopy,
    /// It came before, or is so old that nobody knows.
    Again,
}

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
            copies: [false; SLOTS],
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
    /// to count again, because a packet that comes twice is always the same. As long as a copy waits it is no
    /// reason: then the packet itself knows better what it was.
    pub fn is_reused(&self, span: Span, data: &[u8]) -> bool {
        let mark = mark(data);
        units(span).any(|unit| {
            let seen = self.seen[place(unit)];
            seen.unit == unit && seen.mark != mark && !(seen.as_copy && self.waits_as_copy(unit))
        })
    }

    fn waits_as_copy(&self, unit: i64) -> bool {
        const UNIT: i64 = FRAME_SAMPLES as i64;
        let span = Span {
            start: unit * UNIT,
            length: UNIT,
        };
        (0..SLOTS).any(|slot| self.is_copy_of(slot, span))
    }

    /// Notes that a packet came by itself.
    pub fn came(&mut self, span: Span, data: &[u8]) -> Came {
        let mark = mark(data);
        let mut came = Came::Again;
        for unit in units(span) {
            let seen = &mut self.seen[place(unit)];
            if seen.unit < unit {
                came = Came::First;
            } else if seen.unit == unit && seen.as_copy {
                if came == Came::Again {
                    came = Came::AfterCopy;
                }
            } else {
                continue;
            }
            *seen = Seen {
                unit,
                mark,
                as_copy: false,
            };
        }
        came
    }

    /// Notes that a copy of a packet of one unit came. False if its audio already did, or is so old that nobody
    /// knows.
    pub fn copy_came(&mut self, span: Span, data: &[u8]) -> bool {
        let unit = span.start.div_euclid(FRAME_SAMPLES as i64);
        let seen = &mut self.seen[place(unit)];
        let new = seen.unit < unit;
        if new {
            *seen = Seen {
                unit,
                mark: mark(data),
                as_copy: true,
            };
        }
        new
    }

    /// The packet itself came after its copy. If that still waits, the packet takes its place and counts as the
    /// same one.
    pub fn replace_copy(&mut self, span: Span, data: &[u8]) {
        if (0..SLOTS).any(|slot| self.is_copy_of(slot, span)) && self.insert(span, data) {
            self.unplayed = self.unplayed.saturating_sub(1);
        }
    }

    fn is_copy_of(&self, slot: usize, span: Span) -> bool {
        let other = self.spans[slot];
        let overlaps = other.start < span.end() && span.start < other.end();
        other.length > 0 && self.copies[slot] && overlaps
    }

    pub fn is_full(&self) -> bool {
        !self.spans.contains(&FREE)
    }

    /// Keeps a copy if there is a free place. It never takes that of a packet.
    pub fn insert_copy(&mut self, span: Span, data: &[u8]) -> bool {
        let Some(slot) = self.spans.iter().position(|span| *span == FREE) else {
            return false;
        };
        self.copies[slot] = true;
        self.put(slot, span, data)
    }

    /// Keeps a packet that came by itself, in the place of its copies. When all places are taken, the oldest audio
    /// makes room: it is the furthest behind. Returns false if that is this packet.
    pub fn insert(&mut self, span: Span, data: &[u8]) -> bool {
        for slot in 0..SLOTS {
            if self.is_copy_of(slot, span) {
                self.spans[slot] = FREE;
                self.unplayed += 1;
            }
        }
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
        self.copies[slot] = false;
        self.put(slot, span, data)
    }

    fn put(&mut self, slot: usize, span: Span, data: &[u8]) -> bool {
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
        let mut first_time = |unit| store.came(span(unit), &[1; 9]) == Came::First;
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
        assert_eq!(store.came(long, &[1; 9]), Came::First);
        assert_eq!(store.came(long, &[1; 9]), Came::Again);
        assert_eq!(store.came(span(5003), &[1; 9]), Came::Again);
    }

    #[test]
    fn a_packet_takes_the_place_of_its_copies() {
        let mut store = Store::new();
        for unit in [20, 21, 22] {
            assert!(store.copy_came(span(unit), &[1]));
            assert!(!store.copy_came(span(unit), &[2]));
            assert!(store.insert_copy(span(unit), &[1]));
        }
        // While a copy waits, what it says has no say in how the talker counts.
        assert!(!store.is_reused(span(20), &[3]));
        assert_eq!(store.came(span(20), &[3]), Came::AfterCopy);
        assert!(store.is_reused(span(20), &[1]));
        store.replace_copy(span(20), &[3]);
        assert_eq!((store.data(span(20)), store.taken().count()), (&[3][..], 3));
        // It was played, so there is nothing to replace, and something else means what it always means.
        store.remove(span(21));
        assert!(store.is_reused(span(21), &[3]));
        assert!(!store.is_reused(span(21), &[1]));
        assert_eq!(store.came(span(21), &[1]), Came::AfterCopy);
        store.replace_copy(span(21), &[1]);
        assert_eq!((store.taken().count(), store.unplayed()), (2, 0));
    }

    #[test]
    fn a_long_packet_takes_the_place_of_a_copy_of_a_part_of_it() {
        let long = Span {
            start: 22 * 480,
            length: 2 * 480,
        };
        for (halves, came) in [
            (&[22][..], Came::First),
            (&[23], Came::First),
            (&[22, 23], Came::AfterCopy),
        ] {
            let mut store = Store::new();
            for half in halves {
                assert!(store.copy_came(span(*half), &[1]));
                assert!(store.insert_copy(span(*half), &[1]));
            }
            assert!(!store.is_reused(long, &[4]));
            assert_eq!(store.came(long, &[4]), came, "{halves:?}");
            if came == Came::First {
                assert!(store.insert(long, &[4]));
            } else {
                store.replace_copy(long, &[4]);
            }
            let held: Vec<Span> = store.taken().copied().collect();
            assert_eq!((held, store.data(long)), (vec![long], &[4][..]));
            // Each copy counted as a packet, and so did this one if it was the first of a part. One will be played.
            let counted = halves.len() + usize::from(came == Came::First);
            assert_eq!(store.unplayed(), counted as u64 - 1, "{halves:?}");
            // Whatever comes for either half after that is no news.
            assert_eq!(store.came(long, &[4]), Came::Again);
            assert!(!store.copy_came(span(22), &[1]) && !store.copy_came(span(23), &[1]));
        }
    }

    #[test]
    fn a_copy_only_gets_a_free_place() {
        let mut store = Store::new();
        for unit in 10..9 + SLOTS as i64 {
            assert!(store.insert(span(unit), &[1]));
        }
        assert!(store.insert_copy(span(500), &[1]));
        assert!(!store.insert_copy(span(501), &[1]));
        assert_eq!((store.next(0), store.unplayed()), (Some(span(10)), 0));
        assert!(store.insert(span(502), &[1]));
        assert_eq!((store.next(0), store.unplayed()), (Some(span(11)), 1));
    }

    #[test]
    fn a_number_with_other_contents_was_used_again() {
        let mut store = Store::new();
        assert!(!store.is_reused(span(7), &[1, 2]));
        store.came(span(7), &[1, 2]);
        assert!(!store.is_reused(span(7), &[1, 2]));
        assert!(store.is_reused(span(7), &[2, 1]));
        assert!(store.is_reused(span(7), &[]));
        assert!(!store.is_reused(span(8), &[2, 1]));
        assert!(!store.is_reused(span(7 + 256), &[2, 1]));
        store.clear();
        assert!(!store.is_reused(span(7), &[2, 1]));
    }
}
