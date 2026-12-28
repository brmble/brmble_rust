//! What a real call heard about its packets, once more by the rule and by the simulator.

use std::time::Duration;

use brmble_proto::Time;
use brmble_proto::copies::{CopyNews, CopySwitch, Reported};
use brmble_proto::crypt::CryptStats;
use brmble_testkit::sim::{Replay, Switched};

fn seconds(count: f64) -> Duration {
    Duration::from_secs_f64(count)
}

/// Somebody who talks all the time over a line on which the answer takes 40 ms.
#[derive(Default)]
struct Call {
    news: Vec<CopyNews>,
    switch: CopySwitch,
    counted: CryptStats,
    asked: Time,
}

impl Call {
    fn was_on(&self) -> bool {
        let last = self.news.iter().rev().find_map(|news| match news {
            CopyNews::Switched { on, .. } => Some(*on),
            _ => None,
        });
        last.unwrap_or_default()
    }

    fn tell(&mut self, at: Time) {
        let on = self.switch.is_on(at);
        if on != self.was_on() {
            self.news.push(CopyNews::Switched { at, on });
        }
    }

    /// The next answer, with so many of the last 500 packets lost.
    fn answer(&mut self, lost: u32) {
        self.asked += seconds(5.0);
        self.counted.good += 500 - lost;
        self.counted.lost += lost;
        let answered = self.asked + seconds(0.0403);
        let reported = Reported {
            asked: self.asked,
            answered,
            counted: self.counted,
        };
        self.news.push(CopyNews::Reported(reported));
        self.switch.reported(reported);
        self.tell(answered);
    }

    fn begin_again(&mut self) {
        let at = self.asked + seconds(1.0);
        self.news.push(CopyNews::Anew { at });
        self.switch = CopySwitch::default();
        self.tell(at);
    }

    fn log(&self) -> String {
        let lines = self.news.iter().map(|news| format!("{news}\n"));
        lines.collect()
    }
}

/// On after the 3rd answer, off after the 6th, on after the 7th, and the count begins again after that.
fn call() -> Call {
    let mut call = Call::default();
    for lost in [0, 10, 40, 0, 0, 5, 30] {
        call.answer(lost);
    }
    call.begin_again();
    for lost in [50, 10, 50] {
        call.answer(lost);
    }
    call
}

fn switched(list: &[(usize, bool)]) -> Vec<Switched> {
    let list = list.iter();
    list.map(|&(after, on)| Switched { after, on }).collect()
}

#[test]
fn a_call_is_the_same_again() {
    let log = format!(
        "connecting\nanna is on the server\n{}\nthe end copies: on",
        call().log()
    );
    let replay = Replay::of_log(&log).unwrap();
    let wanted = switched(&[(3, true), (6, false), (7, true), (7, false), (10, true)]);
    assert_eq!((replay.answers, &replay.call), (10, &wanted));
    assert_eq!((&replay.rule, &replay.simulator), (&wanted, &wanted));
    assert!(replay.agrees() && replay.to_string().ends_with("all the same"));
}

#[test]
fn a_client_that_switches_at_another_moment_is_found() {
    let good = call().news;
    let is_switch = |news: &CopyNews| matches!(news, CopyNews::Switched { .. });
    let first = good.iter().position(is_switch).unwrap();
    // One answer later, never, and an answer that the client did not give to the rule.
    let mut later = good.clone();
    later.swap(first, first + 1);
    let mut never = good.clone();
    never.retain(|news| !is_switch(news));
    let mut missed = good.clone();
    missed.remove(first - 1);
    for wrong in [later, never, missed] {
        let replay = Replay::new(&wrong).unwrap();
        assert!(!replay.agrees(), "{replay}");
        assert_eq!(replay.rule, replay.simulator);
        assert!(replay.to_string().ends_with("NOT THE SAME"));
    }
}

/// Copies end half a minute after the last answer, and no line but their own says so.
#[test]
fn an_end_without_an_answer_is_the_same_again() {
    let mut call = Call::default();
    call.answer(0);
    call.answer(50);
    let last = call.asked + seconds(0.0403);
    let end = |after: f64| {
        let mut news = call.news.clone();
        let at = last + seconds(after);
        news.push(CopyNews::Switched { at, on: false });
        Replay::new(&news).unwrap()
    };
    assert_eq!(end(30.005).rule, switched(&[(2, true), (2, false)]));
    assert!(end(30.005).agrees());
    assert!(!end(29.0).agrees());
}

#[test]
fn only_whole_lines_about_copies_count() {
    let nothing = Replay::of_log("connecting\nyou hear copies: on 1.000000000\n").unwrap();
    assert_eq!(nothing, Replay::default());
    let log = call().log();
    let cut = &log[..log.len() - 8];
    let error = Replay::of_log(cut).unwrap_err();
    assert!(error.starts_with("line "), "{error}");
}

#[test]
fn no_time_in_a_log_takes_for_ever() {
    let at = |at| CopyNews::Switched { at, on: false };
    let mut news = call().news;
    news.extend([at(Time::ZERO), at(seconds(1e12)), at(Time::MAX)]);
    assert!(Replay::new(&news).is_ok());
}
