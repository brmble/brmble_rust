//! What the client sends and what it makes of the answers. It does no I/O and reads no clock.
//!
//! **It sends nothing but one hello a second, ten at most, until the server has shown that it has the code.** So a
//! mistake in the address does not send an hour of packets to a stranger. After ten seconds without an answer it goes
//! back to that, and after five minutes it stops.
//!
//! **A line is only given out when an answer came to something that was asked [`AGE`] after its last probe.** Then no
//! probe of it can still be under way, and what the server itself lost of it is known. If there is no such answer, the
//! line does not count. Whatever the server or this program did wrong is held against all lines that were not given out.
//!
//! The numbers of the probes count what was sent and not the time, so they stand still in a break.

use std::collections::VecDeque;
use std::time::Duration;

use crate::code::Code;
use crate::packet::{
    Answer, Arrived, HISTORY, History, Key, Packet, Proof, Question, Trouble, code_of, has_arrived,
    open, seal,
};
use crate::record::{Entry, LINE, Line, Mark, Why};
use crate::server::PROBES;

const STEP: Duration = Duration::from_millis(10);
const HELLO_EVERY: Duration = Duration::from_secs(1);
const HELLOS: u32 = 10;
/// Without any answer for so long there is no connection.
const SILENCE: Duration = Duration::from_secs(10);
const PATIENCE: Duration = Duration::from_secs(300);
/// An answer that takes longer than this counts as lost. As long as the silence, so that everything that a line held
/// back is known as late and not as lost.
const LONGEST: Duration = SILENCE;
/// The server counts once a second what it lost, so all about a probe is known this long after it left. The 2 s have
/// some room in them.
const AGE: Duration = LONGEST.saturating_add(Duration::from_secs(2));
/// After the last probe the client waits until it is that old, and then asks for what is not known.
const FINISH: Duration = AGE.saturating_add(Duration::from_secs(8));
/// Questions about probes of which nobody knows whether they arrived.
const ASK_EVERY: Duration = Duration::from_millis(200);
/// So late that the delays say nothing, and so late that nobody can have listened either.
const LATE: Duration = Duration::from_millis(20);
const STOPPED: Duration = Duration::from_secs(1);
/// What is later than this is not caught up with.
const CATCH_UP: Duration = Duration::from_millis(100);
/// Times are kept in steps of 10 microseconds.
const NEVER: u32 = u32::MAX;

/// How it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// All was sent.
    Whole,
    /// Nothing came back at all.
    NoAnswer,
    /// The server has no room, or stops too soon.
    No,
    /// The connection was gone for five minutes.
    Gone,
    /// The server stopped, as it said that it would.
    ServerStopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Until the server lets us begin or go on.
    Knocking {
        since: Duration,
        next: Duration,
        hellos: u32,
        proof: Option<Proof>,
    },
    Measuring,
    /// All was sent. What is not known yet can still be asked for.
    Finishing {
        since: Duration,
    },
    /// The code is not needed any more. More than once, because this can get lost too.
    Leaving {
        left: u32,
        next: Duration,
    },
    Over(End),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum There {
    Unknown,
    Lost,
    Came,
}

/// One probe. The times count from the first one, and `came` from the first use of the code.
#[derive(Debug, Clone, Copy)]
struct Probe {
    sent: u32,
    came: u32,
    back: u32,
    there: There,
}

const NOT_SENT: Probe = Probe {
    sent: NEVER,
    came: NEVER,
    back: NEVER,
    there: There::Unknown,
};

/// What is known about [`LINE`] probes besides themselves.
#[derive(Debug, Clone, Copy, Default)]
struct About {
    why: Why,
    late: Duration,
}

/// For the screen. Apart from `sent` it is about the lines that were given out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub sent: u32,
    /// Probes in lines of which the losses count, and how many of those did not arrive.
    pub counted: u32,
    pub lost_there: u32,
    /// Answers that never came, of the ones that did arrive.
    pub lost_back: u32,
    /// Lines of which the losses do not count. A line is a second.
    pub left_out: u32,
}

pub struct Client {
    key: Key,
    code: u8,
    run: u64,
    /// So many probes.
    wanted: u32,
    state: State,
    /// When the first probe could leave, and the clock of the server then.
    begun: Option<(Duration, u64)>,
    /// When the server stops.
    until: Duration,
    due: Duration,
    /// When the last probe left.
    sent: Duration,
    /// The number of the next probe.
    next: u32,
    probes: Vec<Probe>,
    about: Vec<About>,
    heard: Duration,
    /// When [`send`](Self::send) was last called.
    ran: Duration,
    ask: Duration,
    asked: u32,
    /// Of all probes before this one it is known whether they arrived, or they were not sent.
    settled: u32,
    /// All probes before this one left at least [`AGE`] ago.
    old: u32,
    /// What the server lost of the probes before this one is in `trouble`.
    checked: u32,
    trouble: Trouble,
    /// Before which probe there was a break, when the last one before it left, and how long that was ago.
    breaks: VecDeque<(u32, Duration, Duration)>,
    /// Lines that were given out.
    told: u32,
    counts: Counts,
}

/// Whether a count that starts anew after its end went up. One that is older than what is known did not.
fn went_up(count: u32, known: u32) -> bool {
    (1..1 << 31).contains(&count.wrapping_sub(known))
}

fn steps(time: Duration) -> u32 {
    u32::try_from(time.as_micros() / 10).unwrap_or(NEVER - 1)
}

fn at(steps: u32) -> Duration {
    Duration::from_micros(u64::from(steps) * 10)
}

fn ms(steps: i64) -> f64 {
    steps as f64 / 100.0
}

impl Client {
    /// `run` is random and new for each start. `length` is an hour at most.
    pub fn new(code: &Code, run: u64, length: Duration, now: Duration) -> Self {
        let wanted = (length.as_millis() / STEP.as_millis()).min(PROBES.into()) as u32;
        let wanted = wanted.next_multiple_of(LINE as u32);
        Self {
            key: Key::new(&code.secret),
            code: code.number,
            run,
            wanted,
            state: Self::knocking(now),
            begun: None,
            until: Duration::MAX,
            due: now,
            sent: now,
            next: 0,
            probes: vec![NOT_SENT; wanted as usize],
            about: vec![About::default(); wanted as usize / LINE],
            heard: now,
            ran: now,
            ask: now,
            asked: 0,
            settled: 0,
            old: 0,
            checked: 0,
            trouble: Trouble::default(),
            breaks: VecDeque::new(),
            told: 0,
            counts: Counts::default(),
        }
    }

    fn knocking(now: Duration) -> State {
        State::Knocking {
            since: now,
            next: now,
            hellos: 0,
            proof: None,
        }
    }

    /// How it ended, if it did.
    pub fn end(&self) -> Option<End> {
        match self.state {
            State::Over(end) => Some(end),
            _ => None,
        }
    }

    /// The clock of the server at the beginning, once it is known.
    pub fn clock(&self) -> Option<u64> {
        self.begun.map(|(_, clock)| clock)
    }

    pub fn is_connected(&self) -> bool {
        !matches!(self.state, State::Knocking { .. })
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// What is still to be measured, without breaks.
    pub fn left(&self) -> Duration {
        STEP * (self.wanted - self.next)
    }

    /// When to call [`send`](Self::send) again, never more than 10 ms from now. It notices by that when this program
    /// stood still.
    pub fn wakes(&self, now: Duration) -> Duration {
        let next = match self.state {
            State::Knocking { next, .. } | State::Leaving { next, .. } => next,
            State::Measuring => self.due,
            State::Finishing { .. } => self.ask,
            State::Over(_) => now,
        };
        next.clamp(now, now + STEP)
    }

    fn seal(&self, question: Question) -> Option<Packet> {
        Some(seal(&self.key, self.code, self.run, &question))
    }

    /// The next packet to send now. Call it again until there is none.
    pub fn send(&mut self, now: Duration) -> Option<Packet> {
        if now >= self.ran + STOPPED {
            // Nobody listened, so what was under way then may be lost here and not on the line.
            for about in self.open_lines() {
                about.why.client_stopped = true;
            }
        }
        self.ran = now;
        let measures = matches!(self.state, State::Knocking { .. } | State::Measuring);
        if now >= self.until && measures {
            self.state = State::Over(End::ServerStopped);
        }
        match self.state {
            State::Knocking {
                since,
                next,
                hellos,
                proof,
            } => {
                if now < next {
                    return None;
                }
                let end = match self.begun {
                    None if hellos >= HELLOS => Some(End::NoAnswer),
                    Some(_) if now >= since + PATIENCE => Some(End::Gone),
                    _ => None,
                };
                if let Some(end) = end {
                    self.state = State::Over(end);
                    return None;
                }
                self.state = State::Knocking {
                    since,
                    next: now + HELLO_EVERY,
                    hellos: hellos + 1,
                    proof: None,
                };
                let next = self.next;
                self.seal(Question::Hello { proof, next })
            }
            State::Measuring => {
                if self.next >= self.wanted {
                    self.state = State::Finishing { since: now };
                    return self.send(now);
                }
                if now >= self.heard + SILENCE {
                    self.state = Self::knocking(now);
                    return self.send(now);
                }
                if now >= self.due {
                    return self.probe(now);
                }
                self.settle(now);
                self.ask(now, self.settled)
            }
            State::Finishing { since } => {
                self.settle(now);
                let known = self.settled.min(self.checked);
                if known >= self.wanted || now >= since + FINISH {
                    self.state = State::Leaving { left: 3, next: now };
                    return self.send(now);
                }
                self.ask(now, known)
            }
            State::Leaving { left, next } => {
                if now < next {
                    return None;
                }
                if left == 0 {
                    self.state = State::Over(End::Whole);
                    return None;
                }
                self.state = State::Leaving {
                    left: left - 1,
                    next: now + ASK_EVERY,
                };
                self.seal(Question::End)
            }
            State::Over(_) => None,
        }
    }

    fn probe(&mut self, now: Duration) -> Option<Packet> {
        let (begun, _) = self.begun?;
        let number = self.next;
        let late = now.saturating_sub(self.due);
        let line = number as usize / LINE;
        self.about[line].late = self.about[line].late.max(late);
        self.about[line].why.client_late |= late > LATE;
        self.due = STEP + if late > CATCH_UP { now } else { self.due };
        self.probes[number as usize].sent = steps(now.saturating_sub(begun));
        self.sent = now;
        self.next += 1;
        self.counts.sent += 1;
        self.seal(Question::Probe(number))
    }

    /// Of which something was sent, and which were not given out yet.
    fn open_lines(&mut self) -> &mut [About] {
        let end = (self.next as usize).div_ceil(LINE);
        &mut self.about[(self.told as usize).min(end)..end]
    }

    /// The first probe from here on that is no longer what this says. One that was not sent is passed over.
    fn first_not(&self, from: u32, is: impl Fn(&Probe) -> bool) -> u32 {
        let probes = &self.probes[from as usize..self.next as usize];
        let count = probes
            .iter()
            .position(|probe| probe.sent != NEVER && !is(probe));
        from + count.unwrap_or(probes.len()) as u32
    }

    fn settle(&mut self, now: Duration) {
        let Some((begun, _)) = self.begun else { return };
        self.settled = self.first_not(self.settled, |probe| probe.there != There::Unknown);
        let now = now.saturating_sub(begun);
        self.old = self.first_not(self.old, |probe| at(probe.sent) + AGE <= now);
    }

    /// Asks about the old probes from this one on. Most of the time only what got lost on the way there is not known.
    fn ask(&mut self, now: Duration, from: u32) -> Option<Packet> {
        if now < self.ask || from >= self.old {
            return None;
        }
        self.ask = now + ASK_EVERY;
        self.asked += 1;
        self.seal(Question::Ask {
            before: self.old.min(from + HISTORY),
            count: self.asked,
        })
    }

    /// Something came in, at this moment.
    pub fn receive(&mut self, now: Duration, bytes: &[u8]) {
        let Ok(packet) = <&Packet>::try_from(bytes) else {
            return;
        };
        if code_of(packet) != self.code {
            return;
        }
        let Some((_, answer)) = open::<Answer>(&self.key, packet)
            .ok()
            .filter(|(run, _)| *run == self.run)
        else {
            return;
        };
        match (answer, self.state) {
            (Answer::Proof(proof), State::Knocking { since, hellos, .. }) => {
                self.state = State::Knocking {
                    since,
                    next: now,
                    hellos,
                    proof: Some(proof),
                };
            }
            (
                Answer::Begin {
                    left,
                    clock,
                    trouble,
                },
                State::Knocking { .. },
            ) => {
                self.until = now + Duration::from_secs(left.into());
                if self.begun.is_none() {
                    self.trouble = trouble;
                }
                self.begin(now, clock);
                self.hear_of(trouble);
            }
            (Answer::No, State::Knocking { .. }) if self.begun.is_none() => {
                self.state = State::Over(End::No);
            }
            (Answer::Arrived(arrived), _) => self.arrived(now, &arrived),
            (
                Answer::History {
                    before,
                    arrived,
                    trouble,
                },
                _,
            ) => {
                self.heard = self.heard.max(now);
                self.hear_of(trouble);
                // All of these were old when it was asked.
                let before = before.min(self.next);
                self.checked = self.checked.max(before);
                self.learn(before, &arrived, true);
            }
            // Late, or twice.
            _ => {}
        }
    }

    fn begin(&mut self, now: Duration, clock: u64) {
        if let Some((begun, _)) = self.begun {
            // What was sent before the break and never answered is asked for later.
            self.next = self.next.next_multiple_of(LINE as u32);
            self.breaks.push_back((
                self.next,
                self.sent.saturating_sub(begun),
                now.saturating_sub(self.sent),
            ));
        } else {
            self.begun = Some((now, clock));
        }
        self.heard = now;
        self.due = now;
        self.state = State::Measuring;
    }

    fn arrived(&mut self, now: Duration, arrived: &Arrived) {
        let Some((begun, _)) = self.begun else { return };
        let number = arrived.probe;
        let probe = self.probes.get_mut(number as usize);
        let Some(probe) = probe.filter(|probe| probe.sent != NEVER && probe.back == NEVER) else {
            return;
        };
        let sent = at(probe.sent);
        let back = now.saturating_sub(begun);
        probe.there = There::Came;
        // One that is later than this counts as lost.
        if back <= sent + LONGEST {
            (probe.came, probe.back) = (arrived.at, steps(back));
            // It can have stood still while it answered the one before.
            let line = number as usize / LINE;
            for about in &mut self.about[line.saturating_sub(1)..=line] {
                about.why.server_late |= arrived.late;
            }
        }
        self.heard = self.heard.max(now);
        self.hear_of(arrived.trouble);
        self.checked = self.first_not(self.checked, |probe| at(probe.sent) + AGE <= sent);
        self.learn(number, &arrived.before, false);
    }

    /// What the server itself lost. When and of whom is not known, so it can be about all that was not given out.
    fn hear_of(&mut self, trouble: Trouble) {
        let dropped = went_up(trouble.dropped, self.trouble.dropped);
        let limited = went_up(trouble.limited, self.trouble.limited);
        for about in self.open_lines() {
            about.why.server_dropped |= dropped;
            about.why.server_limited |= limited;
        }
        if dropped {
            self.trouble.dropped = trouble.dropped;
        }
        if limited {
            self.trouble.limited = trouble.limited;
        }
    }

    /// Which of the ones before a number arrived. The others are only lost if they were old when it was asked, because
    /// a packet can take long and be overtaken.
    fn learn(&mut self, before: u32, history: &History, are_old: bool) {
        for number in before.saturating_sub(HISTORY)..before {
            let probe = &mut self.probes[number as usize];
            match has_arrived(history, before, number) {
                Some(true) => probe.there = There::Came,
                Some(false) if are_old && probe.there == There::Unknown => {
                    probe.there = There::Lost;
                }
                _ => {}
            }
        }
    }

    /// The next line for the file, if it is complete. When this is over, the rest comes as it is.
    pub fn entry(&mut self) -> Option<Entry> {
        let first = self.told * LINE as u32;
        if let Some((_, at, length)) = self.breaks.pop_front_if(|(before, ..)| *before <= first) {
            return Some(Entry::Break {
                at: at.as_secs_f64(),
                length: length.as_secs_f64(),
            });
        }
        let last = first + LINE as u32;
        let is_known = self.settled.min(self.checked) >= last;
        if first >= self.next || !is_known && self.end().is_none() {
            return None;
        }
        self.told += 1;
        let probes = &self.probes[first as usize..last as usize];
        let is_unknown = |probe: &Probe| probe.sent != NEVER && probe.there == There::Unknown;
        let about = &self.about[first as usize / LINE];
        let there = |probe: &Probe| i64::from(probe.came) - i64::from(probe.sent);
        let back = |probe: &Probe| i64::from(probe.back) - i64::from(probe.came);
        let answered = probes.iter().filter(|probe| probe.back != NEVER);
        let lowest = |delay: &dyn Fn(&Probe) -> i64| answered.clone().map(delay).min();
        let base = [lowest(&there), lowest(&back)].map(Option::unwrap_or_default);
        let above = |delay: i64, base: i64| {
            let ms = ((delay - base) as u64 + 50) / 100;
            Mark::After(ms.min(Mark::MOST.into()) as u16)
        };
        let mut line = Line {
            at: f64::from(probes[0].sent) / 1e5,
            why: Why {
                not_checked: self.checked < last.min(self.next) || probes.iter().any(is_unknown),
                ..about.why
            },
            late: about.late.as_secs_f64() * 1e3,
            base: base.map(ms),
            there: [Mark::NotSent; LINE],
            back: [Mark::NotSent; LINE],
        };
        for (n, probe) in probes.iter().enumerate() {
            (line.there[n], line.back[n]) = match (probe.there, probe.back) {
                _ if probe.sent == NEVER => continue,
                (There::Came, NEVER) => (Mark::Came, Mark::Lost),
                (There::Came, _) => (above(there(probe), base[0]), above(back(probe), base[1])),
                (There::Lost, _) => (Mark::Lost, Mark::NoAnswer),
                (There::Unknown, _) => (Mark::Unknown, Mark::NoAnswer),
            };
        }
        self.count(&line);
        Some(Entry::Line(Box::new(line)))
    }

    fn count(&mut self, line: &Line) {
        if !line.why.losses_count() {
            self.counts.left_out += 1;
            return;
        }
        let count = |marks: &[Mark], is: fn(&Mark) -> bool| {
            marks.iter().filter(|mark| is(mark)).count() as u32
        };
        self.counts.counted += count(&line.there, |mark| *mark != Mark::NotSent);
        self.counts.lost_there += count(&line.there, |mark| *mark == Mark::Lost);
        self.counts.lost_back += count(&line.back, |mark| *mark == Mark::Lost);
    }
}
