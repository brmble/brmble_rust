//! From the microphone to the engine.
//!
//! ```text
//! audio thread ─ mono samples of the device ─► thread of the engine
//! CaptureIn::push      ring, one entry per block     CaptureReader::read, makes 48 kHz
//! ```
//!
//! The ring adds no delay as long as the engine reads after every wake-up: a block goes out as
//! soon as the thread runs. Its size only decides how long the engine may stand still before sound
//! is lost, 250 ms.

use std::sync::Arc;
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::backend::{Failure, StreamInfo, frames_to_time};
use crate::clock::{ClockMeter, ClockRate};
use crate::convert::{Converter, Fixed};
use crate::link::{Inbox, Outbox};
use crate::sample::Layout;
use crate::stats::{Counters, add};
use crate::wake::Wake;
use crate::{RATE, Time};

/// Longest block in the ring. A longer one from the device is cut into several.
const BLOCK: usize = 1024;

/// What the audio thread says about a block, next to its samples.
struct Block {
    frames: usize,
    /// When the first sample was recorded.
    time: Time,
    /// Frames that are missing just before it.
    lost: u64,
}

/// A stamp can be off by this much. More than was measured, and less than a packet.
const INEXACT: Duration = Duration::from_millis(1);
/// This many times in a row the newest packet was a whole packet old: that is no late thread.
const TIMES: u32 = 5;
/// After this much sound the time that it takes to find out is over, also with long packets.
const LONGEST: Duration = Duration::from_millis(100);

/// The sample that a time stamp belongs to.
#[derive(Clone, Copy)]
enum Meaning {
    First,
    /// The one that would follow the packet.
    End,
}

/// Finds out when the first sample of a packet was recorded.
///
/// A system gives one time stamp with each packet. Windows documents it as the time of the first
/// sample, but with a USB microphone it was that of the end (measured, see the README). Another
/// driver can do what is documented. So the stamps themselves have to show it, with the one thing
/// that is certain: no sample was recorded after its packet arrived. A stamp of the first sample is
/// therefore at least one packet old. A younger one is of the end.
///
/// An old one can be either, because the audio thread can be late. Until it is known, there is no
/// time. A guess could date sound from before the user unmuted after it.
#[derive(Default)]
struct Stamps {
    meaning: Option<Meaning>,
    /// When the last packet was taken from the device.
    before: Time,
    /// Times that the thread took packets, and how much sound that was, while nothing is known.
    times: u32,
    unknown: Duration,
}

impl Stamps {
    /// `now` is when the packet was taken from the device, and `packet` how long it is. Nothing if
    /// the time cannot be known yet.
    fn first_sample(&mut self, stamp: Option<Time>, now: Time, packet: Duration) -> Option<Time> {
        let latest = now.saturating_sub(packet);
        let inexact = INEXACT.min(packet / 2);
        // One from the future is wrong in both cases, and proves nothing.
        let stamp = stamp.filter(|stamp| *stamp <= now.saturating_add(inexact));
        if stamp.is_some_and(|stamp| stamp.saturating_add(packet) > now.saturating_add(inexact)) {
            // For as long as the device is open.
            self.meaning = Some(Meaning::End);
        } else if self.meaning.is_none() {
            self.wait(now, packet);
        }
        let time = match (self.meaning?, stamp) {
            (_, None) => latest,
            (Meaning::First, Some(stamp)) => stamp,
            (Meaning::End, Some(stamp)) => stamp.saturating_sub(packet),
        };
        Some(time.min(latest))
    }

    /// Another packet that can be either, or that has no stamp at all.
    fn wait(&mut self, now: Time, packet: Duration) {
        // A late thread takes several packets at once, and only the last of them can be young. That
        // one was the last if this one comes later.
        if now > self.before + packet / 2 {
            if self.times >= TIMES || self.unknown >= LONGEST {
                self.meaning = Some(Meaning::First);
                return;
            }
            self.times += 1;
        }
        self.before = now;
        self.unknown += packet;
    }
}

/// The half of the audio thread. A backend gets it from [`Connect`](crate::Connect).
pub struct CaptureIn {
    samples: Producer<f32>,
    blocks: Producer<Block>,
    layout: Layout,
    rate: u32,
    stamps: Stamps,
    /// Frames that were lost and that no block has mentioned yet.
    lost: u64,
    counters: Arc<Counters>,
    wake: Arc<Wake>,
    /// Told when the device lost sound, because a longer period may help.
    trouble: Arc<Wake>,
}

impl CaptureIn {
    /// Passes on a packet of `frames` frames that the device gives. `bytes` is nothing if the device
    /// says that they are silent. `lost` is the number of frames that it lost just before them.
    ///
    /// `stamp` is what the system says about when they were recorded, if it knows. It may be the time
    /// of the first frame or that of the end, as long as it is the same for every packet. `now` is
    /// when this thread took the packet from the device.
    ///
    /// Until it is known which of the two it is, the sound goes nowhere: for the engine, the device
    /// opens a little later. That is over with the first packet that this thread takes in time, or
    /// after about five packets if the stamp is that of the first frame.
    pub fn push(
        &mut self,
        bytes: Option<&[u8]>,
        frames: usize,
        stamp: Option<Time>,
        now: Time,
        lost: u64,
    ) {
        let packet = frames_to_time(frames as u64, self.rate);
        let opening = self.stamps.meaning.is_none();
        let time = self.stamps.first_sample(stamp, now, packet);
        add(&self.counters.rounds, 1);
        add(&self.counters.frames, frames as u64);
        if lost > 0 {
            add(&self.counters.gaps, 1);
            add(&self.counters.lost, lost);
            if !opening {
                self.lost += lost;
            }
            self.trouble.call();
        }
        let Some(time) = time else {
            return;
        };
        let size = self.layout.frame_bytes();
        let mut done = 0;
        while done < frames {
            let count = (frames - done).min(BLOCK);
            let bytes = bytes.and_then(|bytes| bytes.get(done * size..(done + count) * size));
            let time = time + frames_to_time(done as u64, self.rate);
            if !self.store(bytes, count, time) {
                add(&self.counters.dropped, count as u64);
                self.lost += count as u64;
            }
            done += count;
        }
        self.wake.call();
    }

    fn store(&mut self, bytes: Option<&[u8]>, frames: usize, time: Time) -> bool {
        if self.blocks.slots() == 0 {
            return false;
        }
        let Ok(mut chunk) = self.samples.write_chunk(frames) else {
            return false;
        };
        // The chunk starts as silence.
        if let Some(bytes) = bytes {
            let (first, second) = chunk.as_mut_slices();
            let (for_first, for_second) = bytes.split_at(first.len() * self.layout.frame_bytes());
            self.layout.mix_down(for_first, first);
            self.layout.mix_down(for_second, second);
        }
        chunk.commit_all();
        let block = Block {
            frames,
            time,
            lost: std::mem::take(&mut self.lost),
        };
        self.blocks.push(block).is_ok()
    }
}

/// The half of the engine for one opened device.
pub(crate) struct CaptureLink {
    samples: Consumer<f32>,
    blocks: Consumer<Block>,
    info: StreamInfo,
    converter: Option<Converter>,
    input: Vec<f32>,
    output: Vec<f32>,
    /// Frames since the start, with those that were lost.
    position: u64,
    clock: ClockMeter,
}

/// Makes both halves for a device that is about to start, and sends one to the engine.
pub(crate) fn connect(
    info: &StreamInfo,
    counters: Arc<Counters>,
    wake: Arc<Wake>,
    trouble: Arc<Wake>,
    outbox: &mut Outbox<CaptureLink>,
) -> Result<CaptureIn, Failure> {
    let converter = Converter::new(info.rate, RATE, BLOCK, Fixed::Input)?;
    let capacity = (info.rate as usize / 4)
        .max(4 * info.buffer as usize)
        .max(4 * BLOCK);
    let (samples_in, samples_out) = RingBuffer::new(capacity);
    // Enough for blocks of 1 ms, and for a device that gives very small ones.
    let (blocks_in, blocks_out) = RingBuffer::new(1024);
    let output = converter.as_ref().map_or(0, |converter| converter.most().1);
    outbox.send(CaptureLink {
        samples: samples_out,
        blocks: blocks_out,
        info: info.clone(),
        converter,
        input: vec![0.0; BLOCK],
        output: vec![0.0; output],
        position: 0,
        clock: ClockMeter::new(info.rate),
    });
    // The thread of the engine should learn the new format before the first block.
    wake.call();
    Ok(CaptureIn {
        samples: samples_in,
        blocks: blocks_in,
        layout: info.layout,
        rate: info.rate,
        stamps: Stamps::default(),
        lost: 0,
        counters,
        wake,
        trouble,
    })
}

/// A piece of recorded sound, ready for the engine. One for each packet of the device, unless that
/// is longer than 1024 frames.
#[derive(Debug, PartialEq)]
pub struct Captured<'a> {
    /// Mono, 48 kHz, full scale at ±1. Any length up to a few thousand. A test can overwrite them
    /// here, just before the encoder, and so measure the delay without sound in the room.
    pub samples: &'a mut [f32],
    /// When the first of them was recorded, on the clock of the backend. It comes from the time
    /// stamp of the device, not from the moment that a thread woke up.
    ///
    /// The last of them was never recorded after the audio thread had them. Sound whose time is not
    /// known yet, just after a device was opened, does not come here at all.
    pub time: Time,
    /// Samples that are missing just before these, because the device or the ring lost them.
    pub lost: u64,
    /// These are the first after a device was opened. Between them and the ones before lies a
    /// pause of unknown length.
    pub first: bool,
}

/// The side of the engine: gives what the microphone records. Belongs to one thread.
///
/// After construction no call allocates, locks or logs. Only [`CaptureReader::wait`] waits.
pub struct CaptureReader {
    inbox: Inbox<CaptureLink>,
    wake: Arc<Wake>,
}

impl CaptureReader {
    pub(crate) fn new(inbox: Inbox<CaptureLink>, wake: Arc<Wake>) -> Self {
        Self { inbox, wake }
    }

    /// Waits until there is sound, or until `timeout`. Always call it from the same thread.
    pub fn wait(&self, timeout: Duration) -> bool {
        self.wake.wait(timeout)
    }

    /// Ends [`CaptureReader::wait`] when it is called, for a thread that also gets work from
    /// elsewhere. Do not wait for it anywhere else.
    pub fn waker(&self) -> Arc<Wake> {
        self.wake.clone()
    }

    /// Whether there may be new sound, for callers that must not wait.
    pub fn is_awake(&self) -> bool {
        self.wake.take()
    }

    /// Calls `take` for everything that was recorded since the last time.
    pub fn read(&mut self, mut take: impl FnMut(Captured)) {
        loop {
            if let Some(link) = &mut self.inbox.current {
                link.read(&mut take);
            }
            if !self.inbox.advance() {
                return;
            }
        }
    }

    /// The device that was used last.
    pub fn info(&self) -> Option<&StreamInfo> {
        self.inbox.current.as_ref().map(|link| &link.info)
    }

    /// Delay of the change to 48 kHz. Zero for a device that runs at that rate.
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

impl CaptureLink {
    fn read(&mut self, take: &mut impl FnMut(Captured)) {
        while let Ok(block) = self.blocks.pop() {
            let first = self.position == 0;
            self.position += block.lost;
            self.clock.add(self.position, block.time);
            self.position += block.frames as u64;

            let input = &mut self.input[..block.frames];
            let filled = self.samples.pop_entire_slice(input);
            debug_assert!(filled.is_ok(), "a block without samples");
            let mut lost = block.lost * u64::from(RATE) / u64::from(self.info.rate);
            let (samples, lag) = match &mut self.converter {
                None => (input, Duration::ZERO),
                Some(converter) => {
                    if block.lost > 0 {
                        // The filter still holds sound from before the gap. What it holds beyond
                        // its normal delay is missing now too.
                        let held = converter.lag();
                        converter.reset();
                        let more = held.saturating_sub(converter.lag());
                        lost += (more.as_secs_f64() * f64::from(RATE)).round() as u64;
                    }
                    let (_, count) = converter.plan(block.frames);
                    let output = &mut self.output[..count];
                    let lag = converter.lag();
                    converter.run(input, output);
                    (output, lag)
                }
            };
            take(Captured {
                samples,
                time: block.time.saturating_sub(lag),
                lost,
                first,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::mailbox;
    use crate::{DeviceId, SampleFormat};

    const PACKET: Duration = Duration::from_millis(10);

    fn us(us: u64) -> Duration {
        Duration::from_micros(us)
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// What the engine gets: when a block was really recorded, and what we say about it.
    #[derive(Debug)]
    struct Heard {
        truth: Time,
        time: Time,
        lost: u64,
        first: bool,
    }

    /// Opens a microphone at 48 kHz that records from `start` in packets of this length. The audio
    /// thread takes each one at the moment in `taken`. A gap of one packet comes before `gap`.
    fn open(of_end: bool, packet: Duration, start: Time, taken: &[Time], gap: usize) -> Vec<Heard> {
        let (mut outbox, inbox) = mailbox();
        let (wake, frames) = (
            Arc::new(Wake::new()),
            packet.as_micros() as usize * 48 / 1000,
        );
        let info = StreamInfo {
            device: DeviceId("one".into()),
            rate: RATE,
            layout: Layout {
                format: SampleFormat::F32,
                channels: 1,
            },
            period: frames as u32,
            longest: frames as u32,
            default_period: frames as u32,
            buffer: 2 * frames as u32,
            latency: Duration::ZERO,
            raw: false,
            realtime: false,
        };
        let trouble = Arc::new(Wake::new());
        let half = connect(&info, Arc::default(), wake.clone(), trouble, &mut outbox);
        let (mut half, mut reader) = (half.unwrap(), CaptureReader::new(inbox, wake));
        let (mut heard, mut truths) = (Vec::new(), Vec::new());
        for (number, now) in taken.iter().enumerate() {
            let truth = start + packet * (number + usize::from(number >= gap)) as u32;
            let stamp = if of_end { truth + packet } else { truth };
            assert!(truth + packet <= *now, "taken before it was complete");
            // The sound says which packet it is.
            truths.push(truth);
            let sound = (number as f32).to_le_bytes().repeat(frames);
            let lost = if number == gap { frames as u64 } else { 0 };
            half.push(Some(&sound), frames, Some(stamp), *now, lost);
            reader.read(|block| {
                heard.push(Heard {
                    truth: truths[block.samples[0] as usize],
                    time: block.time,
                    lost: block.lost,
                    first: block.first,
                });
            });
        }
        heard
    }

    /// The microphone opens at 100 ms, the user unmutes at 112 ms, and the audio thread is late.
    #[test]
    fn sound_from_before_an_unmute_never_seems_to_be_from_after_it() {
        let unmute = ms(112);
        for late in [us(8_000), us(9_700), us(25_000)] {
            let mut taken = [ms(110) + late; 4];
            for (number, moment) in taken.iter_mut().enumerate() {
                *moment = (*moment).max(ms(110 + 10 * number as u64) + us(300));
            }
            let heard = open(true, PACKET, ms(100), &taken, usize::MAX);
            let leaves: Duration = heard
                .iter()
                .map(|block| {
                    // What we say is from after the unmute, less what really is.
                    let after = |from: Time| (from + PACKET).saturating_sub(from.max(unmute));
                    after(block.time).saturating_sub(after(block.truth))
                })
                .sum();
            assert_eq!(leaves, Duration::ZERO, "{late:?} late: {heard:?}");
        }
    }

    /// The moments at which packets from 100 ms on are taken, each this much after it was complete.
    fn taken(packet: Duration, late: &[Duration]) -> Vec<Time> {
        let ends = (1u32..).map(|number| ms(100) + packet * number);
        ends.zip(late).map(|(end, late)| end + *late).collect()
    }

    /// Every way in which the thread can be late at first: only the time matters, and the length of
    /// a packet, and what the stamp means. Whatever comes out has the right time.
    #[test]
    fn no_time_is_ever_wrong() {
        for (packet, of_end) in [1, 3, 7, 10, 20]
            .into_iter()
            .flat_map(|n| [(n, true), (n, false)])
        {
            let packet = ms(packet);
            for late in (0..=300).map(|n| us(100 * n)) {
                let first = ms(100) + packet + late;
                let taken: Vec<_> = taken(packet, &[us(300); 60])
                    .into_iter()
                    .map(|moment| moment.max(first))
                    .collect();
                let heard = open(of_end, packet, ms(100), &taken, usize::MAX);
                for block in &heard {
                    assert_eq!(block.time, block.truth, "{packet:?} {of_end} {late:?}");
                }
                // How long that takes: until the thread is in time, or 100 ms at most after that.
                let begins = heard[0].truth;
                let most = late
                    + if of_end {
                        packet
                    } else {
                        ms(100).min(packet * 7)
                    };
                assert!(
                    begins <= ms(100) + most,
                    "{packet:?} {of_end} {late:?}: {begins:?}"
                );
                assert!(heard[0].first && heard[1..].iter().all(|block| !block.first));
            }
        }
    }

    #[test]
    fn a_late_thread_later_on_changes_nothing() {
        let late = [
            300, 36, 742, 9_000, 25_000, 15_000, 5_000, 300, 9_900, 300, 300,
        ];
        for of_end in [true, false] {
            let heard = open(
                of_end,
                PACKET,
                ms(100),
                &taken(PACKET, &late.map(us)),
                usize::MAX,
            );
            assert_eq!(heard.len(), if of_end { 11 } else { 4 }, "{of_end}");
            assert!(
                heard.iter().all(|block| block.time == block.truth),
                "{heard:?}"
            );
        }
    }

    /// Sound that is lost while nothing is known belongs to the opening of the device.
    #[test]
    fn a_gap_during_the_opening_is_not_told() {
        for (gap, told) in [(3, 0), (5, 0), (6, 480)] {
            let mut times = taken(PACKET, &[us(300); 9]);
            times[gap..].iter_mut().for_each(|moment| *moment += PACKET);
            let heard = open(false, PACKET, ms(100), &times, gap);
            assert_eq!(heard.iter().map(|block| block.lost).sum::<u64>(), told);
            assert!(
                heard.iter().all(|block| block.time == block.truth),
                "{heard:?}"
            );
        }
    }

    /// A packet of a good device can seem to end just after it arrived, because no stamp is exact.
    #[test]
    fn a_stamp_that_is_a_little_off_changes_nothing() {
        for packet in [ms(3), PACKET] {
            let mut stamps = Stamps::default();
            for number in 1..50u32 {
                let now = ms(100) + packet * number;
                let stamp = now - packet + us(u64::from(number % 2) * 900);
                let time = stamps.first_sample(Some(stamp), now, packet);
                assert_eq!(time, (number > 5).then_some(stamp.min(now - packet)));
            }
        }
    }

    #[test]
    fn a_device_without_stamps_gets_the_latest_time() {
        let mut stamps = Stamps::default();
        for number in 1..50u32 {
            let now = PACKET * number;
            let time = stamps.first_sample(None, now, PACKET);
            assert_eq!(time, (number > 5).then_some(now - PACKET));
        }
    }

    #[test]
    fn nonsense_proves_nothing() {
        let mut stamps = Stamps::default();
        let now = Time::from_secs(5);
        for stamp in [Time::MAX, now + ms(2), Time::ZERO] {
            assert_eq!(stamps.first_sample(Some(stamp), now, PACKET), None);
        }
        assert_eq!(stamps.first_sample(None, us(1), PACKET), None);
        let time = stamps.first_sample(Some(now), now, PACKET);
        assert_eq!(time, Some(now - PACKET));
        // It is known now, and stays so.
        assert_eq!(stamps.first_sample(Some(Time::MAX), now, PACKET), time);
        assert_eq!(
            stamps.first_sample(Some(us(1)), now, PACKET),
            Some(Time::ZERO)
        );
        let _ = stamps.first_sample(Some(now), Time::MAX, Duration::ZERO);
        let _ = Stamps::default().first_sample(Some(Time::MAX), Time::MAX, PACKET);
    }
}
