//! A model of how official Mumble plays speech.
//!
//! The jitter buffer is Mumble's own, the C code of Speex. Everything around it is a port of
//! `AudioOutputSpeech.cpp` and `AudioOutput.cpp` from Mumble v1.5.939. That code is Copyright The
//! Mumble Developers, BSD-3-Clause, see `crates/brmble-proto/LICENSE-mumble.txt`.
//!
//! It is a model and not the real client. What it leaves out:
//! - The buffers of the sound card. Mumble asks for "output delay" on top of this, at least 10 ms
//!   and by default 50 ms.
//! - The time that threads take. The object of a talker disappears at once when speech ends; the
//!   real one waits for the main thread, and packets that come in between are lost.
//! - The conversion to the rate of the device, positional audio and the volume of other programs.

use std::time::Duration;

use brmble_engine::codec::{
    Concealment, Decoder, Error, FRAME_SAMPLES, MAX_PACKET_SAMPLES, Packet as Opus,
};

use super::speex::{JitterBuffer, Next};
use super::{Kind, Log, Packet, Receiver};

/// `iFrameSize`: 10 ms of two channels. Timestamps count in this unit as well.
const FRAME_SIZE: i32 = 960;
/// `INTERAURAL_DELAY`, which counts samples of both channels.
const INTERAURAL_DELAY: usize = 20;

pub struct Mumble {
    users: Vec<User>,
    /// `iJitterBufferSize`, "jitter buffer" in the settings, in units of 10 ms.
    margin: i32,
    voice: Vec<f32>,
}

/// The parts of `ClientUser` that survive the end of speech.
struct User {
    average_available: f32,
    power_max: f32,
    power_min: f32,
    speech: Option<Speech>,
}

/// `AudioOutputSpeech`: one piece of speech, from its first packet until it ends.
struct Speech {
    decoder: Decoder,
    buffer: JitterBuffer,
    packets: Vec<Packet>,
    /// Decoded samples. The first `last_consume` were played.
    samples: Vec<f32>,
    last_consume: usize,
    last_alive: bool,
    has_terminator: bool,
    miss_count: u32,
}

impl Mumble {
    /// `margin` is the setting "jitter buffer" in units of 10 ms. The default is 1, and that is the
    /// lowest value too.
    pub fn new(talkers: usize, margin: i32) -> Mumble {
        let user = || User {
            average_available: 0.0,
            power_max: 0.0,
            power_min: 0.0,
            speech: None,
        };
        Mumble {
            users: std::iter::repeat_with(user).take(talkers).collect(),
            margin,
            voice: Vec::new(),
        }
    }
}

impl Receiver for Mumble {
    /// `AudioOutput::addFrameToBuffer` and `AudioOutputSpeech::addFrameToBuffer`.
    fn insert(&mut self, talker: usize, packet: &Packet, _arrival: Duration) {
        let user = &mut self.users[talker];
        let speech = user.speech.get_or_insert_with(|| {
            Speech::new(self.margin * FRAME_SIZE).expect("memory for a decoder")
        });
        let timestamp = packet.sequence as u32 * FRAME_SIZE as u32;
        let span = (packet.units as i32 * FRAME_SIZE) as u32;
        speech.buffer.put(speech.packets.len(), timestamp, span);
        speech.packets.push(packet.clone());
    }

    /// `AudioOutput::mix`.
    fn render(&mut self, out: &mut [f32], _now: Duration, log: &mut Log) {
        self.voice.resize(out.len(), 0.0);
        for (talker, user) in self.users.iter_mut().enumerate() {
            let Some(mut speech) = user.speech.take() else {
                continue;
            };
            if !speech.prepare(out.len(), user, &mut |made| log_made(log, talker, made)) {
                // With everything that it decoded ahead.
                log.dropped(talker);
                continue;
            }
            log.mixed(talker, out.len());
            for (out, sample) in out.iter_mut().zip(&speech.samples) {
                *out += sample;
            }
            user.speech = Some(speech);
        }
        for sample in out {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
}

/// What [`Speech::prepare`] adds to the samples, with how many.
enum Made {
    Silence(usize),
    Packet(i64, usize),
    Concealment(i64, usize),
    /// Concealment for no packet in particular, so the delay grows.
    Extra(usize),
}

fn log_made(log: &mut Log, talker: usize, made: Made) {
    match made {
        Made::Silence(count) => log.made_silence(talker, count),
        Made::Packet(position, count) => log.made(talker, Kind::Packet, position, count),
        Made::Concealment(position, count) => log.made(talker, Kind::Plain, position, count),
        Made::Extra(count) => log.made_extra(talker, count),
    }
}

impl Speech {
    fn new(margin: i32) -> Result<Speech, Error> {
        Ok(Speech {
            decoder: Decoder::new()?,
            buffer: JitterBuffer::new(FRAME_SIZE, margin),
            packets: Vec::new(),
            samples: Vec::new(),
            last_consume: 0,
            last_alive: true,
            has_terminator: false,
            miss_count: 0,
        })
    }

    /// `AudioOutputSpeech::prepareSampleBuffer`, for one channel. Tells `made` what it adds.
    fn prepare(&mut self, frame_count: usize, user: &mut User, made: &mut dyn FnMut(Made)) -> bool {
        self.samples.drain(..self.last_consume);
        self.last_consume = frame_count;

        // Both channels hold the same, so counts are half of those in the original.
        let needed = frame_count + INTERAURAL_DELAY / 2;
        if self.samples.len() >= needed {
            return self.last_alive;
        }
        let mut next_alive = self.last_alive;
        while self.samples.len() < needed {
            if !self.last_alive {
                self.silence(made);
                continue;
            }
            let available = self.buffer.available();
            let timestamp = self.buffer.pointer_timestamp();
            if timestamp == 0 && available < user.average_available as i32 {
                self.miss_count += 1;
                if self.miss_count < 20 {
                    self.silence(made);
                    continue;
                }
            }
            let start = self.samples.len();
            let decoded = match self.buffer.get(FRAME_SIZE) {
                Next::Packet {
                    number, timestamp, ..
                } => {
                    self.miss_count = 0;
                    let available = available as f32;
                    if available >= user.average_available {
                        user.average_available = available;
                    } else {
                        user.average_available *= 0.99;
                    }
                    let packet = std::mem::take(&mut self.packets[number].opus);
                    self.has_terminator = self.packets[number].last;
                    let decoded = self.decode(&packet);
                    let position = i64::from(timestamp) / 2;
                    made(Made::Packet(position, decoded));
                    if user.is_quiet(&self.samples[start..]) {
                        self.buffer.update_delay();
                    }
                    if self.has_terminator {
                        next_alive = false;
                    }
                    decoded
                }
                missing => {
                    self.buffer.update_delay();
                    self.miss_count += 1;
                    if self.miss_count > 10 {
                        next_alive = false;
                    }
                    self.samples.resize(start + FRAME_SAMPLES, 0.0);
                    let out = &mut self.samples[start..];
                    if self.decoder.conceal(Concealment::Plain, out).is_err() {
                        out.fill(0.0);
                    }
                    made(match missing {
                        Next::Missing { timestamp } => {
                            Made::Concealment(i64::from(timestamp) / 2, FRAME_SAMPLES)
                        }
                        _ => Made::Extra(FRAME_SAMPLES),
                    });
                    FRAME_SAMPLES
                }
            };
            let fade = |n: usize| (n as f32 * std::f32::consts::FRAC_PI_2 / 480.0).sin();
            let first = &mut self.samples[start..start + FRAME_SAMPLES];
            for (n, sample) in first.iter_mut().enumerate() {
                if !next_alive {
                    *sample *= fade(FRAME_SAMPLES - 1 - n);
                } else if timestamp == 0 {
                    *sample *= fade(n);
                }
            }
            for _ in 0..decoded / FRAME_SAMPLES {
                self.buffer.tick();
            }
        }
        std::mem::replace(&mut self.last_alive, next_alive)
    }

    fn silence(&mut self, made: &mut dyn FnMut(Made)) {
        made(Made::Silence(FRAME_SAMPLES));
        self.samples.resize(self.samples.len() + FRAME_SAMPLES, 0.0);
    }

    fn decode(&mut self, packet: &[u8]) -> usize {
        let start = self.samples.len();
        self.samples.resize(start + MAX_PACKET_SAMPLES, 0.0);
        let out = &mut self.samples[start..];
        let decoded = Opus::parse(packet).and_then(|packet| self.decoder.decode(&packet, out));
        let decoded = decoded.unwrap_or(FRAME_SAMPLES);
        self.samples.truncate(start + decoded);
        decoded
    }
}

impl User {
    /// Learns how loud the talker is, and says whether this is a pause.
    fn is_quiet(&mut self, samples: &[f32]) -> bool {
        let power = samples.iter().map(|sample| sample * sample).sum::<f32>();
        let power = (power / samples.len() as f32).sqrt();
        if power >= self.power_max {
            self.power_max = power;
        } else if power <= self.power_min {
            self.power_min = power;
        } else {
            self.power_max *= 0.99;
            self.power_min += 0.0001 * power;
        }
        power < self.power_min + 0.01 * (self.power_max - self.power_min)
    }
}
