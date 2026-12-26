use super::raw::RawDecoder;
use super::{Error, FRAME_SAMPLES, MAX_PACKET_SAMPLES, Packet};

/// Decoder complexity without any neural network, the default of libopus and so of Mumble.
const PLAIN: i32 = 0;
/// The lowest complexity with deep PLC. From 6 on, libopus also changes speech that was not lost.
const DEEP: i32 = 5;

/// Limit of the output. Valid audio stayed below it in every trial, also with full-scale noise as
/// input, while a crafted packet can reach millions.
const MAX_AMPLITUDE: f32 = 4.0;

/// How to fill a gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Concealment {
    /// Repeats the last pitch period and fades out. Costs about as much as decoding, and is what
    /// Mumble does.
    Plain,
    /// Continues the speech with a neural network. Better in short gaps, but the first deep frame of
    /// a gap costs about as much as decoding 40 packets of 10 ms, and each following one as much as
    /// 5. The README of this crate has the numbers.
    ///
    /// libopus uses plain concealment instead where the network cannot help: for speech coded with
    /// less than 8 kHz of bandwidth, and after packets without the speech coder once the gap lasts
    /// 200 ms or when only one packet arrived since a long gap.
    Deep,
}

/// Turns the packets of one talker into samples.
///
/// Calls must follow the order of the audio: each fills the time directly after the previous one.
/// Whatever the packets hold, every sample stays within ±4. Loud speech can go beyond ±1, as in
/// every Opus decoder.
pub struct Decoder {
    raw: RawDecoder,
    /// libopus ignores FEC directly after a packet without the speech coder.
    after_celt: bool,
}

impl Decoder {
    /// Allocates the only memory that the decoder ever uses.
    pub fn new() -> Result<Self, Error> {
        let mut raw = RawDecoder::new()?;
        raw.set_complexity(PLAIN)?;
        Ok(Self {
            raw,
            after_celt: false,
        })
    }

    /// Decodes a packet to the start of `out` and returns the number of samples,
    /// [`packet.samples()`](Packet::samples). Room for [`MAX_PACKET_SAMPLES`] is always enough.
    pub fn decode(&mut self, packet: &Packet, out: &mut [f32]) -> Result<usize, Error> {
        let out = out.get_mut(..packet.samples).ok_or(Error::InvalidLength)?;
        self.after_celt = packet.is_celt();
        let result = self.raw.decode(packet.data, out);
        finish(result, out)
    }

    /// Samples directly before `next` that [`decode_fec`](Self::decode_fec) can restore now, or 0.
    ///
    /// For packets of 10 and 20 ms this is the whole lost packet. Packets of 40 and 60 ms mostly
    /// consist of 20 ms parts, and then only the last 20 ms can be restored.
    pub fn fec_samples(&self, next: &Packet) -> usize {
        if next.has_fec && !self.after_celt {
            next.frame_samples
        } else {
            0
        }
    }

    /// Restores the audio directly before `next` from the copy in `next`, instead of concealing it.
    ///
    /// Writes [`fec_samples`](Self::fec_samples) to the start of `out` and returns that number. If
    /// more was lost, conceal the earlier part first. Decode `next` itself afterwards.
    pub fn decode_fec(&mut self, next: &Packet, out: &mut [f32]) -> Result<usize, Error> {
        let samples = self.fec_samples(next);
        if samples == 0 {
            return Err(Error::NoFec);
        }
        let out = out.get_mut(..samples).ok_or(Error::InvalidLength)?;
        let result = self.raw.decode_fec(next.data, out);
        finish(result, out)
    }

    /// Fills `out` with concealment: a multiple of 480 samples, at most [`MAX_PACKET_SAMPLES`].
    pub fn conceal(&mut self, how: Concealment, out: &mut [f32]) -> Result<(), Error> {
        if out.is_empty()
            || !out.len().is_multiple_of(FRAME_SAMPLES)
            || out.len() > MAX_PACKET_SAMPLES
        {
            return Err(Error::InvalidLength);
        }
        let result = match how {
            Concealment::Plain => self.raw.conceal(out),
            Concealment::Deep => {
                self.raw.set_complexity(DEEP)?;
                let result = self.raw.conceal(out);
                // Not left on: libopus also conceals inside `decode`, when a gap hides the change of
                // a stream between its two coders, and that must stay cheap.
                self.raw.set_complexity(PLAIN)?;
                result
            }
        };
        finish(result, out).map(|_| ())
    }

    /// Forgets the audio so far, for a new talker.
    pub fn reset(&mut self) -> Result<(), Error> {
        self.after_celt = false;
        self.raw.reset()
    }
}

/// Limits the output, and leaves silence behind when libopus fails.
fn finish(result: Result<usize, Error>, out: &mut [f32]) -> Result<usize, Error> {
    if result == Ok(out.len()) {
        for sample in out {
            *sample = if sample.is_nan() {
                0.0
            } else {
                sample.clamp(-MAX_AMPLITUDE, MAX_AMPLITUDE)
            };
        }
    } else {
        out.fill(0.0);
    }
    result
}
