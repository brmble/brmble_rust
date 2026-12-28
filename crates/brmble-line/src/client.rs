//! What the client sends and what it makes of the answers. It does no I/O and reads no clock.
//!
//! **It sends nothing but one hello a second, ten at most, until the server has shown that it has the code.** So a
//! mistake in the address does not send an hour of packets to a stranger. After ten seconds without an answer it goes
//! back to that, and after five minutes it stops.
//!
//! The numbers of the probes count what was sent and not the time, so they stand still in a break.

use std::collections::VecDeque;
use std::time::Duration;

use crate::code::Code;
use crate::packet::{
    Answer, Arrived, HISTORY, History, Key, Packet, Proof, Question, code_of, has_arrived, open,
    seal,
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
/// After the last probe the client waits for its answer, and asks for what is not known then.
const FINISH: Duration = Duration::from_secs(15);
/// A packet that did not arrive before this many later ones may still come.
const SURE: u32 = 50;
/// Questions about packets of which nobody knows whether they arrived.
const ASK_EVERY: Duration = Duration::from_millis(200);
/// So late that the delays say nothing, and so late that nobody can have listened either.
const LATE: Duration = Duration::from_millis(20);
const STOPPED: Duration = Duration::from_secs(1);
/// What is later than this is not caught up with.
const CATCH_UP: Duration = Duration::from_millis(100);
/// The same as [`LATE`], for the server, in its steps of 0.1 ms.
const SERVER_LATE: u16 = 200;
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

/// For the screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub sent: u32,
    /// Of which it is known whether they arrived, and how many of those did not.
    pub known: u32,
    pub lost_there: u32,
    /// Answers that never came, of the ones that did arrive.
    pub lost_back: u32,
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
    ask: Duration,
    /// All probes before this one are known, or were not sent.
    settled: u32,
    /// All probes before this one have an answer, or are so old that it would be too late.
    old: u32,
    /// The newest answer that had the numbers of the server, and those numbers.
    server: Option<(u32, u16, u16)>,
    /// Before which probe there was a break, when the last one before it left, and how long that was ago.
    breaks: VecDeque<(u32, Duration, Duration)>,
    /// Lines that were given out.
    told: u32,
    counts: Counts,
}

fn steps(time: Duration) -> u32 {
    u32::try_from(time.as_micros() / 10).unwrap_or(NEVER - 1)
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
            ask: now,
            settled: 0,
            old: 0,
            server: None,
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

    /// When to call [`send`](Self::send) again.
    pub fn wakes(&self, now: Duration) -> Duration {
        let next = match self.state {
            State::Knocking { next, .. } | State::Leaving { next, .. } => next,
            State::Measuring => self.due,
            State::Finishing { .. } => self.ask,
            State::Over(_) => now,
        };
        next.max(now)
    }

    fn seal(&self, question: Question) -> Option<Packet> {
        Some(seal(&self.key, self.code, self.run, &question))
    }

    /// The next packet to send now. Call it again until there is none.
    pub fn send(&mut self, now: Duration) -> Option<Packet> {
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
                    if now >= self.due + STOPPED {
                        self.stopped();
                    }
                    self.state = Self::knocking(now);
                    return self.send(now);
                }
                if now >= self.due {
                    return self.probe(now);
                }
                self.ask(now)
            }
            State::Finishing { since } => {
                let is_known = self.settled >= self.wanted && self.old >= self.wanted;
                self.grow_old(now);
                if is_known || now >= since + FINISH {
                    self.state = State::Leaving { left: 3, next: now };
                    return self.send(now);
                }
                self.ask(now)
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
        let late = now - self.due;
        let line = number as usize / LINE;
        self.about[line].late = self.about[line].late.max(late);
        self.about[line].why.client_late |= late > LATE;
        if late >= STOPPED {
            self.stopped();
        }
        self.due = STEP + if late > CATCH_UP { now } else { self.due };
        self.probes[number as usize].sent = steps(now - begun);
        self.sent = now;
        self.next += 1;
        self.counts.sent += 1;
        self.grow_old(now);
        self.seal(Question::Probe(number))
    }

    /// This program stood still. Nobody listened, so what was under way then may be lost here and not on the line.
    fn stopped(&mut self) {
        let line = (self.next as usize / LINE).min(self.about.len() - 1);
        for about in &mut self.about[line.saturating_sub(1)..=line] {
            about.why.client_stopped = true;
        }
    }

    fn grow_old(&mut self, now: Duration) {
        let Some((begun, _)) = self.begun else { return };
        let old = steps((now - begun).saturating_sub(LONGEST));
        while self.old < self.next {
            let probe = &self.probes[self.old as usize];
            if probe.sent != NEVER && probe.back == NEVER && probe.sent >= old {
                break;
            }
            self.old += 1;
        }
    }

    /// Asks for the oldest ones that nobody told us about. An answer tells about 3.2 s, so this is only after a time
    /// without answers.
    fn ask(&mut self, now: Duration) -> Option<Packet> {
        if now < self.ask {
            return None;
        }
        self.ask = now + ASK_EVERY;
        self.settle();
        (self.settled < self.old).then_some(())?;
        let before = self.old.min(self.settled + HISTORY);
        self.seal(Question::Ask(before))
    }

    fn settle(&mut self) {
        while self.settled < self.next {
            let probe = &self.probes[self.settled as usize];
            if probe.sent != NEVER && probe.there == There::Unknown {
                break;
            }
            self.settled += 1;
        }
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
            (Answer::Begin { left, clock }, State::Knocking { .. }) => {
                self.until = now + Duration::from_secs(left.into());
                self.begin(now, clock);
            }
            (Answer::No, State::Knocking { .. }) if self.begun.is_none() => {
                self.state = State::Over(End::No);
            }
            (Answer::Arrived(arrived), _) => self.arrived(now, &arrived),
            (Answer::History { before, arrived }, _) => {
                self.heard = self.heard.max(now);
                self.learn(before, &arrived);
            }
            // Late, or twice.
            _ => {}
        }
    }

    fn begin(&mut self, now: Duration, clock: u64) {
        if let Some((begun, _)) = self.begun {
            // What was sent before the break and never answered is asked for later.
            self.next = self.next.next_multiple_of(LINE as u32);
            self.breaks
                .push_back((self.next, self.sent - begun, now - self.sent));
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
        self.heard = self.heard.max(now);
        let back = steps(now - begun);
        // One that is later than this counts as lost, and its line may be written already.
        if number >= self.old {
            (probe.came, probe.back) = (arrived.at, back);
        }
        self.know(number, true);
        self.learn(number, &arrived.before);

        // What the server says can be about everything that was sent since its last answer. It looks once a second, so
        // about the line before as well.
        let new = (number, arrived.dropped, arrived.limited);
        let (last, dropped, limited) = self.server.unwrap_or(new);
        let first = (last.min(number) as usize / LINE).saturating_sub(1);
        for about in &mut self.about[first..=(self.next as usize - 1) / LINE] {
            about.why.server_late |= arrived.stood > SERVER_LATE;
            // One that was overtaken only knows older counts.
            about.why.server_dropped |= number >= last && dropped != arrived.dropped;
            about.why.server_limited |= number >= last && limited != arrived.limited;
        }
        if number >= last {
            self.server = Some(new);
        }
    }

    /// What the server says about the ones before a number.
    fn learn(&mut self, before: u32, history: &History) {
        for number in before.saturating_sub(HISTORY)..before.min(self.next) {
            match has_arrived(history, before, number) {
                Some(true) => self.know(number, true),
                // A packet can be overtaken. A line that was asked for is old enough.
                Some(false) if before - number > SURE || number < self.old => {
                    self.know(number, false);
                }
                _ => {}
            }
        }
    }

    fn know(&mut self, number: u32, came: bool) {
        let probe = &mut self.probes[number as usize];
        if probe.sent == NEVER || probe.there == There::Came {
            return;
        }
        let was = std::mem::replace(
            &mut probe.there,
            if came { There::Came } else { There::Lost },
        );
        self.counts.known += u32::from(was == There::Unknown);
        self.counts.lost_there += u32::from(!came && was == There::Unknown);
        self.counts.lost_there -= u32::from(came && was == There::Lost);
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
        self.settle();
        let last = first + LINE as u32;
        let is_over = self.end().is_some();
        // Not before the next line is known too, because what was wrong at the server is only known a second later.
        let known = self.settled.min(self.old);
        let is_known = is_over || known >= (last + LINE as u32).min(self.wanted);
        if first >= self.next || !is_known {
            return None;
        }
        self.told += 1;
        let probes = &self.probes[first as usize..last as usize];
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
            why: about.why,
            late: about.late.as_secs_f64() * 1e3,
            base: base.map(ms),
            there: [Mark::NotSent; LINE],
            back: [Mark::NotSent; LINE],
        };
        for (n, probe) in probes.iter().enumerate() {
            (line.there[n], line.back[n]) = match (probe.there, probe.back) {
                _ if probe.sent == NEVER => continue,
                (There::Came, NEVER) => {
                    self.counts.lost_back += 1;
                    (Mark::Came, Mark::Lost)
                }
                (There::Came, _) => (above(there(probe), base[0]), above(back(probe), base[1])),
                (There::Lost, _) => (Mark::Lost, Mark::NoAnswer),
                (There::Unknown, _) => (Mark::Unknown, Mark::NoAnswer),
            };
        }
        Some(Entry::Line(Box::new(line)))
    }
}
