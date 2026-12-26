//! From when to when sound may leave, on the time line of the recording.
//!
//! This is the only place that knows it. Every sample is asked about by the time it was recorded,
//! once, when it goes from the [`Line`](super::line::Line) to the [`Tape`](super::tape::Tape).
//! Nothing behind that ever sees a sample that may not leave.
//!
//! Blocks can come late. What the user did is therefore kept with its time, until the sound of that
//! time has come. If there is more to remember than fits, the oldest goes, and then the sound of
//! that time stays here.

use super::Transmit;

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

/// What holds at one moment, and from when to when it stays the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Answer {
    /// The sound may leave.
    pub allowed: bool,
    /// The key was held then, or this belongs to it.
    pub held: bool,
    from: Nanos,
    until: Nanos,
}

impl Answer {
    pub(super) fn covers(&self, at: Nanos) -> bool {
        (self.from..self.until).contains(&at)
    }
}

pub(super) struct Permission {
    muted: bool,
    /// Sound from before this moment stays here.
    open_from: Nanos,
    /// Which rule holds from when on, newest last.
    rules: [Option<(Nanos, Transmit)>; RULES],
    presses: [Option<Press>; PRESSES],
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
        }
    }

    /// Nothing leaves that has not left yet.
    pub(super) fn mute(&mut self) {
        self.muted = true;
    }

    /// Sound that is recorded from `at` on may leave again.
    pub(super) fn unmute(&mut self, at: Nanos) {
        if self.muted {
            self.muted = false;
            self.open_from = self.open_from.max(at);
        }
    }

    pub(super) fn is_muted(&self) -> bool {
        self.muted
    }

    pub(super) fn set_transmit(&mut self, transmit: Transmit, at: Nanos) {
        let last = self.rules.last().copied().flatten();
        if last.is_some_and(|(_, rule)| rule == transmit) {
            return;
        }
        let from = last.map_or(at, |(from, _)| from.max(at));
        push(&mut self.rules, (from, transmit));
    }

    /// The key went down, and sound from `lead` before that belongs to it.
    pub(super) fn press(&mut self, at: Nanos, lead: Nanos) {
        let held = |press: &Press| !press.released;
        if self
            .presses
            .last()
            .is_some_and(|p| p.is_some_and(|p| held(&p)))
        {
            return;
        }
        let press = Press {
            from: at.saturating_sub(lead),
            until: Nanos::MAX,
            latest: None,
            released: false,
        };
        push(&mut self.presses, press);
    }

    /// The key went up. Only the first time after a press counts.
    pub(super) fn release(&mut self, at: Nanos, tail: Nanos) {
        if let Some(Some(press)) = self.presses.last_mut()
            && !press.released
        {
            press.released = true;
            press.until = at;
            press.latest = Some(at.saturating_add(tail));
        }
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

    /// Whether sound that was recorded at this moment may leave, as far as is known now.
    pub(super) fn ask(&self, at: Nanos) -> Answer {
        let presses = self.presses.iter().flatten();
        let held = presses.clone().any(|p| (p.from..p.until).contains(&at));
        let by_rule = match self.rule(at) {
            Some(Transmit::Continuous | Transmit::VoiceActivation) => true,
            Some(Transmit::PushToTalk) => held,
            None => false,
        };
        let edges = self.rules.iter().flatten().map(|(from, _)| *from);
        let edges = edges.chain(presses.flat_map(|press| [press.from, press.until]));
        let (mut from, mut until) = (0, Nanos::MAX);
        for edge in edges.chain([self.open_from]) {
            if edge <= at {
                from = from.max(edge);
            } else {
                until = until.min(edge);
            }
        }
        Answer {
            allowed: !self.muted && at >= self.open_from && by_rule,
            held,
            from,
            until,
        }
    }
}

fn push<T: Copy>(list: &mut [Option<T>], new: T) {
    list.rotate_left(1);
    if let Some(last) = list.last_mut() {
        *last = Some(new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(permission: &Permission, times: &[Nanos]) -> Vec<bool> {
        let one = |at: &Nanos| permission.ask(*at).allowed;
        times.iter().map(one).collect()
    }

    #[test]
    fn mute_closes_everything_until_unmute() {
        let mut permission = Permission::new(Transmit::Continuous);
        permission.unmute(50);
        assert_eq!(allowed(&permission, &[0, 100]), [true, true]);
        permission.mute();
        assert_eq!(allowed(&permission, &[0, 100, 200]), [false; 3]);
        permission.unmute(150);
        permission.unmute(10_000);
        assert_eq!(allowed(&permission, &[149, 150]), [false, true]);
    }

    #[test]
    fn a_rule_holds_for_the_sound_of_its_own_time() {
        let mut permission = Permission::new(Transmit::PushToTalk);
        permission.set_transmit(Transmit::VoiceActivation, 100);
        permission.set_transmit(Transmit::PushToTalk, 200);
        assert_eq!(
            allowed(&permission, &[99, 100, 199, 200]),
            [false, true, true, false]
        );
        // Not even a change with a wrong time opens what was closed.
        permission.set_transmit(Transmit::Continuous, 50);
        assert_eq!(allowed(&permission, &[99, 199, 200]), [false, true, true]);
    }

    #[test]
    fn every_press_counts_for_its_own_time() {
        let mut permission = Permission::new(Transmit::PushToTalk);
        permission.press(100, 20);
        permission.press(150, 20);
        permission.release(200, 0);
        permission.release(250, 0);
        permission.press(300, 20);
        assert_eq!(
            allowed(&permission, &[79, 80, 199, 200, 279, 280, 9999]),
            [false, true, true, false, false, true, true]
        );
        // The key goes up before it went down: the clock is wrong, and nothing leaves.
        permission.release(270, 0);
        assert_eq!(allowed(&permission, &[270, 290, 300]), [false; 3]);
    }

    #[test]
    fn speech_at_the_release_is_heard_to_its_end_and_no_longer_than_the_tail() {
        let mut permission = Permission::new(Transmit::PushToTalk);
        permission.press(0, 0);
        permission.release(105, 50);
        permission.hear(100, true);
        assert!(!permission.ask(105).allowed);
        permission.hear(110, true);
        assert_eq!(allowed(&permission, &[109, 110]), [true, false]);
        permission.hear(120, false);
        permission.hear(130, true);
        assert_eq!(allowed(&permission, &[109, 110, 125]), [true, false, false]);

        permission.press(200, 0);
        permission.release(205, 50);
        for at in (210..300).step_by(10) {
            permission.hear(at, true);
        }
        assert_eq!(allowed(&permission, &[254, 255]), [true, false]);
    }

    #[test]
    fn an_answer_holds_until_the_next_change() {
        let mut permission = Permission::new(Transmit::Continuous);
        permission.set_transmit(Transmit::PushToTalk, 100);
        permission.press(200, 0);
        permission.release(300, 0);
        for at in 0..400 {
            let answer = permission.ask(at);
            assert!(answer.covers(at));
            for other in (0..400).filter(|other| answer.covers(*other)) {
                assert_eq!(permission.ask(other), answer);
            }
        }
    }

    #[test]
    fn what_is_forgotten_stays_here() {
        let mut permission = Permission::new(Transmit::PushToTalk);
        for n in 0..100 {
            permission.press(100 * n, 0);
            permission.release(100 * n + 50, 0);
        }
        assert_eq!(allowed(&permission, &[0, 9949, 9950]), [false, true, false]);
        for n in 100..200 {
            permission.set_transmit(Transmit::Continuous, 100 * n);
            permission.set_transmit(Transmit::PushToTalk, 100 * n + 50);
        }
        assert_eq!(
            allowed(&permission, &[10_000, 19_949, 19_950]),
            [false, true, false]
        );
    }
}
