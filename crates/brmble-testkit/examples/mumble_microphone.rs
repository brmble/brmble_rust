//! What official Mumble would give its encoder for this sound, for `suppression/mumble_proof.py`.
//!
//! `cargo run --release -p brmble-testkit --example mumble_microphone -- IN OUT NOISE EMPTY PLACES FROM TO`
//!
//! `IN` is 48 kHz mono as little-endian `f32`. `NOISE` is off, speex, rnnoise or both. `EMPTY` is a range such as
//! `0..100`: how many silent frames the client had before the sound. `PLACES` is a range within `0..480`: how
//! many samples before the sound the first frame with sound begins. For each `EMPTY`, and in it for each
//! place, `OUT` gets the samples `FROM` to `TO` of the sound as 16 bits, without the delay.

use std::error::Error;
use std::fs;
use std::ops::Range;

use brmble_engine::codec::FRAME_SAMPLES;
use brmble_testkit::suppression::mumble::{Microphone, Noise};

fn range(text: &str) -> Result<Range<usize>, Box<dyn Error>> {
    let (from, to) = text.split_once("..").ok_or("a range is FROM..TO")?;
    Ok(from.parse()?..to.parse()?)
}

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [input, output, noise, empty, places, from, to] = arguments.as_slice() else {
        return Err("IN OUT NOISE EMPTY PLACES FROM TO".into());
    };
    let bytes = fs::read(input)?;
    let sound = bytes.as_chunks::<4>().0.iter();
    let sound: Vec<f32> = sound.map(|bytes| f32::from_le_bytes(*bytes)).collect();
    let noise = match noise.as_str() {
        "off" => Noise::Off,
        "speex" => Noise::Speex,
        "rnnoise" => Noise::Rnnoise,
        "both" => Noise::Both,
        _ => return Err("NOISE is off, speex, rnnoise or both".into()),
    };
    let (from, to): (usize, usize) = (from.parse()?, to.parse()?);
    let mut result = Vec::new();
    for empty in range(empty)? {
        for place in range(places)? {
            let mut microphone = Microphone::new(noise);
            // The first sample of the sound that is asked for, and the one after the last.
            let before = empty * FRAME_SAMPLES + place;
            let shift = before + Microphone::delay(noise);
            let mut at = 0;
            while at < to + shift {
                let frame = std::array::from_fn(|n| {
                    let place = (at + n).checked_sub(before);
                    place.and_then(|n| sound.get(n)).copied().unwrap_or(0.0)
                });
                let sent = microphone.frame(&frame).sent;
                for (n, sample) in sent.into_iter().enumerate() {
                    if (from + shift..to + shift).contains(&(at + n)) {
                        result.extend(sample.to_le_bytes());
                    }
                }
                at += FRAME_SAMPLES;
            }
        }
    }
    Ok(fs::write(output, result)?)
}
