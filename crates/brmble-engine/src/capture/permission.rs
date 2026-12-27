//! From when to when sound may leave, on the time line of the recording.
//!
//! This is the only place that knows it. Every sample is asked about by the time it was recorded,
//! when it goes from the [`Line`](super::line::Line) to the [`Tape`](super::tape::Tape). Nothing
//! behind that ever sees a sample that may not leave.
//!
//! What the user does can come late, in the wrong order or with a wrong time. One rule makes that
//! harmless:
//!
//! - **A restriction counts at once for everything that has not left.** It holds from its own time
//!   on, and for all that comes in after it, whatever its time says. Where two rules could hold,
//!   the stricter one does.
//! - **A permission counts for sound that comes in after it.** It never counts from before the last
//!   restriction, and one that was given before that came too late. Only the short time before a key
//!   press belongs to it as well.
//!
//! So a wrong time can only make less leave. If there is more to remember than fits, the oldest
//! goes, and then the sound of that time stays here.
//!
//! The times in here are places on the line, because only those are certain to be later for what came
//! in later. A place can be later than the moment of the recording, so what counts for a sample is
//! all that holds from [`Recorded::at`] to [`Recorded::place`].

use super::Transmit;
use super::line::Recorded;

/// Changes that are remembered. The sound of a tenth of a second waits here at most, and nobody
/// presses a key this often in that time.
const RULES: usize = 16;
const PRESSES: usize = 32;

/// Nanoseconds on the clock of the microphone.
pub(super) type Nanos = u64;

/// One time that the key was held. Sound from `from` until just before `until` may leave.
#[derive(Debug, Clone, Copy)]
struct Press {
    from: Nanos,
    until: Nanos,
    /// Who still speaks when the key goes up is heard until here at most. Nothing if the key is
    /// down, or if that speech has ended.
    latest: Option<Nanos>,
    released: bool,
}

/// What holds for one sample, and for which others it is the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Answer {
    /// The sound may leave.
    pub allowed: bool,
    /// It may because of the key: that was the rule when it was recorded, and the key was down or this
    /// belongs to it.
    pub by_key: bool,
    /// From when to when [`Recorded::at`] can be, and [`Recorded::place`].
    at: (Nanos, Nanos),
    place: (Nanos, Nanos),
}

impl Answer {
    pub(super) fn covers(&self, recorded: &Recorded) -> bool {
        let within = |time: Nanos, (from, until): (Nanos, Nanos)| time >= from && time < until;
        within(recorded.at, self.at) && within(recorded.place, self.place)
    }
}

#[cfg_attr(test, derive(Clone))]
pub(super) struct Permission {
    muted: bool,
    /// Sound from before this moment stays here.
    open_from: Nanos,
    /// Which rule holds from when on, newest last.
    rules: [Option<(Nanos, Transmit)>; RULES],
    presses: [Option<Press>; PRESSES],
    /// The latest times that the user gave for a change of the rule and for the key going up.
    changed: Nanos,
    released: Nanos,
    /// From when on the last restriction by the key or the rule holds.
    closed: Nanos,
    /// All that came in until now is from before this, and all that comes in later is not.
    received: Nanos,
}

impl Permission {
    pub(super) fn new(transmit: Transmit) -> Self {
        let mut rules = [None; RULES];
        rules[RULES - 1] = Some((0, transmit));
        Self {
            muted: false,
            open_from: 0,
            rules,
            presses: [None; PRESSES],
            changed: 0,
            released: 0,
            closed: 0,
            received: 0,
        }
    }

    /// All that came in is from before `until`, and all that comes in later is not.
    pub(super) fn receive(&mut self, until: Nanos) {
        self.received = self.received.max(until);
    }

    /// Nothing leaves that has not left yet.
    pub(super) fn mute(&mut self) {
        self.muted = true;
        self.end_last_word();
    }

    /// Whoever still spoke after the key went up is not heard any more. A key that is down stays as it is.
    pub(super) fn end_last_word(&mut self) {
        for press in self.presses.iter_mut().flatten() {
            press.latest = None;
        }
    }

    /// Sound that is recorded from `at` on may leave again, but none that an earlier one kept closed.
    pub(super) fn unmute(&mut self, at: Nanos) {
        if self.muted {
            self.muted = false;
            self.open_from = self.open_from.max(at).max(self.received);
        }
    }

    pub(super) fn is_muted(&self) -> bool {
        self.muted
    }

    /// Changes the rule. Returns from when on what came in has to be asked about again.
    pub(super) fn set_transmit(&mut self, transmit: Transmit, at: Nanos) -> Nanos {
        // Until both the user and the sound are at the new rule, the stricter one holds. No rule from then
        // on may go, also not one that held for no time at all: sound that was recorded before it can
        // have its place after it, see `strictest`.
        let from = at.min(self.received);
        let old = self.rules;
        let old = old.iter().flatten().copied();
        let before = old.clone().filter(|(since, _)| *since < from);
        let start = before.clone().next_back().map(|(_, rule)| (from, rule));
        let both = old.filter(|(since, _)| *since >= from);
        let both = start.into_iter().chain(both);
        let both = both.map(|(since, rule)| (since, stricter(transmit, rule)));
        // A change from before the last one can only make it stricter.
        let new = (at >= self.changed).then_some((at.max(self.received), transmit));
        self.changed = self.changed.max(at);
        self.rules = [None; RULES];
        for rule in before.chain(both).chain(new) {
            self.add_rule(rule);
        }
        // Also what was recorded before the change and has not come in yet, see `cut`.
        self.closed = self.closed.max(at);
        from
    }

    fn add_rule(&mut self, new: (Nanos, Transmit)) {
        if self.rules[RULES - 1].is_none_or(|(_, rule)| rule != new.1) {
            push(&mut self.rules, new);
        }
    }

    /// The rule that holds in the end.
    pub(super) fn newest_rule(&self) -> Transmit {
        // There always is one.
        self.rules[RULES - 1].map_or(Transmit::PushToTalk, |(_, rule)| rule)
    }

    /// The key went down, and nothing ended that.
    pub(super) fn is_down(&self) -> bool {
        self.presses[PRESSES - 1].is_some_and(|press| !press.released)
    }

    /// The key went down, and sound from `lead` before that belongs to it.
    pub(super) fn press(&mut self, at: Nanos, lead: Nanos) {
        if self.is_down() || at < self.released {
            return;
        }
        let from = at.max(self.received).saturating_sub(lead);
        let press = Press {
            from: from.max(self.closed),
            until: Nanos::MAX,
            latest: None,
            released: false,
        };
        push(&mut self.presses, press);
    }

    /// The key went up. Who `speaks` now goes on for as long as that lasts, and for `tail` at most.
    /// Returns from when on what came in has to be asked about again.
    pub(super) fn release(&mut self, at: Nanos, tail: Nanos, speaks: bool) -> Nanos {
        self.released = self.released.max(at);
        let from = at.min(self.received);
        let latest = from.saturating_add(tail);
        for press in self.presses.iter_mut().flatten() {
            if press.released {
                press.until = press.until.min(latest);
                press.latest = press.latest.map(|before| before.min(latest));
            } else {
                press.released = true;
                press.until = from;
                press.latest = speaks.then_some(latest);
                // Not until `at`: the user held the key himself until then.
                self.closed = self.closed.max(from);
            }
        }
        if speaks {
            self.hear(self.received, true);
        }
        from
    }

    /// As [`Permission::release`], but nobody is heard to the end, also not who still was after an
    /// earlier release. And no later press reaches back past this, whether the key was down or not.
    pub(super) fn cut(&mut self, at: Nanos) -> Nanos {
        let from = self.release(at, 0, false);
        self.end_last_word();
        // Until `at` and not only until what came in: the block that is being recorded comes later. No
        // press from before `at` counts after a release, so a time that lies ahead closes no more than that.
        self.closed = self.closed.max(at);
        from
    }

    /// The sound until `at` was heard, and somebody was speaking there or not. Whoever spoke when
    /// the key went up goes on being heard for as long as that lasts.
    pub(super) fn hear(&mut self, at: Nanos, speaks: bool) {
        for press in self.presses.iter_mut().flatten() {
            if let Some(latest) = press.latest
                && at > press.until
            {
                if speaks {
                    press.until = at.min(latest);
                }
                if !speaks || at >= latest {
                    press.latest = None;
                }
            }
        }
    }

    /// The rule for sound that was recorded at this moment.
    pub(super) fn rule(&self, at: Nanos) -> Option<Transmit> {
        let mut rules = self.rules.iter().rev().flatten();
        rules.find(|(from, _)| *from <= at).map(|(_, rule)| *rule)
    }

    /// The strictest rule for sound that was recorded at one of these moments or between them.
    fn strictest(&self, from: Nanos, to: Nanos) -> Option<Transmit> {
        let rules = self.rules.iter().flatten();
        let later = rules.filter(|(since, _)| *since > from && *since <= to);
        Some(later.fold(self.rule(from)?, |rule, (_, other)| stricter(rule, *other)))
    }

    /// An answer to begin with, for the start of time.
    pub(super) fn start(&self) -> Answer {
        self.between(0, 0)
    }

    /// Whether this sample may leave, as far as is known now.
    pub(super) fn ask(&self, recorded: &Recorded) -> Answer {
        self.between(recorded.at, recorded.place)
    }

    fn between(&self, at: Nanos, place: Nanos) -> Answer {
        let presses = self.presses.iter().flatten();
        let held = presses.clone().any(|p| p.from <= at && place < p.until);
        let by_rule = match self.strictest(at, place) {
            Some(Transmit::Continuous | Transmit::VoiceActivation) => true,
            Some(Transmit::PushToTalk) => held,
            None => false,
        };
        let edges = self.rules.iter().flatten().map(|(from, _)| *from);
        let edges = edges.chain(presses.flat_map(|press| [press.from, press.until]));
        let edges = edges.chain([self.open_from]);
        let around = |time: Nanos| {
            edges.clone().fold((0, Nanos::MAX), |(from, until), edge| {
                if edge <= time {
                    (edge.max(from), until)
                } else {
                    (from, edge.min(until))
                }
            })
        };
        Answer {
            allowed: !self.muted && at >= self.open_from && by_rule,
            by_key: held && self.rule(at) == Some(Transmit::PushToTalk),
            at: around(at),
            place: around(place),
        }
    }
}

/// The one of two rules that keeps more here.
fn stricter(one: Transmit, other: Transmit) -> Transmit {
    let mut strictest = [
        Transmit::PushToTalk,
        Transmit::VoiceActivation,
        Transmit::Continuous,
    ]
    .into_iter();
    let found = strictest.find(|rule| [one, other].contains(rule));
    found.unwrap_or(one)
}

fn push<T: Copy>(list: &mut [Option<T>], new: T) {
    list.rotate_left(1);
    if let Some(last) = list.last_mut() {
        *last = Some(new);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::super::line::Kind;
    use super::Transmit::*;
    use super::*;

    fn allowed(permission: &Permission, times: &[Nanos]) -> Vec<bool> {
        let one = |at: &Nanos| permission.between(*at, *at).allowed;
        times.iter().map(one).collect()
    }

    fn recorded(at: Nanos, place: Nanos) -> Recorded {
        Recorded {
            sample: 0.0,
            kind: Kind::Sound,
            at,
            place,
        }
    }

    fn rules(permission: &Permission, times: &[Nanos]) -> Vec<Transmit> {
        let one = |at: &Nanos| permission.rule(*at).unwrap();
        times.iter().map(one).collect()
    }

    #[test]
    fn mute_closes_everything_until_unmute() {
        let mut permission = Permission::new(Continuous);
        permission.unmute(50);
        assert_eq!(allowed(&permission, &[0, 100]), [true, true]);
        permission.mute();
        assert_eq!(allowed(&permission, &[0, 100, 200]), [false; 3]);
        permission.unmute(150);
        permission.unmute(10_000);
        assert_eq!(allowed(&permission, &[149, 150]), [false, true]);
        // What came in while muted stays here, whatever the clock says.
        permission.mute();
        permission.receive(300);
        permission.receive(250);
        permission.unmute(200);
        assert_eq!(allowed(&permission, &[299, 300]), [false, true]);
    }

    #[test]
    fn a_looser_rule_counts_for_sound_that_comes_after_it() {
        let mut permission = Permission::new(PushToTalk);
        permission.receive(100);
        permission.set_transmit(VoiceActivation, 40);
        assert_eq!(allowed(&permission, &[40, 99, 100]), [false, false, true]);
        permission.set_transmit(Continuous, 200);
        assert_eq!(
            rules(&permission, &[99, 100, 199, 200]),
            [PushToTalk, VoiceActivation, VoiceActivation, Continuous]
        );
    }

    #[test]
    fn a_stricter_rule_counts_at_once() {
        // The user says that it starts later, and that would be too late.
        let mut permission = Permission::new(Continuous);
        permission.receive(100);
        assert_eq!(permission.set_transmit(PushToTalk, 5000), 100);
        assert_eq!(allowed(&permission, &[99, 100, 5000]), [true, false, false]);

        // It comes late, and nothing that a change after it had opened stays open.
        let mut permission = Permission::new(VoiceActivation);
        permission.receive(200);
        permission.set_transmit(Continuous, 200);
        permission.receive(300);
        assert_eq!(permission.set_transmit(PushToTalk, 150), 150);
        assert_eq!(
            allowed(&permission, &[99, 149, 150, 250, 400]),
            [true, true, false, false, false]
        );
    }

    #[test]
    fn a_change_that_comes_late_loosens_nothing() {
        // The key was needed until 200. A rule from 150 that is less strict than that changes
        // nothing before the end of what came in.
        let mut permission = Permission::new(PushToTalk);
        permission.receive(200);
        permission.set_transmit(Continuous, 200);
        permission.receive(300);
        assert_eq!(permission.set_transmit(VoiceActivation, 150), 150);
        assert_eq!(
            rules(&permission, &[149, 199, 200, 299, 300]),
            [
                PushToTalk,
                PushToTalk,
                VoiceActivation,
                VoiceActivation,
                VoiceActivation
            ]
        );
        // The user went back to the key at 500, and what was asked before that came too late.
        permission.receive(510);
        permission.set_transmit(PushToTalk, 500);
        permission.set_transmit(Continuous, 499);
        assert_eq!(permission.newest_rule(), PushToTalk);
        assert_eq!(allowed(&permission, &[9999]), [false]);
        permission.set_transmit(Continuous, 500);
        assert_eq!(rules(&permission, &[509, 510]), [PushToTalk, Continuous]);
        // The same rule once more, from earlier on.
        permission.receive(600);
        permission.set_transmit(PushToTalk, 600);
        permission.set_transmit(PushToTalk, 550);
        assert_eq!(
            rules(&permission, &[549, 550, 9999]),
            [Continuous, PushToTalk, PushToTalk]
        );
    }

    #[test]
    fn every_press_counts_for_its_own_time() {
        let mut permission = Permission::new(PushToTalk);
        permission.press(100, 20);
        permission.press(150, 20);
        permission.receive(200);
        assert_eq!(permission.release(200, 0, false), 200);
        permission.release(250, 0, false);
        permission.press(300, 20);
        assert_eq!(
            allowed(&permission, &[79, 80, 199, 200, 279, 280, 9999]),
            [false, true, true, false, false, true, true]
        );
        // The key goes up before it went down: the clock is wrong, and nothing leaves.
        permission.receive(400);
        permission.release(270, 0, false);
        assert_eq!(allowed(&permission, &[270, 290, 300]), [false; 3]);
    }

    #[test]
    fn a_press_opens_no_more_than_its_lead_of_what_came_before_it() {
        let mut permission = Permission::new(PushToTalk);
        permission.receive(1000);
        permission.press(500, 20);
        assert_eq!(allowed(&permission, &[979, 980]), [false, true]);
        // Not what a release or another rule closed.
        permission.release(990, 0, false);
        permission.press(1001, 20);
        assert_eq!(allowed(&permission, &[980, 989, 990]), [true; 3]);
        assert_eq!(permission.presses[PRESSES - 1].unwrap().from, 990);
        let mut permission = Permission::new(Continuous);
        permission.receive(1000);
        permission.set_transmit(PushToTalk, 995);
        permission.press(1001, 20);
        assert_eq!(permission.presses[PRESSES - 1].unwrap().from, 995);
    }

    #[test]
    fn a_press_that_comes_after_its_release_stays_closed() {
        let mut permission = Permission::new(PushToTalk);
        permission.release(200, 50, true);
        permission.press(100, 20);
        permission.press(199, 20);
        assert!(!permission.is_down());
        permission.receive(300);
        permission.hear(300, true);
        assert_eq!(allowed(&permission, &[90, 100, 199, 200, 5000]), [false; 5]);
        permission.press(200, 0);
        assert!(permission.is_down());
        assert_eq!(allowed(&permission, &[300]), [true]);
    }

    #[test]
    fn a_release_closes_what_came_in_since() {
        let mut permission = Permission::new(PushToTalk);
        permission.press(0, 0);
        permission.receive(500);
        assert_eq!(permission.release(300, 0, true), 300);
        assert_eq!(allowed(&permission, &[299, 300]), [true, false]);

        // Who still speaks has the tail, but no more of it than there would have been in time.
        permission.press(501, 0);
        permission.receive(900);
        permission.release(700, 100, true);
        permission.receive(1000);
        permission.hear(1000, true);
        assert_eq!(allowed(&permission, &[799, 800]), [true, false]);

        // A release from the future counts now.
        permission.press(1001, 0);
        permission.receive(1100);
        assert_eq!(permission.release(9000, 0, false), 1100);
        assert_eq!(
            allowed(&permission, &[1099, 1100, 8999]),
            [true, false, false]
        );
    }

    #[test]
    fn an_earlier_release_ends_the_tail_of_a_later_one() {
        for (second, end) in [(120, 170), (160, 200), (90, 140)] {
            let mut permission = Permission::new(PushToTalk);
            permission.press(0, 0);
            permission.receive(150);
            permission.release(150, 50, true);
            permission.receive(160);
            permission.hear(160, true);
            permission.release(second, 50, true);
            permission.hear(300, true);
            assert_eq!(allowed(&permission, &[end - 1, end]), [true, false]);
        }
    }

    #[test]
    fn speech_at_the_release_is_heard_to_its_end_and_no_longer_than_the_tail() {
        let mut permission = Permission::new(PushToTalk);
        permission.press(0, 0);
        permission.receive(105);
        permission.release(105, 50, true);
        permission.hear(100, true);
        assert_eq!(allowed(&permission, &[105]), [false]);
        permission.hear(110, true);
        assert_eq!(allowed(&permission, &[109, 110]), [true, false]);
        permission.hear(120, false);
        permission.hear(130, true);
        assert_eq!(allowed(&permission, &[109, 110, 125]), [true, false, false]);

        for (speaks, end) in [(true, 255), (false, 205)] {
            let mut permission = Permission::new(PushToTalk);
            permission.press(0, 0);
            permission.receive(205);
            permission.release(205, 50, speaks);
            for at in (210..300).step_by(10) {
                permission.hear(at, true);
            }
            assert_eq!(allowed(&permission, &[end - 1, end]), [true, false]);
        }
    }

    #[test]
    fn a_last_word_that_was_broken_off_does_not_go_on() {
        let mute = |permission: &mut Permission| {
            permission.mute();
            permission.unmute(120);
        };
        let ends: [fn(&mut Permission); 3] = [|_| {}, Permission::end_last_word, mute];
        for (end, goes_on) in ends.into_iter().zip([true, false, false]) {
            let mut permission = Permission::new(PushToTalk);
            permission.press(0, 0);
            permission.receive(100);
            end(&mut permission);
            assert_eq!(allowed(&permission, &[130]), [true], "the key is down");
            permission.receive(130);
            permission.release(130, 50, true);
            end(&mut permission);
            permission.hear(150, true);
            assert_eq!(allowed(&permission, &[140]), [goes_on]);
            // The next press counts.
            permission.press(160, 0);
            assert_eq!(allowed(&permission, &[140, 160]), [goes_on, true]);
        }
    }

    #[test]
    fn a_cut_leaves_no_last_word() {
        // The key is down, went up a moment ago, or does so later.
        for (before, after) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut permission = Permission::new(PushToTalk);
            permission.press(0, 0);
            permission.receive(100);
            if before {
                permission.release(100, 50, true);
            }
            permission.receive(120);
            permission.hear(120, true);
            assert_eq!(permission.cut(120), 120);
            if after {
                permission.release(125, 50, true);
            }
            permission.receive(130);
            permission.hear(130, true);
            permission.hear(200, true);
            assert_eq!(
                allowed(&permission, &[119, 120, 129, 160]),
                [true, false, false, false]
            );
            // The next press counts, and what came in before that stays here.
            permission.press(140, 20);
            assert_eq!(allowed(&permission, &[119, 120, 140]), [true, true, true]);
            assert_eq!(permission.presses[PRESSES - 1].unwrap().from, 120);
        }
    }

    #[test]
    fn a_press_does_not_reach_back_past_a_cut() {
        // The key was never down, still is, or went up a moment ago and the last word ended at 110.
        let cases = [
            (false, false, [false, false, false]),
            (true, false, [true, true, true]),
            (true, true, [true, false, false]),
        ];
        // All until the cut came in, or a part of it is still being recorded.
        for (received, (pressed, released, before)) in [120, 100]
            .into_iter()
            .flat_map(|r| cases.map(|case| (r, case)))
        {
            let mut permission = Permission::new(PushToTalk);
            if pressed {
                permission.press(0, 0);
            }
            permission.receive(100);
            if released {
                permission.release(100, 50, true);
            }
            permission.receive(received);
            permission.hear(received.min(110), true);
            permission.hear(received, false);
            assert_eq!(permission.cut(120), received);
            let before = if received == 120 { before } else { [false; 3] };
            assert_eq!(allowed(&permission, &[109, 110, 119]), before);
            // Its lead begins at 100.
            permission.press(130, 30);
            permission.receive(140);
            assert_eq!(allowed(&permission, &[109, 110, 119]), before);
            assert_eq!(allowed(&permission, &[120, 130]), [true, true]);
        }
    }

    #[test]
    fn a_press_does_not_reach_back_past_a_change_of_the_rule() {
        for old in [VoiceActivation, Continuous] {
            for received in [120, 100] {
                let mut permission = Permission::new(old);
                permission.receive(received);
                permission.set_transmit(PushToTalk, 120);
                permission.press(130, 30);
                permission.receive(140);
                let by_key = |at| permission.between(at, at).by_key;
                assert_eq!([105, 119, 120, 130].map(by_key), [false, false, true, true]);
            }
        }
    }

    #[test]
    fn an_answer_holds_until_the_next_change() {
        let mut permission = Permission::new(Continuous);
        permission.receive(100);
        permission.set_transmit(PushToTalk, 100);
        permission.press(200, 0);
        permission.receive(300);
        permission.release(300, 0, false);
        let samples: Vec<Recorded> = (0..400)
            .step_by(10)
            .flat_map(|at| (at..400).step_by(10).map(move |place| recorded(at, place)))
            .collect();
        for sample in &samples {
            let answer = permission.ask(sample);
            assert!(answer.covers(sample));
            for other in samples.iter().filter(|other| answer.covers(other)) {
                assert_eq!(permission.ask(other), answer);
            }
        }
    }

    #[test]
    fn a_place_after_the_recording_opens_nothing() {
        let allows =
            |permission: &Permission, at, place| permission.ask(&recorded(at, place)).allowed;
        // It is on the line after unmute, but it was recorded before that.
        let mut permission = Permission::new(Continuous);
        permission.mute();
        permission.receive(100);
        permission.unmute(100);
        assert!(!allows(&permission, 90, 110));
        assert!(allows(&permission, 100, 110));

        // It was recorded while the key was down and came in after that. The next press changes nothing.
        let mut permission = Permission::new(PushToTalk);
        permission.press(100, 0);
        permission.receive(200);
        assert!(allows(&permission, 190, 210));
        permission.release(200, 0, false);
        assert!(allows(&permission, 190, 199));
        assert!(!allows(&permission, 190, 210));
        permission.receive(300);
        permission.press(300, 0);
        assert!(!allows(&permission, 190, 310));
        assert!(!allows(&permission, 299, 310));
        assert!(allows(&permission, 300, 310));

        // The key was needed for a while in between.
        let mut permission = Permission::new(Continuous);
        permission.receive(100);
        permission.set_transmit(PushToTalk, 100);
        permission.receive(200);
        permission.set_transmit(Continuous, 200);
        assert!(!allows(&permission, 99, 210));
        assert!(!allows(&permission, 199, 210));
        assert!(allows(&permission, 200, 210));
    }

    /// The key was needed at one moment, so what was recorded before that and has its place after it stays
    /// here, whatever comes after that and in whatever order.
    #[test]
    fn a_rule_that_held_for_no_time_still_counts() {
        for later in [
            &[(Continuous, 300)][..],
            &[(Continuous, 400)],
            &[(VoiceActivation, 300); 3],
        ] {
            let mut permission = Permission::new(Continuous);
            permission.receive(300);
            permission.set_transmit(PushToTalk, 300);
            for (transmit, at) in later {
                permission.set_transmit(Continuous, 300);
                permission.set_transmit(*transmit, *at);
            }
            let allows = |at, place| permission.ask(&recorded(at, place)).allowed;
            assert!(allows(290, 299), "{later:?}");
            assert!(!allows(290, 300), "{later:?}");
            assert!(!allows(299, 500), "{later:?}");
            assert!(allows(300, 500), "{later:?}");
        }
    }

    /// The changes come in the wrong order. The last one opens nothing.
    #[test]
    fn a_change_from_before_the_last_one_opens_nothing_older() {
        let mut permission = Permission::new(Continuous);
        permission.receive(200);
        permission.set_transmit(PushToTalk, 300);
        permission.set_transmit(Continuous, 300);
        permission.set_transmit(Continuous, 100);
        let allows = |at, place| permission.ask(&recorded(at, place)).allowed;
        assert!(allows(190, 199));
        assert!(!allows(190, 200));
        assert!(!allows(199, 250));
        assert!(!allows(200, 250));
        assert!(!allows(299, 300));
        assert!(allows(300, 300));
        assert_eq!(permission.newest_rule(), Continuous);
    }

    /// All series of up to four changes at seven moments, with and without sound that comes in between, in
    /// order or not. For each pair of times the rule afterwards is exactly what these words say, and so no
    /// change can let out what had to stay here before.
    #[test]
    fn no_change_loosens_the_rule_for_what_was_recorded_before_it() {
        const LAST: Nanos = 6;
        let all = [PushToTalk, VoiceActivation, Continuous];
        let pairs = || (0..=LAST).flat_map(|at| (at..=LAST).map(move |place| (at, place)));
        let known = |permission: &Permission| {
            let rules = permission.rules.iter().flatten().copied();
            let rules: Vec<_> = rules.map(|(since, rule)| (since, rule as u8)).collect();
            (rules, permission.received, permission.changed)
        };
        let mut states: Vec<_> = all.map(Permission::new).into();
        let mut seen: HashSet<_> = states.iter().map(known).collect();
        let mut tried = 0;
        for _ in 0..4 {
            let mut next = Vec::new();
            for old in &states {
                let times =
                    || (old.received..=LAST).flat_map(|r| (0..=LAST).map(move |at| (r, at)));
                for ((received, at), transmit) in times().flat_map(|t| all.map(|rule| (t, rule))) {
                    let mut new = old.clone();
                    new.receive(received);
                    new.set_transmit(transmit, at);
                    // What comes in after a change that is the newest one, and is recorded after it, is under
                    // the new rule. All that can have its place after it is under the stricter one of both.
                    let (from, until) = (at.min(received), at.max(received));
                    let newest = at >= old.changed;
                    for (recorded, place) in pairs() {
                        let before = old.strictest(recorded, place).unwrap();
                        let expected = if newest && recorded >= until {
                            transmit
                        } else if place >= from {
                            stricter(transmit, before)
                        } else {
                            before
                        };
                        let after = new.strictest(recorded, place).unwrap();
                        assert_eq!(
                            after,
                            expected,
                            "{:?}, received {received}, {transmit:?} at {at}: ({recorded}, {place})",
                            old.rules.iter().flatten().collect::<Vec<_>>()
                        );
                        let opened = new.between(recorded, place).allowed
                            && !old.between(recorded, place).allowed;
                        assert!(!opened || newest && recorded >= until);
                    }
                    tried += 1;
                    if seen.insert(known(&new)) {
                        next.push(new);
                    }
                }
            }
            states = next;
        }
        println!("{tried} changes, {} states", seen.len());
        assert!(tried > 10_000, "{tried}");
    }

    /// The user unmutes twice, and the second time is from before the first one.
    #[test]
    fn an_unmute_opens_nothing_that_the_one_before_kept_closed() {
        let mut permission = Permission::new(Continuous);
        for (at, received) in [(500, 100), (150, 200)] {
            permission.mute();
            permission.receive(received);
            permission.unmute(at);
            assert_eq!(allowed(&permission, &[499, 500]), [false, true]);
        }
    }

    /// The key was down all the time, and it was the rule only from 100 on and until 200.
    #[test]
    fn the_key_lets_out_only_what_it_was_the_rule_for() {
        let mut permission = Permission::new(VoiceActivation);
        permission.press(0, 0);
        permission.receive(100);
        permission.set_transmit(PushToTalk, 100);
        permission.receive(200);
        permission.set_transmit(VoiceActivation, 200);
        let ask = |at, place| {
            let answer = permission.ask(&recorded(at, place));
            (answer.allowed, answer.by_key)
        };
        assert_eq!(ask(99, 99), (true, false));
        // Its place is after the change, but it was recorded before that.
        assert_eq!(ask(99, 100), (true, false));
        assert_eq!(ask(100, 100), (true, true));
        assert_eq!(ask(199, 200), (true, true));
        assert_eq!(ask(200, 200), (true, false));
    }

    #[test]
    fn what_is_forgotten_stays_here() {
        let mut permission = Permission::new(PushToTalk);
        for n in 1..100 {
            permission.press(100 * n, 0);
            permission.receive(100 * n + 50);
            permission.release(100 * n + 50, 0, false);
        }
        assert_eq!(
            allowed(&permission, &[100, 9949, 9950]),
            [false, true, false]
        );
        for n in 100..200 {
            permission.set_transmit(Continuous, 100 * n);
            permission.receive(100 * n + 50);
            permission.set_transmit(PushToTalk, 100 * n + 50);
        }
        assert_eq!(
            allowed(&permission, &[10_000, 19_949, 19_950]),
            [false, true, false]
        );
    }
}
