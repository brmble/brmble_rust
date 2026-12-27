//! When to keep more sound ready for the loudspeaker, and when less is enough again.
//!
//! More sound is more delay, so it should not stay after one bad moment. But going back too soon
//! gives another hole, and that is worse than delay. So:
//!
//! - **Up** by one step for each incident. Everything within [`INCIDENT`] is one: a computer that
//!   stops for a moment often leaves two or three holes.
//! - **Down** by one step after a time in which nothing would have gone wrong with that step less.
//!   A round in which it would have is a *close* one, and the time starts again. So a computer that
//!   needs the step all the time keeps it, and no hole is made to find that out.
//! - **Slower each time.** An incident after a step down says that the step was too soon. The next
//!   wait is twice as long, from [`FIRST_WAIT`] to [`LONGEST_WAIT`]. All is forgotten after the
//!   longest wait without any step left.

use std::time::Duration;

use crate::Time;

/// Everything that goes wrong in this time has one cause. In a run of 20 minutes on a real device
/// the holes of one incident were 33 ms apart (measured). Threads that got in the way of each other
/// were up to 201 ms late (measured).
pub(crate) const INCIDENT: Duration = Duration::from_millis(250);
/// How long it has to go well before a step down.
const FIRST_WAIT: Duration = Duration::from_secs(60);
const LONGEST_WAIT: Duration = Duration::from_secs(32 * 60);

pub(crate) struct Caution {
    /// When the last incident was: its first hole, or the end of that if it was a long one.
    incident: Option<Time>,
    /// There was no other hole since then.
    first: bool,
    /// Since when a step less would have been enough.
    calm: Time,
    wait: Duration,
    /// There was a step down since the last incident.
    lowered: bool,
}

impl Caution {
    pub fn new() -> Self {
        Self {
            incident: None,
            first: false,
            calm: Time::ZERO,
            wait: FIRST_WAIT,
            lowered: false,
        }
    }

    /// The device ran out of sound. `new` is false for the next part of the same hole. Returns
    /// whether to keep one step more.
    pub fn shortage(&mut self, now: Time, new: bool) -> bool {
        self.calm = now;
        if !new {
            if self.first {
                self.incident = Some(now);
            }
            return false;
        }
        self.first = self.incident.is_none_or(|at| now >= at + INCIDENT);
        if !self.first {
            return false;
        }
        self.incident = Some(now);
        if self.lowered {
            self.lowered = false;
            self.wait = (2 * self.wait).min(LONGEST_WAIT);
        }
        true
    }

    /// A round without a shortage. `close` says that there would have been one with a step less, and
    /// `steps` whether there is a step to go back. Returns whether to do that now.
    pub fn round(&mut self, now: Time, close: bool, steps: bool) -> bool {
        if close {
            self.calm = now;
        }
        let calm = now.saturating_sub(self.calm);
        if !steps {
            if calm >= LONGEST_WAIT {
                self.wait = FIRST_WAIT;
                self.lowered = false;
            }
            return false;
        }
        if calm < self.wait {
            return false;
        }
        self.calm = now;
        self.lowered = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUND: Duration = Duration::from_millis(7);

    fn secs(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    /// A computer that needs `needs(now)` steps at some moment, for as long as `end`. Returns the
    /// minutes in which there was a hole, and the average number of steps.
    fn run(end: Duration, needs: impl Fn(Time) -> u32) -> (Vec<u64>, f64) {
        let mut caution = Caution::new();
        let (mut now, mut steps, mut sum, mut rounds) = (Time::ZERO, 0, 0.0, 0.0);
        let mut holes = Vec::new();
        while now < end {
            now += ROUND;
            let needed = needs(now);
            if needed > steps {
                holes.push(now.as_secs() / 60);
                steps += u32::from(caution.shortage(now, true));
            } else if caution.round(now, needed == steps && steps > 0, steps > 0) {
                steps -= 1;
            }
            sum += f64::from(steps);
            rounds += 1.0;
        }
        (holes, sum / rounds)
    }

    /// Whether `now` is in the first round of a time that comes back `every` so often.
    fn is_start(now: Time, every: Duration) -> bool {
        now.as_nanos() % every.as_nanos() < ROUND.as_nanos()
    }

    #[test]
    fn one_incident_costs_one_minute() {
        let (holes, steps) = run(secs(3600), |_| 0);
        assert!(holes.is_empty() && steps == 0.0);
        let (holes, steps) = run(secs(3600), |now| {
            u32::from(now > secs(100) && now < secs(100) + ROUND * 2)
        });
        assert_eq!(holes.len(), 1);
        assert!((steps - 1.0 / 60.0).abs() < 1e-3, "{steps}");
    }

    #[test]
    fn a_need_that_stays_is_met_without_new_holes() {
        for needed in 1..4 {
            let (holes, steps) = run(
                secs(4 * 3600),
                |now| {
                    if now > secs(60) { needed } else { 0 }
                },
            );
            // Within one second, and then never again.
            assert!(holes.len() < 1_000 / 7 && holes.iter().all(|minute| *minute == 1));
            assert!(steps > f64::from(needed) * 0.99, "{steps}");
        }
    }

    /// The worst case: every step down is followed by the next incident at once.
    #[test]
    fn the_wait_doubles_up_to_half_an_hour() {
        let mut caution = Caution::new();
        let (mut now, mut waits) = (Time::ZERO, Vec::new());
        for _ in 0..8 {
            now += secs(1);
            assert!(caution.shortage(now, true));
            let begin = now;
            while !caution.round(now, false, true) {
                now += ROUND;
            }
            waits.push((now - begin).as_secs() / 60);
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 32, 32]);
        // An evening without trouble makes good again.
        for _ in 0..33 * 60 * 1000 / 7 {
            now += ROUND;
            assert!(!caution.round(now, false, false));
        }
        assert!(caution.shortage(now, true));
        assert_eq!(caution.wait, FIRST_WAIT);
    }

    #[test]
    fn a_long_hole_is_one_incident_until_its_end() {
        let mut caution = Caution::new();
        let mut now = secs(5);
        assert!(!caution.shortage(now, false));
        assert!(caution.shortage(now, true));
        for _ in 0..300 {
            now += ROUND;
            assert!(!caution.shortage(now, false));
        }
        assert!(!caution.shortage(now + Duration::from_millis(33), true));
        // The parts of another hole do not make it longer.
        assert!(!caution.shortage(now + Duration::from_millis(200), false));
        assert!(caution.shortage(now + Duration::from_millis(251), true));
    }

    /// Somebody who is too late every time gets a step four times a second until it is enough.
    #[test]
    fn holes_without_an_end_are_many_incidents() {
        let mut caution = Caution::new();
        let mut steps = 0;
        for round in 0..1_000 / 7 {
            steps += u32::from(caution.shortage(ROUND * round, round % 5 == 0));
        }
        assert_eq!(steps, 4);
    }

    /// Incidents at any distance never make it go up and down for long.
    #[test]
    fn it_does_not_swing() {
        for every in (10..2_000).step_by(37) {
            let (holes, _) = run(secs(4 * 3600), |now| u32::from(is_start(now, secs(every))));
            assert!(holes.len() <= 9, "{every}: {holes:?}");
        }
    }

    /// The same for incidents that take several steps. Each gets one step, also when that is too
    /// little, and so there are enough in the end. What comes back less often than the longest wait is
    /// not learned.
    #[test]
    fn what_needs_several_steps_is_learned_too() {
        for needed in 2..=4 {
            for every in (45..LONGEST_WAIT.as_secs()).step_by(37) {
                let (holes, _) = run(secs(16 * every), |now| {
                    if is_start(now, secs(every)) {
                        needed
                    } else {
                        0
                    }
                });
                // The first one is heard, and none of the last six.
                assert!(!holes.is_empty(), "{needed}, {every}");
                let is_early = |minute: &u64| minute * 60 < 10 * every;
                assert!(holes.iter().all(is_early), "{needed}, {every}: {holes:?}");
            }
        }
    }
}
