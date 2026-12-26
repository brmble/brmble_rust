//! Decides whether voice goes over UDP or through the TCP tunnel.

use std::time::Duration;

use crate::Time;
use crate::crypt::CryptState;

/// Time between pings while they are answered.
pub(super) const PING_INTERVAL: Duration = Duration::from_secs(5);
/// Time to wait for an answer before trying again.
const PING_RETRY: Duration = Duration::from_secs(1);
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
    pub next_ping: Time,
    last_ping: Time,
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
            next_ping: now,
            last_ping: now,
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
        self.last_ping = now;
        let hurry = self
            .down_since
            .is_none_or(|since| now < since + RESTORE_AFTER);
        self.next_ping = now + if hurry { PING_RETRY } else { PING_INTERVAL };
        fallback
    }

    /// The server sent a ping back. Returns true if voice now goes over UDP again.
    pub fn answered(&mut self, now: Time, timestamp: u64) -> bool {
        // An answer that took longer than we wait before giving up does not count.
        let Some(age) = now
            .checked_sub(Duration::from_micros(timestamp))
            .filter(|age| *age < PING_RETRY * MAX_MISSES)
        else {
            return false;
        };
        self.round_trip = Some(age);
        self.unanswered = false;
        self.next_ping = self.last_ping + PING_INTERVAL;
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
    /// to UDP. Says yes at most once per [`CLAIM_INTERVAL`].
    pub fn should_claim(&mut self, now: Time) -> bool {
        if self.route != Route::Udp || now < self.next_claim {
            return false;
        }
        self.next_claim = now + CLAIM_INTERVAL;
        true
    }

    /// When to reconnect because UDP worked in this connection and is gone.
    pub fn restore_at(&self, not_before: Time, last_voice: Time) -> Option<Time> {
        self.up_since?;
        let earliest = not_before.max(self.down_since? + RESTORE_AFTER);
        Some(earliest.max((last_voice + PAUSE).min(earliest + MAX_PAUSE_WAIT)))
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
