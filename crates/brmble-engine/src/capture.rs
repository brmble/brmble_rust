//! From the microphone to packets for the network.
//!
//! ```text
//! blocks ─► frames of 10 ms ─► processing ─► is it speech? ─► tape ─► encoder ─► packets
//!           `frames`           `processing`  `detector`       `tape`
//! ```
//!
//! The thread that reads the microphone owns a [`Capture`]. It passes on every block at once with
//! [`Capture::push`] and sends what comes back. A packet is made with the block that has its last
//! sample, so nothing here waits for a clock.
//!
//! Whether somebody speaks is only known a few frames after it began. The packets then start at that
//! earlier moment, and the sound is behind. It is made up for within the first word, by taking out
//! pitch periods and pieces of noise. The packets keep the pace and the numbers of the clock all the
//! time, so a receiver sees nothing unusual.
//!
//! After construction nothing here allocates, locks, logs or waits.

mod detector;
mod frames;
mod processing;
mod tape;

use std::time::Duration;

use crate::codec::{Application, Encoder, EncoderConfig, Error, FRAME_SAMPLES, MAX_PACKET_BYTES};
use crate::{Time, samples};
use detector::{BACK, Detector};
use frames::{Frames, SEAM, fade_out};
use processing::Processing;
use tape::Tape;

/// Longest packet, in frames.
const MAX_FRAMES: usize = 6;
/// What the tape remembers while nothing is sent.
const HISTORY: usize = (BACK + 1) * FRAME_SAMPLES;
/// Longest piece of lost sound that is filled in: 100 ms. After more, a new utterance begins.
const LONGEST_GAP: u64 = 4800;
/// Mumble starts to count from 0 again after this many frames without speech.
const COUNT_AGAIN: u64 = 500;
/// Frames without speech after which a small change in the sound goes unheard.
const PAUSE: u32 = 20;
/// More frames without speech than any hold time.
const LONG: u32 = 1000;
/// After release of the key, speech has ended when this many frames had none. A `t` at the end of
/// a word comes after a silence of that order.
const ENDED: u32 = 8;
/// Sound counts as noise up to this many times the power of the noise in its quietest moments.
const NOISE: f32 = 6.0;
/// So does what is this many dB softer than the voice.
const SOFT: f32 = 24.0;
/// Level of a voice until one was heard, in dB of full scale.
const USUAL: f32 = -26.0;
/// Frames to wait for a pitch period that fits well. After that the one that fits best goes.
const PATIENCE: u32 = 30;
/// A voice below this level, in dB of full scale, is hard to hear for others.
const WEAK: f32 = -45.0;

/// When sound is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transmit {
    /// Always.
    Continuous,
    /// While the key is held, see [`Capture::press`].
    PushToTalk,
    /// While somebody speaks.
    #[default]
    VoiceActivation,
}

/// Size and quality of the packets. [`Capture::set_format`] changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    /// Bits per second without overhead.
    pub bitrate: u32,
    /// Length of a packet in units of 10 ms: 1, 2, 4 or 6. Another number is rounded down.
    pub frames_per_packet: u32,
}

impl Default for Format {
    /// 72 kb/s in packets of 10 ms: the README has the reasons.
    fn default() -> Self {
        Self {
            bitrate: 72_000,
            frames_per_packet: 1,
        }
    }
}

impl Format {
    fn frames(self) -> usize {
        match self.frames_per_packet {
            ..=1 => 1,
            2..=3 => 2,
            4..=5 => 4,
            _ => 6,
        }
    }

    /// Always with the least look-ahead. Mumble uses the speech coder below 64 kb/s, which takes 4 ms
    /// more and never scored measurably better without loss, see the README.
    fn coding(self) -> EncoderConfig {
        // As far as Opus and the longest packet allow.
        let most = (MAX_PACKET_BYTES * 8 * 100 / self.frames()) as u32;
        EncoderConfig {
            application: Application::LowDelay,
            ..EncoderConfig::new(self.bitrate.clamp(8_000, most.min(510_000)))
        }
    }
}

/// Voice activation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceConfig {
    /// How far a voice must stand out in each frequency band to open the microphone, in dB on top
    /// of what noise does by itself. Less finds a soft voice in noise, more ignores more sounds.
    pub above_noise: f32,
    /// Sending goes on for this long after the last speech.
    pub hold: Duration,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            above_noise: 5.0,
            hold: Duration::from_millis(300),
        }
    }
}

/// Push-to-talk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyConfig {
    /// Sound from this long before the key was pressed is sent as well, at most 100 ms.
    pub lead: Duration,
    /// Who still speaks at the release is heard for at most this much longer.
    pub tail: Duration,
}

impl Default for KeyConfig {
    fn default() -> Self {
        Self {
            lead: Duration::from_millis(20),
            tail: Duration::from_millis(200),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CaptureConfig {
    pub transmit: Transmit,
    pub format: Format,
    pub voice: VoiceConfig,
    pub key: KeyConfig,
    #[cfg(feature = "faults")]
    pub faults: Faults,
}

/// Deliberate faults, to prove that the tests notice them.
#[cfg(feature = "faults")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Faults {
    /// Starts where speech was recognised and not where it began.
    pub no_look_back: bool,
    /// Never says which packet is the last.
    pub no_last: bool,
    /// Stops as soon as a frame has no speech.
    pub no_hold: bool,
    /// Counts only what is sent, so silence takes no numbers.
    pub count_packets: bool,
    /// Never makes up for the start of an utterance, so the delay stays.
    pub keep_delay: bool,
}

/// A block of sound from the microphone: mono, 48 kHz.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub samples: &'a [f32],
    /// When the first sample was recorded.
    pub time: Time,
    /// Samples that were lost just before this block.
    pub lost: u64,
    /// The first block of a device. It has nothing to do with what came before.
    pub first: bool,
}

/// A packet to send.
#[derive(Debug, Clone, Copy)]
pub struct Outgoing<'a> {
    /// Position of the first sample in units of 10 ms.
    pub sequence: u64,
    /// The speech ends with this packet.
    pub last: bool,
    pub opus: &'a [u8],
    /// Length in units of 10 ms.
    pub frames: usize,
    /// When its first sample was recorded.
    pub recorded: Time,
}

/// What can be said about the microphone so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Microphone {
    /// Nobody spoke yet.
    #[default]
    Unknown,
    /// It gives nothing but zeros: switched off, or blocked by the system.
    Dead,
    /// Speech is recognised, but others will hardly hear it.
    Weak,
    Good,
}

/// State for the user interface, after the last frame. It is also kept up while muted.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Meter {
    /// Level of the sound and of the noise in it, in dB of full scale.
    pub level: f32,
    pub noise: f32,
    /// Highest sample.
    pub peak: f32,
    /// How clearly the last 40 ms stand out from the noise. The microphone opens from 1 on.
    pub clearness: f32,
    /// Somebody speaks.
    pub speech: bool,
    /// Sound is being sent.
    pub sending: bool,
    pub microphone: Microphone,
}

/// Totals since the start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    /// Frames of 10 ms from the microphone.
    pub frames: u64,
    pub utterances: u64,
    pub packets: u64,
    /// Samples that the device lost.
    pub lost: u64,
    /// Samples taken out to make up for the start of an utterance.
    pub caught_up: u64,
    /// Samples left out of a silence, because the blocks did not end with a frame.
    pub aligned: u64,
    /// Packets that the encoder refused to make. Always 0, unless there is a fault in here.
    pub failed: u64,
}

/// The sending side: see the [module](self).
pub struct Capture {
    config: CaptureConfig,
    frames: Frames,
    processing: Processing,
    detector: Detector,
    tape: Tape,
    /// When the newest sample on the tape was recorded, and the one after it would be.
    recorded: Time,
    encoder: Encoder,

    muted: bool,
    /// Sound from before this moment is not sent.
    open_from: Time,
    key: Key,

    /// Number of the next frame from the microphone.
    counter: u64,
    /// First number that no packet has used.
    unused: u64,
    /// Frames since something was sent.
    silent: u64,
    /// Frames since the last speech.
    quiet: u32,
    zeros: u32,
    speech_level: Option<f32>,

    utterance: Option<Utterance>,
    /// Sound for the next packet.
    packet: Box<[f32; MAX_FRAMES * FRAME_SAMPLES]>,
    /// End of the last packet.
    ending: [f32; SEAM],
    meter: Meter,
    counters: Counters,
}

#[derive(Debug, Clone, Copy, Default)]
struct Key {
    pressed: Option<Time>,
    released: Option<Time>,
}

#[derive(Debug, Clone, Copy)]
struct Utterance {
    /// Number of the packet that is being filled.
    sequence: u64,
    /// Its length in frames, how much of it is there, and when that began.
    frames: usize,
    filled: usize,
    recorded: Time,
    /// It is the first one.
    first: bool,
    /// Frames that the sound was behind.
    behind: u32,
    /// After the release of the key: where the sound ends.
    end: Option<Time>,
}

impl Capture {
    /// Allocates all memory.
    pub fn new(config: CaptureConfig) -> Result<Self, Error> {
        Ok(Self {
            config,
            frames: Frames::new(),
            processing: Processing::new(),
            detector: Detector::new(config.voice.above_noise),
            tape: Tape::new(HISTORY + 2 * FRAME_SAMPLES),
            recorded: Time::ZERO,
            encoder: Encoder::new(config.format.coding())?,
            muted: false,
            open_from: Time::ZERO,
            key: Key::default(),
            counter: 0,
            unused: 0,
            silent: 0,
            quiet: LONG,
            zeros: 0,
            speech_level: None,
            utterance: None,
            packet: Box::new([0.0; MAX_FRAMES * FRAME_SAMPLES]),
            ending: [0.0; SEAM],
            meter: Meter {
                level: f32::NEG_INFINITY,
                noise: f32::NEG_INFINITY,
                ..Meter::default()
            },
            counters: Counters::default(),
        })
    }

    /// Takes a block of any size and calls `send` for each packet that is ready.
    ///
    /// When the microphone stops and no block comes for a while, call [`Capture::mute`], or the
    /// listeners do not hear that the speech has ended.
    pub fn push(&mut self, input: &Input<'_>, send: &mut dyn FnMut(Outgoing<'_>)) {
        self.counters.lost = self.counters.lost.saturating_add(input.lost);
        if input.first {
            let away = samples(input.time.saturating_sub(self.recorded)) as u64;
            self.interrupt(away, send);
            self.detector.restart();
        } else if input.lost > LONGEST_GAP {
            self.interrupt(self.frames.filled() as u64 + input.lost, send);
        } else if input.lost > 0 {
            self.bridge(input.lost as usize, input.time, send);
        }

        let mut done = 0;
        while done < input.samples.len() {
            let (count, frame) = self.frames.take(&input.samples[done..]);
            done += count;
            if let Some(frame) = frame {
                let mut frame = *frame;
                self.frame(&mut frame, input.time + time(done), true, send);
            }
        }
        self.frames.block_ends();
        if self.utterance.is_none() || self.pauses() {
            self.counters.aligned += self.frames.align() as u64;
        }
    }

    /// Stops sending at once. What was recorded but not sent is thrown away, up to one packet that
    /// fades out. Nothing that is recorded later leaves until [`Capture::unmute`].
    ///
    /// For everything that keeps the user from being heard: mute, deafen, both by the server too,
    /// suppression, and no connection. Call it before the session refuses packets, or the last one
    /// is lost.
    pub fn mute(&mut self, send: &mut dyn FnMut(Outgoing<'_>)) {
        self.muted = true;
        self.stop(send);
        self.tape.clear();
    }

    /// Allows sending again, of sound recorded from `now` on.
    pub fn unmute(&mut self, now: Time) {
        self.muted = false;
        self.open_from = now;
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    /// The push-to-talk key went down. `at` is on the clock of [`Input::time`].
    pub fn press(&mut self, at: Time) {
        self.key = Key {
            pressed: Some(at),
            released: None,
        };
        if let Some(utterance) = &mut self.utterance {
            utterance.end = None;
        }
    }

    /// The push-to-talk key went up. Only the first release after a press counts.
    pub fn release(&mut self, at: Time) {
        self.key.released.get_or_insert(at);
    }

    /// Changes when to send. An utterance that is going on continues if the new rule agrees.
    pub fn set_transmit(&mut self, transmit: Transmit) {
        self.config.transmit = transmit;
        if let Some(utterance) = &mut self.utterance {
            utterance.end = None;
        }
    }

    pub fn set_voice(&mut self, voice: VoiceConfig) {
        self.config.voice = voice;
        self.detector.set_above_noise(voice.above_noise);
    }

    pub fn set_key(&mut self, key: KeyConfig) {
        self.config.key = key;
    }

    /// Changes size and quality from the next packet on, without a click. For the limit of the
    /// server, `AudioFormat::quickest_within` in `brmble-proto` has the right values.
    pub fn set_format(&mut self, format: Format) {
        self.config.format = format;
    }

    pub fn config(&self) -> &CaptureConfig {
        &self.config
    }

    pub fn meter(&self) -> Meter {
        self.meter
    }

    pub fn counters(&self) -> Counters {
        self.counters
    }

    /// Delay of the encoder and the decoder of the receiver together, in samples.
    pub fn look_ahead(&self) -> usize {
        self.encoder.look_ahead()
    }

    /// One frame, recorded until `end`. It is not `real` if part of it was lost.
    fn frame(
        &mut self,
        frame: &mut [f32; FRAME_SAMPLES],
        end: Time,
        real: bool,
        send: &mut dyn FnMut(Outgoing<'_>),
    ) {
        self.counters.frames += 1;
        let number = self.counter;
        self.counter += 1;
        self.processing.run(frame);
        let began = if real { self.listen(frame) } else { None };
        self.recorded = end;

        let start = end.saturating_sub(time(FRAME_SAMPLES));
        if self.muted || start < self.open_from {
            self.silence();
            return;
        }
        self.tape.push(frame);
        if self.utterance.is_none() {
            let Some(count) = self.begins(began, start, end) else {
                self.tape.keep(HISTORY);
                self.silence();
                return;
            };
            self.tape.keep(count.max(FRAME_SAMPLES));
            self.begin(number);
        }
        self.go_on(start, end, send);
    }

    /// Updates everything that depends on the sound itself. Returns how many frames ago speech
    /// began, if it did.
    fn listen(&mut self, frame: &[f32; FRAME_SAMPLES]) -> Option<usize> {
        let heard = self.detector.hear(frame);
        let power = frame.iter().map(|sample| sample * sample).sum::<f32>() / frame.len() as f32;
        let level = decibels(power);
        let speaks = self.quiet < self.hold();
        let speech = heard.began.is_some() || (speaks && heard.speech);
        self.quiet = if speech {
            0
        } else {
            self.quiet.saturating_add(1)
        };
        self.zeros = if power == 0.0 {
            self.zeros.saturating_add(1)
        } else {
            0
        };
        if heard.began.is_some() {
            // Slowly, so that one loud word says little.
            let usual = self.speech_level.unwrap_or(level);
            self.speech_level = Some(usual + (level - usual) * 0.02);
        }
        self.meter = Meter {
            level,
            noise: decibels(self.detector.noise()),
            peak: frame
                .iter()
                .fold(0.0, |peak, sample| sample.abs().max(peak)),
            clearness: heard.clearness,
            speech: self.quiet < self.hold(),
            sending: self.meter.sending,
            microphone: match self.speech_level {
                _ if self.zeros >= 100 => Microphone::Dead,
                None => Microphone::Unknown,
                Some(level) if level < WEAK => Microphone::Weak,
                Some(_) => Microphone::Good,
            },
        };
        heard.began
    }

    /// Whether an utterance begins with this frame, and how many samples back.
    fn begins(&self, began: Option<usize>, start: Time, end: Time) -> Option<usize> {
        match self.config.transmit {
            Transmit::Continuous => Some(FRAME_SAMPLES),
            Transmit::PushToTalk => {
                let from = self.key.pressed?.saturating_sub(self.config.key.lead);
                let held = self.key.released.is_none_or(|released| start < released);
                (held && from < end).then(|| samples(end - from) as usize)
            }
            Transmit::VoiceActivation => {
                #[cfg(feature = "faults")]
                if self.config.faults.no_look_back {
                    return began.map(|_| FRAME_SAMPLES);
                }
                began.map(|frames| (frames + 1) * FRAME_SAMPLES)
            }
        }
    }

    fn begin(&mut self, number: u64) {
        self.counters.utterances += 1;
        // Mumble resets here too. The settings are always valid, see `Format`.
        let ready = self.encoder.configure(self.config.format.coding());
        if ready.and_then(|()| self.encoder.reset()).is_err() {
            self.counters.failed += 1;
        }
        self.ending = [0.0; SEAM];
        let frames = self.config.format.frames();
        // What is there already goes into the first packet, as far as it fits.
        let there = (self.tape.len() / FRAME_SAMPLES).min(frames) as u64;
        self.utterance = Some(Utterance {
            sequence: (number + 1).saturating_sub(there).max(self.unused),
            frames,
            filled: 0,
            recorded: Time::ZERO,
            first: true,
            behind: 0,
            end: None,
        });
    }

    /// Fills the packet with one frame for the one that came, or with all that is there if it is
    /// the first.
    fn go_on(&mut self, start: Time, end: Time, send: &mut dyn FnMut(Outgoing<'_>)) {
        let wanted = self.wanted(start, end);
        let Some(mut now) = self.utterance.take() else {
            return;
        };
        let mut frames = 1;
        if now.filled == 0 && now.first {
            frames = (self.tape.len() / FRAME_SAMPLES).min(now.frames);
        } else if now.filled == 0 {
            self.change_format(&mut now);
        }
        self.catch_up(&mut now, frames * FRAME_SAMPLES);

        if now.filled == 0 {
            now.recorded = end.saturating_sub(time(self.tape.len()));
        }
        let from = now.filled * FRAME_SAMPLES;
        now.filled += frames;
        let count = self
            .tape
            .take(&mut self.packet[from..now.filled * FRAME_SAMPLES]);
        // There is always enough: every frame that came is one that leaves.
        self.packet[from + count..now.filled * FRAME_SAMPLES].fill(0.0);

        self.silent = 0;
        self.meter.sending = true;
        if now.filled < now.frames {
            self.utterance = Some(now);
            return;
        }
        let last = match now.end {
            Some(end) => self.recorded.saturating_sub(time(self.tape.len())) >= end,
            None => !wanted,
        };
        self.send(&now, last, send);
        if last {
            self.meter.sending = false;
            return;
        }
        now.sequence += now.frames as u64;
        now.filled = 0;
        now.first = false;
        self.utterance = Some(now);
    }

    /// Whether the utterance goes on after this frame. For the key it also decides where it ends.
    fn wanted(&mut self, start: Time, end: Time) -> bool {
        match self.config.transmit {
            Transmit::Continuous => true,
            Transmit::VoiceActivation => self.quiet < self.hold(),
            Transmit::PushToTalk => {
                let Some(released) = self.key.released else {
                    return self.key.pressed.is_some();
                };
                let latest = released.saturating_add(self.config.key.tail);
                let speaks = self.quiet < ENDED;
                if let Some(now) = &mut self.utterance
                    && now.end.is_none()
                    && end > released
                    && (!speaks || end >= latest)
                {
                    now.end = Some(start.clamp(released, latest));
                }
                true
            }
        }
    }

    fn hold(&self) -> u32 {
        #[cfg(feature = "faults")]
        if self.config.faults.no_hold {
            return 1;
        }
        let frames = samples(self.config.voice.hold) as usize / FRAME_SAMPLES;
        frames.clamp(1, LONG as usize) as u32
    }

    /// Below this level, in dB of full scale, sound is much softer than the voice.
    fn soft(&self) -> f32 {
        self.speech_level.unwrap_or(USUAL) - SOFT
    }

    /// Nobody speaks, and what there is can hardly be heard. A steady loud sound is no pause.
    fn pauses(&self) -> bool {
        self.quiet >= PAUSE && self.meter.level < self.soft()
    }

    /// Takes sound out until only `keep` samples are left.
    fn catch_up(&mut self, now: &mut Utterance, keep: usize) {
        #[cfg(feature = "faults")]
        if self.config.faults.keep_delay {
            return;
        }
        let behind = self.tape.len().saturating_sub(keep);
        if behind == 0 {
            return;
        }
        now.behind += 1;
        let force = now.behind > PATIENCE;
        let noise = self.detector.noise() * NOISE;
        let soft = noise.max(10f32.powf(self.soft() / 10.0));
        let gone = self.tape.cut(behind, soft, force);
        self.counters.caught_up += gone as u64;
    }

    /// Uses new settings between two packets.
    fn change_format(&mut self, now: &mut Utterance) {
        now.frames = self.config.format.frames();
        let config = self.config.format.coding();
        if config != *self.encoder.config() && self.encoder.configure(config).is_err() {
            self.counters.failed += 1;
        }
    }

    fn send(&mut self, now: &Utterance, last: bool, send: &mut dyn FnMut(Outgoing<'_>)) {
        let sound = &self.packet[..now.frames * FRAME_SAMPLES];
        self.ending.copy_from_slice(&sound[sound.len() - SEAM..]);
        self.unused = now.sequence + now.frames as u64;
        #[cfg(feature = "faults")]
        let last = last && !self.config.faults.no_last;
        let mut buffer = [0; MAX_PACKET_BYTES];
        match self.encoder.encode(sound, &mut buffer) {
            Ok(opus) => {
                self.counters.packets += 1;
                send(Outgoing {
                    sequence: now.sequence,
                    last,
                    opus,
                    frames: now.frames,
                    recorded: now.recorded,
                });
            }
            Err(_) => self.counters.failed += 1,
        }
    }

    /// Ends the utterance now, with one packet that fades out.
    fn stop(&mut self, send: &mut dyn FnMut(Outgoing<'_>)) {
        let Some(mut now) = self.utterance.take() else {
            return;
        };
        self.meter.sending = false;
        if now.filled == 0 {
            now.recorded = self.recorded.saturating_sub(time(self.tape.len()));
        }
        let length = now.frames * FRAME_SAMPLES;
        let from = now.filled * FRAME_SAMPLES;
        let count = self.tape.take(&mut self.packet[from..length - SEAM]);
        fade_out(&mut self.packet[..length], from + count, &self.ending);
        self.send(&now, true, send);
        self.counter = self.counter.max(self.unused);
    }

    /// The sound stopped, too long to bridge: `away` samples since the last whole frame.
    fn interrupt(&mut self, away: u64, send: &mut dyn FnMut(Outgoing<'_>)) {
        let frames = (away / 48 + 5) / 10;
        let next = self.counter + frames;
        self.stop(send);
        self.counter = next.max(self.unused);
        self.tape.clear();
        self.frames.restart();
        self.quiet = LONG;
        self.silent += frames;
        self.count_again();
    }

    /// Fills a short gap before a block that was recorded at `until`, at its right place in time.
    fn bridge(&mut self, missing: usize, until: Time, send: &mut dyn FnMut(Outgoing<'_>)) {
        let ending = self.frames.ending();
        let mut done = 0;
        while done < missing {
            let left = missing - done;
            if let Some(frames) = self.skip(left) {
                done += frames * FRAME_SAMPLES;
                continue;
            }
            let (count, frame) = self.frames.fill(&ending, done, left);
            done += count;
            if let Some(frame) = frame {
                let mut frame = *frame;
                let end = until.saturating_sub(time(missing - done));
                self.frame(&mut frame, end, false, send);
            }
        }
        self.frames.join();
    }

    /// Leaves out a whole packet that would have no sound, because a receiver conceals it better
    /// than silence. Only if nothing older still has to leave. Returns its length in frames.
    fn skip(&mut self, left: usize) -> Option<usize> {
        let now = self.utterance.as_mut()?;
        let whole = left >= now.frames * FRAME_SAMPLES && self.frames.filled() == 0;
        if !whole || now.filled > 0 || self.tape.len() > 0 {
            return None;
        }
        now.sequence += now.frames as u64;
        self.counter += now.frames as u64;
        Some(now.frames)
    }

    /// Nothing was sent for this frame.
    fn silence(&mut self) {
        self.silent += 1;
        self.count_again();
        #[cfg(feature = "faults")]
        if self.config.faults.count_packets {
            self.counter = self.unused;
        }
    }

    fn count_again(&mut self) {
        if self.silent > COUNT_AGAIN {
            self.counter = 0;
            self.unused = 0;
        }
    }
}

fn time(samples: usize) -> Time {
    Time::from_nanos(samples as u64 * 1_000_000_000 / u64::from(crate::codec::SAMPLE_RATE))
}

fn decibels(power: f32) -> f32 {
    10.0 * power.log10()
}
