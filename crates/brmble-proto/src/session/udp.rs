//! Decides whether voice goes over UDP or through the TCP tunnel.

use std::time::Duration;

use crate::Time;
use crate::crypt::CryptState;

/// Time between pings while they are answered and nobody talks.
pub(super) const PING_INTERVAL: Duration = Duration::from_secs(5);
/// Time between pings otherwise. Three misses then cost a conversation at most 4 s.
const QUICK_PING: Duration = Duration::from_secs(1);
/// A conversation goes on until this long after the last voice.
const CONVERSATION: Duration = Duration::from_secs(10);
/// Unanswered pings in a row after which UDP counts as dead.
const MAX_MISSES: u32 = 3;
/// Time without UDP after which only a new connection can help. The server links a session to a UDP
/// address once, so after a new port or address it never recognises us again.
const RESTORE_AFTER: Duration = Duration::from_secs(30);
/// Nobody spoke for this long: a good moment to reconnect.
const PAUSE: Duration = Duration::from_secs(2);
/// Longest wait for such a moment.
const MAX_PAUSE_WAIT: Duration = Duration::from_secs(60);
/// UDP must have worked this long before a second reconnect may repair it.
const PROVEN_STABLE: Duration = Duration::from_secs(600);
/// Failed packets in a row after which we ask for the nonce of the server.
const RESYNC_FAILURES: u32 = 10;
/// Time without a good packet after which one failure is enough, as in Mumble. After an outage only
/// our pings are answered, so ten failures would take too long.
const RESYNC_SILENCE: Duration = Duration::from_secs(5);
/// Shortest time between two such requests.
const RESYNC_INTERVAL: Duration = Duration::from_secs(5);
/// Time the server gets to follow us from the tunnel to UDP.
const CLAIM_INTERVAL: Duration = Duration::from_secs(5);
/// The same right after the change. The server handles TCP and UDP on different threads, so our last
/// ping through the tunnel can come after our first claim and undo it.
const QUICK_CLAIM: Duration = Duration::from_secs(1);
/// How long after the change that can happen.
const QUICK_CLAIMS: Duration = Duration::from_secs(10);

/// How voice travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Udp,
    /// Inside the TLS connection. Slower, but it works wherever the connection does.
    Tunnel,
}

pub(super) struct UdpLink {
    pub crypt: CryptState,
    pub route: Route,
    pub round_trip: Option<Duration>,
    last_ping: Option<Time>,
    /// Last voice in either direction, over UDP or the tunnel.
    last_voice: Option<Time>,
    unanswered: bool,
    misses: u32,
    /// Start of the current period with working UDP, if it ever worked in this connection.
    up_since: Option<Time>,
    /// Since when UDP counts as dead.
    down_since: Option<Time>,
    failures: u32,
    last_good: Time,
    next_resync: Time,
    next_claim: Time,
}

/// What must happen next to a ping being sent.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Fallback {
    None,
    /// UDP just died.
    ToTunnel {
        /// It had worked long enough to be worth a reconnect, also after an earlier one.
        was_stable: bool,
    },
}

impl UdpLink {
    pub fn new(crypt: CryptState, now: Time) -> Self {
        Self {
            crypt,
            route: Route::Tunnel,
            round_trip: None,
            last_ping: None,
            last_voice: None,
            unanswered: false,
            misses: 0,
            up_since: None,
            down_since: None,
            failures: 0,
            last_good: now,
            next_resync: now,
            next_claim: now,
        }
    }

    pub fn next_ping(&self) -> Time {
        let Some(last) = self.last_ping else {
            return Time::ZERO;
        };
        let retrying = self.unanswered
            && self
                .down_since
                .is_none_or(|since| last < since + RESTORE_AFTER);
        let talking = self
            .last_voice
            .is_some_and(|voice| last < voice + CONVERSATION);
        let quick = retrying || talking;
        last + if quick { QUICK_PING } else { PING_INTERVAL }
    }

    /// Voice was sent or received, over UDP or the tunnel.
    pub fn voice(&mut self, now: Time) {
        self.last_voice = Some(now);
    }

    /// Books the ping that is sent now, and whether the ones before were answered.
    pub fn ping_sent(&mut self, now: Time) -> Fallback {
        let mut fallback = Fallback::None;
        if self.unanswered {
            self.misses = self.misses.saturating_add(1);
            if self.misses == MAX_MISSES {
                self.down_since = Some(now);
                if self.route == Route::Udp {
                    self.route = Route::Tunnel;
                    fallback = Fallback::ToTunnel {
                        was_stable: self
                            .up_since
                            .is_some_and(|since| now >= since + PROVEN_STABLE),
                    };
                }
            }
        }
        self.unanswered = true;
        self.last_ping = Some(now);
        fallback
    }

    /// The server sent a ping back. Returns true if voice now goes over UDP again.
    pub fn answered(&mut self, now: Time, timestamp: u64) -> bool {
        // An answer that took longer than we wait before giving up does not count.
        let Some(age) = now
            .checked_sub(Duration::from_micros(timestamp))
            .filter(|age| *age < QUICK_PING * MAX_MISSES)
        else {
            return false;
        };
        self.round_trip = Some(age);
        self.unanswered = false;
        self.came_up(now)
    }

    /// The server sent voice over UDP. That proves the first time that both directions work, because
    /// the server only knows our address from our ping. Later it says nothing about our direction.
    pub fn voice_received(&mut self, now: Time) -> bool {
        self.up_since.is_none() && self.came_up(now)
    }

    fn came_up(&mut self, now: Time) -> bool {
        self.down_since = None;
        self.misses = 0;
        if self.route == Route::Udp {
            return false;
        }
        self.route = Route::Udp;
        self.up_since = Some(now);
        self.next_claim = now;
        true
    }

    /// Whether to tell the server to use UDP, after it sent voice through the tunnel or we changed
    /// to UDP. Says yes at most once per [`CLAIM_INTERVAL`], or [`QUICK_CLAIM`] after a change.
    pub fn should_claim(&mut self, now: Time) -> bool {
        if self.route != Route::Udp || now < self.next_claim {
            return false;
        }
        let changed = self
            .up_since
            .is_some_and(|since| now < since + QUICK_CLAIMS);
        self.next_claim = now + if changed { QUICK_CLAIM } else { CLAIM_INTERVAL };
        true
    }

    /// When to reconnect because UDP worked in this connection and is gone.
    pub fn restore_at(&self, not_before: Time) -> Option<Time> {
        self.up_since?;
        let earliest = not_before.max(self.down_since? + RESTORE_AFTER);
        let pause = self.last_voice.map_or(Time::ZERO, |voice| voice + PAUSE);
        Some(earliest.max(pause.min(earliest + MAX_PAUSE_WAIT)))
    }

    pub fn decrypted(&mut self, now: Time) {
        self.failures = 0;
        self.last_good = now;
    }

    /// Whether to ask the server for its nonce after a packet that did not decrypt.
    pub fn should_resync(&mut self, now: Time) -> bool {
        self.failures = self.failures.saturating_add(1);
        let needed = self.failures >= RESYNC_FAILURES || now > self.last_good + RESYNC_SILENCE;
        if !needed || now < self.next_resync {
            return false;
        }
        self.next_resync = now + RESYNC_INTERVAL;
        true
    }
}
