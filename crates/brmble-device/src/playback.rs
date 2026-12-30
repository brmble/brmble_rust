//! From the engine to the loudspeaker.
//!
//! ```text
//! playout thread ─ mono samples of the device ─► audio thread ─► buffer of the device
//! PlaybackWriter::fill, from 48 kHz      ring    PlaybackOut::write
//! ```
//!
//! Sound that waits is delay. Where it waits depends on the device:
//!
//! - **A device with a buffer of its own**, as on Windows. It takes a round, the audio thread wakes
//!   the playout thread, that one renders, and calls the audio thread again to put the sound in the
//!   buffer at once ([`Call::Filled`]). So the ring only passes it on. Both threads together have
//!   until the device takes the next round, or longer if the buffer holds more, see [`Fill`]. If
//!   that is more than they need, the playout thread is called later, so that it can still use what
//!   comes in from the network until then, see [`PlaybackOut::allow_hold`].
//! - **A device that calls and wants its sound now**, as on phones. There the ring holds what the
//!   device takes in one round. The playout thread has until the next call to fill it again.
//!
//! When either thread is late, more is kept for a while, see [`Caution`].

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::backend::{Failure, StreamInfo, frames_to_time};
use crate::caution::Caution;
use crate::clock::{ClockMeter, ClockRate};
use crate::convert::{Converter, Fixed};
use crate::link::{Inbox, Outbox};
use crate::sample::Layout;
use crate::stats::{Counters, add, get, most};
use crate::wake::Wake;
use crate::{RATE, Time};

/// How late both threads together may be before the device runs out of sound, at the start.
const SLACK: Duration = Duration::from_millis(5);
/// Calling the playout thread later by less than this is not worth a timer.
const SHORTEST_HOLD: Duration = Duration::from_millis(1);
/// What waits grows by one round for each incident in which sound was missing. This much more than
/// one round, or than the buffer of the device, is the most.
const MOST_EXTRA: Duration = Duration::from_millis(20);
/// Calls of the playout thread that can be open at the same time and are still measured.
const MOST_OPEN: usize = 8;
/// Rounds after which a very long one no longer counts. Phones ask for much more at once while
/// their screen is off.
const FORGET: u32 = 64;

/// Where the device is, for a device that can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Playing {
    /// The frame that can be heard, counted from the start of the stream.
    pub frame: u64,
    /// When that was so.
    pub time: Time,
}

/// Why the audio thread of a device with a buffer of its own runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    /// The device took a round.
    Round,
    /// The playout thread has delivered, see [`PlaybackOut::when_filled`].
    Filled,
}

/// How much sound to keep ready for a device that has a buffer of its own.
///
/// The device takes one period at a time. If `n` periods are ready after that, the next sound may
/// come almost `n` periods later. Less than a whole period more would only be delay, because the
/// device would still find too little. So it is the smallest number of periods that covers
/// [`SLACK`]: two of 3 ms, or one of 7 or 10 ms. What does not fit in the buffer of the device waits
/// in the ring.
///
/// After an incident there is a step more, see [`Caution`]. The first one costs the least: the
/// playout thread is no longer called later than it could be. Every other one is a period.
struct Fill {
    rate: u32,
    period: usize,
    buffer: usize,
    /// What it is without any step.
    least: usize,
    target: usize,
    most: usize,
    /// The backend has a precise timer.
    timer: bool,
    /// The first step was taken.
    hurry: bool,
}

impl Fill {
    fn new(info: &StreamInfo) -> Self {
        let buffer = info.buffer.max(info.longest).max(1) as usize;
        let mut fill = Self {
            rate: info.rate,
            period: 0,
            buffer,
            least: 0,
            target: 0,
            timer: false,
            hurry: false,
            most: buffer + (MOST_EXTRA.as_secs_f64() * f64::from(info.rate)) as usize,
        };
        fill.set_period(info.longest);
        fill
    }

    /// The device takes this much at a time from now on. What an incident added stays, in whole periods.
    /// Less than one is forgotten: the first long round finds too little, and that adds a short step
    /// although nobody was late.
    fn set_period(&mut self, period: u32) {
        let period = (period as usize).max(1);
        let more = self.target - self.least;
        let mut least = period;
        while frames_to_time(least as u64, self.rate) < SLACK && least + period <= self.buffer {
            least += period;
        }
        self.period = period;
        self.least = least;
        self.target = least + more / period * period;
    }

    /// The part that is in the buffer of the device.
    fn device(&self) -> usize {
        self.target.min(self.buffer)
    }

    /// Whether the playout thread may be called later than the device took a round.
    fn may_hold(&self) -> bool {
        self.timer && !self.hurry && self.target == self.period
    }

    fn is_raised(&self) -> bool {
        self.hurry || self.target > self.least
    }

    fn step_up(&mut self) {
        if self.may_hold() {
            self.hurry = true;
        } else if self.target + self.period <= self.most {
            self.target += self.period;
        }
    }

    /// Asks for less from now on. Nothing that waits is thrown away: the device plays all of it, and
    /// the engine is asked for one period less, once. So nobody hears this. What came in for that
    /// period waits in the engine then, which gets rid of it by playing a little faster.
    fn step_down(&mut self) {
        if self.target > self.least {
            self.target -= self.period;
        } else {
            self.hurry = false;
        }
    }

    /// Whether the device would have run out of sound with one period less. It took a round, and
    /// `left` frames are still in its buffer, or were waiting for room in it.
    ///
    /// With exactly one period left, a period less would have left nothing. For a long period that is how
    /// every round ends. With short ones there is always more, unless the device took nothing in a round and
    /// then two at once. Some do that all the time, and then have silence soon after an empty buffer (measured).
    fn is_close(&self, left: usize) -> bool {
        let nothing_less = left == self.period && self.least > self.period;
        self.target > self.least && (left < self.period || nothing_less)
    }
}

/// What the buffer of a device tells about its last round.
#[derive(Clone, Copy, Default)]
struct Lack {
    /// Frames of silence, at least.
    silence: usize,
    /// The device took everything that was there.
    drained: bool,
    /// There was nothing to take.
    nothing: bool,
    /// That was less than a period of ours, and the device may have wanted more than in the rounds
    /// before.
    unsure: bool,
    /// The system says that the device ran out of sound, see [`PlaybackOut::ran_dry`].
    dry: bool,
    /// What the device took in a round until now.
    round: usize,
}

/// Silence that was found.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Silence {
    frames: u64,
    /// After sound, and not so soon after the last new one that it has the same reason.
    new: bool,
    /// It began this many rounds ago, because it was measured since then.
    ago: u32,
    /// Our buffer never was empty. Only the system noticed.
    unseen: bool,
}

/// A silence of which nobody knows yet how long it was, or whether there was one.
///
/// Without a position a thread that is late looks like silence too. But silence stays: the device is behind by it from
/// then on. A late thread is in time again a round later. So this looks for some rounds, and the one counts in which
/// the thread was the least late.
#[derive(Clone, Copy)]
struct Measured {
    /// Rounds since it began.
    rounds: u32,
    /// How far the device was behind then.
    first: f64,
    /// The least that it was behind since then.
    behind: f64,
    /// What the device took in a round then.
    round: f64,
    /// The system said that there was silence, and nothing else showed it. Otherwise the device only seemed to be
    /// behind after an empty buffer, and that proves nothing.
    told: bool,
    /// It began anew, because the silence only showed after the system had told it.
    again: bool,
}

/// Finds silence by what the device took from its buffer.
///
/// The device takes a whole round, or what is there. So if it took everything and that is less than
/// a round, the rest was silence. This is exact, and the position is not needed for it.
struct Taken {
    /// The period that we asked for, or that the device told. No round is longer.
    period: usize,
    /// What the device takes in a round. Less than the period while another program wants that.
    round: usize,
    /// It took more in the last round. Two in a row are longer rounds, and one can be two rounds
    /// that this thread saw as one.
    longer: bool,
    /// Frames that the last call took on top of a round.
    spare: usize,
    /// What the last round took and the silence that was counted for it, if it took all that there was.
    all: Option<usize>,
    /// Silence in that round, which is known since the device said how long it was.
    owed: usize,
}

impl Taken {
    fn new(period: usize) -> Self {
        Self {
            period,
            round: period,
            longer: false,
            spare: 0,
            all: None,
            owed: 0,
        }
    }

    /// The device says what it takes, after a round that was like that already. If that found too little,
    /// the rest of it was silence.
    fn set_period(&mut self, period: usize) {
        let known = self.all.filter(|_| period > self.period);
        *self = Self {
            owed: known.map_or(0, |known| period.saturating_sub(known)),
            ..Self::new(period)
        };
    }

    /// The device `took` this many frames. `drained` says that nothing was left, and `quick` that
    /// the call before was much less than a round ago.
    fn note(&mut self, took: usize, drained: bool, quick: bool) -> Lack {
        // The call before may already have seen this round.
        let seen = took + if quick { self.spare } else { 0 };
        self.spare = took.saturating_sub(self.round);
        let round = self.round;
        if seen > round {
            if self.longer {
                self.round = seen.min(self.period);
            }
            self.longer = !self.longer;
        } else {
            self.longer = false;
            if took > 0 && !drained && !quick {
                self.round = took;
            }
        }
        self.all = (drained && took > 0).then_some(seen.max(round));
        let owed = std::mem::take(&mut self.owed);
        let silence = if drained {
            round.saturating_sub(seen)
        } else {
            0
        };
        Lack {
            silence: silence + owed,
            drained,
            nothing: took == 0,
            unsure: owed > 0 || drained && seen < self.period && round < self.period,
            dry: false,
            round,
        }
    }
}

/// Finds the rest of the silence, by the position of the device.
///
/// The position stands still while the device has nothing to play. So it falls behind the clock of
/// the computer by exactly that silence, and stays behind. That also shows the silence of several
/// rounds that this thread saw as one, and that of a round with an unknown length. But the driver of
/// a USB device moves its position by 1 ms now and then without any silence.
struct Starvation {
    rate: f64,
    /// Where the comparison began, and whether the device itself told that position.
    origin: Option<(u64, Time, bool)>,
    last: Time,
    /// Frames that the device was behind until now, for reasons that are no silence.
    behind: f64,
    /// Rounds since the buffer was drained, since a round of unknown length, since the position
    /// showed silence, since any silence, and since a new one.
    empty: u32,
    unsure: u32,
    rest: u32,
    silent: u32,
    new: u32,
    /// The device has played something since the last silence.
    played: bool,
    /// What may be silence, or is, and is not counted yet.
    measured: Option<Measured>,
}

impl Starvation {
    /// The position may show the silence this many rounds later, and in parts.
    const ROUNDS: u32 = 3;
    /// More than a device can drift. The rest of a change is no drift.
    const DRIFT: f64 = 1e-3;
    /// More than the error of a good time stamp, in seconds.
    const NOISE: f64 = 0.35e-3;

    fn new(rate: u32) -> Self {
        Self {
            rate: f64::from(rate),
            origin: None,
            last: Time::ZERO,
            behind: 0.0,
            empty: u32::MAX,
            unsure: u32::MAX,
            rest: u32::MAX,
            silent: u32::MAX,
            new: u32::MAX,
            played: true,
            measured: None,
        }
    }

    /// The first sound that matters was written. Silence from before it does not count, but the
    /// position may still show a rest of that.
    fn begin(&mut self) {
        self.new = u32::MAX;
        self.played = false;
        self.measured = None;
    }

    /// Notes that the device was `at` this place, and what its buffer told. `told` says that the
    /// device gave that place. Less than `least` frames is an error of the time stamps or a step,
    /// unless there is a reason to look closer.
    fn note(&mut self, at: Playing, told: bool, lack: Lack, least: usize) -> Option<Silence> {
        let count = |rounds: &mut u32, now: bool| {
            *rounds = if now { 0 } else { rounds.saturating_add(1) };
        };
        count(&mut self.empty, lack.drained);
        count(&mut self.unsure, lack.unsure);
        count(&mut self.rest, false);
        count(&mut self.silent, false);
        count(&mut self.new, false);
        self.played |= !lack.nothing;
        // What only the position shows can be the rest of the last one.
        let rest = lack.silence == 0 && self.silent <= Self::ROUNDS;
        let mut new = self.played && self.new > Self::ROUNDS && !rest;
        let mut frames = lack.silence as f64;

        let since = at.time.saturating_sub(self.last).as_secs_f64();
        self.last = at.time;
        let mut more = f64::INFINITY;
        if let Some((frame, time, same)) = self.origin
            && same == told
        {
            let passed = (at.time.as_secs_f64() - time.as_secs_f64()) * self.rate;
            more = passed - (at.frame as f64 - frame as f64) - self.behind;
        }
        if more.abs() > self.rate {
            // The first round, or the computer slept, or the device counts anew.
            self.origin = Some((at.frame, at.time, told));
            self.behind = 0.0;
            more = 0.0;
        } else {
            // What is known already will show in the position too.
            self.behind += frames;
            more -= frames;
        }
        // The rest of a silence can be short, if the position showed the first part.
        let close = told && (self.rest <= Self::ROUNDS || self.unsure <= Self::ROUNDS);
        let least = if close {
            self.rate * Self::NOISE
        } else {
            least.max(1) as f64
        };
        // Without a position nothing shows later: this round tells how much time went by until now. So if there still is
        // sound, and there was no silence just before, there was none now. The clock can say something else for good
        // when the rounds get another length, because then the device takes its sound at another moment.
        let possible = if told {
            self.empty <= Self::ROUNDS
        } else {
            lack.drained || self.silent <= Self::ROUNDS
        };
        let mut seems = possible && more >= least;
        if told && seems {
            self.behind += more.round();
            frames += more.round();
            self.rest = 0;
            seems = false;
        }
        let begins = |told| Measured {
            rounds: 0,
            first: more,
            behind: more,
            round: lack.round as f64,
            told,
            again: false,
        };
        let done = if frames > 0.0 {
            // That is the silence that the system meant. There can be more of it.
            self.measured = seems.then(|| begins(false));
            None
        } else if lack.dry {
            // The next one ends the measurement of the one before. Otherwise one of them would be lost. If the device
            // only seemed to be behind, this is what it was.
            let before = self.measured.replace(begins(true));
            before.filter(|before| before.told).map(|before| Measured {
                rounds: before.rounds + 1,
                ..before
            })
        } else {
            self.measured = match self.measured {
                // The device can take sound ahead just when the system tells of the silence. Then that round shows
                // nothing of it, and it would count as another one later.
                Some(so_far) if seems && so_far.told && !so_far.again && so_far.behind < least => {
                    Some(Measured {
                        again: true,
                        ..begins(true)
                    })
                }
                Some(so_far) => Some(Measured {
                    rounds: so_far.rounds + 1,
                    behind: so_far.behind.min(more),
                    ..so_far
                }),
                None => seems.then(|| begins(false)),
            };
            self.measured
                .take_if(|measured| measured.rounds >= Self::ROUNDS)
        };
        let (mut ago, mut unseen) = (0, false);
        if let Some(Measured {
            rounds,
            first,
            behind,
            round,
            told,
            ..
        }) = done
        {
            // It began back then, and not now.
            let before = |since: u32| since.saturating_sub(rounds) > Self::ROUNDS;
            // It can also be one that was counted just before that. Then only its rest is missing, if any.
            let counted = !before(self.silent);
            // What the device had taken lasts for a round, and before that there is no silence. The rounds can have got
            // shorter since then, and with them the least that counts.
            let lasted = first + least >= round;
            if behind >= least && (told || lasted) || told && !counted {
                new = self.played && before(self.new) && !counted;
                // The system knows of silence that was too short for the clock.
                frames = behind.round().max(1.0);
                self.behind += frames;
                if let Some(next) = &mut self.measured {
                    next.behind -= frames;
                }
                (ago, unseen) = (rounds, told);
            }
        }
        if frames > 0.0 {
            self.silent = ago;
            self.played = false;
            if new {
                self.new = ago;
            }
            return Some(Silence {
                frames: frames as u64,
                new,
                ago,
                unseen,
            });
        }
        // A device never gets ahead by itself. If it seems so, an earlier time stamp was wrong, so
        // that is corrected faster.
        let drift = since * self.rate * Self::DRIFT;
        self.behind += more.clamp(-10.0 * drift, drift);
        None
    }
}

/// What the audio thread says about a round.
struct Round {
    /// Frames that the device takes at a time.
    unit: usize,
    /// For a device with a buffer: frames that are missing until everything is ready that should
    /// be, and how much that is.
    missing: Option<(usize, usize)>,
    /// Frames taken from the ring since the start, and those that are left in it.
    taken: u64,
    left: usize,
    /// When the frame after those of this round would be heard if the device could take it at once.
    end: Time,
    /// How much later that is because the buffer is empty: the device plays silence until its next round.
    silence: Duration,
    playing: Option<Playing>,
}

/// A call of the playout thread that is waiting for its sound.
struct Open {
    since: Time,
    /// It is done when this many frames were written to the device since the start.
    written: u64,
    /// The time until the device runs out of sound.
    room: Duration,
}

/// Calls the audio thread.
type Filled = OnceLock<Box<dyn Fn() + Send + Sync>>;

/// The half of the audio thread. A backend gets it from [`Connect`](crate::Connect).
pub struct PlaybackOut {
    samples: Consumer<f32>,
    rounds: Producer<Round>,
    layout: Layout,
    /// See [`PlaybackOut::limit`].
    loudest: f32,
    rate: u32,
    latency: Duration,
    fill: Fill,
    taken_by_device: Taken,
    starvation: Starvation,
    /// Why this thread runs, for a device with a buffer.
    call: Option<Call>,
    /// For the round that is being written, see [`Round`].
    missing: usize,
    /// The last round, and how many there were since this thread was much too late.
    last: Option<Time>,
    since_late: u32,
    /// Whether the last silence was because the playout thread was late, and not this one.
    by_engine: bool,
    /// See [`PlaybackOut::ran_dry`], for the next round.
    dry: bool,
    filled: Arc<Filled>,
    /// Frames in the buffer of the device when this thread last left it, and those that the device
    /// took since its last call.
    standing: usize,
    took: usize,
    /// The same as `standing` if the buffer was empty before that, and otherwise 0.
    refilled: usize,
    /// Frames that this thread left in the ring because the buffer of the device was full. Anything
    /// else in the ring came later, and the device could not have it for its round.
    waiting: usize,
    /// What the device took in its last rounds. The next call comes that much later.
    rounds_taken: [usize; 3],
    caution: Caution,
    /// With the first step less, there would have been too little time since the last round.
    close: bool,
    /// How much later than the device took it the playout thread is called for the present round.
    left: Duration,
    /// The round that it will be told about then, and when that should be.
    held: Option<(Round, Time)>,
    /// The rounds got longer. The playout thread has to deliver what that needs, before the next one.
    more: bool,
    /// Rounds since then.
    since_longer: u32,
    /// The calls that are not done, the oldest first. Never longer than it was made.
    open: VecDeque<Open>,
    /// Frames written to the device since the start, and those of them that came from the ring.
    written: u64,
    taken: u64,
    /// The engine has delivered before. Until then silence is no fault.
    begun: bool,
    counters: Arc<Counters>,
    wake: Arc<Wake>,
    /// Told when the audio thread was late, because a longer period may help.
    trouble: Arc<Wake>,
}

impl PlaybackOut {
    /// Frames of silence to put in the buffer of the device before it starts.
    pub fn before_start(&mut self) -> usize {
        self.written = self.fill.device() as u64;
        self.standing = self.fill.device();
        self.standing
    }

    /// `call` will be called by the playout thread each time that it has delivered. It has to make
    /// the audio thread run soon, with [`Call::Filled`], and may not allocate, lock or wait. Needed
    /// for a device with a buffer of its own, before it starts.
    pub fn when_filled(&mut self, call: impl Fn() + Send + Sync + 'static) {
        let set = self.filled.set(Box::new(call));
        debug_assert!(set.is_ok(), "called twice");
    }

    /// From now on no sample of the device goes beyond this, whatever the engine delivers. Full scale
    /// is 1. For a measurement that nobody may hear.
    pub fn limit(&mut self, loudest: f32) {
        self.loudest = if loudest > 0.0 { loudest } else { 0.0 };
    }

    /// Says that the backend has a precise timer, and asks [`PlaybackOut::hold`] after every round.
    pub fn allow_hold(&mut self) {
        self.fill.timer = true;
    }

    /// The device takes at most `longest` frames at a time from now on, and they are heard `latency`
    /// after that. For a system that says so while it plays. After this, call [`PlaybackOut::plan`] and
    /// [`PlaybackOut::write`], with [`Call::Filled`] if there is no other reason.
    ///
    /// For shorter rounds less is kept ready. Nothing is thrown away: the engine is asked for nothing
    /// until the rest was played. For longer rounds the playout thread is called at once, for all that
    /// they need more. If the first long round comes before that, a part of it is missing.
    pub fn set_rounds(&mut self, longest: u32, latency: Duration) {
        self.latency = latency;
        let before = self.fill.target;
        self.fill.set_period(longest);
        self.taken_by_device.set_period(self.fill.period);
        self.more = self.fill.target > before;
        if self.more {
            self.since_longer = 0;
        }
    }

    /// The system says that the device had nothing to play. For a system that passes our sound on, and can
    /// be late with that: then the device runs out while a part is still under way, and `queued` never is
    /// 0. Call it before [`PlaybackOut::plan`]. It may also be a silence that `queued` shows.
    pub fn ran_dry(&mut self) {
        self.dry = true;
    }

    /// After [`PlaybackOut::write`]: call [`PlaybackOut::release`] this much later. Nothing if the
    /// playout thread has been called already.
    pub fn hold(&self) -> Option<Duration> {
        self.held.is_some().then_some(self.left)
    }

    /// Calls the playout thread now, if it still waits for that.
    pub fn release(&mut self, now: Time) {
        if let Some((round, asked)) = self.held.take() {
            self.note_late(now.saturating_sub(asked), SLACK);
            self.pass_on(round, now);
        }
    }

    /// This thread was `late` for something that leaves the time `room` for both threads. If that is
    /// much of it, a silence that follows is not the fault of the playout thread.
    fn note_late(&mut self, late: Duration, room: Duration) {
        if late > room / 2 {
            self.since_late = 0;
        }
    }

    fn pass_on(&mut self, round: Round, now: Time) {
        // Before its first sound it may not even run yet. That is no slow round.
        let wanted = self.fill.device().saturating_sub(self.standing);
        let measured = self.begun && self.call.is_some();
        if measured && wanted > 0 && self.open.len() < MOST_OPEN {
            let ready = frames_to_time(self.fill.device() as u64, self.rate);
            let empty = self.last.unwrap_or(now) + ready;
            self.open.push_back(Open {
                since: now,
                written: self.written + wanted as u64,
                room: empty.saturating_sub(now),
            });
        }
        // If this ring is full, the playout thread is far behind and the next one will do.
        let _ = self.rounds.push(round);
        self.wake.call();
    }

    /// For a device with a buffer of its own that still holds `queued` frames: how many to
    /// [`write`](PlaybackOut::write) now. `playing` is where the device is, if it can tell. Do not
    /// call it for a device that asks for a fixed number.
    ///
    /// The result can be less than what the device needs. The rest follows with [`Call::Filled`],
    /// and if it comes too late the device plays silence by itself.
    pub fn plan(
        &mut self,
        call: Call,
        queued: usize,
        playing: Option<Playing>,
        now: Time,
    ) -> usize {
        self.call = Some(call);
        self.took += self.standing.saturating_sub(queued);
        if call == Call::Round {
            self.look(queued, playing, now);
        }
        let room = self.fill.device().saturating_sub(queued);
        let ready = self.samples.slots();
        let count = ready.min(room);
        self.waiting = ready - count;
        self.missing = self.fill.target.saturating_sub(queued + count);
        count
    }

    /// Finds out whether the device ran out of sound, and which thread was too late.
    fn look(&mut self, queued: usize, playing: Option<Playing>, now: Time) {
        // When this thread is late, the playout thread is too, because this one calls it. This call
        // should have come when the device had played what it took before.
        let last = self.last.replace(now).unwrap_or(now);
        let round = self.taken_by_device.round.max(self.rounds_taken[0]);
        let round = frames_to_time(round as u64, self.rate);
        let late = now.saturating_sub(last).saturating_sub(round);
        self.since_late = self.since_late.saturating_add(1);
        self.since_longer = self.since_longer.saturating_add(1);
        self.note_late(late, round);
        if let Some((_, asked)) = &self.held {
            // The timer has not even ended yet.
            self.note_late(now.saturating_sub(*asked), SLACK);
        }
        let took = std::mem::take(&mut self.took);
        // If the buffer still holds exactly what went into it while it was empty, the device came
        // before that.
        let drained = queued == 0 || queued == self.refilled;
        // Without a position, take what the device took from its buffer. That is less precise: when this
        // thread is late it looks like silence, see [`Measured`]. It only begins to play this round now,
        // so without that. Otherwise shorter rounds would look as if it fell behind.
        let at = playing.unwrap_or_else(|| {
            let round = self.taken_by_device.round;
            let round = if drained { round } else { took.min(round) };
            Playing {
                frame: self.written.saturating_sub((queued + round) as u64),
                time: now,
            }
        });
        let round = frames_to_time(self.taken_by_device.round as u64, self.rate);
        let quick = now.saturating_sub(last) < round / 4;
        let mut lack = self.taken_by_device.note(took, drained, quick);
        lack.dry = std::mem::take(&mut self.dry);
        let least = self.fill.period / 2;
        let found = self.starvation.note(at, playing.is_some(), lack, least);
        self.rounds_taken.rotate_right(1);
        self.rounds_taken[0] = took;
        let Some(Silence {
            frames,
            new,
            ago,
            unseen,
        }) = found.filter(|_| self.begun)
        else {
            let close = self.fill.is_close(queued + self.waiting);
            let close = std::mem::take(&mut self.close) || close;
            if self.caution.round(now, close, self.fill.is_raised()) {
                self.fill.step_down();
            }
            self.left = self.time_left_over(late);
            return;
        };
        if new {
            // If there still was sound of the engine in the buffer, that was not late.
            self.by_engine = self.since_late.saturating_sub(ago) > Starvation::ROUNDS && !unseen;
        }
        // The first long round found what short ones need. Nobody was late.
        let expected = self.since_longer.saturating_sub(ago) <= Starvation::ROUNDS;
        let counters = &self.counters;
        let (times, amount) = if self.by_engine {
            (&counters.underruns, &counters.missed)
        } else {
            (&counters.late, &counters.starved)
        };
        add(amount, frames);
        if new {
            add(times, 1);
            if !self.by_engine && !expected {
                self.trouble.call();
            }
        }
        // The later parts of a long hole are no reason for another step.
        if !expected && self.caution.shortage(now, new) {
            self.fill.step_up();
        }
        self.left = self.time_left_over(late);
    }

    /// After [`PlaybackOut::write`], once the device has the buffer. For the time that everything
    /// took since the playout thread was called.
    pub fn done(&mut self, now: Time) {
        while let Some(open) = self.open.front()
            && self.written >= open.written
        {
            let took = now.saturating_sub(open.since);
            most(&self.counters.slowest, took.as_nanos() as u64);
            add(&self.counters.tight, u64::from(took > open.room / 2));
            // Without the first step both threads together would have this long.
            let first = self.fill.hurry && self.fill.target == self.fill.least;
            self.close |= first && took > SLACK;
            self.open.pop_front();
        }
    }

    /// How much later than now the playout thread can be called, if this thread is `late` already.
    ///
    /// The next call of the device can want a whole period of ours, also if another program made its
    /// rounds shorter until now. So by then everything has to be ready. It comes after what the
    /// device took in this round. The shortest of the last rounds counts, because one call can stand
    /// for two rounds.
    fn time_left_over(&self, late: Duration) -> Duration {
        if !self.fill.may_hold() {
            return Duration::ZERO;
        }
        let shortest = self.rounds_taken.into_iter().min().unwrap_or(0);
        let left = frames_to_time(shortest as u64, self.rate).saturating_sub(SLACK + late);
        if left < SHORTEST_HOLD {
            Duration::ZERO
        } else {
            left
        }
    }

    /// Fills `out`, in the format of the device and of any length, and wakes the playout thread if
    /// that has something to do.
    ///
    /// `queued` is what the buffer of the device held before, and `playing` where it is, if the
    /// device can tell.
    pub fn write(&mut self, out: &mut [u8], queued: usize, playing: Option<Playing>, now: Time) {
        let size = self.layout.frame_bytes().max(1);
        let frames = out.len() / size;
        let found = self.samples.slots().min(frames);
        if let Ok(chunk) = self.samples.read_chunk(found) {
            let (first, second) = chunk.as_slices();
            let (for_first, rest) = out.split_at_mut(first.len() * size);
            let (for_second, silence) = rest.split_at_mut(second.len() * size);
            self.layout.spread(first, for_first, self.loudest);
            self.layout.spread(second, for_second, self.loudest);
            // Zero is silence in every format.
            silence.fill(0);
            chunk.commit_all();
        }
        self.taken += found as u64;
        if found > 0 && !self.begun {
            self.begun = true;
            self.starvation.begin();
        }
        self.written += frames as u64;
        self.standing = queued + frames;
        self.refilled = if queued == 0 { frames } else { 0 };
        add(&self.counters.frames, frames as u64);
        let more = std::mem::take(&mut self.more);
        if self.call == Some(Call::Filled) {
            if !more {
                return;
            }
        } else {
            add(&self.counters.rounds, 1);
            if self.begun && found < frames {
                add(&self.counters.underruns, 1);
                add(&self.counters.missed, (frames - found) as u64);
            }
        }

        let end = match playing {
            Some(at) => at.time + frames_to_time(self.written.saturating_sub(at.frame), self.rate),
            None => now + frames_to_time((queued + frames) as u64, self.rate) + self.latency,
        };
        // An estimate without a position: nobody knows when the device looks into its empty buffer again.
        let silence = if self.standing > 0 {
            Duration::ZERO
        } else {
            let round = frames_to_time(self.taken_by_device.round as u64, self.rate);
            // What of this round is sound, or is in `end` already.
            let sound = playing.map_or(self.latency, |at| {
                frames_to_time(self.written.saturating_sub(at.frame), self.rate)
            });
            round.saturating_sub(sound)
        };
        let round = Round {
            unit: frames,
            missing: self.call.map(|_| (self.missing, self.fill.target)),
            taken: self.taken,
            left: self.samples.slots(),
            end,
            silence,
            playing,
        };
        // A round that is still held means that the timer is late, so do not wait for it again.
        if self.held.take().is_some() || self.left.is_zero() || more {
            self.pass_on(round, now);
        } else {
            self.held = Some((round, now + self.left));
        }
    }
}

/// The half of the engine for one opened device.
pub(crate) struct PlaybackLink {
    samples: Producer<f32>,
    rounds: Consumer<Round>,
    info: StreamInfo,
    converter: Option<Converter>,
    input: Vec<f32>,
    output: Vec<f32>,
    /// Longest unit among the last rounds and among those before.
    units: [usize; 2],
    counted: u32,
    /// Frames that the ring holds on top of one unit, after underruns. Only for a device that wants
    /// its sound at once: with the others the audio thread decides, see [`Fill`].
    extra: usize,
    caution: Caution,
    missed: u64,
    filled: Arc<Filled>,
    /// Frames put in the ring since the start.
    sent: u64,
    last: Option<Round>,
    clock: ClockMeter,
}

/// Makes both halves for a device that is about to start, and sends one to the engine.
pub(crate) fn connect(
    info: &StreamInfo,
    counters: Arc<Counters>,
    wake: Arc<Wake>,
    trouble: Arc<Wake>,
    outbox: &mut Outbox<PlaybackLink>,
) -> Result<PlaybackOut, Failure> {
    // Room for a phone that asks for 4096 frames at once. How much of it is used is decided
    // in `fill`, so the size is no delay.
    let capacity = (info.rate as usize / 4)
        .max(4 * info.buffer as usize)
        .max(16_384);
    let converter = Converter::new(RATE, info.rate, capacity, Fixed::Output)?;
    let filled = Arc::new(Filled::new());
    let (samples_in, samples_out) = RingBuffer::new(capacity);
    let (rounds_in, rounds_out) = RingBuffer::new(256);
    let input = converter.as_ref().map_or(capacity, |c| c.most().0);
    let output = converter.as_ref().map_or(0, |_| capacity);
    outbox.send(PlaybackLink {
        samples: samples_in,
        rounds: rounds_out,
        info: info.clone(),
        converter,
        input: vec![0.0; input],
        output: vec![0.0; output],
        units: [0; 2],
        counted: 0,
        extra: 0,
        caution: Caution::new(),
        missed: get(&counters.missed),
        filled: filled.clone(),
        sent: 0,
        last: None,
        clock: ClockMeter::new(info.rate),
    });
    // The first sound should be ready when the device asks for it.
    wake.call();
    Ok(PlaybackOut {
        samples: samples_out,
        rounds: rounds_in,
        layout: info.layout,
        loudest: f32::INFINITY,
        rate: info.rate,
        latency: info.latency,
        fill: Fill::new(info),
        taken_by_device: Taken::new(Fill::new(info).period),
        starvation: Starvation::new(info.rate),
        call: None,
        missing: 0,
        last: None,
        since_late: u32::MAX,
        by_engine: false,
        dry: false,
        filled,
        standing: 0,
        took: 0,
        refilled: 0,
        waiting: 0,
        rounds_taken: [0; 3],
        caution: Caution::new(),
        close: false,
        left: Duration::ZERO,
        held: None,
        more: false,
        since_longer: u32::MAX,
        open: VecDeque::with_capacity(MOST_OPEN),
        written: 0,
        taken: 0,
        begun: false,
        counters,
        wake,
        trouble,
    })
}

/// The side of the engine: takes what the loudspeaker has to play. Belongs to one thread.
///
/// After construction no call allocates, locks or logs. Only [`PlaybackWriter::wait`] waits.
pub struct PlaybackWriter {
    inbox: Inbox<PlaybackLink>,
    counters: Arc<Counters>,
    wake: Arc<Wake>,
}

impl PlaybackWriter {
    pub(crate) fn new(
        inbox: Inbox<PlaybackLink>,
        counters: Arc<Counters>,
        wake: Arc<Wake>,
    ) -> Self {
        Self {
            inbox,
            counters,
            wake,
        }
    }

    /// Waits until the device has taken sound, or until `timeout`. Always call it from the same
    /// thread.
    pub fn wait(&self, timeout: Duration) -> bool {
        self.wake.wait(timeout)
    }

    /// Ends [`PlaybackWriter::wait`] when it is called, for a thread that also gets work from
    /// elsewhere. Do not wait for it anywhere else.
    pub fn waker(&self) -> Arc<Wake> {
        self.wake.clone()
    }

    /// Whether the device may have taken sound, for callers that must not wait.
    pub fn is_awake(&self) -> bool {
        self.wake.take()
    }

    /// One round of the playout thread. Calls `render` once, with a slice of the length that is
    /// missing now: mono, 48 kHz, full scale at ±1. Does not call it if nothing is missing or
    /// if no device is open.
    ///
    /// This fits `Playout::render` of the engine:
    ///
    /// ```ignore
    /// writer.fill(|out| playout.render(out, now, budget));
    /// ```
    ///
    /// Returns the length of that slice.
    pub fn fill(&mut self, render: impl FnOnce(&mut [f32])) -> usize {
        let missed = get(&self.counters.missed);
        match self.link() {
            Some(link) => link.fill(missed, render),
            None => 0,
        }
    }

    /// The newest device, with everything that its audio thread has said, if it still runs.
    fn link(&mut self) -> Option<&mut PlaybackLink> {
        // What an earlier device did not play is too old by now.
        while self.inbox.advance() {}
        let link = self.inbox.current.as_deref_mut()?;
        while let Ok(round) = link.rounds.pop() {
            link.note(round);
        }
        (!link.samples.is_abandoned()).then_some(link)
    }

    /// Samples at 48 kHz that wait for the device after [`PlaybackWriter::fill`], usually, in the
    /// ring and in the buffer that the device may have. This is delay, and also the time until the
    /// next sound has to be there.
    pub fn level(&self) -> usize {
        self.inbox.current.as_ref().map_or(0, |link| {
            let level = link.level() as u64 * u64::from(RATE) / u64::from(link.info.rate);
            level as usize
        })
    }

    /// Whether a device is open that will take sound. Not from the moment that one is closed until the
    /// next one is open.
    pub fn is_open(&mut self) -> bool {
        self.link().is_some()
    }

    /// When the next sample that goes into [`PlaybackWriter::fill`] will be heard, on the clock
    /// of the backend. Nothing until the device has asked for sound. For the first sound after an empty
    /// buffer it can be off by about a round of the device, see the README.
    pub fn heard_at(&mut self) -> Option<Time> {
        let link = self.link()?;
        let last = link.last.as_ref()?;
        // What was in the ring at the end of that round. It does not matter if the audio thread is
        // already busy with the next one.
        let waiting = link.sent.saturating_sub(last.taken) as usize;
        let lag = link.converter.as_ref().map(Converter::lag);
        let end = last.end + last.silence;
        Some(end + link.info.time(waiting) + lag.unwrap_or_default())
    }

    /// The device that was used last.
    pub fn info(&self) -> Option<&StreamInfo> {
        self.inbox.current.as_ref().map(|link| &link.info)
    }

    /// Delay of the change from 48 kHz. Zero for a device that runs at that rate.
    pub fn converter_delay(&self) -> Duration {
        let converter = self
            .inbox
            .current
            .as_ref()
            .and_then(|link| link.converter.as_ref());
        converter.map_or(Duration::ZERO, Converter::delay)
    }

    /// How far the clock of the device is off. Known after 8 s, but only precise after some minutes.
    pub fn clock(&self) -> Option<ClockRate> {
        self.inbox.current.as_ref()?.clock.rate()
    }
}

impl PlaybackLink {
    /// Frames that wait for the device after a fill.
    fn level(&self) -> usize {
        if let Some((_, level)) = self.last.as_ref().and_then(|round| round.missing) {
            return level;
        }
        // Never less than the device announced, also after a series of small rounds.
        let period = self.info.longest as usize;
        self.unit().max(period) + self.extra
    }

    fn note(&mut self, round: Round) {
        self.units[0] = self.units[0].max(round.unit);
        self.counted += 1;
        if self.counted == FORGET {
            self.units = [round.unit, self.units[0]];
            self.counted = 0;
        }
        if let Some(at) = round.playing
            && at.frame > 0
        {
            self.clock.add(at.frame, at.time);
        }
        let step = self.unit().min(self.extra);
        // Without that step it would have found too little.
        let close = round.left < step;
        if self.caution.round(round.end, close, step > 0) {
            self.extra -= step;
        }
        self.last = Some(round);
    }

    /// The most that the device took at once in the last rounds.
    fn unit(&self) -> usize {
        self.units[0].max(self.units[1])
    }

    fn fill(&mut self, missed: u64, render: impl FnOnce(&mut [f32])) -> usize {
        if missed != self.missed {
            self.missed = missed;
            let now = self.last.as_ref().map_or(Time::ZERO, |round| round.end);
            if self.caution.shortage(now, true) {
                let most = (MOST_EXTRA.as_secs_f64() * f64::from(self.info.rate)) as usize;
                self.extra = (self.extra + self.unit()).min(most);
            }
        }
        let free = self.samples.slots();
        let waiting = self.samples.buffer().capacity() - free;
        let wanted = match &self.last {
            // What was sent since that round is still on its way.
            Some(round) if let Some((missing, _)) = round.missing => {
                missing.saturating_sub(self.sent.saturating_sub(round.taken) as usize)
            }
            _ => self.level().saturating_sub(waiting),
        };
        let count = wanted.min(free);
        if count == 0 {
            return 0;
        }
        self.sent += count as u64;
        // Below, everything fits: `count` is no more than what is free.
        let made = match &mut self.converter {
            None => {
                let samples = &mut self.input[..count];
                render(samples);
                let _ = self.samples.push_partial_slice(samples);
                count
            }
            Some(converter) => {
                let (needed, made) = converter.plan(count);
                let input = &mut self.input[..needed];
                if needed > 0 {
                    render(input);
                }
                let output = &mut self.output[..made];
                converter.run(input, output);
                let _ = self.samples.push_partial_slice(output);
                needed
            }
        };
        if let Some(call) = self.filled.get() {
            call();
        }
        made
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::DeviceId;
    use crate::sample::SampleFormat;

    fn info(period: u32, buffer: u32) -> StreamInfo {
        StreamInfo {
            device: DeviceId("x".into()),
            rate: 48_000,
            layout: Layout {
                format: SampleFormat::F32,
                channels: 2,
            },
            period,
            longest: period,
            default_period: 480,
            buffer,
            latency: Duration::ZERO,
            raw: false,
            realtime: true,
        }
    }

    #[test]
    fn the_buffer_is_filled_no_further_than_needed() {
        let target = |period, buffer| Fill::new(&info(period, buffer)).target;
        assert_eq!(target(128, 1056), 256);
        assert_eq!(target(128, 256), 256);
        assert_eq!(target(128, 128), 128);
        assert_eq!(target(336, 1056), 336);
        assert_eq!(target(480, 1056), 480);
        assert_eq!(target(48, 4800), 240);
        // Nonsense from a driver.
        assert_eq!(target(0, 0), 1);
    }

    #[test]
    fn the_buffer_grows_as_far_as_it_can() {
        let mut fill = Fill::new(&info(336, 738));
        assert_eq!((fill.target, fill.device()), (336, 336));
        fill.step_up();
        assert_eq!((fill.target, fill.device()), (672, 672));
        // The rest waits in the ring, up to 20 ms more than the buffer.
        for _ in 0..10 {
            fill.step_up();
        }
        assert_eq!((fill.target, fill.device()), (1680, 738));
    }

    /// A device that takes `period` frames at a time, or what is there. For each round the engine
    /// delivers all but `gap` frames in time, and the position is `step` frames off. What waits does
    /// not grow.
    fn play(period: u32, gap: impl Fn(u64) -> usize, step: impl Fn(u64) -> i64) -> crate::Stats {
        let counters = Arc::new(Counters::default());
        let (mut outbox, mut inbox) = crate::link::mailbox();
        let wake = || Arc::new(Wake::new());
        let info = info(period, 1056);
        let mut half = connect(&info, counters.clone(), wake(), wake(), &mut outbox).unwrap();
        half.fill.most = 0;
        assert!(inbox.advance());
        let link = inbox.current.as_mut().unwrap();
        let mut queue = half.before_start();
        let mut position = 0;
        for round in 0..2_000u64 {
            let time = Duration::from_secs(1) + info.time(round as usize * period as usize);
            let playing = Some(Playing {
                frame: (position as i64 + 480 + step(round)) as u64,
                time,
            });
            let taken = queue.min(period as usize);
            queue -= taken;
            position += taken;
            for call in [Call::Round, Call::Filled] {
                let count = half.plan(call, queue, playing, time);
                half.write(&mut vec![0; count * 8], queue, playing, time);
                half.done(time);
                queue += count;
                if call == Call::Round {
                    let missing = (period as usize).saturating_sub(queue);
                    for _ in 0..missing - gap(round) {
                        link.samples.push(0.5).unwrap();
                    }
                }
            }
        }
        counters.read()
    }

    /// A device that takes `period` frames in a round, but nothing in the rounds that `skips` names, and then two
    /// at once. In every tenth time that this leaves nothing in its buffer, half a round of silence is heard. The
    /// engine is always in time. Begins with `steps` more than needed. Returns the seconds in which silence was
    /// found, and for each second how many periods are kept ready at its end.
    fn uneven(
        period: u32,
        steps: usize,
        seconds: usize,
        skips: impl Fn(usize) -> bool,
    ) -> (Vec<usize>, Vec<usize>) {
        let counters = Arc::new(Counters::default());
        let (mut outbox, mut inbox) = crate::link::mailbox();
        let wake = || Arc::new(Wake::new());
        // The buffer of the device in that measurement was 4.4 ms.
        let info = info(period, 1056.min(period * 35 / 16));
        let mut half = connect(&info, counters.clone(), wake(), wake(), &mut outbox).unwrap();
        for _ in 0..steps {
            half.fill.step_up();
        }
        assert!(inbox.advance());
        let link = inbox.current.as_mut().unwrap();
        let period = period as usize;
        let mut queue = half.before_start();
        let (mut owed, mut silence, mut empty) = (0, 0, 0);
        let (mut found, mut kept) = (Vec::new(), Vec::new());
        let rounds = 48_000 / period;
        for round in 0..rounds * seconds {
            let time = Duration::from_secs(1) + info.time(round * period);
            if skips(round) {
                owed = period;
            } else {
                queue -= queue.min(period + std::mem::take(&mut owed));
                if queue == 0 && half.fill.least > period {
                    empty += 1;
                    silence += if empty % 10 == 0 { period / 2 } else { 0 };
                }
            }
            let playing = Some(Playing {
                frame: (round * period - silence) as u64,
                time,
            });
            let before = counters.read();
            for call in [Call::Round, Call::Filled] {
                let count = half.plan(call, queue, playing, time);
                half.write(&mut vec![0; count * 8], queue, playing, time);
                half.done(time);
                queue += count;
                while queue + link.samples.buffer().capacity() - link.samples.slots()
                    < half.fill.target
                {
                    link.samples.push(0.5).unwrap();
                }
            }
            let after = counters.read();
            if after.underruns + after.late > before.underruns + before.late {
                found.push(round / rounds);
            }
            if (round + 1) % rounds == 0 {
                kept.push(half.fill.target / period);
            }
        }
        (found, kept)
    }

    /// Recorded on a Windows PC during a game: rounds of 2 ms, and 5 to 6 times in a second one of nothing and then
    /// 4 ms at once. Each try with less was heard.
    #[test]
    fn a_device_that_takes_two_rounds_at_once_keeps_what_it_needs() {
        let (found, kept) = uneven(96, 0, 1_000, |round| round % 90 == 50);
        println!("silence in second {found:?}");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(kept[found[0]..], vec![3; 1_000 - found[0]]);
    }

    /// The step more is not for good. The wait is the one of every other device.
    #[test]
    fn a_device_that_becomes_even_again_goes_back() {
        let (found, kept) = uneven(96, 0, 400, |round| round % 90 == 50 && round < 500 * 300);
        assert_eq!(found.len(), 1, "{found:?}");
        let back = kept.iter().rposition(|kept| *kept == 3).unwrap() + 1;
        println!("goes back in second {back}");
        assert!((359..=361).contains(&back), "{back}");
        assert_eq!(kept[399], 2);
    }

    /// Long periods end every round with exactly one left after a step up, and short ones with more.
    #[test]
    fn an_even_device_goes_back_after_a_minute() {
        for (period, least) in [(96, 2), (128, 2), (336, 1), (480, 1)] {
            let (found, kept) = uneven(period, 1, 100, |_| false);
            let back = kept.iter().position(|kept| *kept == least).unwrap();
            assert!((59..=61).contains(&back), "{period}: {back}");
            assert_eq!((found, kept[0]), (vec![], least + 1), "{period}");
        }
    }

    #[test]
    fn the_hand_over_ends_when_the_device_has_the_buffer() {
        let counters = Arc::new(Counters::default());
        let (mut outbox, mut inbox) = crate::link::mailbox();
        let wake = || Arc::new(Wake::new());
        let info = info(336, 1056);
        let mut half = connect(&info, counters.clone(), wake(), wake(), &mut outbox).unwrap();
        assert!(inbox.advance());
        let link = inbox.current.as_mut().unwrap();
        half.before_start();
        for round in 0..10 {
            let start = Duration::from_secs(1) + info.time(round * 336);
            for (call, wakes, ends) in [(Call::Round, 0, 100), (Call::Filled, 1_500, 4_000)] {
                let count = half.plan(call, 0, None, start + Duration::from_micros(wakes));
                half.write(&mut vec![0; count * 8], 0, None, start);
                half.done(start + Duration::from_micros(ends));
                if call == Call::Round {
                    for _ in 0..336 {
                        link.samples.push(0.5).unwrap();
                    }
                }
            }
        }
        let stats = counters.read();
        assert_eq!(stats.slowest, Duration::from_micros(4_000));
        // More than half of 7 ms. The first round does not count, because nothing ran before it.
        assert_eq!(stats.tight, 9);
    }

    /// PulseAudio with rounds of 1 ms that the device takes in two parts, so its latency is 0.5 ms.
    #[test]
    fn without_a_position_silence_lasts_a_round() {
        let (mut outbox, inbox) = crate::link::mailbox();
        let wake = || Arc::new(Wake::new());
        let info = StreamInfo {
            latency: Duration::from_micros(500),
            ..info(48, 1056)
        };
        let mut half = connect(&info, Arc::default(), wake(), wake(), &mut outbox).unwrap();
        let mut writer = PlaybackWriter::new(inbox, Arc::default(), wake());
        let now = Duration::from_secs(1);
        for (queued, micros) in [(0, 1_000), (24, 1_000), (48, 1_500), (0, 1_000)] {
            half.plan(Call::Round, queued, None, now);
            half.write(&mut [], queued, None, now);
            let heard = writer.heard_at().unwrap() - now;
            assert_eq!(heard, Duration::from_micros(micros), "{queued}");
        }
    }

    #[test]
    fn every_missing_frame_is_counted() {
        for period in [336, 480] {
            // The driver of a USB device moves its position by 1 ms now and then, either way.
            let step = |n: u64| ((n / 300) as i64 % 3 - 1) * 48;
            let clean = play(period, |_| 0, step);
            assert!(clean.is_clean(), "{period}: {clean:?}");
            for gap in [1, 2, 17, 48, 150, 335] {
                let once = play(period, |n| if n == 1_000 { gap } else { 0 }, step);
                let missed = (once.underruns, once.missed, once.late);
                assert_eq!(missed, (1, gap as u64, 0), "{period}, {gap}");
                // They add up, also if each of them is very short.
                let often = play(period, |n| if n % 50 == 10 { gap } else { 0 }, step);
                let missed = (often.underruns, often.missed, often.late);
                assert_eq!(missed, (40, 40 * gap as u64, 0), "{period}, {gap}");
            }
        }
    }

    /// The buffer was drained, but by a whole round.
    const EMPTY: Lack = Lack {
        nothing: false,
        silence: 0,
        drained: true,
        unsure: false,
        dry: false,
        round: 480,
    };

    /// Plays 10 ms rounds. `position` gives the frame and the time in ms for each. The buffer is
    /// always empty at the start of a round, as with a target of one period.
    fn silence(rounds: u64, told: bool, position: impl Fn(u64) -> (u64, f64)) -> (u64, u32) {
        let mut starvation = Starvation::new(48_000);
        let (mut frames, mut times) = (0, 0);
        for round in 0..rounds {
            let (frame, time) = position(round);
            let time = Duration::from_secs_f64((1_000.0 + time) / 1e3);
            let at = Playing { frame, time };
            if let Some(silence) = starvation.note(at, told, EMPTY, 240) {
                frames += silence.frames;
                times += u32::from(silence.new);
            }
        }
        (frames, times)
    }

    #[test]
    fn drift_and_bad_time_stamps_are_no_silence() {
        for told in [true, false] {
            // 300 ppm slow, for 10 minutes, with errors of up to 2 ms.
            let slow = |n: u64| (n * 480, n as f64 * 10.003 + (n * 7 % 11) as f64 * 0.2);
            assert_eq!(silence(60_000, told, slow), (0, 0));
        }
        // The computer slept for a minute, and later the device counts from 0 again.
        let sleep = |n: u64| {
            (
                n * 480,
                n as f64 * 10.0 + if n > 500 { 60_000.0 } else { 0.0 },
            )
        };
        assert_eq!(silence(1_000, true, sleep), (0, 0));
        let anew = |n: u64| (n % 500 * 480, n as f64 * 10.0);
        assert_eq!(silence(1_000, true, anew), (0, 0));
    }

    #[test]
    fn silence_is_counted_once_and_completely() {
        // Two periods, one of which shows a round later.
        let two = |n: u64| {
            (
                n * 480,
                n as f64 * 10.0 + (n.clamp(500, 502) - 500) as f64 * 10.0,
            )
        };
        assert_eq!(silence(1_000, true, two), (960, 1));
        // The device has a position only after a while.
        let mut starvation = Starvation::new(48_000);
        for round in 0..100 {
            let time = Duration::from_millis(1_000 + round * 10);
            let frame = round * 480 + u64::from(round >= 5) * 100;
            let at = Playing { frame, time };
            assert_eq!(starvation.note(at, round >= 5, EMPTY, 240), None);
        }
    }

    /// The device takes longer rounds and says so after the first one, which found too little.
    #[test]
    fn the_silence_of_the_first_long_round_is_counted_once() {
        for ready in [1, 24, 47, 48, 49, 240, 479, 480] {
            let mut taken = Taken::new(480);
            taken.set_period(48);
            taken.note(48, false, false);
            let first = taken.note(ready, true, false);
            taken.set_period(480);
            let rest = taken.note(480, false, false);
            assert_eq!(first.silence + rest.silence, 480 - ready, "{ready}");
            // And never again.
            assert_eq!(taken.note(480, false, false).silence, 0, "{ready}");
        }
    }

    /// Rounds of 1 ms without a position. After half a second the device is silent for `silent` frames, which
    /// the system tells `told` rounds later. This thread is late in the round `late` after the silence, by 2 ms.
    fn unseen(silent: u64, told: Option<u64>, late: Option<u64>) -> Vec<Silence> {
        let mut starvation = Starvation::new(48_000);
        let round = |n: u64| {
            let after = n.checked_sub(500);
            let late = after.is_some() && after == late;
            let frames = n * 48 + after.map_or(0, |_| silent) + u64::from(late) * 96;
            let at = Playing {
                frame: n * 48,
                time: Duration::from_secs(1) + frames_to_time(frames, 48_000),
            };
            let lack = Lack {
                dry: after.is_some() && after == told,
                ..Lack::default()
            };
            starvation.note(at, false, lack, 24)
        };
        (0..2_000).filter_map(round).collect()
    }

    /// The system passed our sound on too late, so our buffer never was empty.
    #[test]
    fn silence_that_only_the_system_saw_is_counted_once() {
        for silent in [24, 48, 100, 144, 480] {
            for told in 0..4 {
                for late in [None, Some(0), Some(1), Some(2), Some(5)] {
                    let found = unseen(silent, Some(told), late);
                    let [one] = found[..] else {
                        panic!("{silent}, {told}, {late:?}: {found:?}");
                    };
                    assert!(one.new && one.unseen);
                    // Until it is told, a little of it counts as drift.
                    let error = one.frames.abs_diff(silent);
                    assert!(error <= 1, "{silent}, {told}, {late:?}: {found:?}");
                }
            }
        }
        // Too short for the clock, but the system knows.
        assert_eq!(unseen(0, Some(0), None).len(), 1);
        // Nobody says that there was silence, so this thread was late.
        assert_eq!(unseen(480, None, None), []);
    }

    /// Rounds of 1 ms without a position. The device is silent for that many frames in each of these rounds,
    /// and the system says so.
    fn holes(holes: &[(u64, u64)]) -> Vec<Silence> {
        let mut starvation = Starvation::new(48_000);
        let round = |n: u64| {
            let silent = holes.iter().filter(|(at, _)| *at <= n);
            let frames = n * 48 + silent.map(|(_, frames)| frames).sum::<u64>();
            let at = Playing {
                frame: n * 48,
                time: Duration::from_secs(1) + frames_to_time(frames, 48_000),
            };
            let lack = Lack {
                dry: holes.iter().any(|(at, _)| *at == n),
                ..Lack::default()
            };
            starvation.note(at, false, lack, 24)
        };
        (0..2_000).filter_map(round).collect()
    }

    /// The first one is still being measured. They are too close to be two, but all of it was silent.
    #[test]
    fn a_second_hole_during_the_first_is_not_forgotten() {
        for (first, second) in [(100, 150), (30, 480), (480, 30)] {
            for apart in 1..4 {
                let found = holes(&[(500, first), (500 + apart, second)]);
                let new = found.iter().filter(|silence| silence.new).count();
                let frames: u64 = found.iter().map(|silence| silence.frames).sum();
                assert_eq!(new, 1, "{first}, {second}, {apart}: {found:?}");
                let error = frames.abs_diff(first + second);
                assert!(error <= 2, "{first}, {second}, {apart}: {found:?}");
            }
        }
        // It goes on and on, and is told while it does.
        let storm: Vec<_> = (0..100).map(|n| (500 + 2 * n, 48)).collect();
        let found = holes(&storm);
        let frames: u64 = found.iter().map(|silence| silence.frames).sum();
        assert!(found.len() > 90 && frames.abs_diff(4_800) < 50, "{found:?}");
    }

    /// As for every other silence, more than three rounds apart are two. The first one was measured only just
    /// before the second.
    #[test]
    fn a_second_hole_soon_after_the_first_is_another_one() {
        for apart in 4..12 {
            let found = holes(&[(500, 100), (500 + apart, 150)]);
            let [one, two] = found[..] else {
                panic!("{apart}: {found:?}");
            };
            assert!(one.new && two.new, "{apart}: {found:?}");
            let errors = [one.frames.abs_diff(100), two.frames.abs_diff(150)];
            assert!(errors.iter().all(|error| *error <= 1), "{apart}: {found:?}");
        }
    }

    /// The first long round after short ones finds too little, and that is no reason to keep more ready. A
    /// hole that only the system saw is counted some rounds later, and that changes nothing about it.
    #[test]
    fn an_expected_hole_that_only_the_system_saw_makes_nothing_longer() {
        for (told_at, target) in [(100, 480), (150, 960)] {
            let counters = Arc::new(Counters::default());
            let (mut outbox, mut inbox) = crate::link::mailbox();
            let wake = || Arc::new(Wake::new());
            let info = info(48, 1056);
            let mut half = connect(&info, counters.clone(), wake(), wake(), &mut outbox).unwrap();
            assert!(inbox.advance());
            let link = inbox.current.as_mut().unwrap();
            let mut queued = half.before_start();
            let mut now = Duration::from_secs(1);
            for n in 0..200 {
                let round = if n < 100 { 48 } else { 480 };
                now += info.time(round);
                if n == 100 {
                    half.set_rounds(480, Duration::ZERO);
                }
                if n == told_at {
                    half.ran_dry();
                    now += Duration::from_millis(5);
                }
                while link.samples.push(0.5).is_ok() {}
                // Something is always on its way, so it never seems empty.
                queued = queued.saturating_sub(round).max(20);
                let count = half.plan(Call::Round, queued, None, now);
                half.write(&mut vec![0; count * 8], queued, None, now);
                queued += count;
            }
            let stats = counters.read();
            let counted = (stats.late, stats.underruns);
            assert_eq!((counted, half.fill.target), ((1, 0), target), "{stats:?}");
        }
    }

    /// Seen with PulseAudio when long rounds came back: it took what was there ahead of time, said that it had
    /// nothing left, and only the next long rounds showed how long that was.
    #[test]
    fn silence_that_shows_after_it_was_told_is_one() {
        let mut starvation = Starvation::new(48_000);
        let mut found = Vec::new();
        for n in 0..100u64 {
            // Up to round 50 1 ms each, and then 10 ms.
            let long = n.saturating_sub(50);
            let place = n.min(50) * 48 + long * 480;
            let silent = if long > 0 { 273 } else { 0 };
            let ahead = if n == 50 { 170 } else { 0 };
            let lack = Lack {
                dry: n == 50,
                drained: long > 0,
                ..Lack::default()
            };
            let at = Playing {
                frame: place + ahead,
                time: Duration::from_secs(1) + frames_to_time(place + silent, 48_000),
            };
            found.extend(starvation.note(at, false, lack, if long > 0 { 240 } else { 24 }));
        }
        let [one] = found[..] else {
            panic!("{found:?}");
        };
        assert!(one.new && one.frames.abs_diff(273) <= 2, "{one:?}");
    }

    /// The buffer showed it, and the system says it too, before that or after it.
    #[test]
    fn silence_that_the_system_saw_as_well_is_counted_once() {
        for told in 0..4 {
            for shown in 0..4 {
                let mut starvation = Starvation::new(48_000);
                let mut found = Vec::new();
                for n in 0..1_000u64 {
                    let after = n.checked_sub(500);
                    let empty = after == Some(shown);
                    let lack = Lack {
                        silence: if empty { 48 } else { 0 },
                        drained: empty,
                        dry: after == Some(told),
                        ..Lack::default()
                    };
                    let frames = n * 48 + after.map_or(0, |_| 48);
                    let at = Playing {
                        frame: n * 48,
                        time: Duration::from_secs(1) + frames_to_time(frames, 48_000),
                    };
                    found.extend(starvation.note(at, false, lack, 24));
                }
                let [one] = found[..] else {
                    panic!("{told}, {shown}: {found:?}");
                };
                assert_eq!((one.frames, one.unseen), (48, false), "{told}, {shown}");
            }
        }
    }

    #[test]
    fn being_behind_without_an_empty_buffer_is_no_silence() {
        let mut starvation = Starvation::new(48_000);
        for round in 0..1_000 {
            let late = if round > 500 { 9 } else { 0 };
            let time = Duration::from_millis(1_000 + round * 10 + late);
            let frame = round * 480;
            assert_eq!(
                starvation.note(Playing { frame, time }, true, Lack::default(), 240),
                None
            );
        }
    }

    /// What was heard from an imagined PulseAudio, and what was counted.
    #[derive(Debug)]
    struct Heard {
        /// Holes that were really there, and their frames.
        holes: u64,
        silent: u64,
        stats: crate::Stats,
        /// Periods that are kept ready on top of what is needed.
        steps: usize,
    }

    const LONG: usize = 480;
    const SHORT: usize = 48;

    /// PulseAudio, which tells no position. It takes so many frames at a time, and after 0.3 s the second number, which it
    /// tells 0.3 ms after the first of those. The audio thread sees each round `late(n)` microseconds after it, where
    /// `n` counts from the first round after 0.3 s. The engine is always in time. Nobody but the device itself knows what
    /// it played, and if it had too little `says` tells whether it says so.
    fn pulse(rounds: [usize; 2], says: bool, late: impl Fn(i64) -> u64) -> Heard {
        const CHANGE: u64 = 1_300_000;
        let counters = Arc::new(Counters::default());
        let (mut outbox, mut inbox) = crate::link::mailbox();
        let wake = || Arc::new(Wake::new());
        let info = info(480, 1056);
        let mut half = connect(&info, counters.clone(), wake(), wake(), &mut outbox).unwrap();
        assert!(inbox.advance());
        let link = inbox.current.as_mut().unwrap();
        let round = |at: u64| rounds[usize::from(at >= CHANGE)];
        let tell = |half: &mut PlaybackOut, round: usize| {
            let latency = if round == SHORT { 500 } else { 0 };
            half.set_rounds(round as u32, Duration::from_micros(latency));
        };
        if rounds[0] != LONG {
            tell(&mut half, rounds[0]);
        }
        let mut queue = half.before_start();
        let (mut standing, mut told) = (queue, false);
        let (mut holes, mut silent, mut dry, mut was_silent) = (0, 0, false, false);
        let (mut next, mut seen) = (1_000_000, 0);
        let mut begun = false;
        while next < 1_600_000 {
            // It wakes for this round, and may see others that came in the meantime.
            let nth = (next as i64 - CHANGE as i64).div_euclid(round(next) as i64 * 1_000 / 48);
            let mut now = (next + late(nth)).max(seen + 1);
            while next <= now {
                let wanted = round(next);
                let taken = queue.min(wanted);
                queue -= taken;
                let lacks = begun && taken < wanted;
                if lacks {
                    silent += (wanted - taken) as u64;
                    holes += u64::from(!was_silent);
                    dry = says;
                }
                was_silent = lacks;
                next += wanted as u64 * 1_000 / 48;
            }
            let mut turn = |half: &mut PlaybackOut, call, queue: &mut usize, now: u64| {
                let now = Duration::from_micros(now);
                if std::mem::take(&mut dry) {
                    half.ran_dry();
                }
                let count = half.plan(call, *queue, None, now);
                half.write(&mut vec![0; count * 8], *queue, None, now);
                half.done(now);
                *queue += count;
                standing = *queue;
                while standing + link.samples.buffer().capacity() - link.samples.slots()
                    < half.fill.target
                {
                    link.samples.push(0.5).unwrap();
                    begun = true;
                }
            };
            turn(&mut half, Call::Round, &mut queue, now);
            if rounds[0] != rounds[1] && !told && now >= CHANGE {
                told = true;
                now += 300;
                tell(&mut half, rounds[1]);
            }
            turn(&mut half, Call::Filled, &mut queue, now);
            seen = now;
        }
        Heard {
            holes,
            silent,
            stats: counters.read(),
            steps: (half.fill.target - half.fill.least) / half.fill.period,
        }
    }

    /// How late this thread was for one round, in microseconds, and which round that was.
    fn late_once() -> impl Iterator<Item = ([usize; 2], bool, i64, u64)> {
        [[LONG, SHORT], [LONG, LONG]]
            .into_iter()
            .flat_map(|rounds| {
                [true, false].into_iter().flat_map(move |says| {
                    (0..12).flat_map(move |at| (0..160).map(move |by| (rounds, says, at, by * 100)))
                })
            })
    }

    /// Until the sound that was ready is used up, a late thread costs nothing. That must not count as a hole, and must
    /// not make the buffer longer. Most of all right after the rounds got short: then half a millisecond is enough to
    /// look like silence.
    #[test]
    fn a_late_thread_is_no_hole_as_long_as_there_is_sound() {
        let mut quiet = 0;
        for (rounds, says, at, by) in late_once() {
            let heard = pulse(rounds, says, |n| if n == at { by } else { 0 });
            if heard.holes == 0 {
                let what = format!("{rounds:?}, {says}, round {at}, {by} us: {heard:?}");
                assert!(heard.stats.is_clean() && heard.steps == 0, "{what}");
                quiet += 1;
            }
        }
        println!("{quiet} times late without a hole");
        assert!(quiet > 2_000);
    }

    /// When the rounds get short, the device begins to take its sound at another moment of the round. With PulseAudio
    /// that was 6 to 24 frames later in 326 changes (measured), and it stays like that.
    #[test]
    fn short_rounds_at_another_moment_are_no_hole() {
        for by in (0..1_000).step_by(20) {
            let heard = pulse([LONG, SHORT], false, |n| if n >= 0 { by } else { 0 });
            assert_eq!(heard.holes, 0, "{by} us: {heard:?}");
            assert!(
                heard.stats.is_clean() && heard.steps == 0,
                "{by} us: {heard:?}"
            );
        }
    }

    /// And if it was so late that there was a hole, that counts, once and with its length.
    #[test]
    fn a_hole_by_a_late_thread_is_counted_without_a_position() {
        let (mut holes, mut most) = (0, 0);
        for (rounds, says, at, by) in late_once() {
            let heard = pulse(rounds, says, |n| if n == at { by } else { 0 });
            if heard.holes > 0 {
                let what = format!("{rounds:?}, {says}, round {at}, {by} us: {heard:?}");
                let stats = &heard.stats;
                assert_eq!(
                    (heard.holes, stats.late + stats.underruns),
                    (1, 1),
                    "{what}"
                );
                assert_eq!(heard.steps, 1, "{what}");
                most = most.max(heard.silent.abs_diff(stats.starved + stats.missed));
                holes += 1;
            }
        }
        println!("{holes} holes, their length was at most {most} frames wrong");
        assert!(holes > 1_000);
        assert!(most <= 24, "{most}");
    }

    /// Both at once: late in one round, also in one before the change, and from the change on at another moment. The clock
    /// alone can not tell all of it: this thread came less than half a short round before the end of the sound, and the
    /// moment moved by more than that. Then a hole may be counted that was none, but nowhere else.
    #[test]
    fn a_late_thread_and_another_moment_are_no_hole_together() {
        let all = [[LONG, SHORT], [SHORT, LONG], [LONG, LONG], [SHORT, SHORT]];
        let (mut quiet, mut unknown, mut holes) = (0, 0, 0);
        for (rounds, says) in all.into_iter().flat_map(|r| [(r, true), (r, false)]) {
            for (at, by) in (-4..8).flat_map(|at| (0..80).map(move |by| (at, by * 200))) {
                for moved in [300, 700] {
                    let late = |by: u64| {
                        move |n| if n == at { by } else { 0 } + if n >= 0 { moved } else { 0 }
                    };
                    let heard = pulse(rounds, says, late(by));
                    let counted = heard.stats.late + heard.stats.underruns;
                    let what = format!("{rounds:?}, {says}, {at}, {by}, {moved} us: {heard:?}");
                    if heard.holes > 0 {
                        // Two that are so close have one reason.
                        let close = rounds == [SHORT, LONG] && heard.holes == 2 && counted == 1;
                        assert!(counted == heard.holes || close, "{what}");
                        holes += 1;
                    } else if counted == 0 {
                        assert!(heard.stats.is_clean() && heard.steps == 0, "{what}");
                        quiet += 1;
                    } else {
                        let nearly = pulse(rounds, says, late(by + 500)).holes > 0;
                        assert!(nearly && moved > 500 && counted == 1, "{what}");
                        unknown += 1;
                    }
                }
            }
        }
        println!("{holes} times a hole, {quiet} times none, {unknown} times one that was none");
        assert!(holes > 2_000 && quiet > 2_000);
    }
}
