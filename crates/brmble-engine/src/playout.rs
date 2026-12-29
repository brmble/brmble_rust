//! From received packets to one stream of samples for the loudspeaker.
//!
//! [`Playout`] holds a fixed number of talkers. Each has its own jitter buffer, decoder and
//! correction of delay and clock drift. The playout thread owns it: it passes on every packet with
//! [`Playout::insert`] and asks for audio with [`Playout::render`]. The device callback only copies
//! what that made, see [`crate::output`].
//!
//! After construction nothing here allocates, locks, logs or waits. No packet can make it panic or
//! grow, whatever it contains.

mod copies;
mod delay;
mod store;
mod stream;

use std::time::Duration;

pub use store::MAX_RECEIVED_BYTES;
pub use stream::Arrived;

use crate::codec::copies::{DISTANCE, MAX_OPENED, Opened};
use crate::codec::{Error, FRAME_SAMPLES, MAX_PACKET_SAMPLES, Packet};
use crate::dsp::Kernel;
use crate::limiter::{Limiter, Peak};
use crate::mixer::{Levels, Smooth};
use crate::output::OutputWriter;
use crate::{Time, samples};
use stream::{Deep, Round, Stream};

pub use crate::mixer::{Level, TooManyLevels};

/// A talker who said nothing for this long gives up the place: 60 s.
const FORGET: i64 = 60 * 48_000;

/// How long audio waits for packets that are late. This is the only place for these numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelayConfig {
    /// A packet has to be there this long before it is needed. Covers small differences in when
    /// threads and devices wake up.
    pub margin: Duration,
    /// Playback goes on as it is while it has less than `up` too little delay, or less than `down` too
    /// much. Beyond that all of it is corrected. So one packet that is a little later than the others does
    /// not change the speed twice. What stays of `up` comes out of `margin`, so keep it smaller.
    pub up: Duration,
    pub down: Duration,
    /// The network of a talker nobody was heard on before is taken to vary by this much.
    pub start: Duration,
    /// Extra delay that is worth it to save one percent of the packets from being late.
    pub loss_cost: Duration,
    /// The same while packets overtake each other on the way. By default no different: waiting for
    /// those costs much more delay than it saves in speech, see the README of `brmble-testkit`.
    pub reorder_cost: Duration,
    /// How much audio the choice is based on. Longer is steadier, shorter gives up delay sooner.
    pub window: Duration,
    /// Longest wait for a packet that is later than usual.
    pub max: Duration,
    /// Wait for the packet after a lost one if it carries a copy, while packets are being lost.
    /// Costs the length of a packet in delay.
    pub wait_for_fec: bool,
}

impl Default for DelayConfig {
    fn default() -> Self {
        Self {
            margin: Duration::from_millis(2),
            up: Duration::ZERO,
            down: Duration::ZERO,
            start: Duration::from_millis(10),
            loss_cost: Duration::from_millis(10),
            reorder_cost: Duration::from_millis(10),
            window: Duration::from_secs(4),
            max: Duration::from_millis(200),
            wait_for_fec: false,
        }
    }
}

impl DelayConfig {
    /// The same for a device that takes this much at a time.
    ///
    /// How long a packet has to wait moves in steps of a round. With rounds as long as a packet every step
    /// matters. With shorter ones most steps are smaller than what is worth a change of the speed.
    ///
    /// Long rounds have some room of their own: a packet waits half a round on average. Short ones have not, so
    /// what `up` can take is added to the margin there.
    pub fn for_rounds(self, length: Duration) -> Self {
        if length >= Duration::from_millis(10) {
            return self;
        }
        let up = Duration::from_millis(1);
        let short = length < Duration::from_millis(5);
        Self {
            margin: self.margin + if short { up } else { Duration::ZERO },
            up,
            down: Duration::from_millis(2),
            ..self
        }
    }
}

/// What to do about audio that is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConcealConfig {
    /// Use the neural network, as far as the [`Budget`] allows. Off, because with libopus 1.6.1 it
    /// is far louder than what was said much more often than plain concealment, see "Lost packets"
    /// in the README of this crate.
    pub deep: bool,
    /// Concealment fades out between these two lengths of a gap. After that the talker is silent
    /// until a packet comes.
    pub fade_from: Duration,
    pub fade_to: Duration,
}

impl Default for ConcealConfig {
    fn default() -> Self {
        Self {
            deep: false,
            fade_from: Duration::from_millis(60),
            fade_to: Duration::from_millis(120),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayoutConfig {
    pub delay: DelayConfig,
    pub conceal: ConcealConfig,
    /// Talkers that keep a place at the same time. Each takes about 0.35 MB.
    pub talkers: usize,
    #[cfg(feature = "faults")]
    pub faults: Faults,
}

/// The time of arrival of a packet that only came as a copy in a later one. That says nothing about how late
/// packets are, so the delay does not learn from it. If it is late playback does hurry, as in the trial with lost
/// packets, but not for a real copy. For the simulator, like [`Faults::wait`].
#[cfg(feature = "faults")]
pub const COPY: Time = Time::MAX;

/// Deliberate faults, to prove that the tests notice them.
#[cfg(feature = "faults")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Faults {
    /// Never corrects the delay, so the clocks drift apart.
    pub fixed_speed: bool,
    /// Draws straight lines between samples when the speed changes.
    pub linear_resampler: bool,
    /// Cuts loud mixes off, as official Mumble does.
    pub no_limiter: bool,
    /// Waits this much longer for every packet. No fault: the simulator tries copies of lost packets with
    /// it, which nobody sends yet.
    pub wait: Duration,
}

impl Default for PlayoutConfig {
    fn default() -> Self {
        Self {
            delay: DelayConfig::default(),
            conceal: ConcealConfig::default(),
            talkers: 64,
            #[cfg(feature = "faults")]
            faults: Faults::default(),
        }
    }
}

/// How much deep concealment one round may do. Talkers that get none have plain concealment for
/// that round, which costs no more than decoding.
///
/// It is a number of frames and not a time, so that the same input always gives the same output.
/// The caller derives it from a measurement, see [`Budget::fit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Talkers that may begin: the first deep frame of a gap is the expensive one.
    pub starts: usize,
    /// Deep frames in total, with those that begin.
    pub frames: usize,
}

/// Time for one frame of 10 ms, measured on the machine that plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Costs {
    /// Everything for one talker except deep concealment.
    pub talker: Duration,
    /// First deep frame of a gap, close to the worst case.
    pub deep_start: Duration,
    /// Deep frame after another one.
    pub deep_next: Duration,
}

impl Budget {
    pub const NONE: Budget = Budget {
        starts: 0,
        frames: 0,
    };
    pub const UNLIMITED: Budget = Budget {
        starts: usize::MAX,
        frames: usize::MAX,
    };

    /// Pays for one deep frame, if there is enough left.
    fn pay(&mut self, deep: Deep) -> bool {
        let starts = usize::from(deep == Deep::Start);
        let enough = self.frames > 0 && self.starts >= starts;
        if enough {
            self.frames -= 1;
            self.starts -= starts;
        }
        enough
    }

    /// The budget for `talkers` at once that keeps a round within `time`.
    pub fn fit(time: Duration, talkers: usize, costs: &Costs) -> Budget {
        let nanos = |time: Duration| time.as_nanos().max(1);
        let base = nanos(costs.talker) * talkers as u128;
        let left = nanos(time).saturating_sub(base);
        // Those who began in an earlier round come first, or their gaps would change sound.
        let going_on = (left / 2 / nanos(costs.deep_next)).min(talkers as u128);
        let starts = (left - going_on * nanos(costs.deep_next)) / nanos(costs.deep_start);
        let starts = starts.min(talkers as u128);
        Budget {
            starts: starts as usize,
            frames: (starts + going_on) as usize,
        }
    }
}

/// A voice packet as it came from the network. Nothing in it is trusted.
#[derive(Debug, Clone, Copy)]
pub struct Received<'a> {
    /// Session id. The caller only passes on talkers that the server has announced.
    pub talker: u32,
    /// Position of the first sample in units of 10 ms.
    pub sequence: u64,
    /// Speech ends after this packet.
    pub last: bool,
    /// The Opus packet. Empty if it carries no sound.
    pub opus: &'a [u8],
    /// When it came in, on the clock that [`Playout::render`] gets.
    pub arrival: Time,
}

/// Where a piece of audio came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// Its own packet.
    Packet,
    /// The copy in the next packet.
    Fec,
    /// Deep concealment.
    Deep,
    /// Plain concealment.
    Plain,
}

/// Why a talker fell silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The talker said so.
    Terminator,
    /// Nothing came for too long.
    Lost,
    /// The numbers of the packets jumped, so something new starts.
    Jump,
    /// [`Playout::remove`] or [`Playout::clear`].
    Removed,
}

/// What happened inside, for statistics and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Speech starts after `wait` samples of silence.
    Started {
        talker: u32,
        wait: usize,
    },
    Stopped {
        talker: u32,
        why: Stop,
    },
    /// Audio was made, for the place `skip` samples into the unit `sequence`. It plays after
    /// everything that was made before it. `extra` means that it comes before that place, and that
    /// the delay grows.
    Frame {
        talker: u32,
        source: Source,
        sequence: u64,
        skip: usize,
        samples: usize,
        extra: bool,
    },
    /// The last `samples` that were made will not play: a packet came in their place, or the speech
    /// was stopped.
    TakenBack {
        talker: u32,
        samples: usize,
    },
    /// Pitch periods were repeated (above 0) or taken out (below 0) to change the delay.
    Stretched {
        talker: u32,
        samples: i32,
    },
}

/// Which sample of a talker is playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Playhead {
    /// Just before the first sound of a talker this is one less than the number of the first
    /// packet, also if that is 0. It wraps around then.
    pub sequence: u64,
    /// Samples after the start of that unit.
    pub samples: usize,
}

/// Totals since the start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    pub packets: u64,
    /// Those of `packets` that came as a copy in a later one first. Most of them got lost themselves.
    pub copies: u64,
    /// Too late to play. Also a copy, if the packet itself did not come.
    pub late: u64,
    /// The sound of these came before, by themselves or as a copy.
    pub duplicates: u64,
    pub strays: u64,
    pub invalid: u64,
    /// Packets of talkers for whom there was no place.
    pub no_room: u64,
    /// Packets that came but were never played. All others of `packets` and `late` with sound were played, or
    /// still wait.
    pub discarded: u64,
    pub spurts: u64,
    /// Samples by origin.
    pub from_packets: u64,
    pub from_fec: u64,
    pub deep: u64,
    pub plain: u64,
    /// Samples taken out or repeated.
    pub stretched: u64,
    /// Samples that were ready to play and were thrown away, for something better or for nothing.
    pub taken_back: u64,
    /// Samples by which the delay got shorter because speech was played faster, and longer because it
    /// was played slower.
    pub faster: u64,
    pub slower: u64,
    /// Times that it began to play faster or slower, also when it turned around.
    pub speed_changes: u64,
    /// Rounds in which a talker wanted deep concealment and the budget had none left.
    pub over_budget: u64,
    /// Samples that were made quieter, because all talkers together could go beyond full scale.
    pub limited: u64,
    /// Samples that were cut off at full scale. The limiter is there to keep this at 0.
    pub clipped: u64,
}

impl Counters {
    fn add(&mut self, source: Source, samples: usize) {
        *match source {
            Source::Packet => &mut self.from_packets,
            Source::Fec => &mut self.from_fec,
            Source::Deep => &mut self.deep,
            Source::Plain => &mut self.plain,
        } += samples as u64;
    }
}

/// Everything between the network and the device callback, for all talkers.
pub struct Playout {
    config: PlayoutConfig,
    /// What was asked for, before [`fit`](Self::fit).
    usual: DelayConfig,
    kernel: Kernel,
    streams: Box<[Stream]>,
    levels: Levels,
    gains: Box<[Smooth]>,
    /// How loud each place was of late, with its volume.
    peaks: Box<[Peak]>,
    limiter: Limiter,
    master: Smooth,
    volume: f32,
    deafened: bool,
    /// Samples made so far.
    clock: i64,
    /// How much the network varied for the talker who was heard last.
    spread: i64,
    counters: Counters,
    voice: Box<[f32; FRAME_SAMPLES]>,
    /// The sum of `peaks` for each sample.
    reach: Box<[f32; FRAME_SAMPLES]>,
    scratch: Box<[f32; MAX_PACKET_SAMPLES]>,
}

impl Playout {
    /// Allocates all memory that this will ever use, about 0.35 MB for each talker.
    pub fn new(config: PlayoutConfig) -> Result<Self, Error> {
        let streams: Result<Box<[Stream]>, Error> =
            (0..config.talkers).map(|_| Stream::new(&config)).collect();
        let kernel = Kernel::new();
        #[cfg(feature = "faults")]
        let kernel = if config.faults.linear_resampler {
            Kernel::linear()
        } else {
            kernel
        };
        Ok(Self {
            config,
            usual: config.delay,
            kernel,
            streams: streams?,
            levels: Levels::new(),
            gains: vec![Smooth::new(1.0); config.talkers].into(),
            peaks: vec![Peak::default(); config.talkers].into(),
            limiter: Limiter::default(),
            master: Smooth::new(1.0),
            volume: 1.0,
            deafened: false,
            clock: 0,
            spread: samples(config.delay.start),
            counters: Counters::default(),
            voice: Box::new([0.0; FRAME_SAMPLES]),
            reach: Box::new([0.0; FRAME_SAMPLES]),
            scratch: Box::new([0.0; MAX_PACKET_SAMPLES]),
        })
    }

    /// Takes a packet, in the order of arrival. If it carries a [copy](crate::codec::copies) of an older one that
    /// did not come, that one is taken too.
    pub fn insert(&mut self, packet: &Received) -> Arrived {
        let fits = packet.opus.len() <= MAX_RECEIVED_BYTES;
        let Some(opened) = fits.then(|| Opened::of(packet.opus)).flatten() else {
            return self.insert_one(packet, false);
        };
        let mut room = [0; MAX_OPENED];
        // Without the copy it is the same as when it comes as a copy itself.
        let opus = opened.carrier(&mut room).unwrap_or(packet.opus);
        let arrived = self.insert_one(&Received { opus, ..*packet }, true);
        // Also when a copy of this one was faster. What this one carries can still be missing.
        if matches!(
            arrived,
            Arrived::Stored | Arrived::Late | Arrived::Duplicate
        ) {
            self.insert_copy(packet, opened.copy());
        }
        arrived
    }

    fn insert_one(&mut self, packet: &Received, has_copy: bool) -> Arrived {
        let arrived = self.sort(packet, has_copy);
        *match arrived {
            Arrived::Stored => &mut self.counters.packets,
            Arrived::Late => &mut self.counters.late,
            Arrived::Duplicate => &mut self.counters.duplicates,
            Arrived::Stray => &mut self.counters.strays,
            Arrived::Invalid => &mut self.counters.invalid,
            Arrived::NoRoom => &mut self.counters.no_room,
        } += 1;
        arrived
    }

    /// Takes the copy that came in this packet, which has its place already.
    fn insert_copy(&mut self, carrier: &Received, opus: &[u8]) {
        let sequence = carrier.sequence.checked_sub(DISTANCE);
        let (Some(sequence), Some(place)) = (sequence, self.place_of(carrier.talker)) else {
            return;
        };
        let stream = &mut self.streams[place];
        match stream.insert_copy(sequence, opus, self.clock) {
            Some(Arrived::Stored) => {
                self.counters.packets += 1;
                self.counters.copies += 1;
            }
            Some(_) => self.counters.late += 1,
            None => {}
        }
        self.counters.discarded += stream.unplayed();
    }

    fn sort(&mut self, packet: &Received, has_copy: bool) -> Arrived {
        let length = match packet.opus {
            [] => 0,
            opus if opus.len() > MAX_RECEIVED_BYTES => return Arrived::Invalid,
            opus => match Packet::parse(opus) {
                Ok(opus) => opus.samples() as i64,
                Err(_) => return Arrived::Invalid,
            },
        };
        let place = match self.place_of(packet.talker) {
            Some(place) => place,
            // Only sound is a reason to keep state for somebody.
            None if length == 0 => return Arrived::Invalid,
            None => match self.free_place() {
                Some(place) => {
                    self.streams[place].assign(Some(packet.talker), self.spread, self.clock);
                    self.gains[place] = Smooth::new(self.levels.get(packet.talker).factor());
                    place
                }
                None => return Arrived::NoRoom,
            },
        };
        let stream = &mut self.streams[place];
        let arrived = stream.insert(packet, length, has_copy, self.clock);
        self.counters.discarded += stream.unplayed();
        arrived
    }

    fn place_of(&self, talker: u32) -> Option<usize> {
        let has = |stream: &Stream| stream.talker == Some(talker) && !stream.leaving;
        self.streams.iter().position(has)
    }

    /// A place nobody has, or else that of the talker who has been silent longest.
    fn free_place(&self) -> Option<usize> {
        let free = self.streams.iter().position(|s| s.talker.is_none());
        free.or_else(|| {
            // Whoever was heard since the last round is about to speak.
            let silent = |s: &Stream| s.is_idle() && s.heard < self.clock;
            let idle = self.streams.iter().enumerate().filter(|(_, s)| silent(s));
            idle.min_by_key(|(_, s)| s.heard).map(|(place, _)| place)
        })
    }

    /// Makes the next samples, as many as fit in `out`. Full scale is ±1.
    ///
    /// Call it as late as possible: a packet that comes just after it is late. `now` is the time of
    /// this call on the clock of [`Received::arrival`].
    pub fn render(&mut self, out: &mut [f32], now: Time, budget: Budget) {
        self.render_with(out, now, budget, &mut |_| {});
    }

    /// Like [`render`](Self::render), and tells `events` what happens. That function runs on the
    /// audio thread, so the rules for that thread hold for it too.
    pub fn render_with(
        &mut self,
        out: &mut [f32],
        now: Time,
        mut budget: Budget,
        events: &mut dyn FnMut(Event),
    ) {
        self.start(now, out.len());
        for part in out.chunks_mut(FRAME_SAMPLES) {
            self.part(part, &mut budget, events);
        }
        self.end();
    }

    /// Says that the calls of [`render`](Self::render) come from another device from now on, or from
    /// none. How long packets have to wait depends on when those calls are, so that is learned again.
    pub fn new_rounds(&mut self) {
        for stream in self.streams.iter_mut().filter(|s| s.talker.is_some()) {
            stream.new_rounds();
        }
    }

    /// Says how much the device takes at a time, see [`DelayConfig::for_rounds`]. Call it together with
    /// [`new_rounds`](Self::new_rounds).
    pub fn fit(&mut self, length: Duration) {
        self.config.delay = self.usual.for_rounds(length);
    }

    /// Says that all rounds from now on come `count` samples later than before, because this thread was held up
    /// and the loudspeaker had nothing to play for so long. Below 0 they come earlier.
    ///
    /// No speech is left out for that, so everybody is heard later by that time. But how long packets have to
    /// wait is known at once, so the way back begins now and not when enough new packets have told it. It
    /// takes out silence first.
    ///
    /// More than a second is no hold-up, and counts as a second.
    pub fn shift_rounds(&mut self, count: i64) {
        let second = i64::from(crate::codec::SAMPLE_RATE);
        let count = count.clamp(-second, second);
        for stream in self.streams.iter_mut().filter(|s| s.talker.is_some()) {
            stream.shift_rounds(count, self.clock);
        }
    }

    #[cfg(feature = "faults")]
    pub fn set_faults(&mut self, faults: Faults) {
        self.config.faults = faults;
    }

    /// Lets `count` samples pass from `now` on that nobody hears, because the computer slept or this thread
    /// was held up for long. Whoever is talking goes on where he is by then, with the same delay as before.
    pub fn skip(&mut self, now: Time, count: usize, events: &mut dyn FnMut(Event)) {
        // As if there had been rounds all the time.
        self.start(now, FRAME_SAMPLES);
        self.clock += count as i64;
        self.limiter.skip(count);
        for peak in &mut self.peaks {
            peak.skip(count);
        }
        self.resume(events);
    }

    /// Somebody listens again, and heard nothing of what was rendered of late. So whoever is talking goes
    /// on with the best delay at once. Otherwise that takes time, to be inaudible.
    pub fn resume(&mut self, events: &mut dyn FnMut(Event)) {
        for stream in self.streams.iter_mut().filter(|s| s.talker.is_some()) {
            stream.resume(self.clock, &self.config, &mut self.counters, events);
            self.counters.discarded += stream.unplayed();
        }
    }

    /// Starts a round of `length` samples.
    fn start(&mut self, now: Time, length: usize) {
        for stream in self.streams.iter_mut().filter(|s| s.talker.is_some()) {
            stream.settle(now, self.clock, length as i64, &self.config);
        }
    }

    fn end(&mut self) {
        for stream in self.streams.iter_mut().filter(|s| s.talker.is_some()) {
            if stream.is_idle() && (stream.leaving || self.clock - stream.heard > FORGET) {
                stream.assign(None, 0, self.clock);
            }
            self.counters.discarded += stream.unplayed();
        }
    }

    /// Fills `out` with the sum of all talkers. At most 10 ms.
    fn part(&mut self, out: &mut [f32], budget: &mut Budget, events: &mut dyn FnMut(Event)) {
        out.fill(0.0);
        let mut round = Round {
            config: &self.config,
            kernel: &self.kernel,
            clock: self.clock,
            counters: &mut self.counters,
            events,
            scratch: &mut self.scratch,
            budget,
            refused: false,
        };
        for stream in self.streams.iter_mut().filter(|s| s.talker.is_some()) {
            stream.prepare(&mut round);
        }
        divide(&mut self.streams, &self.gains, out.len(), &mut round);

        let voice = &mut self.voice[..out.len()];
        let reach = &mut self.reach[..out.len()];
        reach.fill(0.0);
        let mut silent = true;
        let places = self.streams.iter_mut().zip(&mut self.gains);
        for ((stream, gain), peak) in places.zip(&mut self.peaks) {
            let Some(talker) = stream.talker else {
                peak.fade(reach);
                continue;
            };
            // Who is leaving keeps the last gain: the levels may be those of somebody else by now.
            if !stream.leaving {
                gain.aim(self.levels.get(talker).factor());
            }
            let mut heard = false;
            if stream.produce(voice, &mut round) {
                // It also waits for the first packet to be complete, and an encoder begins with nothing.
                heard = voice.iter().any(|sample| *sample != 0.0);
                gain.scale(voice);
                peak.add(voice, reach);
                for (sum, voice) in out.iter_mut().zip(&*voice) {
                    *sum += voice;
                }
                self.spread = stream.spread();
            } else {
                peak.fade(reach);
            }
            silent &= !heard;
            gain.hear(heard);
        }
        self.counters.over_budget += u64::from(round.refused);
        self.master
            .aim(if self.deafened { 0.0 } else { self.volume });
        #[cfg(feature = "faults")]
        if self.config.faults.no_limiter {
            reach.fill(0.0);
        }
        let changed = self.limiter.finish(out, reach, &mut self.master);
        self.counters.limited += changed.limited;
        self.counters.clipped += changed.clipped;
        self.master.hear(!silent);
        self.clock += out.len() as i64;
    }

    /// Renders until `queue` holds at least `level` samples. This is one round of the playout
    /// thread.
    pub fn fill(&mut self, queue: &mut OutputWriter, level: usize, now: Time, mut budget: Budget) {
        let mut missing = level.min(queue.capacity()).saturating_sub(queue.queued());
        if missing == 0 {
            return;
        }
        self.start(now, missing);
        let mut buffer = [0.0; FRAME_SAMPLES];
        while missing > 0 {
            let part = &mut buffer[..missing.min(FRAME_SAMPLES)];
            self.part(part, &mut budget, &mut |_| {});
            missing -= part.len();
            queue.push(part);
        }
        self.end();
    }

    /// Volume and mute of one talker. Remembered while the talker has no place, until
    /// [`Playout::remove`] or [`Playout::clear`].
    pub fn set_level(&mut self, talker: u32, level: Level) -> Result<(), TooManyLevels> {
        self.levels.set(talker, level)
    }

    /// Volume of everything, 1 being unchanged. A value that is no number counts as 0.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = Level::limit(volume);
    }

    /// Plays nothing, without losing track of the talkers.
    pub fn set_deafened(&mut self, deafened: bool) {
        self.deafened = deafened;
    }

    /// Lets a talker go who has left: fades out and forgets the state, and the level too. Somebody else
    /// can get the same id later.
    pub fn remove(&mut self, talker: u32) {
        if let Some(place) = self.place_of(talker) {
            self.streams[place].stop(Stop::Removed);
            self.streams[place].leaving = true;
        }
        // Going back to the usual level needs no room.
        let _ = self.levels.set(talker, Level::default());
    }

    /// Lets everybody go, because the session ended or was replaced. The ids of a new session have
    /// nothing to do with the old ones, so the levels are forgotten too.
    pub fn clear(&mut self) {
        for (stream, gain) in self.streams.iter_mut().zip(&mut self.gains) {
            if let Some(talker) = stream.talker.filter(|_| !stream.leaving) {
                gain.aim(self.levels.get(talker).factor());
                stream.stop(Stop::Removed);
                stream.leaving = true;
            }
        }
        self.levels.forget();
    }

    /// What a talker is saying right now, or nothing if that is silence.
    pub fn playhead(&self, talker: u32) -> Option<Playhead> {
        self.streams[self.place_of(talker)?].playhead()
    }

    /// Talkers with a place.
    pub fn talkers(&self) -> usize {
        self.streams.iter().filter(|s| s.talker.is_some()).count()
    }

    pub fn counters(&self) -> &Counters {
        &self.counters
    }
}

/// Reserves deep concealment for this part of a round.
///
/// Whoever uses it already goes on, because that is cheap and the sound stays the same. New gaps
/// come after that, the loudest first. Who gets nothing now can begin in the next round: that is
/// how gaps of many talkers at once are spread over time. A talker who needs a second frame in the
/// same part pays for it from what is left.
fn divide(streams: &mut [Stream], gains: &[Smooth], count: usize, round: &mut Round) {
    for (stream, gain) in streams.iter_mut().zip(gains) {
        stream.may_be_deep = round.config.conceal.deep && gain.goal() > 0.0;
        stream.reserved = None;
        if stream.deep_need(count) == Some(Deep::Next) && round.budget.pay(Deep::Next) {
            stream.reserved = Some(Deep::Next);
        }
    }
    loop {
        let loudness = |(stream, gain): &(&mut Stream, &Smooth)| stream.loudness * gain.goal();
        let next = streams
            .iter_mut()
            .zip(gains)
            .filter(|(s, _)| s.reserved.is_none() && s.deep_need(count) == Some(Deep::Start))
            .max_by(|a, b| loudness(a).total_cmp(&loudness(b)));
        let Some((stream, _)) = next else {
            return;
        };
        if !round.budget.pay(Deep::Start) {
            return;
        }
        stream.reserved = Some(Deep::Start);
    }
}
