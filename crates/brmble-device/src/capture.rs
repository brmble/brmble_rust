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

/// The half of the audio thread. A backend gets it from [`Connect`](crate::Connect).
pub struct CaptureIn {
    samples: Producer<f32>,
    blocks: Producer<Block>,
    layout: Layout,
    rate: u32,
    /// Frames that were lost and that no block has mentioned yet.
    lost: u64,
    counters: Arc<Counters>,
    wake: Arc<Wake>,
    /// Told when the device lost sound, because a longer period may help.
    trouble: Arc<Wake>,
}

impl CaptureIn {
    /// Passes on `frames` frames that the device gives, the first of them recorded at `time`.
    /// `bytes` is nothing if the device says that they are silent. `lost` is the number of frames
    /// that the device lost just before them.
    pub fn push(&mut self, bytes: Option<&[u8]>, frames: usize, time: Time, lost: u64) {
        add(&self.counters.rounds, 1);
        add(&self.counters.frames, frames as u64);
        if lost > 0 {
            add(&self.counters.gaps, 1);
            add(&self.counters.lost, lost);
            self.lost += lost;
            self.trouble.call();
        }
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
