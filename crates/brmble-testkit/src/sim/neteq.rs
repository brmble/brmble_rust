//! The jitter buffer of WebRTC as a receiver, for comparison.
//!
//! The crate `neteq` is a port of WebRTC's NetEq. It runs with the default settings of WebRTC and
//! conceals with its own method, as browsers do. Our decoder does the decoding, so all receivers
//! have the same codec. It gets no copies of lost packets.

use std::sync::Arc;
use std::time::Duration;

use brmble_engine::codec::{Decoder, FRAME_SAMPLES, MAX_PACKET_SAMPLES, Packet as Opus};
use neteq::api::audio_decoder::{AudioDecoder, AudioDecoderFactory, SpeechType};
use neteq::api::clock::SimulatedClock;
use neteq::{
    AudioFrame, Config, NetEqBuilder, Operation, RtpHeader, RtpPacketInfo, SdpAudioFormat,
};

use super::{Kind, Log, Packet, Receiver};

const PAYLOAD_TYPE: u8 = 111;

pub struct NetEq {
    clock: Arc<SimulatedClock>,
    streams: Vec<Stream>,
    frame: AudioFrame,
}

struct Stream {
    neteq: neteq::NetEq,
    /// Number of the next packet, in the order in which they were sent.
    packets: u64,
    first: Option<u64>,
    /// Made and not played yet.
    samples: Vec<f32>,
}

impl NetEq {
    pub fn new(talkers: usize) -> NetEq {
        let clock = Arc::new(SimulatedClock::new(0));
        let stream = |_| {
            let mut neteq = NetEqBuilder::new(Config::default())
                .decoder_factory(Arc::new(Factory))
                .clock(clock.clone())
                .build();
            let opus = SdpAudioFormat::new("opus", 48_000, 2);
            neteq.register_payload_type(PAYLOAD_TYPE.into(), &opus);
            Stream {
                neteq,
                packets: 0,
                first: None,
                samples: Vec::new(),
            }
        };
        NetEq {
            streams: (0..talkers).map(stream).collect(),
            clock,
            frame: AudioFrame::new(),
        }
    }
}

impl Receiver for NetEq {
    fn insert(&mut self, talker: usize, packet: &Packet, arrival: Duration) {
        let arrival = arrival.as_micros() as i64;
        self.clock.set_time_us(arrival);
        let stream = &mut self.streams[talker];
        let first = *stream.first.get_or_insert(packet.number);
        stream.packets += 1;
        let header = RtpHeader {
            marker_bit: packet.number == first,
            payload_type: PAYLOAD_TYPE,
            sequence_number: packet.number as u16,
            timestamp: (packet.sequence * FRAME_SAMPLES as u64) as u32,
            ssrc: talker as u32 + 1,
        };
        let info = RtpPacketInfo::new(&header, Some(arrival));
        // It refuses packets that it does not want. Then the sound is missing, as it should be.
        let _ = stream.neteq.insert_packet(&header, &packet.opus, info);
    }

    fn render(&mut self, out: &mut [f32], now: Duration, log: &mut Log) {
        self.clock.set_time_us(now.as_micros() as i64);
        for (talker, stream) in self.streams.iter_mut().enumerate() {
            if stream.packets == 0 {
                continue;
            }
            while stream.samples.len() < out.len() {
                if stream.neteq.get_audio(&mut self.frame, None).is_err() {
                    stream.samples.resize(stream.samples.len() + 480, 0.0);
                    continue;
                }
                let samples = self.frame.data().iter();
                let samples = samples.map(|sample| f32::from(*sample) / 32_768.0);
                stream.samples.extend(samples);
                let Some(end) = stream.neteq.playout_timestamp() else {
                    continue;
                };
                let end = i64::from(end);
                let kind = match stream.neteq.last_operation() {
                    Operation::Expand => Kind::Plain,
                    _ => Kind::Packet,
                };
                let count = FRAME_SAMPLES;
                log.made(talker, kind, end - count as i64, count);
                log.mixed_all_but(talker, 0);
                if kind == Kind::Packet {
                    let left = stream.samples.len().saturating_sub(out.len());
                    log.playing(talker, (end - left as i64) as f64, out.len());
                }
            }
            let count = out.len();
            for (out, sample) in out.iter_mut().zip(stream.samples.drain(..count)) {
                *out += sample;
            }
        }
        for sample in out {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
}

struct Factory;

impl AudioDecoderFactory for Factory {
    fn make_decoder(&self, _format: &SdpAudioFormat) -> Option<Box<dyn AudioDecoder>> {
        let decoder = Decoder::new().ok()?;
        Some(Box::new(OurDecoder(decoder)))
    }
}

struct OurDecoder(Decoder);

impl AudioDecoder for OurDecoder {
    fn decode_internal(
        &mut self,
        encoded: &[u8],
        _sample_rate_hz: i32,
        decoded: &mut [i16],
        speech_type: &mut SpeechType,
    ) -> i32 {
        *speech_type = SpeechType::Speech;
        let mut samples = [0.0; MAX_PACKET_SAMPLES];
        let count = Opus::parse(encoded)
            .and_then(|packet| self.0.decode(&packet, &mut samples))
            .ok()
            .filter(|count| *count <= decoded.len());
        let Some(count) = count else {
            return -1;
        };
        for (out, sample) in decoded.iter_mut().zip(&samples[..count]) {
            *out = (sample * 32_768.0).round() as i16;
        }
        count as i32
    }

    fn reset(&mut self) {
        let _ = self.0.reset();
    }

    fn packet_duration(&self, encoded: &[u8]) -> i32 {
        Opus::parse(encoded).map_or(-1, |packet| packet.samples() as i32)
    }

    fn sample_rate_hz(&self) -> i32 {
        48_000
    }

    fn channels(&self) -> usize {
        1
    }
}
