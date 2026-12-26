//! Packets of one talker that have not been decoded yet, and where the speech in them ends. In fixed
//! memory.

use crate::codec::FRAME_SAMPLES;

/// Longest packet that is accepted, in bytes: the largest UDP packet that Mumble allows.
pub const MAX_RECEIVED_BYTES: usize = 1024;

/// Packets that can wait: 640 ms in the shortest ones.
const SLOTS: usize = 64;
/// Units of 10 ms back in which a second copy of a packet is recognised.
const MEMORY: i64 = u128::BITS as i64;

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
    /// The packets of the last [`MEMORY`] units that came, and the unit of the newest one.
    seen: u128,
    newest: i64,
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
            seen: 0,
            newest: i64::MIN,
        }
    }

    pub fn clear(&mut self) {
        self.spans = [FREE; SLOTS];
        self.seen = 0;
        self.newest = i64::MIN;
    }

    /// Notes that a packet came. False if its audio already did, or is so old that nobody knows.
    pub fn first_time(&mut self, span: Span) -> bool {
        const UNIT: i64 = FRAME_SAMPLES as i64;
        let last = (span.end() - 1).div_euclid(UNIT);
        if self.newest == i64::MIN {
            self.newest = last;
        }
        let ahead = last - self.newest;
        if ahead > 0 {
            self.seen = if ahead < MEMORY {
                self.seen << ahead
            } else {
                0
            };
            self.newest = last;
        } else if ahead <= -MEMORY {
            return false;
        }
        // A packet lasts at most 12 units.
        let units = (1u128 << (span.length / UNIT)) - 1;
        let bits = units << (self.newest - last);
        let new = self.seen & bits != bits;
        self.seen |= bits;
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

    /// Drops every packet that ends at `position` or before. Returns how many.
    pub fn drop_before(&mut self, position: i64) -> u64 {
        let mut dropped = 0;
        for span in &mut self.spans {
            if span.length > 0 && span.end() <= position {
                *span = FREE;
                dropped += 1;
            }
        }
        dropped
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
        assert_eq!(store.drop_before(5 * 480), 2);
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
        let mut first_time = |unit| store.first_time(span(unit));
        assert!(first_time(100));
        assert!(!first_time(100));
        assert!(first_time(99));
        assert!(first_time(101));
        assert!(!first_time(99));
        assert!(first_time(101 - 127));
        assert!(!first_time(101 - 128));
        assert!(first_time(5000));
        assert!(first_time(4999));
        let long = Span {
            start: 5001 * 480,
            length: 4 * 480,
        };
        assert!(store.first_time(long));
        assert!(!store.first_time(long));
        assert!(!store.first_time(span(5003)));
    }
}
