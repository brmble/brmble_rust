//! Decides whether voice goes over UDP or through the TCP tunnel.
//!
//! Only the answer to a ping proves that UDP works in both directions. A missing answer proves
//! nothing, because pings get lost like any packet. So UDP counts as dead after [`DEAD_AFTER`]
//! without any answer, while pings follow each other quickly from the first one that is overdue.
//! That time decides how much of a conversation gets lost, and how often a network that only loses
//! packets looks dead. `tests/fallback.rs` in `brmble-testkit` measures both.

use std::collections::VecDeque;
use std::time::Duration;

use crate::Time;
use crate::crypt::CryptState;

/// Time between pings while they are answered and nobody talks.
pub(super) const PING_INTERVAL: Duration = Duration::from_secs(5);
/// The same during a conversation, and until UDP works for the first time.
const QUICK_PING: Duration = Duration::from_secs(1);
/// The same while we talk ourselves. Nothing else tells whether our voice arrives. Voice of others
/// speaks for itself.
const TALK_PING: Duration = Duration::from_millis(250);
/// A conversation goes on until this long after the last voice.
const CONVERSATION: Duration = Duration::from_secs(10);

/// How much longer than the last round trip an answer may take before we doubt.
const OVERDUE: Duration = Duration::from_millis(100);
/// Voice of others that stops for this long without an end makes us ask at once.
const VOICE_GAP: Duration = Duration::from_millis(150);
/// Time between pings while we doubt.
const PROBE: Duration = Duration::from_millis(50);
/// UDP counts as dead when a ping and all after it were not answered for this long, on top of the
/// round trip.
const DEAD_AFTER: Duration = Duration::from_millis(800);
/// An answer over TCP within this time, on top of the round trip, shows that nothing had to be sent
/// twice. TCP waits at least 0.2 s before it does that.
const PROMPT: Duration = Duration::from_millis(200);
/// A ping that leaves this much too late means that the program or the computer stood still. The
/// answers of that time may still wait in the socket, so silence only counts from here on.
const STOOD_STILL: Duration = Duration::from_millis(100);
/// An answer that took longer does not count, whichever way voice takes. This is the only limit for
/// the round trip: two of them could call the same network good and dead in turn.
const TOO_LATE: Duration = Duration::from_secs(3);

/// Most pings without an answer that are remembered: all that leave until an answer to the first one
/// would be [`TOO_LATE`]. UDP can stay silent for longer than that when the tunnel cannot take over.
/// Then later ones are left out: the first one says since when UDP is silent, and an answer to any of
/// them takes away all that are older.
const MAX_UNANSWERED: usize = (TOO_LATE.as_millis() / PROBE.as_millis()) as usize;

/// Time between pings after UDP died.
const RETRY_PING: Duration = Duration::from_millis(500);
/// Answers have to come for this long before voice takes UDP again.
const GOOD_RUN: Duration = Duration::from_millis(1500);
/// Longest time between two answers in that.
const GOOD_RUN_GAP: Duration = Duration::from_millis(1200);
/// Shortest time in the tunnel. Doubles every time that UDP dies again soon, so that voice does not
/// swing between the two.
const FIRST_HOLD: Duration = Duration::from_secs(2);
const LONGEST_HOLD: Duration = Duration::from_secs(60);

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
    /// While UDP is in use: the pings since the last one that was answered, oldest first. At most
    /// [`MAX_UNANSWERED`].
    unanswered: VecDeque<Time>,
    /// Last voice in either direction, over UDP or the tunnel.
    last_voice: Option<Time>,
    /// Last voice of ours.
    last_spoken: Option<Time>,
    /// Last voice of others over UDP, if more should follow.
    heard: Option<Time>,
    /// Start of the current period with working UDP, or of the last one. `None` if it never worked
    /// in this connection.
    up_since: Option<Time>,
    /// Since when voice is in the tunnel.
    down_since: Time,
    /// Shortest time in the tunnel after the last fallback.
    hold: Duration,
    /// Last answer, and since when they come without a long break.
    last_answer: Option<Time>,
    /// When the latest ping over TCP left, until it is answered.
    tunnel_asked: Option<Time>,
    /// When the latest one left with an answer that took long, and the latest one that shows that the
    /// tunnel works.
    tunnel_slow: Option<Time>,
    tunnel_worked: Option<Time>,
    good_since: Time,
    failures: u32,
    last_good: Time,
    next_resync: Time,
    next_claim: Time,
}

/// What must happen next to a ping being sent.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Fallback {
    None,
    /// Send a ping over TCP. Voice leaves UDP only when one is answered that left since UDP is
    /// silent.
    AskTunnel,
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
            unanswered: VecDeque::new(),
            last_voice: None,
            last_spoken: None,
            heard: None,
            up_since: None,
            down_since: now,
            hold: FIRST_HOLD,
            last_answer: None,
            tunnel_asked: None,
            tunnel_slow: None,
            tunnel_worked: None,
            good_since: now,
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
        let within = |since: Option<Time>, time| since.is_some_and(|since| last < since + time);
        let conversation = within(self.last_voice, CONVERSATION);
        if self.route == Route::Tunnel {
            let lately = within(Some(self.down_since.max(self.answered_at())), RESTORE_AFTER);
            return last
                + match (lately, self.up_since) {
                    (true, Some(_)) => RETRY_PING,
                    (true, None) => QUICK_PING,
                    (false, _) if conversation => QUICK_PING,
                    (false, _) => PING_INTERVAL,
                };
        }
        let regular = if within(self.last_spoken, TALK_PING) {
            TALK_PING
        } else if conversation {
            QUICK_PING
        } else {
            PING_INTERVAL
        };
        let overdue = self.first_unanswered().map(|first| first + OVERDUE);
        let silent = self.heard.map(|heard| heard + VOICE_GAP);
        let silent = silent.filter(|silent| last < *silent);
        [overdue.map(|time| time.max(last + PROBE)), silent]
            .into_iter()
            .flatten()
            .fold(last + regular, Time::min)
    }

    /// When the first ping without an answer was sent, plus a round trip, which is below [`TOO_LATE`].
    fn first_unanswered(&self) -> Option<Time> {
        Some(*self.unanswered.front()? + self.round_trip.unwrap_or_default())
    }

    fn answered_at(&self) -> Time {
        self.last_answer.unwrap_or_default()
    }

    /// Our own voice leaves, over UDP or the tunnel.
    pub fn spoken(&mut self, now: Time) {
        self.last_voice = Some(now);
        self.last_spoken = Some(now);
    }

    /// Voice of somebody else arrived.
    pub fn heard(&mut self, now: Time, route: Route, last: bool) {
        self.last_voice = Some(now);
        self.heard = (route == Route::Udp && !last).then_some(now);
    }

    /// Books the ping that is sent now, and whether the ones before were answered.
    pub fn ping_sent(&mut self, now: Time) -> Fallback {
        if now > self.next_ping() + STOOD_STILL {
            self.unanswered.clear();
        }
        self.last_ping = Some(now);
        if self.route == Route::Tunnel {
            return Fallback::None;
        }
        if !self.is_dead(now) {
            if self.unanswered.len() < MAX_UNANSWERED {
                self.unanswered.push_back(now);
            }
            // The answer comes a round trip later. That is just before UDP counts as dead.
            let first = self.unanswered.front().copied();
            let soon = first.is_some_and(|first| now + PROBE >= first + DEAD_AFTER);
            return if soon && self.tunnel_asked.max(self.tunnel_worked) < first {
                Fallback::AskTunnel
            } else {
                Fallback::None
            };
        }
        let was_stable = self
            .up_since
            .is_some_and(|since| now >= since + PROVEN_STABLE);
        if was_stable {
            self.hold = FIRST_HOLD;
        }
        self.unanswered.clear();
        self.heard = None;
        self.route = Route::Tunnel;
        self.down_since = now;
        Fallback::ToTunnel { was_stable }
    }

    /// UDP is silent for too long, and the tunnel is not.
    ///
    /// TCP crosses the same network. If it is silent as well, UDP is not the problem, and what goes
    /// through the tunnel gets there later or not at all. So the tunnel first has to answer a ping
    /// that left since UDP is silent. Until then voice stays on UDP, and the first of the two that
    /// answers gets it.
    ///
    /// This is only asked when the next ping over UDP leaves. So when the network is back, an answer
    /// over UDP that comes together with the one over TCP still counts.
    fn is_dead(&self, now: Time) -> bool {
        let silent = self
            .first_unanswered()
            .is_some_and(|first| now >= first + DEAD_AFTER);
        silent && self.tunnel_worked >= self.unanswered.front().copied()
    }

    /// A ping leaves over TCP.
    pub fn tunnel_asked(&mut self, now: Time) {
        self.tunnel_asked = Some(now);
    }

    /// The server sent a ping back over TCP. Only the first answer to the latest one counts. TCP
    /// keeps the order, so an older one says less, and the latest is still on its way.
    ///
    /// So a tunnel that needs longer than [`PING_INTERVAL`] never gets the voice. That is too late
    /// for a conversation anyway.
    pub fn tunnel_answered(&mut self, now: Time, timestamp: u64) {
        // The timestamp is rounded. From here on the exact time counts: the first ping over UDP that
        // got lost may have left at the same moment.
        let latest = |asked: &mut Time| super::timestamp(*asked) == timestamp;
        let Some(asked) = self.tunnel_asked.take_if(latest) else {
            return;
        };
        let prompt = now <= asked + self.round_trip.unwrap_or_default() + PROMPT;
        let first = self.unanswered.front().copied();
        if prompt || first.is_some() && self.tunnel_slow >= first {
            self.tunnel_worked = Some(asked);
        } else {
            // It may have been stuck, and then it does not say how the tunnel is now. Ask again if
            // UDP stays silent. If that one takes long too, the tunnel is just slow.
            self.tunnel_slow = Some(asked);
        }
    }

    /// The server sent a ping back. Returns true if voice now goes over UDP again.
    pub fn answered(&mut self, now: Time, timestamp: u64) -> bool {
        let sent = Duration::from_micros(timestamp);
        let Some(age) = now.checked_sub(sent).filter(|age| *age < TOO_LATE) else {
            return false;
        };
        self.round_trip = Some(age);
        // The ones before it were lost, and that no longer matters.
        while let Some(first) = self.unanswered.front()
            && first.as_micros() <= sent.as_micros()
        {
            self.unanswered.pop_front();
        }
        if self
            .last_answer
            .is_none_or(|last| now > last + GOOD_RUN_GAP)
        {
            self.good_since = now;
        }
        self.last_answer = Some(now);
        let proven = self.up_since.is_none()
            || now >= (self.good_since + GOOD_RUN).max(self.down_since + self.hold);
        proven && self.came_up(now)
    }

    /// The server sent voice over UDP. That proves the first time that both directions work, because
    /// the server only knows our address from our ping. Later it says nothing about our direction.
    pub fn voice_received(&mut self, now: Time) -> bool {
        self.up_since.is_none() && self.came_up(now)
    }

    fn came_up(&mut self, now: Time) -> bool {
        if self.route == Route::Udp {
            return false;
        }
        if self.up_since.is_some() {
            self.hold = (self.hold * 2).min(LONGEST_HOLD);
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
        if self.route == Route::Udp {
            return None;
        }
        // As long as answers come, it returns by itself.
        let earliest = not_before.max(self.down_since.max(self.answered_at()) + RESTORE_AFTER);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// UDP works for a moment and then never again. The server answers over TCP, but always after the
    /// next ping left there, so that voice stays on UDP.
    fn dead_udp_and_a_tunnel_that_is_too_slow() -> (UdpLink, Time) {
        let mut now = Duration::from_secs(100);
        let mut link = UdpLink::new(CryptState::new(&[0; 16], [0; 16], [0; 16]), now);
        link.ping_sent(now);
        assert!(link.answered(now, crate::session::timestamp(now)));

        let end = now + Duration::from_secs(600);
        let mut asked = now;
        while now < end {
            now = link.next_ping();
            let fallback = link.ping_sent(now);
            if fallback == Fallback::AskTunnel || now >= asked + PING_INTERVAL {
                link.tunnel_asked(now);
                link.tunnel_answered(now, crate::session::timestamp(asked));
                asked = now;
            }
        }
        assert_eq!(link.route, Route::Udp);
        (link, now)
    }

    #[test]
    fn pings_without_an_answer_do_not_pile_up() {
        let (link, _) = dead_udp_and_a_tunnel_that_is_too_slow();
        assert_eq!(link.unanswered.len(), MAX_UNANSWERED);
        // It still knows since when UDP is silent.
        assert_eq!(link.unanswered[0], Duration::from_secs(105));
    }

    #[test]
    fn the_first_way_that_answers_gets_the_voice_after_a_long_silence() {
        let (mut link, now) = dead_udp_and_a_tunnel_that_is_too_slow();
        link.tunnel_asked(now);
        link.tunnel_answered(now, crate::session::timestamp(now));
        let fallback = link.ping_sent(link.next_ping());
        assert_eq!(fallback, Fallback::ToTunnel { was_stable: true });

        let (mut link, now) = dead_udp_and_a_tunnel_that_is_too_slow();
        link.answered(now, crate::session::timestamp(now));
        assert!(link.unanswered.is_empty());
        assert_eq!(link.ping_sent(link.next_ping()), Fallback::None);
        assert_eq!(link.route, Route::Udp);
    }
}
