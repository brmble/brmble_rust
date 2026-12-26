//! From the engine to the loudspeaker.
//!
//! ```text
//! playout thread ─ mono samples of the device ─► audio thread ─► buffer of the device
//! PlaybackWriter::fill, from 48 kHz      ring    PlaybackOut::write
//! ```
//!
//! Two places hold sound, and both are delay:
//!
//! - **The ring** holds what the device takes in one round. The playout thread wakes just after a
//!   round and has until the next one to fill it. When it is late, the ring gets deeper.
//! - **The buffer of the device** is only filled as far as needed, see [`Fill`].

use std::sync::Arc;
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::backend::{Failure, StreamInfo, frames_to_time};
use crate::clock::{ClockMeter, ClockRate};
use crate::convert::{Converter, Fixed};
use crate::link::{Inbox, Outbox};
use crate::sample::Layout;
use crate::stats::{Counters, add, get};
use crate::wake::Wake;
use crate::{RATE, Time};

/// How late the audio thread may be before the device runs out of sound, at the start.
const SLACK: Duration = Duration::from_millis(5);
/// The ring grows by one round after an underrun, but by no more than this in total.
const MOST_EXTRA: Duration = Duration::from_millis(20);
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

/// How far to fill the buffer of a device that has one of its own.
///
/// The device takes one period at a time. If the buffer holds `n` periods, the audio thread may be
/// almost `n` periods late. So it is filled with the smallest number of periods that covers
/// [`SLACK`]: two of 2.7 ms, or one of 10 ms. After every round that came too late it holds one
/// more, as long as it fits.
struct Fill {
    period: usize,
    buffer: usize,
    target: usize,
    last: Option<Time>,
}

impl Fill {
    fn new(info: &StreamInfo) -> Self {
        let period = (info.period as usize).max(1);
        let buffer = (info.buffer as usize).max(period);
        let mut target = period;
        while info.time(target) < SLACK && target + period <= buffer {
            target += period;
        }
        Self {
            period,
            buffer,
            target,
            last: None,
        }
    }

    /// Notes a round at `now`. Returns whether it came too late.
    fn is_late(&mut self, now: Time, rate: u32) -> bool {
        let Some(last) = self.last.replace(now) else {
            return false;
        };
        let period = frames_to_time(self.period as u64, rate).as_secs_f64();
        // The device took this many periods since the last round. More than it had is too many.
        let taken = (now.saturating_sub(last).as_secs_f64() / period).round();
        let late = taken > (self.target / self.period) as f64;
        if late && self.target + self.period <= self.buffer {
            self.target += self.period;
        }
        late
    }
}

/// What the audio thread says about a round.
struct Round {
    /// Frames that the device takes at a time.
    unit: usize,
    /// Frames that still fit in the buffer of the device and that the ring did not have.
    short: usize,
    /// Frames taken from the ring since the start.
    taken: u64,
    /// When the frame after those of this round will be heard.
    end: Time,
    playing: Option<Playing>,
}

/// The half of the audio thread. A backend gets it from [`Connect`](crate::Connect).
pub struct PlaybackOut {
    samples: Consumer<f32>,
    rounds: Producer<Round>,
    layout: Layout,
    rate: u32,
    latency: Duration,
    fill: Fill,
    unit: Option<usize>,
    short: usize,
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
        self.written = self.fill.target as u64;
        self.fill.target
    }

    /// For a device with a buffer of its own that still holds `queued` frames: how many to
    /// [`write`](PlaybackOut::write) now. Do not call it for a device that asks for a fixed number.
    pub fn plan(&mut self, queued: usize, now: Time) -> usize {
        if self.fill.is_late(now, self.rate) {
            add(&self.counters.late, 1);
            self.trouble.call();
        }
        let room = self.fill.target.saturating_sub(queued);
        // Without this the device runs out before the next round.
        let needed = self.fill.period.saturating_sub(queued).min(room);
        let count = self.samples.slots().min(room).max(needed);
        self.unit = Some(self.fill.period);
        self.short = room - count;
        count
    }

    /// Fills `out`, in the format of the device and of any length, and wakes the playout thread.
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
            self.layout.spread(first, for_first);
            self.layout.spread(second, for_second);
            // Zero is silence in every format.
            silence.fill(0);
            chunk.commit_all();
        }
        self.taken += found as u64;
        self.begun |= found > 0;
        add(&self.counters.rounds, 1);
        add(&self.counters.frames, frames as u64);
        if self.begun && found < frames {
            add(&self.counters.underruns, 1);
            add(&self.counters.missed, (frames - found) as u64);
        }

        self.written += frames as u64;
        let end = match playing {
            Some(at) => at.time + frames_to_time(self.written.saturating_sub(at.frame), self.rate),
            None => now + frames_to_time((queued + frames) as u64, self.rate) + self.latency,
        };
        let round = Round {
            unit: self.unit.unwrap_or(frames),
            short: self.short,
            taken: self.taken,
            end,
            playing,
        };
        // If this ring is full, the playout thread is far behind and the next one will do.
        let _ = self.rounds.push(round);
        self.wake.call();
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
    /// Frames that the ring holds on top of one unit, after underruns.
    extra: usize,
    missed: u64,
    short: usize,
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
        missed: get(&counters.missed),
        short: 0,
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
        rate: info.rate,
        latency: info.latency,
        fill: Fill::new(info),
        unit: None,
        short: 0,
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

    /// Samples at 48 kHz that wait for the device after [`PlaybackWriter::fill`], usually. This is
    /// the delay of the ring, and also the time that the playout thread has for one round.
    pub fn level(&self) -> usize {
        self.inbox.current.as_ref().map_or(0, |link| {
            let level = link.level() as u64 * u64::from(RATE) / u64::from(link.info.rate);
            level as usize
        })
    }

    /// When the next sample that goes into [`PlaybackWriter::fill`] will be heard, on the clock
    /// of the backend. Nothing until the device has asked for sound.
    pub fn heard_at(&mut self) -> Option<Time> {
        let link = self.link()?;
        let last = link.last.as_ref()?;
        // What was in the ring at the end of that round. It does not matter if the audio thread is
        // already busy with the next one.
        let waiting = link.sent.saturating_sub(last.taken) as usize;
        let lag = link.converter.as_ref().map(Converter::lag);
        Some(last.end + link.info.time(waiting) + lag.unwrap_or_default())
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

    /// How far the clock of the device is off. Known after about 5 s, precise after a minute.
    pub fn clock(&self) -> Option<ClockRate> {
        self.inbox.current.as_ref()?.clock.rate()
    }
}

impl PlaybackLink {
    /// Frames that the ring holds after a fill.
    fn level(&self) -> usize {
        // Never less than the device announced, also after a series of small rounds.
        let period = self.info.period as usize;
        self.units[0].max(self.units[1]).max(period) + self.extra
    }

    fn note(&mut self, round: Round) {
        self.units[0] = self.units[0].max(round.unit);
        self.counted += 1;
        if self.counted == FORGET {
            self.units = [round.unit, self.units[0]];
            self.counted = 0;
        }
        self.short = round.short;
        if let Some(at) = round.playing
            && at.frame > 0
        {
            self.clock.add(at.frame, at.time);
        }
        self.last = Some(round);
    }

    fn fill(&mut self, missed: u64, render: impl FnOnce(&mut [f32])) -> usize {
        if missed != self.missed {
            self.missed = missed;
            let most = (MOST_EXTRA.as_secs_f64() * f64::from(self.info.rate)) as usize;
            self.extra = (self.extra + self.units[0].max(self.units[1])).min(most);
        }
        let free = self.samples.slots();
        let waiting = self.samples.buffer().capacity() - free;
        // The device may have room for more than one round, after a late one.
        let wanted = self.level() + std::mem::take(&mut self.short);
        let count = wanted.saturating_sub(waiting).min(free);
        if count == 0 {
            return 0;
        }
        self.sent += count as u64;
        // Below, everything fits: `count` is no more than what is free.
        match &mut self.converter {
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
        }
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
    fn a_late_round_makes_the_next_ones_safer() {
        let mut fill = Fill::new(&info(480, 1056));
        let ms = Duration::from_millis;
        assert!(!fill.is_late(ms(0), 48_000));
        assert!(!fill.is_late(ms(10), 48_000));
        assert!(!fill.is_late(ms(24), 48_000));
        assert_eq!(fill.target, 480);
        assert!(fill.is_late(ms(44), 48_000));
        assert_eq!(fill.target, 960);
        assert!(!fill.is_late(ms(64), 48_000));
        assert!(fill.is_late(ms(94), 48_000));
        // The buffer has no room for a third period.
        assert_eq!(fill.target, 960);
    }
}
