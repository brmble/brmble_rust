//! A sender that decides itself when to send a copy of every packet along with a later one, with a guard.
//!
//! **This guard failed, so it is only here and not in the client.** It takes ordinary bursts of loss for harm that the
//! copies do, and it does not see most of the harm that they really do. The rules and the numbers are in
//! `compare/README.md`.
//!
//! A copy brings lost speech back, but takes bits. That helps when a network loses packets by chance. When a line
//! is too narrow it can make things worse, and then the guard should turn the copies off.
//!
//! All that a sender knows is how many of its packets the server got and missed. The server says so in its answer
//! to our ping over TCP, so every five seconds. Two things follow:
//!
//! - A copy never lowers that number, it only makes the loss matter less. So the guard cannot see whether copies
//!   help, only whether things get worse.
//! - Nobody tells what gets lost between the server and a listener. If only that part is bad, no copies are sent.
//!   If that part is narrow, the guard does not see it.

use std::time::Duration;

use brmble_proto::Time;
use brmble_proto::crypt::CryptStats;

/// Share of the packets that got lost at which copies begin and end. Measured: at 5% they are worth it and at 2%
/// they are not, see the README of `brmble-testkit`.
const BEGIN: f64 = 0.05;
const END: f64 = 0.025;

/// Fewer packets say too little. In a second of speech there are a hundred.
const ENOUGH_PACKETS: u32 = 100;
/// The server can answer more often when UDP is in trouble. Shorter times say too little as well.
const SHORTEST: Duration = Duration::from_secs(4);
/// After this long with too few packets the count starts anew, because it is about a time long ago.
const LONGEST: Duration = Duration::from_secs(30);

/// The guard acts if the loss is more than this many times that of before, and also so much higher.
const WORSE_TIMES: f64 = 1.5;
const WORSE_BY: f64 = 0.05;
/// It also acts if the round trip is this much longer than before: packets wait for each other on the way.
const SLOWER_BY: Duration = Duration::from_millis(40);
/// How long copies then stay off. Each next time it is twice as long.
const FIRST_REST: Duration = Duration::from_secs(60);
const LONGEST_REST: Duration = Duration::from_secs(16 * 60);
/// After this long with copies that the guard let be, it begins with the shortest again.
const TRUSTED: Duration = Duration::from_secs(10 * 60);

/// Round trips that are kept. In five seconds of speech there are twenty.
const TRIPS: usize = 32;

/// Decides whether to send copies. See the [module](self).
#[derive(Debug, Clone)]
pub struct Copies {
    guarded: bool,
    /// Copies end after this many reports in a row with little loss.
    patience: u32,
    /// How many there were now.
    quiet: u32,
    on: bool,
    /// The last report that counted.
    since: Option<(Time, CryptStats)>,
    trips: Trips,
    /// How things were before the copies began.
    before: Report,
    rest: Duration,
    rests_until: Time,
    /// Time with copies since the guard acted for the last time.
    calm: Duration,
}

/// What the server told over some seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Report {
    /// Share of our packets that did not arrive.
    loss: f64,
    /// Median of the round trips, if there was any.
    round_trip: Option<Duration>,
}

impl Report {
    fn is_worse_than(&self, before: &Report) -> bool {
        let lost = self.loss > WORSE_TIMES * before.loss && self.loss >= before.loss + WORSE_BY;
        let slower = match (self.round_trip, before.round_trip) {
            (Some(now), Some(before)) => now > before + SLOWER_BY,
            _ => false,
        };
        lost || slower
    }
}

impl Default for Copies {
    fn default() -> Self {
        Self {
            guarded: true,
            patience: 1,
            quiet: 0,
            on: false,
            since: None,
            trips: Trips::default(),
            before: Report::default(),
            rest: FIRST_REST,
            rests_until: Time::ZERO,
            calm: Duration::ZERO,
        }
    }
}

impl Copies {
    /// Goes on whatever it does. Only to measure what the guard is for.
    pub fn without_guard() -> Self {
        Self {
            guarded: false,
            ..Self::default()
        }
    }

    /// As [`Self::without_guard`], and copies end only after so many reports in a row with little loss. With three this
    /// is the rule of the second exam. The client has [`CopySwitch`](brmble_proto::copies::CopySwitch), and a test holds
    /// the two against each other.
    #[cfg(test)]
    fn patient(patience: u32) -> Self {
        Self {
            patience,
            ..Self::without_guard()
        }
    }

    pub fn are_on(&self) -> bool {
        self.on
    }

    /// The server answered a ping over UDP after this time.
    pub fn round_trip(&mut self, time: Duration) {
        self.trips.add(time);
    }

    /// The server told how many packets over UDP it got from us in this connection.
    pub fn reported(&mut self, now: Time, counted: CryptStats) {
        let Some((since, before)) = self.since else {
            return self.count_from(now, counted);
        };
        // The numbers run over. A packet that comes late is no longer lost, so that one can go down.
        let good = counted.good.wrapping_sub(before.good) as i32;
        let lost = counted.lost.wrapping_sub(before.lost) as i32;
        let time = now.saturating_sub(since);
        if good < 0 || time > LONGEST {
            return self.count_from(now, counted);
        }
        let (good, lost) = (good as u32, lost.max(0) as u32);
        let packets = good.saturating_add(lost);
        if packets < ENOUGH_PACKETS || time < SHORTEST {
            return;
        }
        let report = Report {
            loss: f64::from(lost) / f64::from(packets),
            round_trip: self.trips.median(),
        };
        self.count_from(now, counted);
        self.decide(now, time, report);
    }

    fn decide(&mut self, now: Time, time: Duration, report: Report) {
        if !self.on {
            self.on = report.loss >= BEGIN && now >= self.rests_until;
            self.quiet = 0;
            self.before = report;
            return;
        }
        if self.guarded && report.is_worse_than(&self.before) {
            self.on = false;
            self.rests_until = now + self.rest;
            self.rest = (self.rest * 2).min(LONGEST_REST);
            self.calm = Duration::ZERO;
            return;
        }
        self.calm += time;
        if self.calm >= TRUSTED {
            self.rest = FIRST_REST;
        }
        self.quiet = if report.loss > END { 0 } else { self.quiet + 1 };
        self.on = self.quiet < self.patience;
    }

    fn count_from(&mut self, now: Time, counted: CryptStats) {
        self.since = Some((now, counted));
        self.trips = Trips::default();
    }
}

/// The last round trips.
#[derive(Debug, Clone, Copy, Default)]
struct Trips {
    times: [Duration; TRIPS],
    count: usize,
}

impl Trips {
    fn add(&mut self, time: Duration) {
        self.times[self.count % TRIPS] = time;
        self.count += 1;
    }

    fn median(mut self) -> Option<Duration> {
        let times = &mut self.times[..self.count.min(TRIPS)];
        times.sort_unstable();
        times.get(times.len() / 2).copied()
    }
}

#[cfg(test)]
mod tests {
    use brmble_proto::copies::{CopySwitch, Reported};

    use super::*;

    /// A sender of 500 packets in every 5 s.
    #[derive(Default)]
    struct Rig {
        copies: Copies,
        now: Time,
        counted: CryptStats,
    }

    impl Rig {
        fn new() -> Rig {
            let mut rig = Rig::default();
            rig.copies.reported(rig.now, rig.counted);
            rig
        }

        /// The next report: percents that got lost, and the round trip in ms. Returns whether copies are on.
        fn report(&mut self, loss: u32, round_trip: u64) -> bool {
            self.report_of(500, loss, round_trip)
        }

        fn report_of(&mut self, packets: u32, loss: u32, round_trip: u64) -> bool {
            self.report_lost(packets, packets * loss / 100, round_trip)
        }

        fn report_lost(&mut self, packets: u32, lost: u32, round_trip: u64) -> bool {
            for _ in 0..20 {
                self.copies.round_trip(Duration::from_millis(round_trip));
            }
            self.now += Duration::from_secs(5);
            self.counted.good = self.counted.good.wrapping_add(packets - lost);
            self.counted.lost = self.counted.lost.wrapping_add(lost);
            self.copies.reported(self.now, self.counted);
            self.copies.are_on()
        }

        /// Seconds until copies are on with 10% loss.
        fn seconds_off(&mut self) -> u64 {
            let start = self.now;
            while !self.report(10, 40) {
                assert!(self.now < start + Duration::from_secs(3600));
            }
            (self.now - start).as_secs()
        }
    }

    #[test]
    fn begins_at_5_percent_and_ends_at_2_and_a_half() {
        let mut rig = Rig::new();
        assert!(!rig.report(0, 40));
        assert!(!rig.report_lost(1000, 49, 40));
        assert!(rig.report_lost(1000, 50, 40));
        assert!(rig.report_lost(1000, 26, 40));
        assert!(!rig.report_lost(1000, 25, 40));
    }

    #[test]
    fn who_is_patient_ends_after_some_quiet_reports_in_a_row() {
        let mut rig = Rig::new();
        rig.copies = Copies::patient(3);
        rig.copies.reported(rig.now, rig.counted);
        assert!(!rig.report(4, 40));
        assert!(rig.report(5, 40));
        assert!(rig.report(0, 40) && rig.report(2, 40) && rig.report(3, 40));
        assert!(rig.report(2, 40) && rig.report(2, 40) && !rig.report(2, 40));
        // As much later as the first time.
        assert!(!rig.report(4, 40));
        assert!(rig.report(50, 40) && rig.report(0, 400) && rig.report(0, 400));
        assert!(!rig.report(0, 400));
        assert!(!rig.report_lost(1000, 49, 40));
    }

    /// While the answers come every 5 s, each within a second and about enough packets. That is what the exam had.
    #[test]
    fn the_client_switches_when_the_exam_did() {
        let mut random = 1_u64;
        let mut below = |end: u32| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            ((random >> 33) % u64::from(end)) as u32
        };
        let mut switched = 0;
        for call in 0..200 {
            let (mut exam, mut client) = (Copies::patient(3), CopySwitch::default());
            let mut counted = CryptStats::default();
            let mut before = false;
            for number in 0..200 {
                let asked = Duration::from_secs(5 * number);
                let answered = asked + Duration::from_millis(below(1000).into());
                let packets = 100 + below(450);
                // Often around the limits, and often none.
                let lost = match below(3) {
                    0 => 0,
                    1 => packets * below(80) / 1000,
                    _ => packets * below(400) / 1000,
                };
                counted.good = counted.good.wrapping_add(packets - lost);
                counted.lost = counted.lost.wrapping_add(lost);
                exam.reported(answered, counted);
                client.reported(Reported {
                    asked,
                    answered,
                    counted,
                });
                let on = client.is_on(answered);
                assert_eq!(on, exam.are_on(), "call {call}, answer {number}");
                switched += u32::from(on != before);
                before = on;
            }
        }
        assert!(switched > 1000, "{switched}");
    }

    #[test]
    fn stops_when_much_more_gets_lost_than_before() {
        for (before, now, on) in [
            (10, 15, true),
            (10, 16, false),
            // Half more, but only 3 points.
            (6, 9, true),
            (6, 11, false),
            (30, 44, true),
            (30, 46, false),
        ] {
            let mut rig = Rig::new();
            assert!(rig.report(before, 40));
            assert_eq!(rig.report(now, 40), on, "{before} to {now}");
        }
    }

    #[test]
    fn stops_when_packets_begin_to_wait_for_each_other() {
        for (round_trip, on) in [(80, true), (81, false)] {
            let mut rig = Rig::new();
            assert!(rig.report(10, 40));
            assert_eq!(rig.report(10, round_trip), on, "{round_trip}");
        }
        // Without an answer to compare with, only the loss counts.
        let mut rig = Rig::new();
        rig.report(10, 40);
        rig.copies.before.round_trip = None;
        assert!(rig.report(10, 500));
    }

    /// Things can also get worse slowly. Every report is compared with that of before the copies.
    #[test]
    fn also_notices_it_when_it_comes_slowly() {
        let mut rig = Rig::new();
        assert!(rig.report(10, 40));
        assert!(rig.report(12, 40));
        assert!(rig.report(14, 40));
        assert!(!rig.report(16, 40));
    }

    #[test]
    fn stays_off_for_longer_each_time() {
        let mut rig = Rig::new();
        assert!(rig.report(10, 40));
        for seconds in [60, 120, 240, 480, 960, 960] {
            assert!(!rig.report(50, 40));
            assert_eq!(rig.seconds_off(), seconds);
        }
        // Ten minutes that went well.
        for _ in 0..120 {
            assert!(rig.report(10, 40));
        }
        assert!(!rig.report(50, 40));
        assert_eq!(rig.seconds_off(), 60);
    }

    #[test]
    fn too_few_packets_or_too_short_a_time_say_nothing() {
        let mut rig = Rig::new();
        // Single words. Together they are enough.
        assert!(!rig.report_of(60, 50, 40));
        assert!(rig.report_of(60, 50, 40));
        // Nobody speaks for a while, and only pings arrive.
        for _ in 0..20 {
            assert!(rig.report_of(5, 0, 40));
        }
        // The server answers twice in a row.
        assert!(rig.report(10, 40));
        rig.now -= Duration::from_secs(3);
        assert!(rig.report(0, 40));
        assert!(!rig.report(0, 40));
    }

    #[test]
    fn numbers_run_over() {
        let mut rig = Rig::default();
        rig.counted.good = u32::MAX - 100;
        rig.counted.lost = u32::MAX - 10;
        rig.copies.reported(rig.now, rig.counted);
        assert!(rig.report(10, 40));
        // More late packets came than got lost since the last time.
        rig.counted.lost = rig.counted.lost.wrapping_sub(40);
        assert!(!rig.report(5, 40));
    }
}
