//! When a sender puts a copy of an older packet into every packet.
//!
//! A copy brings back speech that got lost, but it costs quality: both have to fit into the bits of one packet, and
//! who listens waits 20 ms longer. So copies are only worth it while much gets lost.
//!
//! All that a sender knows is how many of its packets the server got and missed, pings too. The server says so in its
//! answer to our ping over TCP, so about every five seconds. Nobody tells what gets lost between the server and a
//! listener.
//!
//! **The rule is about time and not about a number of answers,** because those come late or several at once when a
//! network is bad. An answer has two times: when we asked and when it came. The server counted somewhere in between.
//! So between two answers at least the time from when the first one came until we asked for the second one has passed.
//! Only that time counts. Whatever is not known well enough means no copies.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use crate::Time;
use crate::crypt::CryptStats;

/// Share of the packets that got lost at which copies begin and end. Measured: at 5% they are worth it and at 2%
/// they are not, see the README of `brmble-testkit`.
const BEGIN: f64 = 0.05;
const END: f64 = 0.025;

/// Fewer packets say too little: at 5% it is about five that got lost. In a second of speech there are a hundred.
const ENOUGH_PACKETS: u32 = 100;
/// A shorter piece of time says too little as well. We ask every 5 s, so an answer may take up to 1 s. When it takes
/// longer, or when we ask once more in between, two pieces count as one.
const SHORTEST: Duration = Duration::from_secs(4);
/// What was heard longer ago says nothing about now. This is six answers.
const LONGEST: Duration = Duration::from_secs(30);

/// Copies end after so much time with little loss, because losses come in bursts and a bad network has quiet times as
/// well. In the exam they ended after three answers in a row. Three pieces of 4 to 5 s are never less than this, and
/// two are always less.
const CALM: Duration = Duration::from_secs(12);

/// What the server told about our packets over UDP in this connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reported {
    pub asked: Time,
    pub answered: Time,
    pub counted: CryptStats,
}

/// Decides whether to send copies. See the [module](self).
#[derive(Debug, Clone, Default)]
pub struct CopySwitch {
    on: bool,
    /// Where the piece of time begins that has not counted yet.
    since: Option<Reported>,
    /// What the last answer said, also if that was too little to count.
    newest: CryptStats,
    /// How long little got lost by now, while copies are on.
    calm: Duration,
}

/// What a sender heard, and what the rule made of it. As text it is one line, so that a real call can be looked at
/// afterwards and given to the same rule again.
///
/// It has times since the client was started and numbers, and never a name or an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyNews {
    /// The server answered while voice went over UDP.
    Reported(Reported),
    /// What was counted until here says nothing any more, and no answer said so: voice goes over TCP, the encryption
    /// began again, or the connection ended.
    Anew { at: Time },
    /// Copies begin or end.
    Switched { at: Time, on: bool },
}

/// Every line begins with this.
const LINE: &str = "copies:";

impl fmt::Display for CopyNews {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // To the nanosecond, so that the same rule decides the same.
        let seconds = |time: Time| format!("{}.{:09}", time.as_secs(), time.subsec_nanos());
        match self {
            Self::Reported(reported) => {
                let CryptStats {
                    good,
                    late,
                    lost,
                    resync,
                } = reported.counted;
                let (asked, answered) = (seconds(reported.asked), seconds(reported.answered));
                write!(
                    f,
                    "{LINE} asked {asked} answered {answered} good {good} late {late} lost {lost} resync {resync}"
                )
            }
            Self::Anew { at } => write!(f, "{LINE} anew {}", seconds(*at)),
            Self::Switched { at, on: true } => write!(f, "{LINE} on {}", seconds(*at)),
            Self::Switched { at, on: false } => write!(f, "{LINE} off {}", seconds(*at)),
        }
    }
}

/// This line is not one of [`CopyNews`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoCopyNews;

impl fmt::Display for NoCopyNews {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("this line says nothing about copies")
    }
}

impl std::error::Error for NoCopyNews {}

impl FromStr for CopyNews {
    type Err = NoCopyNews;

    fn from_str(line: &str) -> Result<Self, NoCopyNews> {
        fn time(text: &str) -> Option<Time> {
            let (seconds, nanos) = text.split_once('.')?;
            let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
            let nanos = Some(nanos).filter(|nanos| nanos.len() == 9 && digits(nanos))?;
            Some(Time::new(seconds.parse().ok()?, nanos.parse().ok()?))
        }
        fn read(line: &str) -> Option<CopyNews> {
            let words: Vec<&str> = line.strip_prefix(LINE)?.split_whitespace().collect();
            Some(match words[..] {
                [
                    "asked",
                    asked,
                    "answered",
                    answered,
                    "good",
                    good,
                    "late",
                    late,
                    "lost",
                    lost,
                    "resync",
                    resync,
                ] => CopyNews::Reported(Reported {
                    asked: time(asked)?,
                    answered: time(answered)?,
                    counted: CryptStats {
                        good: good.parse().ok()?,
                        late: late.parse().ok()?,
                        lost: lost.parse().ok()?,
                        resync: resync.parse().ok()?,
                    },
                }),
                ["anew", at] => CopyNews::Anew { at: time(at)? },
                ["on", at] => CopyNews::Switched {
                    at: time(at)?,
                    on: true,
                },
                ["off", at] => CopyNews::Switched {
                    at: time(at)?,
                    on: false,
                },
                _ => return None,
            })
        }
        read(line.trim()).ok_or(NoCopyNews)
    }
}

impl CopySwitch {
    /// Nothing was reported yet.
    pub(crate) fn is_new(&self) -> bool {
        self.since.is_none()
    }

    pub fn is_on(&self, now: Time) -> bool {
        self.on && self.since.is_some_and(|since| !since.is_old(now))
    }

    /// Answers have to come in the order in which they arrived.
    pub fn reported(&mut self, now: Reported) {
        let last = std::mem::replace(&mut self.newest, now.counted);
        let goes_on =
            |before: &Reported| before.goes_on(&now) && is_same_count(&last, &now.counted);
        let Some(before) = self.since.filter(goes_on) else {
            *self = Self {
                since: Some(now),
                newest: now.counted,
                ..Self::default()
            };
            return;
        };
        let (good, lost) = before.until(&now);
        let packets = good.saturating_add(lost);
        let time = now.asked.saturating_sub(before.answered);
        if packets < ENOUGH_PACKETS || time < SHORTEST {
            return;
        }
        self.since = Some(now);
        let loss = f64::from(lost) / f64::from(packets);
        if !self.on {
            self.on = loss >= BEGIN;
            self.calm = Duration::ZERO;
        } else if loss > END {
            self.calm = Duration::ZERO;
        } else {
            self.calm += time;
            self.on = self.calm < CALM;
        }
    }
}

impl Reported {
    fn is_old(&self, now: Time) -> bool {
        now.saturating_sub(self.answered) > LONGEST
    }

    /// Packets that arrived and that got lost since then. The numbers run over. A packet that comes late is no longer
    /// lost, so that number can go down.
    fn until(&self, now: &Self) -> (u32, u32) {
        let more = |now: u32, before: u32| now.wrapping_sub(before) as i32;
        let good = more(now.counted.good, self.counted.good);
        let lost = more(now.counted.lost, self.counted.lost);
        (good.max(0) as u32, lost.max(0) as u32)
    }

    /// Whether `now` is a possible answer, and not too long after this one.
    fn goes_on(&self, now: &Self) -> bool {
        now.asked <= now.answered && !self.is_old(now.answered)
    }
}

/// Whether the server went on counting between two answers, and did not start anew.
fn is_same_count(before: &CryptStats, now: &CryptStats) -> bool {
    now.good.wrapping_sub(before.good) as i32 >= 0 && now.resync == before.resync
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: u32 = 0;
    const MUCH: u32 = 10;

    fn seconds(count: f64) -> Duration {
        Duration::from_secs_f64(count)
    }

    /// Somebody who talks all the time, and a server that answers after `trip`.
    struct Call {
        switch: CopySwitch,
        now: Time,
        trip: Duration,
        counted: CryptStats,
    }

    impl Call {
        fn new() -> Self {
            let mut call = Self {
                switch: CopySwitch::default(),
                now: seconds(10.0),
                trip: seconds(0.05),
                counted: CryptStats::default(),
            };
            call.ask();
            call
        }

        /// The server told just now that much gets lost.
        fn with_copies() -> Self {
            let mut call = Self::new();
            assert!(call.after(5.0, MUCH));
            call
        }

        /// Returns whether copies are on when the answer is there.
        fn ask(&mut self) -> bool {
            let answered = self.now + self.trip;
            self.switch.reported(Reported {
                asked: self.now,
                answered,
                counted: self.counted,
            });
            self.switch.is_on(answered)
        }

        fn count(&mut self, packets: u32, percent: u32) {
            let lost = packets * percent / 100;
            self.counted.lost = self.counted.lost.wrapping_add(lost);
            self.counted.good = self.counted.good.wrapping_add(packets - lost);
        }

        /// Asks again so much later, with this percentage lost by then.
        fn after(&mut self, time: f64, percent: u32) -> bool {
            self.now += seconds(time);
            self.count((time * 100.0) as u32, percent);
            self.ask()
        }
    }

    #[test]
    fn copies_begin_at_five_percent_and_end_after_three_answers_with_little_loss() {
        let mut call = Call::new();
        assert!(!call.after(5.0, 4));
        assert!(call.after(5.0, 5));
        assert!(call.after(5.0, 2) && call.after(5.0, 2));
        // More than 2.5%, so the calm time begins again.
        assert!(call.after(5.0, 3));
        assert!(call.after(5.0, 2) && call.after(5.0, NOTHING));
        assert!(!call.after(5.0, 2));
        assert!(!call.after(5.0, 4));
        assert!(call.after(5.0, MUCH));
    }

    #[test]
    fn a_piece_that_is_too_small_counts_with_the_next() {
        for (time, packets) in [(5.0, 99), (4.049, 404)] {
            let mut call = Call::new();
            call.now += seconds(time);
            call.count(packets, 100);
            assert!(!call.ask(), "{time} s with {packets} packets");
            assert!(call.after(5.0, NOTHING), "it did not count at all");
        }
        // The smallest that counts: 4 s after the answer before it.
        let mut call = Call::new();
        call.now += seconds(4.05);
        call.count(100, 5);
        assert!(call.ask());
    }

    /// Somebody who is silent only sends pings.
    #[test]
    fn half_a_minute_with_too_few_packets_ends_them() {
        let mut call = Call::with_copies();
        for second in (5..=30).step_by(5) {
            call.now += seconds(5.0);
            call.count(6, NOTHING);
            assert!(call.ask(), "after {second} s");
        }
        assert!(!call.after(5.0, MUCH), "most of that was long ago");
        assert!(call.after(5.0, MUCH));
    }

    #[test]
    fn half_a_minute_without_an_answer_ends_them() {
        let mut call = Call::with_copies();
        let heard = call.now + call.trip;
        assert!(call.switch.is_on(heard + LONGEST));
        assert!(!call.switch.is_on(heard + LONGEST + seconds(0.001)));
        // The next answer is only where the count begins.
        assert!(!call.after(31.0, MUCH));
        assert!(call.after(5.0, MUCH));
    }

    #[test]
    fn a_server_that_seldom_answers_ends_them_after_as_much_time() {
        for (every, last) in [
            (5.0, 3),
            (7.0, 2),
            (10.0, 2),
            (12.5, 1),
            (15.0, 1),
            (29.0, 1),
        ] {
            let mut call = Call::with_copies();
            for answer in 1..=last {
                let on = call.after(every, NOTHING);
                assert_eq!(on, answer < last, "{answer} answers, {every} s apart");
            }
            assert!(call.after(every, MUCH), "{every} s");
        }
        // Even more seldom says nothing.
        let mut call = Call::new();
        for _ in 0..5 {
            assert!(!call.after(31.0, MUCH));
        }
    }

    #[test]
    fn answers_that_come_at_once_are_not_more_time() {
        let mut call = Call::with_copies();
        // The line stands still for 8 s, and then two answers come together.
        let goes_on = call.now + seconds(13.0);
        for _ in 0..2 {
            call.trip = goes_on - (call.now + seconds(5.0));
            assert!(call.after(5.0, NOTHING));
        }
        // Only 2 s from there until the next question. By now there were four answers.
        call.trip = seconds(0.05);
        assert!(call.after(5.0, NOTHING) && call.after(5.0, NOTHING));
        assert!(!call.after(5.0, NOTHING));
    }

    #[test]
    fn a_count_that_starts_anew_ends_them() {
        let mut call = Call::with_copies();
        call.counted = CryptStats::default();
        assert!(!call.ask());
        assert!(call.after(5.0, MUCH));

        call.counted.resync += 1;
        assert!(!call.after(5.0, MUCH));
        assert!(call.after(5.0, MUCH));

        // An answer to a question that we have not asked yet.
        let answered = call.now + seconds(5.0);
        call.switch.reported(Reported {
            asked: answered + seconds(0.001),
            answered,
            counted: call.counted,
        });
        assert!(!call.switch.is_on(answered));
    }

    /// The answer in between has too few packets to count, but it does show that the server started anew after it.
    #[test]
    fn a_count_that_starts_anew_after_a_small_piece_ends_them() {
        for (good, on) in [(1080, true), (1079, false), (1010, false)] {
            let mut call = Call::with_copies();
            call.counted.good = 1000;
            call.now += seconds(5.0);
            assert!(call.ask());
            for good in [1080, good] {
                call.counted.good = good;
                call.now += seconds(1.0);
                call.ask();
            }
            assert_eq!(call.switch.is_on(call.now + call.trip), on, "{good}");
        }
    }

    #[test]
    fn the_numbers_run_over_and_a_late_packet_is_not_lost() {
        let mut call = Call::new();
        call.counted.good = u32::MAX - 100;
        call.counted.lost = u32::MAX - 10;
        assert!(!call.ask());
        assert!(call.after(5.0, MUCH));
        for answer in 1..=3 {
            call.counted.lost = call.counted.lost.wrapping_sub(15);
            assert_eq!(call.after(5.0, NOTHING), answer < 3);
        }
    }

    #[test]
    fn a_line_says_all_of_it_and_nothing_else_is_one() {
        let counted = CryptStats {
            good: 1234,
            late: 5,
            lost: u32::MAX,
            resync: 0,
        };
        let reported = |asked, answered| {
            CopyNews::Reported(Reported {
                asked,
                answered,
                counted,
            })
        };
        let at = Time::new(75, 1);
        let line = "copies: asked 10.000000000 answered 75.000000001 good 1234 late 5 lost 4294967295 resync 0";
        assert_eq!(reported(seconds(10.0), at).to_string(), line);
        for news in [
            reported(seconds(10.0), at),
            reported(Time::ZERO, Time::MAX),
            CopyNews::Anew { at },
            CopyNews::Switched { at, on: true },
            CopyNews::Switched { at, on: false },
        ] {
            assert_eq!(news.to_string().parse(), Ok(news));
            assert_eq!(format!("  {news}\r\n").parse(), Ok(news));
        }
        for other in [
            "",
            "copies:",
            "copies: on",
            "copies: on 75",
            "copies: on 75.1",
            "copies: on 75.+00000001",
            "copies: on -75.000000001",
            "copies: on 75.000000001 or not",
            "copies: maybe 75.000000001",
            "anna: copies: on 75.000000001",
            &line.replace("1234", "4294967296"),
            &line.replace("late", "lately"),
        ] {
            assert_eq!(other.parse::<CopyNews>(), Err(NoCopyNews), "{other}");
        }
    }

    #[test]
    fn no_number_and_no_time_of_a_server_is_too_strange() {
        let numbers = [0, 1, 99, 100, u32::MAX / 2, u32::MAX / 2 + 1, u32::MAX];
        let times = [
            Duration::ZERO,
            seconds(3.0),
            seconds(20.0),
            seconds(50.0),
            Duration::MAX,
        ];
        let mut switch = CopySwitch::default();
        for n in 0..20_000_usize {
            let number = |step: usize| numbers[(n / step) % numbers.len()];
            let time = |step: usize| times[(n / step) % times.len()];
            switch.reported(Reported {
                asked: time(3),
                answered: time(11),
                counted: CryptStats {
                    good: number(1),
                    late: number(2),
                    lost: number(5),
                    resync: number(700) % 2,
                },
            });
            switch.is_on(time(7));
        }
    }
}
