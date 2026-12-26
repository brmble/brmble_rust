//! The jitter buffer of WebRTC as a receiver, for comparison.
//!
//! The crate `neteq` is a port of WebRTC's NetEq. It runs with the default settings of WebRTC and
//! conceals with its own method, as browsers do. Our decoder does the decoding, so all receivers
//! have the same codec. It gets no copies of lost packets.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use brmble_engine::codec::{Decoder, FRAME_SAMPLES, MAX_PACKET_SAMPLES, Packet as Opus};
use neteq::api::audio_decoder::{AudioDecoder, AudioDecoderFactory, SpeechType};
use neteq::api::clock::SimulatedClock;
use neteq::{
    AudioFrame, Config, NetEqBuilder, NetEqLifetimeStatistics, Operation, RtpHeader, RtpPacketInfo,
    SdpAudioFormat,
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
    /// Where pieces of speech end.
    ends: BTreeSet<i64>,
    /// Something was decoded, and that was not the end of speech.
    speaking: bool,
    /// Samples of concealment since the last packet.
    concealed: i64,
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
                ends: BTreeSet::new(),
                speaking: false,
                concealed: 0,
            }
        };
        NetEq {
            streams: (0..talkers).map(stream).collect(),
            clock,
            frame: AudioFrame::new(),
        }
    }
}

impl NetEq {
    /// Its own counters.
    pub fn statistics(&self, talker: usize) -> NetEqLifetimeStatistics {
        self.streams[talker].neteq.lifetime_statistics()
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
        if packet.last {
            let end = packet.sequence as usize + packet.units;
            stream.ends.insert((end * FRAME_SAMPLES) as i64);
        }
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
                stream.pull(&mut self.frame, talker, log);
            }
            log.mixed(talker, out.len());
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

impl Stream {
    /// Position in the speech where the decoded audio ends, and how many samples of what was made
    /// NetEq still has.
    fn state(&self) -> (i64, usize) {
        let buffer = self.neteq.sync_buffer_for_test();
        (i64::from(buffer.end_timestamp()), buffer.future_length())
    }

    /// Makes the next 10 ms, and tells the log what NetEq did for it.
    ///
    /// Its time stamp of what plays does not serve for that: after concealment for a packet that was
    /// only late, it stays ahead of the sound. So this counts what goes into its buffer.
    fn pull(&mut self, frame: &mut AudioFrame, talker: usize, log: &mut Log) {
        let (end, ahead) = self.state();
        // At the start it has a little silence.
        let known = log.waiting(talker) - self.samples.len();
        log.made_silence(talker, ahead.saturating_sub(known));

        self.neteq
            .get_audio(frame, None)
            .expect("NetEq plays valid packets");
        let samples = frame.data().iter();
        self.samples
            .extend(samples.map(|sample| f32::from(*sample) / 32_768.0));

        let (new_end, new_ahead) = self.state();
        let packets = frame.packet_infos.iter();
        let first = packets.map(|packet| i64::from(packet.rtp_timestamp)).min();
        let decoded = first.map_or(0, |first| new_end - first);
        // What it made that does not come from a packet, or took out if this is below 0.
        let other = (new_ahead + FRAME_SAMPLES) as i64 - ahead as i64 - decoded;
        let stretches = matches!(
            self.neteq.last_operation(),
            Operation::Accelerate | Operation::FastAccelerate | Operation::PreemptiveExpand
        );
        if !stretches && other > 0 {
            let count = other as usize;
            if self.speaking {
                log.made(talker, Kind::Plain, end + self.concealed, count);
                self.concealed += other;
            } else {
                // It does not know that the speech is over, and nobody misses anything.
                log.made_silence(talker, count);
            }
        } else if !stretches && other < 0 {
            // The packet begins in the last concealment, which fades into it.
            log.taken_back(talker, other.unsigned_abs() as usize);
        }
        if let Some(first) = first {
            log.made(talker, Kind::Packet, first, decoded as usize);
            self.concealed = 0;
            self.speaking = !self.ends.contains(&new_end);
        }
        if stretches && other != 0 {
            // It looks for a pitch period from 15 ms on in the newest 30 ms, of which a part may have
            // been played.
            let waiting = log.waiting(talker);
            let from = (waiting + 720).saturating_sub(decoded.max(1440) as usize);
            let last = waiting.saturating_sub(other.min(0).unsigned_abs() as usize);
            log.stretched(talker, from.min(last), other);
        }
        debug_assert_eq!(log.waiting(talker), self.samples.len() + new_ahead);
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
