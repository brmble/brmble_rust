//! Keeps our control messages below the rate at which the server silently drops them.

use std::time::Duration;

use crate::Time;

/// One less than the server's burst of 5 (`murmur/Meta.cpp`).
const BURST: u32 = 4;

/// The server frees one place per second. It counts whole seconds since the last time it freed one
/// and forgets the rest, so this copy of its method (`LeakyBucket` in `murmur/ServerUser.cpp`) runs
/// a little slower to stay behind it when the network changes the spacing of our messages.
const PERIOD: Duration = Duration::from_millis(1100);

pub(super) struct RateLimiter {
    used: u32,
    since: Time,
}

impl RateLimiter {
    pub fn new(now: Time) -> Self {
        Self {
            used: 0,
            since: now,
        }
    }

    /// Takes a place for one message, if there is one.
    pub fn take(&mut self, now: Time) -> bool {
        let freed = now.saturating_sub(self.since).as_millis() / PERIOD.as_millis();
        if freed > 0 {
            self.used = self
                .used
                .saturating_sub(u32::try_from(freed).unwrap_or(u32::MAX));
            self.since = now;
        }
        if self.used >= BURST {
            return false;
        }
        self.used += 1;
        true
    }

    /// Whether all places are free. It only looks: every message that the server counts makes it forget
    /// a part of a second, and one that is not sent must not do that here.
    pub fn is_empty(&self, now: Time) -> bool {
        self.used == 0 || self.empty_at() <= now
    }

    /// When all places are free, if nothing takes one before.
    pub fn empty_at(&self) -> Time {
        self.since + PERIOD * self.used
    }

    /// When the next place becomes free, after [`take`](Self::take) returned false.
    pub fn free_at(&self) -> Time {
        self.since + PERIOD
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // Ported from Mumble v1.5.939, `LeakyBucket::ratelimit` in src/murmur/ServerUser.cpp.
    // Copyright (C) 2005-2023 The Mumble Developers. BSD-3-Clause, see LICENSE-mumble.txt.
    struct ServerBucket {
        tokens: u64,
        since: u64,
    }

    impl ServerBucket {
        fn accepts(&mut self, now_ms: u64) -> bool {
            let drained = now_ms.saturating_sub(self.since) / 1000;
            if drained > 0 {
                self.since = now_ms;
            }
            self.tokens = self.tokens.saturating_sub(drained);
            if self.tokens >= 5 {
                return false;
            }
            self.tokens += 1;
            true
        }
    }

    proptest! {
        /// Whatever the user does, the server never drops a message, even with 50 ms of jitter.
        #[test]
        fn server_never_limits_us(
            steps in prop::collection::vec((0..3000u64, 0..50u64, any::<bool>()), 1..400),
        ) {
            let mut ours = RateLimiter::new(Time::ZERO);
            let mut server = ServerBucket { tokens: 0, since: 0 };
            let mut now = 0;
            let mut arrival = 0;
            for (gap, delay, is_text) in steps {
                now += gap;
                let time = Duration::from_millis(now);
                if (!is_text || ours.is_empty(time)) && ours.take(time) {
                    arrival = arrival.max(now + delay);
                    prop_assert!(server.accepts(arrival));
                }
            }
        }
    }

    #[test]
    fn all_places_are_free_when_promised() {
        let mut limiter = RateLimiter::new(Time::ZERO);
        assert!(limiter.is_empty(Time::ZERO));
        for _ in 0..3 {
            assert!(limiter.take(Duration::from_millis(300)));
        }
        let empty = limiter.empty_at();
        assert!(!limiter.is_empty(empty - Duration::from_millis(1)));
        assert!(limiter.is_empty(empty));
        // Four changes fit now, so three after a text.
        assert_eq!((0..9).filter(|_| limiter.take(empty)).count(), 4);
    }

    #[test]
    fn a_place_is_free_when_promised() {
        let mut limiter = RateLimiter::new(Time::ZERO);
        let now = Duration::from_millis(300);
        assert_eq!((0..9).filter(|_| limiter.take(now)).count(), BURST as usize);
        let free = limiter.free_at();
        assert!(!limiter.take(free - Duration::from_millis(1)));
        assert!(limiter.take(free));
        assert!(!limiter.take(free));
    }
}
