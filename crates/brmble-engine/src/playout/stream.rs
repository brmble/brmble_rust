//! One talker: from packets in any order to a steady stream of samples.
//!
//! Two scales of time meet here. A *position* counts the samples of the talker, from the numbers in
//! the packets. The *clock* counts the samples that were played. Playback keeps some offset between
//! them, and changing the delay means changing that offset.

use super::copies::Losses;
use super::delay::Arrivals;
use super::store::{Came, Ends, Span, Store};
use super::{Budget, Counters, Event, Playhead, PlayoutConfig, Received, Source, Stop};
use crate::codec::copies::DISTANCE;
use crate::codec::{Concealment, Decoder, Error, FRAME_SAMPLES, MAX_PACKET_SAMPLES, Packet};
use crate::dsp::{Cut, Fifo, HALF, Kernel, MIN_PERIOD, rise};
use crate::{Time, samples};

const FRAME: i64 = FRAME_SAMPLES as i64;
const SECOND: i64 = 48_000;

/// Fades at the start and the end of speech, and where audio does not continue by itself: 5 ms.
const FADE: usize = 240;

/// A packet further ahead of playback than this, or further behind, starts a new numbering.
const AHEAD: i64 = 650 * 48;
const BEHIND: i64 = SECOND;
/// Speech that begins this much later than its number says starts a new numbering as well: 20 ms.
/// Some clients take no numbers for silence, such as Brmble before this one with voice activation.
const UNCOUNTED: i64 = 960;

/// The fastest and slowest playback: 0.4%, or 7 cents of pitch.
const SPEED: f64 = 0.004;
/// The speed corrects a delay that is wrong by at least this much. After a second 37% is left.
/// Playback aims this far on the safe side, because one sample too little makes a packet late.
const CLOSE: i64 = 12;
/// More delay than this too much is corrected by taking out pitch periods: 15 ms.
const FAR: i64 = 720;
/// Where that stops again: 5 ms.
const NEAR: i64 = 240;
/// If a packet was late, a pitch period is repeated that may add this much more delay than is needed: 7 ms. With
/// less room fewer periods fit, and then more packets come too late, most of all when somebody begins (measured, see
/// the README).
const BEYOND: i64 = 336;
/// Time between two of those corrections, and how long to look for a good place.
const REST: i64 = 1440;
const PATIENCE: i64 = 4800;
/// After a hold-up only silence is taken out for this long, and only then also speech: 300 ms. With real speech
/// 49 to 75% of it came out of silence. After hold-ups of up to 200 ms together the usual delay was back within
/// a second, after 450 ms in about two (measured, see the README).
/// A second hold-up before the first is made up for gets no new time: all of it has to go within about a second.
const SILENCE_FIRST: i64 = 300 * 48;
/// Packets that came too late in this time ask for a quick correction.
const RECENT: i64 = SECOND / 2;

/// What a stream needs from outside during one round.
pub(super) struct Round<'a> {
    pub config: &'a PlayoutConfig,
    pub kernel: &'a Kernel,
    /// Samples played before this part of the round.
    pub clock: i64,
    pub counters: &'a mut Counters,
    pub events: &'a mut dyn FnMut(Event),
    pub scratch: &'a mut [f32; MAX_PACKET_SAMPLES],
    /// What is left for deep concealment in this round.
    pub budget: &'a mut Budget,
    /// A talker wanted deep concealment and there was nothing left.
    pub refused: bool,
}

/// A frame of deep concealment. The first one after other audio takes much longer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Deep {
    Start,
    Next,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Nothing to play. Speech may start with the next packet.
    Idle,
    Playing,
    /// The last audio is in the queue and silence follows.
    Ending(Stop),
}

pub(super) struct Stream {
    pub talker: Option<u32>,
    /// The talker left, so this place becomes free once the audio has faded.
    pub leaving: bool,
    /// Clock at the last packet that was accepted.
    pub heard: i64,
    /// Power of the recent audio, to conceal the loudest talkers best.
    pub loudness: f32,
    /// Somebody hears this talker, so good concealment is of use.
    pub may_be_deep: bool,
    /// Samples that [`stop`](Self::stop) took back, to be told in the next round.
    taken_back: usize,
    /// Deep concealment that this part of the round has paid already.
    pub reserved: Option<Deep>,
    state: State,
    decoder: Decoder,
    store: Store,
    arrivals: Arrivals,
    fifo: Fifo,

    /// Sequence number at position 0, if there was a packet yet.
    base: Option<u64>,
    /// A number that did not fit, with the clock at that moment. A second one that fits to it wins.
    stray: Option<(u64, i64)>,
    /// Position of the next sample to decode.
    decode_at: i64,
    /// Position of the next sample that is needed, minus the clock. Kept while idle.
    offset: i64,
    /// An end up to here has passed or comes too late: speech from after it was played.
    passed: i64,
    /// Where speech ends, from the packets that say so.
    ends: Ends,
    /// The encoder of the talker starts afresh with the next speech.
    fresh: bool,

    /// Samples of concealment since the last real audio.
    concealed: i64,
    deep_running: bool,
    fade_in: bool,
    /// What would have played without a sudden change, to fade away from.
    old: [f32; FADE],
    old_count: Option<usize>,

    speed: f64,
    gained: Gained,
    rest: i64,
    wanting: i64,
    cutting: bool,
    /// Since when it plays later because this side was held up, until that is made up for.
    behind: Option<i64>,
    late_at: i64,
    /// Recent share of audio that did not arrive.
    loss: f32,
    /// Samples of the previous audio that packets carry a copy of.
    fec: i64,
    /// Whether to wait for copies of older packets.
    losses: Losses,
}

/// What happened to a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrived {
    /// It waits for its turn.
    Stored,
    /// Its turn has passed, completely or in part.
    Late,
    /// Its sound came before, also if that was a copy in a later packet. If that was not played yet, this one takes
    /// its place.
    Duplicate,
    /// Its number makes no sense with those before it. If the next one agrees, playback moves there.
    Stray,
    /// No valid Opus, or too long.
    Invalid,
    /// Every place is taken by somebody who is talking.
    NoRoom,
}

impl Stream {
    pub fn new(config: &PlayoutConfig) -> Result<Self, Error> {
        let longest_wait = samples(config.delay.max) as usize;
        Ok(Self {
            talker: None,
            leaving: false,
            heard: 0,
            loudness: 0.0,
            may_be_deep: false,
            taken_back: 0,
            reserved: None,
            state: State::Idle,
            decoder: Decoder::new()?,
            store: Store::new(),
            arrivals: Arrivals::new(),
            fifo: Fifo::new(longest_wait + 2 * MAX_PACKET_SAMPLES),
            base: None,
            stray: None,
            decode_at: 0,
            offset: 0,
            passed: i64::MIN,
            ends: Ends::new(),
            fresh: true,
            concealed: 0,
            deep_running: false,
            fade_in: false,
            old: [0.0; FADE],
            old_count: None,
            speed: 1.0,
            gained: Gained::default(),
            rest: 0,
            wanting: 0,
            cutting: false,
            behind: None,
            late_at: -RECENT,
            loss: 0.0,
            fec: 0,
            losses: Losses::new(),
        })
    }

    /// Gives this place to a talker, or to nobody.
    pub fn assign(&mut self, talker: Option<u32>, spread: i64, clock: i64) {
        self.talker = talker;
        self.leaving = false;
        self.heard = clock;
        self.loudness = 0.0;
        self.state = State::Idle;
        self.base = None;
        self.stray = None;
        self.store.clear();
        self.arrivals.restart();
        self.arrivals.set_spread(spread);
        self.fifo.restart();
        self.passed = i64::MIN;
        self.ends.clear();
        self.fresh = true;
        self.loss = 0.0;
        self.fec = 0;
        self.losses = Losses::new();
        self.late_at = clock - RECENT;
    }

    pub fn is_idle(&self) -> bool {
        self.state == State::Idle
    }

    /// How much the arrival times of this talker vary, to start others with.
    pub fn spread(&self) -> i64 {
        self.arrivals.spread()
    }

    /// Position of the next sample that is needed. Audio that comes later than that is late.
    fn needed(&self) -> i64 {
        self.decode_at - self.fifo.ahead() as i64
    }

    /// What is playing right now, or nothing in silence.
    pub fn playhead(&self) -> Option<Playhead> {
        // After a jump the numbers of what still fades out are gone.
        let silent = matches!(self.state, State::Idle | State::Ending(Stop::Jump));
        let base = self.base.filter(|_| !silent)?;
        let position = self.needed() - HALF as i64;
        Some(Playhead {
            sequence: base.wrapping_add_signed(position.div_euclid(FRAME)),
            samples: position.rem_euclid(FRAME) as usize,
        })
    }

    /// Takes a packet whose Opus data has been checked. `length` is 0 for a packet without sound. `has_copy` says
    /// that it came with a copy of an older one.
    pub fn insert(
        &mut self,
        packet: &Received,
        length: i64,
        has_copy: bool,
        clock: i64,
    ) -> Arrived {
        let start = match self.place(packet.sequence, packet.opus, length, clock) {
            Some(start) => start,
            None => {
                let busy = self.state != State::Idle && clock - self.heard < SECOND / 10;
                if busy && !self.confirms_stray(packet.sequence, clock) {
                    self.stray = Some((packet.sequence, clock));
                    return Arrived::Stray;
                }
                self.renumber(packet.sequence, clock);
                clock + self.offset
            }
        };
        self.stray = None;
        let span = Span { start, length };
        if packet.last && span.end() > self.passed {
            self.ends.add(span.end());
        }
        if length == 0 {
            return Arrived::Stored;
        }
        let came = self.store.came(span, packet.opus);
        if came == Came::Again {
            return Arrived::Duplicate;
        }
        let silence = clock - self.heard;
        self.heard = clock;
        let units = (length / FRAME) as u64;
        self.losses
            .came(packet.sequence, units, packet.last, has_copy, silence);
        #[cfg(feature = "faults")]
        let copy = packet.arrival == super::COPY;
        #[cfg(not(feature = "faults"))]
        let copy = false;
        if !copy {
            self.arrivals.arrived(start, length, packet.arrival);
        }
        let (late, useful) = self.judge(span);
        // Also if a copy was faster: that says nothing about the network.
        if late {
            self.late_at = clock;
        }
        if came == Came::AfterCopy {
            self.store.replace_copy(span, packet.opus);
            return Arrived::Duplicate;
        }
        if !useful {
            self.store.refuse();
        }
        if useful && self.store.insert(span, packet.opus) && !late {
            Arrived::Stored
        } else {
            Arrived::Late
        }
    }

    /// Takes the copy of an older packet of 10 ms out of one that [`insert`](Self::insert) got just before. Nothing
    /// if that packet came already, or if its number does not fit: only packets themselves start a new count, and
    /// say how long the network takes. If that one comes later and this was not played yet, it takes over.
    /// A copy that is late is no reason to hurry either.
    /// Nothing either if speech ended between the two, which the sender never does, or if there is no free place.
    pub fn insert_copy(&mut self, sequence: u64, opus: &[u8], clock: i64) -> Option<Arrived> {
        let start = self.place(sequence, opus, FRAME, clock)?;
        let carrier = start + DISTANCE as i64 * FRAME;
        if self.ends.last_until(carrier).is_some_and(|end| end > start) {
            return None;
        }
        let span = Span {
            start,
            length: FRAME,
        };
        let is_full = self.store.is_full();
        if is_full || !self.store.copy_came(span, opus) {
            return None;
        }
        let (late, useful) = self.judge(span);
        if useful {
            self.store.insert_copy(span, opus);
        } else {
            self.store.refuse();
        }
        Some(if late { Arrived::Late } else { Arrived::Stored })
    }

    /// Whether a packet is too late, at least in part, and whether it can still be of use.
    fn judge(&self, span: Span) -> (bool, bool) {
        let settled = match self.state {
            // Speech ended properly before this packet came.
            State::Idle if self.fresh => self.decode_at,
            // Speech was given up. The packet may still be of use, `begin` decides.
            State::Idle => i64::MIN,
            _ => self.needed(),
        };
        let late = span.start < settled;
        // A late packet stays for now: if all are late, playback goes back to them.
        let useful = self.state != State::Idle || span.end() > settled;
        (late, useful)
    }

    /// Position of a packet, if its number fits to those before it.
    fn place(&self, sequence: u64, opus: &[u8], length: i64, clock: i64) -> Option<i64> {
        let units = sequence.wrapping_sub(self.base?) as i64;
        let start = units.checked_mul(FRAME)?;
        let early = start.checked_sub(clock + self.offset)?;
        let fits = (-BEHIND..AHEAD).contains(&early)
            && !self.store.is_reused(Span { start, length }, opus);
        // If only the network was slow, this loses nothing: speech always plays from its start.
        let begins = self.state == State::Idle && self.fresh && start >= self.decode_at;
        (fits && (!begins || -early <= UNCOUNTED)).then_some(start)
    }

    fn confirms_stray(&self, sequence: u64, clock: i64) -> bool {
        let Some((stray, at)) = self.stray else {
            return false;
        };
        let units = sequence.wrapping_sub(stray) as i64;
        let distance = units.checked_mul(FRAME);
        // As far from the first one as the time between them, give or take 200 ms.
        let fits = |distance: i64| distance.saturating_sub(clock - at).unsigned_abs() < 9600;
        units != 0 && distance.is_some_and(fits)
    }

    /// Starts to count positions from this packet, which is due now.
    fn renumber(&mut self, sequence: u64, clock: i64) {
        // Positions stay near the clock, so they never overflow, and packets start at whole frames.
        let due = (clock + self.offset).div_euclid(FRAME);
        self.base = Some(sequence.wrapping_sub(due as u64));
        self.offset = due * FRAME - clock;
        self.store.clear();
        self.arrivals.restart();
        self.losses.jump();
        self.passed = i64::MIN;
        self.ends.clear();
        self.fresh = true;
        self.decode_at = i64::MIN / 2;
        self.stop(Stop::Jump);
    }

    /// Fades out what is ready and plays nothing after it.
    pub fn stop(&mut self, why: Stop) {
        if self.state == State::Playing {
            let ready = self.fifo.ahead();
            self.taken_back += ready.saturating_sub(FADE);
            self.fifo.unpush(ready.saturating_sub(FADE));
            fade_out(self.fifo.tail(FADE));
            self.state = State::Ending(why);
        }
    }

    /// First half of a part of a round: starts speech and corrects the delay.
    pub fn prepare(&mut self, round: &mut Round) {
        let samples = std::mem::take(&mut self.taken_back);
        if samples > 0 {
            round.counters.taken_back += samples as u64;
            self.tell(round, |talker| Event::TakenBack { talker, samples });
        }
        if self.state == State::Idle && !self.begin(round) {
            return;
        }
        if self.state == State::Playing {
            self.replace_concealment(round);
            self.steer(round);
        }
    }

    /// Starts to play if there is something to play.
    fn begin(&mut self, round: &mut Round) -> bool {
        if self.leaving {
            return false;
        }
        if self.fresh {
            self.store.drop_before(self.decode_at);
        }
        let Some(first) = self.store.next(i64::MIN) else {
            return false;
        };
        let target = self.wanted(round.config);
        let due = target.map_or(first.start, |target| round.clock + target);
        let (start, wait) = if !self.fresh && first.start < self.decode_at {
            // The network held up speech that was given up. Go on where it should be by now, and
            // drop what came before.
            let next = self.store.covering(due).or_else(|| self.store.next(due));
            let Some(next) = next else {
                self.store.drop_before(due);
                return false;
            };
            (next.start.max(due), (next.start - due).max(0))
        } else {
            // Never cut off the start of speech, also if it came late.
            (first.start, (first.start - due).max(0))
        };
        if self.fresh || start - self.decode_at > SECOND {
            // Cannot fail with a valid decoder; if it did, the old state only sounds a bit worse.
            let _ = self.decoder.reset();
        }
        let wait = wait.min(samples(round.config.delay.max));
        self.fifo.restart();
        self.fifo.push(wait as usize).fill(0.0);
        self.decode_at = start;
        self.pass(start);
        self.fresh = false;
        self.fade_in = true;
        self.old_count = None;
        self.concealed = 0;
        self.deep_running = false;
        self.cutting = false;
        self.behind = None;
        self.wanting = 0;
        self.state = State::Playing;
        round.counters.spurts += 1;
        self.tell(round, |talker| Event::Started {
            talker,
            wait: wait as usize,
        });
        true
    }

    fn pass(&mut self, position: i64) {
        self.passed = self.passed.max(position);
        self.ends.drop_until(self.passed);
    }

    /// Whether speech ends at `position`, or before it.
    fn is_over(&self, position: i64) -> bool {
        self.ends.next().is_some_and(|end| position >= end)
    }

    /// A packet that is late can still replace the part of its concealment that was not played.
    fn replace_concealment(&mut self, round: &mut Round) {
        const WORTH_IT: i64 = MIN_PERIOD as i64;
        let needed = self.needed();
        if self.concealed == 0 || self.decode_at - needed < WORTH_IT {
            return;
        }
        let packet = self.store.covering(needed);
        let Some(packet) = packet.or_else(|| self.store.next(needed)) else {
            return;
        };
        let from = packet.start.max(needed);
        let unplayed = self.decode_at - from;
        if unplayed < WORTH_IT || unplayed > self.concealed {
            return;
        }
        let tail = self.fifo.tail(unplayed as usize);
        let count = tail.len().min(FADE);
        self.old[..count].copy_from_slice(&tail[..count]);
        self.old_count = Some(count);
        self.fifo.unpush(unplayed as usize);
        self.decode_at = from;
        round.counters.taken_back += unplayed as u64;
        self.tell(round, |talker| Event::TakenBack {
            talker,
            samples: unplayed as usize,
        });
    }

    /// Brings the delay closer to what it should be.
    fn steer(&mut self, round: &mut Round) {
        #[cfg(feature = "faults")]
        if round.config.faults.fixed_speed {
            return;
        }
        let Some(target) = self.wanted(round.config) else {
            return;
        };
        // Above 0 there is too little delay.
        let mut error = self.needed() - round.clock - target;
        let delay = &round.config.delay;
        // A correction goes on until nothing is left, and never turns round for what would not start one.
        let done = (1.0 - self.speed) * error as f64 <= 0.0;
        if done && -samples(delay.down) < error && error < samples(delay.up) {
            // Close enough, and what a hold-up cost is made up for.
            self.speed = 1.0;
            (self.cutting, self.wanting, self.behind) = (false, 0, None);
            return;
        }
        if self.rest <= 0 {
            error += self.stretch(error, round);
        } else if self.behind.is_some() && error < -NEAR {
            // Silence needs no pause between two cuts.
            error += self.cut_silence(error, round);
        }
        let before = self.speed;
        self.speed = if error.abs() < CLOSE {
            1.0
        } else {
            1.0 - (error as f64 / SECOND as f64).clamp(-SPEED, SPEED)
        };
        if self.speed != 1.0 && (self.speed - 1.0) * (before - 1.0) <= 0.0 {
            round.counters.speed_changes += 1;
        }
    }

    /// Takes out or repeats a pitch period if the delay is so wrong that the speed would take too
    /// long. Returns by how much that changed the error.
    fn stretch(&mut self, error: i64, round: &mut Round) -> i64 {
        let force = self.wanting > PATIENCE;
        let since = self.behind.map(|since| round.clock - since);
        let changed = if error > CLOSE && round.clock - self.late_at < RECENT {
            self.prefetch(Fifo::repeat_needs(), round);
            self.fifo.repeat((error + BEYOND) as usize, force) as i64
        } else if error < -NEAR && since.is_some_and(|since| since < SILENCE_FIRST) {
            return self.cut_silence(error, round);
        } else if error < -FAR || (error < -NEAR && (self.cutting || self.is_quiet(round))) {
            self.cutting = true;
            self.cut(error, if force { Cut::Any } else { Cut::Period }, round)
        } else {
            self.cutting = false;
            self.wanting = 0;
            self.behind = self.behind.filter(|_| error < -NEAR);
            return 0;
        };
        if changed == 0 {
            self.wanting += FRAME;
            return 0;
        }
        self.stretched(changed, round)
    }

    /// Takes out only silence, if that comes next. Returns by how much that changed the error.
    fn cut_silence(&mut self, error: i64, round: &mut Round) -> i64 {
        let changed = self.cut(error, Cut::Silence, round);
        if changed == 0 {
            return 0;
        }
        self.cutting = true;
        self.stretched(changed, round)
    }

    /// Takes out what is too much, or a part of it. What may go is decided when enough is decoded to tell.
    fn cut(&mut self, error: i64, what: Cut, round: &mut Round) -> i64 {
        let most = (-error) as usize;
        self.prefetch(Fifo::cut_needs(most), round);
        -(self.fifo.cut(most, what) as i64)
    }

    fn is_quiet(&mut self, round: &mut Round) -> bool {
        self.prefetch(Fifo::quiet_needs(), round);
        self.fifo.is_quiet()
    }

    /// Counts and tells what was taken out or repeated. Returns by how much that changed the error.
    fn stretched(&mut self, changed: i64, round: &mut Round) -> i64 {
        self.wanting = 0;
        self.rest = REST;
        round.counters.stretched += changed.unsigned_abs();
        self.tell(round, |talker| Event::Stretched {
            talker,
            samples: changed as i32,
        });
        -changed
    }

    /// The offset that playback should have.
    fn wanted(&mut self, config: &PlayoutConfig) -> Option<i64> {
        #[cfg(feature = "faults")]
        let longer = samples(config.faults.wait);
        #[cfg(not(feature = "faults"))]
        let longer = 0;
        let config = &config.delay;
        let target = self.arrivals.target(config)? - longer;
        // The copy of a lost packet is in the next one, so that has to be there as well.
        let wait = config.wait_for_fec && self.loss > 0.01;
        let wait = if wait { self.fec } else { 0 };
        Some(target - CLOSE - wait.max(self.losses.wait()))
    }

    /// Decodes packets that have come before they are needed.
    fn prefetch(&mut self, count: usize, round: &mut Round) {
        while self.fifo.ahead() < count && !self.is_over(self.decode_at) {
            let Some(packet) = self.store.covering(self.decode_at) else {
                return;
            };
            self.decode(packet, round);
        }
    }

    /// The first deep concealment that the next `count` samples need. Asked between the two halves,
    /// to divide the time for it.
    pub fn deep_need(&self, count: usize) -> Option<Deep> {
        if !self.may_be_deep || self.state != State::Playing {
            return None;
        }
        let needs = self.fifo.needs(count, self.speed);
        let (mut at, mut ahead) = (self.decode_at, self.fifo.ahead());
        // Only until other audio comes in between.
        let mut deep = self.next_deep();
        while ahead < needs {
            if self.is_over(at) {
                return None;
            }
            let Some(packet) = self.store.covering(at) else {
                return self.copy_of(at).is_none().then_some(deep);
            };
            deep = Deep::Start;
            ahead += (packet.end() - at) as usize;
            at = packet.end();
        }
        None
    }

    /// Deep concealment right behind the audio so far.
    fn next_deep(&self) -> Deep {
        if self.deep_running {
            Deep::Next
        } else {
            Deep::Start
        }
    }

    /// Whether the next concealed frame is a deep one. Pays for it.
    fn pay_deep(&mut self, round: &mut Round) -> bool {
        if !self.may_be_deep {
            return false;
        }
        let deep = self.next_deep();
        let paid = self.reserved.take() == Some(deep) || round.budget.pay(deep);
        round.refused |= !paid;
        paid
    }

    /// Second half: fills `out`. Returns false, and leaves `out` alone, if this talker is silent.
    pub fn produce(&mut self, out: &mut [f32], round: &mut Round) -> bool {
        if self.state == State::Idle {
            return false;
        }
        let mut silent = false;
        while self.fifo.lacks(out.len(), self.speed) {
            if let State::Ending(_) = self.state {
                self.fifo.push(FRAME_SAMPLES).fill(0.0);
                silent = true;
            } else {
                self.advance(round);
            }
        }
        self.fifo.read(out, self.speed, round.kernel);
        let (faster, slower) = self.gained.add((self.speed - 1.0) * out.len() as f64);
        round.counters.faster += faster;
        round.counters.slower += slower;
        self.rest -= out.len() as i64;
        if self.state == State::Playing {
            self.offset = self.needed() - (round.clock + out.len() as i64);
        }
        if let State::Ending(why) = self.state
            && silent
        {
            self.state = State::Idle;
            self.speed = 1.0;
            self.tell(round, |talker| Event::Stopped { talker, why });
        }
        true
    }

    /// Adds the next piece of audio, from the best source there is.
    fn advance(&mut self, round: &mut Round) {
        if self.is_over(self.decode_at) {
            self.fresh = true;
            self.pass(self.decode_at);
            self.state = State::Ending(Stop::Terminator);
        } else if let Some(packet) = self.store.covering(self.decode_at) {
            self.decode(packet, round);
        } else if let Some(next) = self.copy_of(self.decode_at) {
            self.restore(next, round);
        } else {
            self.conceal(round);
        }
    }

    fn decode(&mut self, span: Span, round: &mut Round) {
        let skip = (self.decode_at - span.start) as usize;
        let count = span.length as usize;
        // The packet was checked when it came. Silence takes its place if it still does not decode.
        round.scratch[..count].fill(0.0);
        if let Ok(packet) = Packet::parse(self.store.data(span)) {
            let _ = self.decoder.decode(&packet, round.scratch);
            self.fec = self.decoder.fec_samples(&packet) as i64;
        }
        self.append(skip, count, round);
        self.decode_at = span.end();
        self.pass(span.start);
        if self.is_over(span.end()) {
            fade_out(self.fifo.tail(FADE.min(count)));
        }
        self.finish_gap(Source::Packet, span, skip, round);
        self.store.remove(span);
        self.store.drop_before(self.decode_at);
    }

    /// The packet that holds a copy of the audio at `at`, if there is one.
    fn copy_of(&self, at: i64) -> Option<Span> {
        let next = self.store.next(at)?;
        let packet = Packet::parse(self.store.data(next)).ok()?;
        let copy = self.decoder.fec_samples(&packet) as i64;
        (copy > 0 && next.start - at <= copy).then_some(next)
    }

    fn restore(&mut self, next: Span, round: &mut Round) {
        let restored = Packet::parse(self.store.data(next))
            .and_then(|packet| self.decoder.decode_fec(&packet, round.scratch));
        let Ok(count) = restored else {
            return self.conceal(round);
        };
        let span = Span {
            start: next.start - count as i64,
            length: count as i64,
        };
        let skip = (self.decode_at - span.start).max(0) as usize;
        self.append(skip, count, round);
        self.decode_at = next.start;
        self.note_loss((count - skip) as i64);
        self.finish_gap(Source::Fec, span, skip, round);
    }

    fn finish_gap(&mut self, source: Source, span: Span, skip: usize, round: &mut Round) {
        self.concealed = 0;
        self.deep_running = false;
        let count = span.length as usize - skip;
        if source == Source::Packet {
            self.loss -= self.loss * (count as f32 / (2 * SECOND) as f32).min(1.0);
        }
        self.report(round, source, span.start + skip as i64, count, false);
    }

    fn note_loss(&mut self, count: i64) {
        self.loss += (1.0 - self.loss) * count as f32 / (2 * SECOND) as f32;
    }

    fn conceal(&mut self, round: &mut Round) {
        let config = &round.config.conceal;
        let (from, to) = (samples(config.fade_from), samples(config.fade_to));
        if self.concealed >= to {
            // Either the last packet of the speech was lost, or the network is down.
            self.state = State::Ending(Stop::Lost);
            return;
        }
        let wanted = self.wanted(round.config);
        let short = wanted.map_or(0, |target| self.needed() - round.clock - target);
        if short >= NEAR && self.go_back(short, round) {
            return;
        }
        let deep = self.pay_deep(round);
        let how = if deep {
            Concealment::Deep
        } else {
            Concealment::Plain
        };
        let out = self.fifo.push(FRAME_SAMPLES);
        // It leaves silence behind when it fails.
        let _ = self.decoder.conceal(how, out);
        for (n, sample) in out.iter_mut().enumerate() {
            let past = (self.concealed + n as i64 - from).max(0) as f32;
            *sample *= 1.0 - (past / (to - from).max(1) as f32).min(1.0);
        }
        // With too little delay the packet is more likely late than lost. Then this frame comes
        // before it and not in its place.
        let extra = short >= NEAR;
        let position = self.decode_at;
        if !extra {
            self.decode_at += FRAME;
        }
        self.concealed += FRAME;
        self.deep_running = deep;
        self.note_loss(FRAME);
        let source = if deep { Source::Deep } else { Source::Plain };
        self.report(round, source, position, FRAME_SAMPLES, extra);
    }

    /// Goes back `short` samples to a packet that came too late, if it is there. That is how
    /// playback moves to a new, longer delay of the network: until then every packet is late.
    fn go_back(&mut self, short: i64, round: &mut Round) -> bool {
        // Only over what was concealed. What was played from a packet does not play again.
        let from = self.decode_at - short.min(self.concealed);
        let Some(packet) = self.store.covering(from).or_else(|| self.store.next(from)) else {
            return false;
        };
        if packet.start >= self.decode_at {
            return false;
        }
        self.decode_at = packet.start.max(from);
        self.decode(packet, round);
        true
    }

    /// Queues part of the scratch buffer behind the audio so far.
    fn append(&mut self, skip: usize, count: usize, round: &mut Round) {
        // Audio that starts inside a packet does not continue what was played.
        let old_count = self.old_count.take().or((skip > 0).then_some(0));
        let hold = match old_count {
            Some(count) if count > 0 => self.old[count - 1],
            _ => self.fifo.last(),
        };
        let new = &round.scratch[skip..count];
        let out = self.fifo.push(new.len());
        out.copy_from_slice(new);
        if self.fade_in {
            self.fade_in = false;
            for (n, sample) in out.iter_mut().take(FADE).enumerate() {
                *sample *= rise(n, FADE);
            }
        } else if let Some(old_count) = old_count {
            for (n, sample) in out.iter_mut().take(FADE).enumerate() {
                let old = if n < old_count { self.old[n] } else { hold };
                *sample = old + (*sample - old) * rise(n, FADE);
            }
        }
        let power = new.iter().map(|s| s * s).sum::<f32>() / new.len().max(1) as f32;
        self.loudness += (power - self.loudness) * 0.1;
    }

    fn report(&self, round: &mut Round, source: Source, position: i64, count: usize, extra: bool) {
        round.counters.add(source, count);
        let base = self.base.unwrap_or(0);
        self.tell(round, |talker| Event::Frame {
            talker,
            source,
            sequence: base.wrapping_add_signed(position.div_euclid(FRAME)),
            skip: position.rem_euclid(FRAME) as usize,
            samples: count,
            extra,
        });
    }

    fn tell(&self, round: &mut Round, event: impl FnOnce(u32) -> Event) {
        if let Some(talker) = self.talker {
            (round.events)(event(talker));
        }
    }

    /// Packets that came but will never be played, since the last time.
    pub fn unplayed(&mut self) -> u64 {
        self.store.unplayed()
    }

    /// See [`Playout::resume`](super::Playout::resume). It is `clock` now, and what was needed before that is
    /// over, also the start of speech that came in meanwhile.
    pub fn resume(
        &mut self,
        clock: i64,
        config: &PlayoutConfig,
        counters: &mut Counters,
        events: &mut dyn FnMut(Event),
    ) {
        let mut why = match self.state {
            State::Ending(why) => why,
            _ => Stop::Lost,
        };
        let first = self.store.next(i64::MIN);
        if self.state == State::Playing || first.is_some() {
            let wanted = self.wanted(config).unwrap_or(self.offset);
            // Not further than the best delay says. The present one never waits longer than
            // `DelayConfig::max`, so it can be past speech that is only due now.
            let from = self.decode_at.max(clock + wanted.min(self.offset));
            let end = self.ends.last_until(self.decode_at.max(clock + wanted));
            let over = end.filter(|end| self.store.next(*end).is_none());
            let missed = if let Some(end) = over {
                // As if all of it had been played.
                why = Stop::Terminator;
                self.fresh = true;
                self.decode_at = end;
                self.pass(end);
                i64::MAX
            } else {
                // Speech that is not due yet still begins as usual.
                self.fresh &= first.is_some_and(|first| first.start >= from);
                self.decode_at = from;
                from
            };
            self.store.drop_before(missed);
        }
        if self.state != State::Idle {
            let samples = std::mem::take(&mut self.taken_back) + self.fifo.ahead();
            counters.taken_back += samples as u64;
            self.fifo.restart();
            self.state = State::Idle;
            self.speed = 1.0;
            if let Some(talker) = self.talker {
                events(Event::TakenBack { talker, samples });
                events(Event::Stopped { talker, why });
            }
        }
    }

    /// See [`Playout::new_rounds`](super::Playout::new_rounds). Who does not play needs the old times to
    /// begin with.
    pub fn new_rounds(&mut self) {
        if self.state == State::Playing {
            self.arrivals.new_rounds();
        }
    }

    /// See [`Playout::shift_rounds`](super::Playout::shift_rounds).
    pub fn shift_rounds(&mut self, count: i64, clock: i64) {
        self.arrivals.shift(count);
        if count > 0 && self.state == State::Playing {
            self.behind.get_or_insert(clock);
        }
    }

    /// Places the packets of the last round in time, before a new round of `length` samples.
    pub fn settle(&mut self, now: Time, clock: i64, length: i64, config: &PlayoutConfig) {
        self.arrivals.settle(now, clock, length, &config.delay);
    }
}

/// Parts of samples that the speed won and cost, until they are whole. Apart, or small changes up and
/// down would cancel each other out and nobody would see them.
#[derive(Default)]
struct Gained {
    faster: f64,
    slower: f64,
}

impl Gained {
    /// `samples` is above 0 for faster. Returns the whole samples: (faster, slower).
    fn add(&mut self, samples: f64) -> (u64, u64) {
        self.faster += samples.max(0.0);
        self.slower += (-samples).max(0.0);
        let whole = (self.faster.trunc(), self.slower.trunc());
        self.faster -= whole.0;
        self.slower -= whole.1;
        (whole.0 as u64, whole.1 as u64)
    }
}

fn fade_out(tail: &mut [f32]) {
    let count = tail.len();
    for (n, sample) in tail.iter_mut().enumerate() {
        *sample *= rise(count - 1 - n, count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_speed_that_turns_around_counts_in_both_directions() {
        let (mut gained, mut faster, mut slower) = (Gained::default(), 0, 0);
        for _ in 0..100 {
            for speed in [1.0 + SPEED, 1.0, 1.0 - SPEED] {
                let new = gained.add((speed - 1.0) * 240.0);
                faster += new.0;
                slower += new.1;
            }
        }
        // 96 each, and what is not whole yet.
        assert!((95..=96).contains(&faster), "{faster}");
        assert!((95..=96).contains(&slower), "{slower}");
    }
}
