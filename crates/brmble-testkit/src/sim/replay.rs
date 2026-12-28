//! Does what a real call heard about its packets once more, by the rule alone and by a talker of the simulator.
//!
//! All use the same [`CopySwitch`]. So this shows whether the client gave it what the server said, at the right moment,
//! and whether the simulator, which decided the exams, does the same with these answers.
//!
//! The simulator looks every 10 ms, so it hears an answer up to 10 ms later than the call did. An answer that is that
//! close to a limit in time can make a difference that is no fault.

use std::fmt;
use std::time::Duration;

use brmble_engine::codec::Error;
use brmble_proto::copies::{CopyNews, CopySwitch};

use super::live::Listener;

/// The simulator looks this often.
const STEP: Duration = Duration::from_millis(10);

/// Copies began or ended after so many answers of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switched {
    pub after: usize,
    pub on: bool,
}

impl fmt::Display for Switched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = if self.on { "on" } else { "off" };
        write!(f, "{what} after {}", self.after)
    }
}

/// When copies began and ended in the call itself, by the rule alone, and in the simulator.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Replay {
    pub answers: usize,
    pub call: Vec<Switched>,
    pub rule: Vec<Switched>,
    pub simulator: Vec<Switched>,
}

/// The first look of the simulator from that moment on.
fn look_after(at: Duration) -> Duration {
    let over = at.subsec_nanos() % STEP.subsec_nanos();
    let rest = STEP.saturating_sub(Duration::from_nanos(over.into()));
    at.saturating_add(if over == 0 { Duration::ZERO } else { rest })
}

/// Adds a change to the list, if it is one.
fn note(list: &mut Vec<Switched>, after: usize, on: bool) {
    if list.last().is_some_and(|last| last.on) != on {
        list.push(Switched { after, on });
    }
}

impl Replay {
    pub fn new(news: &[CopyNews]) -> Result<Self, Error> {
        let mut replay = Self::default();
        let mut rule = CopySwitch::default();
        let mut listener = Listener::new()?;
        let mut now = Duration::ZERO;
        for news in news {
            let at = match news {
                CopyNews::Reported(reported) => reported.answered,
                CopyNews::Anew { at } | CopyNews::Switched { at, .. } => *at,
            };
            // Copies also end when there was no news for too long. They never begin by that.
            while now < at {
                now = match rule.is_on(now) || listener.sends_copies(now) {
                    true => now + STEP,
                    false => look_after(at),
                };
                note(&mut replay.rule, replay.answers, rule.is_on(now.min(at)));
                note(
                    &mut replay.simulator,
                    replay.answers,
                    listener.sends_copies(now),
                );
            }
            match news {
                CopyNews::Reported(reported) => {
                    replay.answers += 1;
                    rule.reported(*reported);
                    listener.hear(now, reported);
                }
                CopyNews::Anew { .. } => {
                    rule = CopySwitch::default();
                    listener.begin_again();
                }
                CopyNews::Switched { on, .. } => {
                    note(&mut replay.call, replay.answers, *on);
                    // For the simulator the last answer was a bit later, so 30 s after it are too.
                    now = now.saturating_add(STEP);
                }
            }
            note(&mut replay.rule, replay.answers, rule.is_on(at));
            note(
                &mut replay.simulator,
                replay.answers,
                listener.sends_copies(now),
            );
        }
        Ok(replay)
    }

    /// Reads all lines about copies of what `brmble talk --show-copies` wrote. A line that was cut off is an error.
    pub fn of_log(log: &str) -> Result<Self, String> {
        let lines = log.lines().enumerate();
        let ours = lines.filter(|(_, line)| line.trim_start().starts_with("copies:"));
        let news = ours.map(|(n, line)| {
            line.parse()
                .map_err(|error| format!("line {}: {error}", n + 1))
        });
        let news: Vec<CopyNews> = news.collect::<Result<_, _>>()?;
        Self::new(&news).map_err(|error| error.to_string())
    }

    pub fn agrees(&self) -> bool {
        self.call == self.rule && self.rule == self.simulator
    }
}

impl fmt::Display for Replay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{} answers of the server", self.answers)?;
        for (name, list) in [
            ("the call", &self.call),
            ("the rule", &self.rule),
            ("the simulator", &self.simulator),
        ] {
            let list: Vec<String> = list.iter().map(ToString::to_string).collect();
            let list = if list.is_empty() {
                "never on".into()
            } else {
                list.join(", ")
            };
            writeln!(f, "{name}: {list}")?;
        }
        f.write_str(if self.agrees() {
            "all the same"
        } else {
            "NOT THE SAME"
        })
    }
}
