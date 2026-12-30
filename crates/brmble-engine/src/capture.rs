//! From the microphone to packets for the network.
//!
//! ```text
//! blocks ─► frames of 10 ms ─► processing ─► is it speech?
//!           `line`             `processing`  `detector`
//!              │
//!              ▼ may this sample leave? `permission`
//!            filter against noise, if that is on
//!              │                `suppression`
//!              ▼
//!            tape ─► packets ─► volume, if that is on ─► encoder
//!            `tape`, `seam`     `volume`
//! ```
//!
//! **Only sound that the user allowed gets beyond the line.** Mute, the key and the way of sending
//! say from when to when that is, and `permission` compares it with the moment that each sample was
//! recorded. That is the only check, and everything that repairs, joins, delays or fills packets
//! comes after it. If the user stops something and sound of after that is on its way already, it is
//! taken back.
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
#[cfg(feature = "faults")]
mod ears;
mod line;
mod permission;
mod processing;
mod seam;
mod stamps;
mod suppression;
mod tape;
mod volume;

use std::time::Duration;

use crate::codec::copies::Copier;
use crate::codec::{Application, Encoder, EncoderConfig, Error, FRAME_SAMPLES, MAX_PACKET_BYTES};
use crate::{Time, samples};
use detector::{BACK, Detector};
use line::{Kind, Line, Moment, nanos};
use permission::{Nanos, Permission};
use processing::Processing;
use seam::{SEAM, Seam, fade_out};
use stamps::Stamps;
use suppression::{DELAY, Suppression};
use tape::Tape;
use volume::Volume;

#[cfg(feature = "faults")]
pub use ears::Notes;

/// Lengths of a packet that Opus and we can make, in frames.
const LENGTHS: [usize; 4] = [1, 2, 4, 6];
const MAX_FRAMES: usize = 6;
/// What the line remembers while nothing is sent.
const HISTORY: usize = (BACK + 1) * FRAME_SAMPLES;
/// Longest piece of lost sound that is filled in: 100 ms. After more, a new utterance begins.
const LONGEST_GAP: u64 = 4800;
/// Longest time before the key that belongs to it: 100 ms.
const LONGEST_LEAD: usize = 4800;
/// Mumble starts to count from 0 again after this many frames without speech.
const COUNT_AGAIN: u64 = 500;
/// Frames without speech after which a small change in the sound goes unheard.
const PAUSE: u32 = 20;
/// More frames without speech than any hold time.
const LONG: u32 = 1000;
/// After release of the key, speech has ended when this many frames had none. A `t` at the end of
/// a word comes after a silence of that order.
const ENDED: u32 = 8;
/// Noise suppression that was switched waits for this many frames for the end of an utterance: 2 s.
const LONGEST_WAIT: u32 = 200;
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
    /// Every packet also has a [copy](crate::codec::copies) of an older one, which takes `bitrate` once more. Only
    /// for packets of 10 ms.
    pub copies: bool,
}

impl Default for Format {
    /// 72 kb/s in packets of 10 ms: the README has the reasons.
    fn default() -> Self {
        Self {
            bitrate: 72_000,
            frames_per_packet: 1,
            copies: false,
        }
    }
}

/// As far as Opus and the longest packet allow.
fn possible_bitrate(wanted: u32, frames: usize) -> u32 {
    let most = (MAX_PACKET_BYTES * 8 * 100 / frames) as u32;
    wanted.clamp(8_000, most.min(510_000))
}

impl Format {
    /// Packets with copies that are as large as those of [`Format::default`], so that more loss never means that more is
    /// sent. This is what passed the second exam in the README of `brmble-testkit`.
    pub const WITH_COPIES: Self = Self {
        bitrate: 33_600,
        frames_per_packet: 1,
        copies: true,
    };

    /// What to send while much gets lost. Nobody measured copies against another format than the usual one, so any other
    /// stays as it is.
    pub fn against_loss(self) -> Self {
        match self == Self::default() {
            true => Self::WITH_COPIES,
            false => self,
        }
    }

    fn frames(self) -> usize {
        let wanted = self.frames_per_packet as usize;
        let fitting = LENGTHS.into_iter().rev().find(|frames| *frames <= wanted);
        fitting.unwrap_or(LENGTHS[0])
    }

    /// What the encoder makes of it. Opus has its limits, and a packet has a largest size.
    pub fn possible(self) -> Self {
        let frames = self.frames();
        Self {
            bitrate: possible_bitrate(self.bitrate, frames),
            frames_per_packet: frames as u32,
            copies: self.copies && frames == 1,
        }
    }

    /// Always with the least look-ahead. Mumble uses the speech coder below 64 kb/s, which takes 4 ms
    /// more and never scored measurably better without loss, see the README.
    fn coding(self, frames: usize) -> EncoderConfig {
        EncoderConfig {
            application: Application::LowDelay,
            ..EncoderConfig::new(possible_bitrate(self.bitrate, frames))
        }
    }
}

/// Voice activation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceConfig {
    /// How far a voice must stand out in each frequency band to open the microphone, in dB on top
    /// of what noise does by itself. Less finds a soft voice in noise, more ignores more sounds.
    /// Useful from 0 to about 9: with 12 many words lose their start, and with 16 nothing opens.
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
    /// See [`Capture::set_noise_suppression`].
    pub noise_suppression: bool,
    /// See [`Capture::set_automatic_volume`].
    pub automatic_volume: bool,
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
    /// The network of the noise suppression hears made sound and not the microphone. The filter gets the same
    /// as always. Then no gain depends on what may not leave, so two runs in which only that differs can be
    /// compared to the last bit. The detector hears the microphone.
    pub other_ears: bool,
    /// Up to 300 samples that did not leave yet still leave, although they may not any more.
    pub keep_some: bool,
    /// The same for all of them.
    pub keep_all: bool,
    /// A mute does not end the utterance. So what the filter and the packet have already still leaves.
    pub keep_at_mute: bool,
    /// The automatic volume hears what the microphone hears, also what may not leave.
    pub volume_hears_all: bool,
    /// After a mute the automatic volume still knows what was in packets that may not have left.
    pub volume_keeps_unsent: bool,
    /// Every packet also has the last 10 ms that came while nothing was sent, 60 dB softer.
    pub whispers: bool,
    /// The gain of the automatic volume goes back by 0.1% for each frame in which nobody speaks for the detector of the
    /// microphone, also while nothing may leave.
    pub volume_asks_the_detector: bool,
    /// The first packet of an utterance has what was above full scale in the last 10 ms like that which came while
    /// nothing was sent, 60 dB softer.
    pub shouts: bool,
    /// Every packet is up to 0.1% softer for how loud the last 10 ms were that came while nothing was sent.
    pub ducks: bool,
    /// Every packet is up to 0.1% softer for how loud that was which waited to be sent and was taken back last.
    pub ducks_for_taken_back: bool,
    /// The automatic volume makes every packet up to 0.5% louder or softer by what was in the pauses: sound that might
    /// leave when it came, and that nobody heard, because voice activation found no speech in it.
    pub volume_hears_pauses: bool,
    /// With the automatic volume every packet also has a frame of what left about half a second before, 60 dB softer.
    pub volume_echoes: bool,
    /// Instead of the automatic volume every 10 ms get the gain that they need by themselves, as in the first
    /// Brmble.
    pub gain_per_frame: bool,
}

/// A block of sound from the microphone: mono, 48 kHz.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub samples: &'a [f32],
    /// When the first sample was recorded, as the device has it.
    pub time: Time,
    /// When the block was here, on the same clock. The last sample cannot be from after this, so a
    /// `time` that says it is gets corrected.
    pub arrived: Time,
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
    /// The sound in it, as the encoder got it.
    pub sound: &'a [f32],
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
    /// Those that carry a copy of an older one.
    pub copies: u64,
    /// Samples that the device lost.
    pub lost: u64,
    /// Samples taken out to make up for the start of an utterance.
    pub caught_up: u64,
    /// Samples left out of a silence, because the blocks did not end with a frame.
    pub aligned: u64,
    /// Packets that the encoder refused to make. Always 0, unless there is a fault in here.
    pub failed: u64,
}

/// The highest sample, for the deliberate faults.
#[cfg(feature = "faults")]
fn peak(sound: &[f32]) -> f32 {
    sound
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

/// The sending side: see the [module](self).
pub struct Capture {
    config: CaptureConfig,
    stamps: Stamps,
    line: Line,
    processing: Processing,
    detector: Detector,
    permission: Permission,
    seam: Seam,
    suppression: Suppression,
    volume: Volume,
    /// The last frame that came while nothing was sent, for a deliberate fault.
    #[cfg(feature = "faults")]
    kept_back: [f32; FRAME_SAMPLES],
    /// The highest sample that was taken back last, for another one.
    #[cfg(feature = "faults")]
    taken_back: f32,
    /// Of each frame that voice activation did not send the first sample, and what is older counts less. The next
    /// utterance can still begin with the last ones. For [`Faults::volume_hears_pauses`].
    #[cfg(feature = "faults")]
    paused: f32,
    /// The first frame of each of the last packets, before the volume. For [`Faults::volume_echoes`].
    #[cfg(feature = "faults")]
    echoes: Box<[[f32; FRAME_SAMPLES]; 50]>,
    #[cfg(feature = "faults")]
    ears: ears::Ears,
    tape: Tape,
    /// Samples that this utterance brought to the tape.
    passed: u64,
    /// Samples that came last and were recorded when nothing may leave. They are silence.
    outside: usize,
    /// When the sample after the newest one on the line would be recorded.
    recorded: Time,
    encoder: Encoder,
    copier: Copier,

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
    /// Frames for which the noise suppression has not been what was asked for.
    unswitched: u32,

    utterance: Option<Utterance>,
    /// The last frame broke the utterance off to switch the suppression, and the next one goes on with it.
    resumes: bool,
    /// Sound for the next packet.
    packet: Box<[f32; MAX_FRAMES * FRAME_SAMPLES]>,
    /// End of the last packet.
    ending: [f32; SEAM],
    meter: Meter,
    counters: Counters,
}

#[derive(Debug, Clone, Copy)]
struct Utterance {
    /// Number of the packet that is being filled.
    sequence: u64,
    /// The key began it, and no other rule came since then. It has only sound from under the key.
    by_key: bool,
    /// Its length in frames, how much of it is there, and when that began.
    frames: usize,
    filled: usize,
    recorded: Time,
    /// Samples that the utterance had brought to the tape up to the end of each frame in it.
    ends: [u64; MAX_FRAMES],
    /// The same up to the end of the last packet that left. Nothing after that has left.
    left: u64,
    /// It is the first one.
    first: bool,
    /// Frames that the sound was behind.
    behind: u32,
    /// The utterance ends, and so many samples at the end of the tape no longer belong to it.
    beyond: Option<usize>,
}

impl Utterance {
    /// How many samples in the packet are from before the sample with this number.
    fn until(&self, number: u64) -> usize {
        let beyond = |end: &u64| end.saturating_sub(number).min(FRAME_SAMPLES as u64) as usize;
        let ends = &self.ends[..self.filled];
        ends.iter().map(|end| FRAME_SAMPLES - beyond(end)).sum()
    }
}

impl Capture {
    /// Allocates all memory.
    pub fn new(config: CaptureConfig) -> Result<Self, Error> {
        #[cfg_attr(not(feature = "faults"), expect(unused_mut))]
        let mut volume = Volume::new(config.automatic_volume, config.voice.above_noise);
        #[cfg(feature = "faults")]
        {
            volume.set_faults(config.faults);
        }
        Ok(Self {
            config,
            volume,
            #[cfg(feature = "faults")]
            kept_back: [0.0; FRAME_SAMPLES],
            #[cfg(feature = "faults")]
            taken_back: 0.0,
            #[cfg(feature = "faults")]
            paused: 0.0,
            #[cfg(feature = "faults")]
            echoes: Box::new([[0.0; FRAME_SAMPLES]; 50]),
            #[cfg(feature = "faults")]
            ears: ears::Ears::Own,
            stamps: Stamps::default(),
            line: Line::new(HISTORY),
            processing: Processing::new(),
            detector: Detector::new(config.voice.above_noise),
            permission: Permission::new(config.transmit),
            seam: Seam::new(),
            suppression: Suppression::new(config.noise_suppression),
            tape: Tape::new(HISTORY + 2 * FRAME_SAMPLES),
            passed: 0,
            outside: 0,
            recorded: Time::ZERO,
            encoder: Encoder::new(config.format.coding(config.format.frames()))?,
            copier: Copier::default(),
            counter: 0,
            unused: 0,
            silent: 0,
            quiet: LONG,
            zeros: 0,
            speech_level: None,
            unswitched: 0,
            utterance: None,
            resumes: false,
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
        let gap = if input.first { 0 } else { input.lost };
        let gap = nanos(usize::try_from(gap).unwrap_or(usize::MAX));
        if input.first {
            self.stamps = Stamps::default();
        }
        let length = nanos(input.samples.len());
        let time = self
            .stamps
            .correct(in_nanos(input.time), length, in_nanos(input.arrived));
        let certain = self
            .stamps
            .certain(time, length, gap, in_nanos(input.arrived));
        let start = Moment::new(certain, time.max(certain));
        if input.first {
            let away = samples(Time::from_nanos(time).saturating_sub(self.recorded));
            self.interrupt(away.unsigned_abs(), send);
            self.detector.restart();
            self.volume.restart();
        } else if input.lost > LONGEST_GAP {
            let waiting = self.line.waiting() as u64;
            self.interrupt(input.lost.saturating_add(waiting), send);
        } else if input.lost > 0 {
            self.bridge(input.lost as usize, start, send);
        }

        let mut done = 0;
        while done < input.samples.len() {
            let (rest, muted) = (&input.samples[done..], self.permission.is_muted());
            let (count, whole) = self.line.take(rest, start.after(done), muted);
            done += count;
            if whole {
                self.frame(true, send);
            }
        }
        self.permission.receive(self.line.ends());
        self.line.block_ends();
        // What was broken off is no silence.
        if (self.utterance.is_none() && !self.resumes) || self.pauses() {
            self.counters.aligned += self.line.align() as u64;
        }
    }

    /// Stops sending at once. What was recorded but not sent is thrown away, up to one packet that
    /// fades out. Nothing that is recorded later leaves until [`Capture::unmute`], and a last word after
    /// [`Capture::release`] does not go on then.
    ///
    /// For everything that keeps the user from being heard: mute, deafen, both by the server too,
    /// suppression, and no connection. Call it before the session refuses packets, or the last one
    /// is lost.
    pub fn mute(&mut self, send: &mut dyn FnMut(Outgoing<'_>)) {
        self.permission.mute();
        #[cfg(feature = "faults")]
        if self.config.faults.keep_at_mute {
            return;
        }
        self.stop(0, send);
        self.volume.go_back();
    }

    /// All packets that it made have left, apart from the last `packets`. Nobody knows that of those: they can still be
    /// thrown away when the user mutes. Say it before every [`Capture::push`] and [`Capture::mute`].
    ///
    /// Only the automatic volume needs it. With [`Capture::mute`] that goes back to before all packets that may not
    /// have left. If nobody ever says it, no packet counts as having left, and it begins anew.
    pub fn all_left_but(&mut self, packets: u64) {
        self.volume.all_left_but(packets);
    }

    /// Allows sending again, of sound that is recorded from `now` on and comes in from here on.
    pub fn unmute(&mut self, now: Time) {
        self.permission.unmute(in_nanos(now));
    }

    pub fn is_muted(&self) -> bool {
        self.permission.is_muted()
    }

    /// The push-to-talk key went down. `at` is on the clock of [`Input::time`], and it counts for
    /// the sound of that moment, also if that comes later. Of what came in already, only
    /// [`KeyConfig::lead`] can still leave. A press from before the last release changes nothing.
    pub fn press(&mut self, at: Time) {
        let lead = in_nanos(self.config.key.lead).min(nanos(LONGEST_LEAD));
        self.permission.press(in_nanos(at), lead);
    }

    /// Whether the push-to-talk key counts as down: it was pressed, and nothing ended that.
    pub fn is_down(&self) -> bool {
        self.permission.is_down()
    }

    /// The push-to-talk key went up. This counts at once: sound of after `at` that did not leave yet
    /// is taken back, and what comes in later stays here, whatever `at` is. Only who speaks now is
    /// heard to the end, see [`KeyConfig::tail`].
    pub fn release(&mut self, at: Time, send: &mut dyn FnMut(Outgoing<'_>)) {
        let tail = in_nanos(self.config.key.tail);
        let speaks = self.quiet < ENDED;
        let from = self.permission.release(in_nanos(at), tail, speaks);
        self.take_back(from, send);
    }

    /// The push-to-talk key does not count any more, because something else ended that. As
    /// [`Capture::release`], but without the last word, also if the key went up a moment ago and somebody
    /// still speaks. For example when those who hear the user are not the same as before.
    pub fn cut(&mut self, at: Time, send: &mut dyn FnMut(Outgoing<'_>)) {
        let from = self.permission.cut(in_nanos(at));
        self.take_back(from, send);
    }

    /// Who is heard to the end after a [`Capture::release`] is not heard any more. A key that is down stays as
    /// it is. For a user who was shown as silent, because the microphone gives nothing.
    pub fn end_last_word(&mut self) {
        self.permission.end_last_word();
    }

    /// Changes when to send, for sound recorded from `at` on. An utterance that is going on
    /// continues if the new rule agrees.
    ///
    /// A stricter rule counts at once, as with [`Capture::release`]. A looser one counts for sound
    /// that comes in from here on: what was recorded with the key up does not leave under another
    /// rule either. If `at` is before the last change, the stricter one of the two stays;
    /// [`Capture::config`] says which.
    pub fn set_transmit(
        &mut self,
        transmit: Transmit,
        at: Time,
        send: &mut dyn FnMut(Outgoing<'_>),
    ) {
        let from = self.permission.set_transmit(transmit, in_nanos(at));
        self.config.transmit = self.permission.newest_rule();
        self.take_back(from, send);
    }

    pub fn set_voice(&mut self, voice: VoiceConfig) {
        self.config.voice = voice;
        self.detector.set_above_noise(voice.above_noise);
        self.volume.set_above_noise(voice.above_noise);
    }

    pub fn set_key(&mut self, key: KeyConfig) {
        self.config.key = key;
    }

    /// Changes size and quality, also of a packet that is being filled, without a click. For the limit of the
    /// server, `AudioFormat::quickest_within` in `brmble-proto` has the right values.
    pub fn set_format(&mut self, format: Format) {
        self.config.format = format;
    }

    /// Makes steady noise softer in what is sent, such as that of a fan. It does not take away the clicks of
    /// keys and buttons, see the README. It costs 10 ms. After it was switched on, some noise gets softer only
    /// when somebody has spoken.
    ///
    /// The delay changes with it, so this waits for the end of the utterance. If that has not come after 2 s,
    /// the sound breaks off for a moment and goes on with the change. A push-to-talk key ends the utterance
    /// itself, so there it waits for as long as it takes. Only the last choice counts.
    pub fn set_noise_suppression(&mut self, on: bool) {
        self.config.noise_suppression = on;
    }

    /// Makes a soft talker as loud as a loud one, see the README. It costs no delay and counts at once: the
    /// gain moves to where it has to be. It says nothing about whether something is sent, and it hears only
    /// what leaves.
    pub fn set_automatic_volume(&mut self, on: bool) {
        self.config.automatic_volume = on;
        self.volume.switch(on);
    }

    /// How much louder the automatic volume made the end of the last packet, in dB, without what its guard
    /// against peaks took away.
    pub fn gain(&self) -> f32 {
        self.volume.gain()
    }

    pub fn config(&self) -> &CaptureConfig {
        &self.config
    }

    /// Writes down what the detector says, see [`Capture::notes`]. Only for tests, because it allocates.
    #[cfg(feature = "faults")]
    pub fn note_the_detector(&mut self) {
        self.ears = ears::Ears::Noted(Notes::default());
    }

    /// From here on this counts instead of what the detector says. It has to come from a run with the same blocks.
    /// With `cuts` as much is cut out as in that run when catching up.
    #[cfg(feature = "faults")]
    pub fn give_the_detector(&mut self, notes: Notes, cuts: bool) {
        self.ears = ears::Ears::Given(notes, 0, cuts.then_some(0));
    }

    /// What the detector said since [`Capture::note_the_detector`].
    #[cfg(feature = "faults")]
    pub fn notes(self) -> Notes {
        self.ears.into_notes()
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

    /// The line has one more frame. It is not `real` if part of it was lost.
    fn frame(&mut self, real: bool, send: &mut dyn FnMut(Outgoing<'_>)) {
        self.counters.frames += 1;
        let number = self.counter;
        self.counter = self.counter.saturating_add(1);
        let mut frame = self.line.frame();
        self.processing.run(&mut frame);
        self.line.change_frame(&frame);
        let breaks_off = self.switch_suppression(send);
        #[cfg(feature = "faults")]
        if self.config.faults.other_ears {
            self.suppression.hear_made(self.counters.frames);
        } else {
            self.suppression.hear(&frame);
        }
        #[cfg(not(feature = "faults"))]
        self.suppression.hear(&frame);
        #[cfg(feature = "faults")]
        if self.config.faults.volume_hears_all {
            self.volume.hear(&frame);
        }
        let began = if real { self.listen(&frame) } else { None };
        #[cfg(feature = "faults")]
        if self.config.faults.volume_asks_the_detector && !self.meter.speech {
            self.volume.relax();
        }
        let end = self.line.newest().saturating_add(nanos(1));
        self.recorded = Time::from_nanos(end);
        self.permission.hear(end, self.quiet < ENDED);

        let by_key = self.permission.rule(self.line.newest()) == Some(Transmit::PushToTalk);
        if let Some(now) = &mut self.utterance {
            now.by_key &= by_key;
        } else {
            let count = if breaks_off { None } else { self.begins(began) };
            self.resumes = breaks_off;
            let Some(count) = count else {
                self.line.keep(HISTORY);
                self.silence();
                #[cfg(feature = "faults")]
                if !self.config.faults.shouts || frame.iter().any(|s| s.abs() > 1.0) {
                    self.kept_back = frame;
                }
                #[cfg(feature = "faults")]
                if self.permission.rule(self.line.newest()) == Some(Transmit::VoiceActivation) {
                    self.paused = 0.9 * self.paused + frame[0];
                }
                return;
            };
            self.begin(number, count, by_key);
        }
        self.pass();
        self.go_on(send);
    }

    /// Switches between two utterances, because the delay changes. If the one that goes on does not end, this
    /// ends it, and the next frame goes on with it. Returns whether it did that.
    fn switch_suppression(&mut self, send: &mut dyn FnMut(Outgoing<'_>)) -> bool {
        let wanted = self.config.noise_suppression;
        if wanted == self.suppression.is_on() {
            self.unswitched = 0;
            return false;
        }
        self.unswitched = self.unswitched.saturating_add(1);
        let rule = self.permission.rule(self.line.newest());
        let waited =
            self.unswitched > LONGEST_WAIT && rule.is_some_and(|rule| rule != Transmit::PushToTalk);
        let mut breaks_off = false;
        if waited && let Some(now) = &mut self.utterance {
            // No longer than the fade needs, so the break is as short as it can be.
            now.frames = shortest(now.filled + 1);
            self.stop(0, send);
            breaks_off = true;
        }
        if self.utterance.is_none() {
            self.suppression.switch(wanted);
        }
        breaks_off
    }

    /// Brings everything that is new on the line to the tape. **This is where it is decided what
    /// may leave**, for each sample by itself.
    fn pass(&mut self) {
        let mut answer = self.permission.start();
        let by_key = self.utterance.as_ref().is_some_and(|now| now.by_key);
        // In the frames in which the noise was heard. The utterance can begin in the middle of the first one.
        let mut rest = self.line.passing();
        while !rest.is_empty() {
            let count = (rest.len() - 1) % FRAME_SAMPLES + 1;
            let (part, later) = rest.split_at(count);
            rest = later;
            let mut sound = [0.0; FRAME_SAMPLES];
            for (sound, recorded) in sound[FRAME_SAMPLES - count..].iter_mut().zip(part) {
                if !answer.covers(recorded) {
                    answer = self.permission.ask(recorded);
                }
                let allowed = answer.allowed && (answer.by_key || !by_key);
                let there = allowed && recorded.kind != Kind::Lost;
                let sample = there.then_some(recorded.sample);
                *sound = self.seam.next(sample, recorded.kind == Kind::Sound);
                self.outside = if allowed { 0 } else { self.outside + 1 };
            }
            let back = later.len() / FRAME_SAMPLES;
            let ready = self.suppression.filter(&mut sound, count, back);
            self.tape.push(&sound[FRAME_SAMPLES - ready..]);
            self.passed += ready as u64;
        }
        self.line.all_passed();
    }

    /// Something that holds from `from` on closed more. If a part of the utterance may not leave any
    /// more, it ends before that. What comes after that part can begin another one.
    fn take_back(&mut self, from: Nanos, send: &mut dyn FnMut(Outgoing<'_>)) {
        let Some(now) = &self.utterance else {
            return;
        };
        let passed = self.line.passed();
        let all = self.passed + self.suppression.waiting() as u64;
        let brought = usize::try_from(all).unwrap_or(usize::MAX);
        let ours = &passed[passed.len().saturating_sub(brought)..];
        let mut answer = self.permission.start();
        let first = ours.iter().position(|recorded| {
            if !answer.covers(recorded) {
                answer = self.permission.ask(recorded);
            }
            recorded.place >= from && !answer.allowed
        });
        let mut closed = first.map_or(0, |first| ours.len() - first);
        // The line can have forgotten the oldest of what still waits. Only one thing is certain about when
        // that was recorded: before all that is still here. If this holds from before that too, it can
        // hold for what was forgotten, and then none of it leaves.
        let waits = now.left < all - ours.len() as u64;
        let oldest = ours.first().map_or(Nanos::MAX, |recorded| recorded.place);
        if waits && from < oldest {
            closed = brought;
        }
        #[cfg(feature = "faults")]
        if self.config.faults.keep_all || self.config.faults.keep_some && closed <= 300 {
            return;
        }
        // The utterance ends by itself where nothing was allowed to begin with.
        if closed > self.outside {
            self.stop(closed, send);
            self.line.give_back(closed);
        }
    }

    /// Updates everything that depends on the sound itself. Returns how many frames ago speech
    /// began, if it did.
    fn listen(&mut self, frame: &[f32; FRAME_SAMPLES]) -> Option<usize> {
        let heard = self.detector.hear(frame);
        let power = frame.iter().map(|sample| sample * sample).sum::<f32>() / frame.len() as f32;
        #[cfg(feature = "faults")]
        let (heard, power) = {
            let noise = self.detector.noise();
            let said = self.ears.hear(ears::Said {
                heard,
                power,
                noise,
            });
            self.detector.set_noise(said.noise);
            (said.heard, said.power)
        };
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
    fn begins(&self, began: Option<usize>) -> Option<usize> {
        let rule = self.permission.rule(self.line.newest())?;
        let back = match rule {
            Transmit::PushToTalk => HISTORY,
            // The frame in which it was broken off, and this one. Without the break both would be in it too.
            _ if self.resumes && self.wanted() => 2 * FRAME_SAMPLES,
            Transmit::Continuous => FRAME_SAMPLES,
            Transmit::VoiceActivation => {
                let frames = began?;
                #[cfg(feature = "faults")]
                let frames = if self.config.faults.no_look_back {
                    0
                } else {
                    frames
                };
                (frames + 1) * FRAME_SAMPLES
            }
        };
        let passing = self.line.passing();
        let mut answer = self.permission.start();
        let mut first = None;
        for (n, recorded) in passing[passing.len().saturating_sub(back)..]
            .iter()
            .rev()
            .enumerate()
        {
            if !answer.covers(recorded) {
                answer = self.permission.ask(recorded);
            }
            // What was allowed by another rule was not worth sending then, whether the key was down or
            // not. The key brings nothing of that, and nothing from before it.
            if rule == Transmit::PushToTalk && answer.allowed && !answer.by_key {
                break;
            }
            if answer.allowed {
                first = Some(n + 1);
            }
        }
        first
    }

    /// An utterance begins, `count` samples back. The frame that came last has this `number`.
    fn begin(&mut self, number: u64, count: usize, by_key: bool) {
        self.counters.utterances += 1;
        let frames = self.config.format.frames();
        // Mumble resets here too. The settings are always valid, see `Format`.
        self.configure(frames);
        if self.encoder.reset().is_err() {
            self.counters.failed += 1;
        }
        self.copier.forget();
        self.ending = [0.0; SEAM];
        self.seam = Seam::new();
        self.passed = 0;
        self.outside = 0;
        self.line.keep(count);
        self.tape.clear();
        self.suppression.begin();
        // Silence before a start in the middle of a frame, or for what the filter keeps.
        let delay = self.suppression.delay();
        let short = (FRAME_SAMPLES + delay).saturating_sub(count);
        self.tape.push(&[0.0; FRAME_SAMPLES + DELAY][..short]);
        // What is there already goes into the first packet, as far as it fits.
        let there = ((short + count - delay) / FRAME_SAMPLES).min(frames) as u64;
        let sequence = number.saturating_add(1).saturating_sub(there);
        self.utterance = Some(Utterance {
            sequence: sequence.max(self.unused),
            by_key,
            frames,
            filled: 0,
            recorded: Time::ZERO,
            ends: [0; MAX_FRAMES],
            left: 0,
            first: true,
            behind: 0,
            beyond: None,
        });
    }

    /// Fills the packet with one frame for the one that came, or with all that is there if it is
    /// the first.
    fn go_on(&mut self, send: &mut dyn FnMut(Outgoing<'_>)) {
        let wanted = self.wanted();
        let Some(mut now) = self.utterance.take() else {
            return;
        };
        now.beyond = if wanted {
            None
        } else {
            let more = |beyond| beyond + FRAME_SAMPLES;
            Some(now.beyond.map_or(0, more).max(self.silence_at_end()))
        };
        let there = self.tape.len() / FRAME_SAMPLES;
        let format = self.config.format.frames();
        let frames = if now.first && now.filled == 0 {
            there.clamp(1, format)
        } else {
            1
        };
        // A new format counts at once, as far as what is here fits in it.
        now.frames = shortest(format.max(now.filled + frames));
        // At the end there is nothing left that could be heard sooner. It would also move the end.
        if now.beyond.is_none() {
            let keep = frames * FRAME_SAMPLES + self.suppression.owes();
            self.catch_up(&mut now, keep);
        }

        if now.filled == 0 {
            now.recorded = self.start_of_tape();
        }
        let from = now.filled * FRAME_SAMPLES;
        now.filled += frames;
        let count = self
            .tape
            .take(&mut self.packet[from..now.filled * FRAME_SAMPLES]);
        let after = (0..frames)
            .rev()
            .map(|n| n * FRAME_SAMPLES + self.tape.len());
        for (end, after) in now.ends[now.filled - frames..].iter_mut().zip(after) {
            *end = self.passed.saturating_sub(after as u64);
        }
        // There is always enough: every frame that came is one that leaves.
        debug_assert_eq!(from + count, now.filled * FRAME_SAMPLES);
        self.packet[from + count..now.filled * FRAME_SAMPLES].fill(0.0);

        self.silent = 0;
        self.meter.sending = true;
        if now.beyond.is_some_and(|beyond| self.tape.len() <= beyond) {
            // Everything that belongs to it is in this packet. A long one does not wait for more.
            now.frames = shortest(now.filled);
            self.finish(&now, now.filled * FRAME_SAMPLES, send);
            // The next utterance can begin in what is left.
            let left = self.tape.len() + self.suppression.waiting();
            self.line.give_back(left);
            return;
        }
        if now.filled == now.frames {
            self.send(&now, false, send);
            now.sequence = now.sequence.saturating_add(now.frames as u64);
            now.left = now.ends[now.filled - 1];
            now.filled = 0;
            now.first = false;
        }
        self.utterance = Some(now);
    }

    /// Whether the utterance goes on after this frame.
    fn wanted(&self) -> bool {
        let rule = self.permission.rule(self.line.newest());
        self.silence_at_end() == 0
            && (rule != Some(Transmit::VoiceActivation) || self.quiet < self.hold())
    }

    /// Samples at the end of the tape that were recorded when nothing may leave.
    fn silence_at_end(&self) -> usize {
        self.outside.saturating_sub(self.suppression.waiting())
    }

    /// When the first sample on the tape was recorded.
    fn start_of_tape(&self) -> Time {
        let after = self.tape.len() + self.suppression.waiting();
        self.recorded.saturating_sub(time(after))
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
        #[cfg(feature = "faults")]
        if let Some(count) = self.ears.cut() {
            self.counters.caught_up += self.tape.cut_exactly(count) as u64;
            return;
        }
        let gone = self.tape.cut(behind, soft, force);
        #[cfg(feature = "faults")]
        self.ears.was_cut(gone);
        self.counters.caught_up += gone as u64;
    }

    /// Uses the newest settings, for a packet of this length.
    fn configure(&mut self, frames: usize) {
        let config = self.config.format.coding(frames);
        if config == *self.encoder.config() {
            return;
        }
        // The size of a packet with a copy is right for two that were made with the same settings.
        self.copier.forget();
        if self.encoder.configure(config).is_err() {
            self.counters.failed += 1;
        }
    }

    fn send(&mut self, now: &Utterance, last: bool, send: &mut dyn FnMut(Outgoing<'_>)) {
        self.configure(now.frames);
        let sound = &mut self.packet[..now.frames * FRAME_SAMPLES];
        self.ending.copy_from_slice(&sound[sound.len() - SEAM..]);
        #[cfg(feature = "faults")]
        if self.config.faults.whispers {
            let pairs = sound.iter_mut().zip(self.kept_back.iter().cycle());
            pairs.for_each(|(sample, other)| *sample += 0.001 * other);
        }
        #[cfg(feature = "faults")]
        if self.config.faults.shouts && now.first {
            let pairs = sound.iter_mut().zip(&self.kept_back);
            pairs.for_each(|(sample, other)| *sample += 0.001 * (other - other.clamp(-1.0, 1.0)));
        }
        #[cfg(feature = "faults")]
        if self.config.faults.ducks {
            let factor = 1.0 - 0.001 * peak(&self.kept_back).min(1.0);
            sound.iter_mut().for_each(|sample| *sample *= factor);
        }
        #[cfg(feature = "faults")]
        if self.config.faults.ducks_for_taken_back {
            let factor = 1.0 - 0.001 * self.taken_back.min(1.0);
            sound.iter_mut().for_each(|sample| *sample *= factor);
        }
        #[cfg(feature = "faults")]
        let echo = {
            let place = self.counters.packets as usize % self.echoes.len();
            let first = *sound
                .first_chunk()
                .expect("a packet has at least one frame");
            std::mem::replace(&mut self.echoes[place], first)
        };
        // Only now, when nothing of it can be taken back any more.
        self.volume.run(sound);
        #[cfg(feature = "faults")]
        if self.config.faults.volume_echoes && self.config.automatic_volume {
            let pairs = sound.iter_mut().zip(echo);
            pairs.for_each(|(sample, other)| *sample += 0.001 * other);
        }
        #[cfg(feature = "faults")]
        if self.config.faults.volume_hears_pauses && self.config.automatic_volume {
            let factor = 1.0 + 0.005 * self.paused.clamp(-1.0, 1.0);
            sound.iter_mut().for_each(|sample| *sample *= factor);
        }
        let sound = &*sound;
        self.unused = now.sequence.saturating_add(now.frames as u64);
        #[cfg(feature = "faults")]
        let last = last && !self.config.faults.no_last;
        let (mut buffer, mut room) = ([0; MAX_PACKET_BYTES], [0; MAX_PACKET_BYTES]);
        match self.encoder.encode(sound, &mut buffer) {
            Ok(opus) => {
                self.counters.packets += 1;
                let wanted = self.config.format.copies;
                let with_copy = wanted
                    .then(|| self.copier.attach(now.sequence, opus, &mut room))
                    .flatten();
                self.counters.copies += u64::from(with_copy.is_some());
                send(Outgoing {
                    sequence: now.sequence,
                    last,
                    opus: with_copy.unwrap_or(opus),
                    frames: now.frames,
                    recorded: now.recorded,
                    sound,
                });
                self.copier.keep(now.sequence, opus);
            }
            Err(_) => self.counters.failed += 1,
        }
    }

    /// Sends the last packet of an utterance, which has `filled` samples of sound.
    fn finish(&mut self, now: &Utterance, filled: usize, send: &mut dyn FnMut(Outgoing<'_>)) {
        let packet = &mut self.packet[..now.frames * FRAME_SAMPLES];
        fade_out(packet, filled, &self.ending);
        self.send(now, true, send);
        self.meter.sending = false;
    }

    /// Ends the utterance now, with one packet that fades out. It has nothing of the last `closed`
    /// samples that came. It has no copy either: the packets before it can have sound that is not allowed any
    /// more, or still wait and then be thrown away.
    fn stop(&mut self, closed: usize, send: &mut dyn FnMut(Outgoing<'_>)) {
        self.resumes = false;
        self.copier.forget();
        if let Some(mut now) = self.utterance.take() {
            if now.filled == 0 {
                now.recorded = self.start_of_tape();
            }
            let closed = self.suppression.mixed(closed);
            #[cfg(feature = "faults")]
            let gone = peak(self.tape.last(closed));
            self.tape.drop_last(closed);
            let from = now.until(self.passed.saturating_sub(closed as u64));
            let to = now.frames * FRAME_SAMPLES - SEAM;
            let count = self.tape.take(&mut self.packet[from..to]);
            // What is still there after that does not leave either, as at a mute.
            #[cfg(feature = "faults")]
            {
                self.taken_back = gone.max(peak(self.tape.last(usize::MAX)));
            }
            self.finish(&now, from + count, send);
        }
    }

    /// The sound stopped, too long to bridge: `away` samples since the last whole frame.
    fn interrupt(&mut self, away: u64, send: &mut dyn FnMut(Outgoing<'_>)) {
        let frames = (away / 48).saturating_add(5) / 10;
        self.stop(0, send);
        // Nobody knows whether it is still the same word.
        self.permission.end_last_word();
        self.counter = self.counter.saturating_add(frames);
        self.line.restart();
        self.quiet = LONG;
        self.silent = self.silent.saturating_add(frames);
        self.count_again();
    }

    /// Puts a short gap on the line, before a block that was recorded at `until`.
    fn bridge(&mut self, missing: usize, until: Moment, send: &mut dyn FnMut(Outgoing<'_>)) {
        let mut done = 0;
        while done < missing {
            let left = missing - done;
            if let Some(frames) = self.skip(left) {
                done += frames * FRAME_SAMPLES;
                continue;
            }
            let (count, whole) = self.line.lose(left, until.before(left));
            done += count;
            if whole {
                self.frame(false, send);
            }
        }
        self.line.break_off();
    }

    /// Leaves out a whole packet that would have no sound, because a receiver conceals it better
    /// than silence. Only if nothing older still has to leave. Returns its length in frames.
    fn skip(&mut self, left: usize) -> Option<usize> {
        let frames = self.config.format.frames();
        let now = self.utterance.as_mut()?;
        let whole = left >= frames * FRAME_SAMPLES && self.line.waiting() == 0;
        let is_empty = self.tape.len() == 0 && self.suppression.is_empty();
        if !whole || now.filled > 0 || !is_empty {
            return None;
        }
        now.sequence = now.sequence.saturating_add(frames as u64);
        self.counter = self.counter.saturating_add(frames as u64);
        Some(frames)
    }

    /// Nothing was sent for this frame.
    fn silence(&mut self) {
        self.silent = self.silent.saturating_add(1);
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
    Time::from_nanos(nanos(samples))
}

/// Never so late that there is no time left after it.
fn in_nanos(time: Time) -> Nanos {
    let latest = Nanos::MAX / 2;
    Nanos::try_from(time.as_nanos()).map_or(latest, |time| time.min(latest))
}

/// The shortest packet with room for so many frames.
fn shortest(frames: usize) -> usize {
    let fitting = LENGTHS.into_iter().find(|length| *length >= frames);
    fitting.unwrap_or(MAX_FRAMES)
}

fn decibels(power: f32) -> f32 {
    10.0 * power.log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Permission` would keep it here as well. This holds without it.
    #[test]
    fn sound_that_comes_in_while_muted_is_not_kept() {
        let mut capture = Capture::new(CaptureConfig {
            transmit: Transmit::Continuous,
            ..CaptureConfig::default()
        })
        .unwrap();
        let push = |capture: &mut Capture, n: u32, level: f32| {
            let input = Input {
                samples: &[level; 700],
                time: Time::from_millis(10) * n,
                arrived: Time::from_millis(10) * (n + 2),
                lost: 0,
                first: n == 0,
            };
            capture.push(&input, &mut |_| ());
        };
        push(&mut capture, 0, 0.25);
        capture.mute(&mut |_| ());
        push(&mut capture, 1, 0.5);
        assert_eq!(capture.meter().peak, 0.5);
        capture.unmute(Time::ZERO);
        push(&mut capture, 2, 0.25);
        let kept = capture.line.passed().iter().chain(capture.line.passing());
        let levels: Vec<f32> = kept.map(|recorded| recorded.sample).collect();
        assert!(levels.contains(&0.25) && levels.contains(&0.0) && !levels.contains(&0.5));
    }
}
