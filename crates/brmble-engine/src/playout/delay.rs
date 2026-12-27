//! How long audio has to wait, learned from when packets arrive.
//!
//! Everything here is in samples at 48 kHz. The *room* of a packet is the position of its first
//! sample minus the number of samples played when it arrived. Playback runs at some *offset* between
//! those two scales, and a packet is in time exactly if its room is at least that offset. So the
//! rooms of the last seconds say for every offset how many packets would have been late, and
//! [`Arrivals::target`] picks the best one. Lost packets have no room and do not count: waiting
//! longer would not bring them back.
//!
//! A sender whose clock runs faster or slower makes the rooms rise or fall slowly. The target
//! follows, and that is all the drift correction there is on this side.

use super::DelayConfig;
use crate::{Time, samples};

/// Packets of 10 ms in the longest window.
const CAPACITY: usize = 512;
/// Packets that arrive between two rounds, at most. More are played, but not measured.
const WAITING: usize = 32;
/// The network has a new, longer delay if nothing came in time for this long: 30 ms.
const STEP: i64 = 1440;
/// With less audio than this in the window, what was learned before still counts: 1 s.
const LEARNED: i64 = 48_000;
/// Rooms older than this are forgotten, also when the talker said little: 30 s. A clock that is off
/// by 200 ppm moves 6 ms in that time.
const OLDEST: i64 = 30 * 48_000;

#[derive(Clone, Copy, Default)]
struct Arrival {
    room: i64,
    /// Samples played when it came.
    clock: i64,
    length: i64,
    /// A later packet came first.
    overtaken: bool,
}

#[derive(Clone, Copy, Default)]
struct Waiting {
    position: i64,
    length: i64,
    overtaken: bool,
    arrival: Time,
}

pub(super) struct Arrivals {
    /// In order of arrival, as a ring.
    recent: Box<[Arrival; CAPACITY]>,
    first: usize,
    count: usize,
    /// The rooms of `recent`, sorted.
    sorted: Box<[i64; CAPACITY]>,
    /// Audio in all packets of `recent`.
    audio: i64,
    /// Packets in `recent` that were overtaken.
    overtaken: usize,
    /// The furthest position that came.
    furthest: i64,
    waiting: [Waiting; WAITING],
    waiting_count: usize,
    /// How far the best offset lies below a typical packet. Survives [`restart`](Self::restart).
    spread: i64,
}

impl Arrivals {
    pub(super) fn new() -> Self {
        Self {
            recent: Box::new([Arrival::default(); CAPACITY]),
            first: 0,
            count: 0,
            sorted: Box::new([0; CAPACITY]),
            audio: 0,
            overtaken: 0,
            furthest: i64::MIN,
            waiting: [Waiting::default(); WAITING],
            waiting_count: 0,
            spread: 0,
        }
    }

    /// Forgets when packets came, because the numbers of the talker changed their meaning. Only how
    /// much the network varies stays.
    pub(super) fn restart(&mut self) {
        (self.first, self.count, self.audio) = (0, 0, 0);
        (self.overtaken, self.furthest) = (0, i64::MIN);
        self.waiting_count = 0;
    }

    /// Forgets how early packets were for the rounds so far, because the next ones are at other moments.
    pub(super) fn new_rounds(&mut self) {
        (self.first, self.count, self.audio) = (0, 0, 0);
        self.overtaken = 0;
    }

    /// The rounds come later by `count` samples than those so far, so packets are earlier for them.
    pub(super) fn shift(&mut self, count: i64) {
        for n in 0..self.count {
            let room = &mut self.recent[(self.first + n) % CAPACITY].room;
            *room = room.saturating_add(count);
        }
        for room in &mut self.sorted[..self.count] {
            *room = room.saturating_add(count);
        }
    }

    pub(super) fn spread(&self) -> i64 {
        self.spread
    }

    pub(super) fn set_spread(&mut self, spread: i64) {
        self.spread = spread;
    }

    /// Notes a packet. It counts from the next call of [`settle`](Self::settle).
    pub(super) fn arrived(&mut self, position: i64, length: i64, arrival: Time) {
        let overtaken = position < self.furthest;
        self.furthest = self.furthest.max(position);
        if let Some(slot) = self.waiting.get_mut(self.waiting_count) {
            *slot = Waiting {
                position,
                length,
                overtaken,
                arrival,
            };
            self.waiting_count += 1;
        }
    }

    /// Places the packets since the last round in time. A round starts at `now`, when `clock`
    /// samples have been played, and plays `length` more.
    ///
    /// A packet that came only just before `now` counts as too late for this round: next time it
    /// would be. It can also have come long after `now`, if nobody listens and the rounds of some
    /// time are made at once.
    pub(super) fn settle(&mut self, now: Time, clock: i64, length: i64, config: &DelayConfig) {
        for n in 0..self.waiting_count {
            let packet = self.waiting[n];
            let early = packet
                .arrival
                .saturating_add(config.margin)
                .saturating_sub(now);
            let rounds = if early.is_zero() {
                0
            } else {
                1 + (samples(early) - 1).max(0) / length.max(1)
            };
            let clock = clock.saturating_add(rounds.saturating_mul(length));
            self.add(
                Arrival {
                    room: packet.position - clock,
                    clock,
                    length: packet.length,
                    overtaken: packet.overtaken,
                },
                samples(config.window),
            );
        }
        self.waiting_count = 0;
    }

    fn add(&mut self, new: Arrival, window: i64) {
        while self.count > 0 {
            let oldest = self.recent[self.first];
            let outdated = self.audio + new.length > window || new.clock - oldest.clock > OLDEST;
            if self.count < CAPACITY && !outdated {
                break;
            }
            let at = self.sorted[..self.count].partition_point(|room| *room < oldest.room);
            self.sorted.copy_within(at + 1..self.count, at);
            self.first = (self.first + 1) % CAPACITY;
            self.count -= 1;
            self.audio -= oldest.length;
            self.overtaken -= usize::from(oldest.overtaken);
        }
        let at = self.sorted[..self.count].partition_point(|room| *room < new.room);
        self.sorted.copy_within(at..self.count, at + 1);
        self.sorted[at] = new.room;
        self.recent[(self.first + self.count) % CAPACITY] = new;
        self.count += 1;
        self.audio += new.length;
        self.overtaken += usize::from(new.overtaken);
    }

    /// The best offset, if any packet came since the last [`restart`](Self::restart).
    pub(super) fn target(&mut self, config: &DelayConfig) -> Option<i64> {
        let rooms = &self.sorted[..self.count];
        let typical = *rooms.get(self.count / 2)?;
        // Being late costs as much as waiting longer: one percent of the packets against `loss_cost`.
        // One packet that was overtaken can be chance, two are a habit of this network.
        let cost = if self.overtaken > 1 {
            config.reorder_cost
        } else {
            config.loss_cost
        };
        let cost = samples(cost) * 100 / self.count as i64;
        let worth = |late: usize| rooms[late] - late as i64 * cost;
        let most = self.count / 10;
        let late = (0..=most).rev().max_by_key(|late| worth(*late))?;
        let mut target = rooms[late];

        if self.audio < LEARNED {
            target = target.min(typical - self.spread);
        } else {
            self.spread = typical - target;
        }
        if let Some(slowest) = self.new_delay(target) {
            target = slowest;
        }
        Some(target.max(typical - samples(config.max)))
    }

    /// The lowest of the last rooms, if everything that came for a while was late.
    ///
    /// A stall does not count. Its packets come together, and after them the network is as fast as
    /// before.
    fn new_delay(&self, target: i64) -> Option<i64> {
        let mut lowest = i64::MAX;
        let mut newest = None;
        for n in 1..=self.count {
            let arrival = self.recent[(self.first + self.count - n) % CAPACITY];
            if arrival.room >= target {
                return None;
            }
            lowest = lowest.min(arrival.room);
            if *newest.get_or_insert(arrival.clock) - arrival.clock >= STEP {
                return Some(lowest);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const PACKET: i64 = 480;

    /// Packets of 10 ms with the given delays in ms, in rounds of 10 ms that start 5 ms after a
    /// packet without delay.
    fn learn(delays: impl IntoIterator<Item = i64>) -> Arrivals {
        let config = DelayConfig::default();
        let mut arrivals = Arrivals::new();
        let packets = delays.into_iter().enumerate();
        let mut packets: Vec<_> = packets
            .map(|(n, delay)| (n, 1000 + 10 * n as i64, delay))
            .collect();
        packets.sort_by_key(|(_, sent, delay)| sent + delay);
        for (n, sent, delay) in packets {
            let round = (sent + delay + 4) / 10;
            arrivals.arrived(
                n as i64 * PACKET,
                PACKET,
                Time::from_millis((sent + delay) as u64),
            );
            let now = Time::from_millis(10 * round as u64 + 5);
            arrivals.settle(now, (round - 100) * PACKET, PACKET, &config);
        }
        arrivals
    }

    fn target(delays: impl IntoIterator<Item = i64>) -> i64 {
        learn(delays).target(&DelayConfig::default()).unwrap()
    }

    #[test]
    fn a_steady_network_needs_no_waiting() {
        assert_eq!(target((0..500).map(|_| 0)), 0);
        assert_eq!(target((0..500).map(|_| 20)), -2 * PACKET);
    }

    #[test]
    fn frequent_delay_is_waited_for_and_a_rare_one_is_not() {
        let every = |n: i64| target((0..500).map(|i| if i % n == 0 { 30 } else { 0 }));
        assert_eq!(every(20), -3 * PACKET);
        assert_eq!(every(200), 0);
    }

    #[test]
    fn overtaken_packets_can_have_their_own_price() {
        let config = DelayConfig {
            reorder_cost: Duration::from_millis(40),
            ..DelayConfig::default()
        };
        // One in 50 comes 30 ms late, after the next two.
        let delays = |late| (0..500).map(move |i| if i % 50 == 0 { late } else { 0 });
        let target = |delays| learn(delays).target(&config).unwrap();
        assert_eq!(target(delays(30)), -3 * PACKET);
        assert_eq!(learn(delays(30)).target(&DelayConfig::default()), Some(0));
        // The next ones wait behind the late one, so nothing is overtaken.
        let queue = (0..500).map(|i| (30 - i % 50 * 10).max(0));
        let mut arrivals = learn(queue);
        let normal = arrivals.target(&DelayConfig::default());
        assert_eq!(arrivals.target(&config), normal);
    }

    #[test]
    fn a_new_delay_is_followed_after_30_ms_and_forgotten_after_the_window() {
        let step = |late: usize| target((0..500).map(|i| if i >= 500 - late { 60 } else { 0 }));
        assert_eq!(step(3), 0);
        assert_eq!(step(4), -6 * PACKET);
        let window = (DelayConfig::default().window.as_millis() / 10) as i64;
        let back = |packets: i64| target((0..500 + packets).map(|i| if i < 500 { 60 } else { 0 }));
        assert_eq!(back(window / 2), -6 * PACKET);
        assert_eq!(back(window), 0);
    }

    #[test]
    fn a_stall_is_not_a_new_delay() {
        // Everything of 80 ms comes together at its end.
        let delays = (0..500).map(|i| if i >= 492 { 80 - (i - 492) * 10 } else { 0 });
        assert_eq!(target(delays.clone()), 0);
        assert_eq!(target(delays.take(498)), 0);
    }

    #[test]
    fn what_was_learned_counts_until_there_is_enough_new() {
        let config = DelayConfig::default();
        let mut arrivals = learn((0..500).map(|i| if i % 10 == 0 { 20 } else { 0 }));
        assert_eq!(arrivals.target(&config), Some(-2 * PACKET));
        arrivals.restart();
        assert_eq!(arrivals.target(&config), None);
        for n in 0..150 {
            arrivals.arrived(n * PACKET, PACKET, Duration::ZERO);
            arrivals.settle(Duration::from_secs(1), n * PACKET, PACKET, &config);
            let expected = if n < 99 { -2 * PACKET } else { 0 };
            assert_eq!(arrivals.target(&config), Some(expected), "{n}");
        }
    }

    /// Nobody listens, and the rounds of some time are made at once: `now` is in the past.
    #[test]
    fn a_packet_from_after_the_round_counts_for_the_one_that_it_is_in_time_for() {
        let config = DelayConfig::default();
        let now = Time::from_secs(1);
        let ms = Time::from_millis;
        for (after, rounds) in [
            (0, 1),
            (8, 1),
            (9, 2),
            (18, 2),
            (48, 5),
            (3_600_000, 360_001),
        ] {
            let mut arrivals = Arrivals::new();
            arrivals.arrived(0, PACKET, now + ms(after));
            arrivals.settle(now, 0, PACKET, &config);
            let room = arrivals.target(&config);
            assert_eq!(room, Some(-rounds * PACKET), "{after} ms");
        }
    }

    #[test]
    fn with_new_rounds_only_the_variation_still_counts() {
        let config = DelayConfig::default();
        let mut arrivals = learn((0..500).map(|i| if i % 10 == 0 { 20 } else { 0 }));
        assert_eq!(arrivals.target(&config), Some(-2 * PACKET));
        arrivals.new_rounds();
        assert_eq!(arrivals.target(&config), None);
        // What came before is not forgotten, so a packet that was overtaken still is one.
        arrivals.arrived(499 * PACKET, PACKET, Time::from_secs(1));
        arrivals.arrived(500 * PACKET, PACKET, Time::from_secs(1));
        arrivals.arrived(498 * PACKET, PACKET, Time::from_secs(1));
        arrivals.settle(Time::from_secs(2), 499 * PACKET, PACKET, &config);
        assert_eq!(arrivals.overtaken, 1);
        assert_eq!(arrivals.target(&config), Some(-2 * PACKET));
    }

    #[test]
    fn when_all_rounds_come_later_only_the_place_changes() {
        let config = DelayConfig::default();
        // More than the window, so the ring has gone around.
        let mut arrivals = learn((0..900).map(|i| if i % 10 == 0 { 20 } else { 0 }));
        let before = arrivals.target(&config).unwrap();
        for count in [2400, -480] {
            arrivals.shift(count);
        }
        assert_eq!(arrivals.target(&config), Some(before + 1920));
        // The old ones still leave as they came.
        for n in 900..1800 {
            let now = Time::from_millis(1000 + 10 * n as u64);
            arrivals.arrived(n * PACKET, PACKET, now);
            arrivals.settle(now + Time::from_millis(5), n * PACKET, PACKET, &config);
        }
        assert_eq!(arrivals.target(&config), Some(0));
    }

    /// The two lists have to stay in step, or a packet that leaves takes another one with it.
    #[test]
    fn a_wild_number_does_not_break_the_order() {
        for wild in [i64::MAX, i64::MIN] {
            let mut arrivals = learn((0..300).map(|i| i % 7));
            arrivals.shift(1);
            arrivals.shift(wild);
            let mut rooms: Vec<i64> = (0..arrivals.count)
                .map(|n| arrivals.recent[(arrivals.first + n) % CAPACITY].room)
                .collect();
            rooms.sort_unstable();
            assert_eq!(rooms, arrivals.sorted[..arrivals.count]);
        }
    }

    #[test]
    fn a_packet_just_before_the_round_counts_as_late() {
        let config = DelayConfig::default();
        let mut arrivals = Arrivals::new();
        let now = Duration::from_secs(1);
        for (early, room) in [(config.margin, 0), (config.margin / 2, -PACKET)] {
            arrivals.restart();
            arrivals.arrived(0, PACKET, now - early);
            arrivals.settle(now, 0, PACKET, &config);
            assert_eq!(arrivals.target(&config), Some(room));
        }
    }

    #[test]
    fn waiting_never_exceeds_the_limit() {
        let config = DelayConfig::default();
        let most = config.max.as_millis() as i64;
        let delays = (0..300).map(|i| if i % 4 == 0 { 3 * most } else { 0 });
        assert_eq!(target(delays), -most / 10 * PACKET);
    }

    #[test]
    fn the_sorted_list_always_matches_the_ring() {
        let mut arrivals = Arrivals::new();
        let mut noise = 1u32;
        for n in 0..3000 {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let new = Arrival {
                room: i64::from(noise >> 20),
                clock: n * 480,
                length: [480, 960, 2880][n as usize % 3],
                overtaken: false,
            };
            arrivals.add(new, 4 * 48_000);
            let mut rooms: Vec<i64> = (0..arrivals.count)
                .map(|n| arrivals.recent[(arrivals.first + n) % CAPACITY].room)
                .collect();
            rooms.sort_unstable();
            assert_eq!(rooms, arrivals.sorted[..arrivals.count]);
            assert!(arrivals.audio <= 4 * 48_000);
        }
    }
}
