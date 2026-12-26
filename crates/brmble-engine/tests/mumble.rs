//! `EncoderConfig::mumble` against libopus, called as official Mumble calls it.
//!
//! The reference makes the calls of `AudioInput.cpp` in Mumble 1.5.939, in the same order. It uses
//! the libopus of this workspace, so this proves equal settings, not that a Mumble release contains
//! the same version of libopus.

use std::ffi::c_int;

use brmble_engine::codec::{Encoder, EncoderConfig, MAX_PACKET_BYTES};
use opusic_sys as opus;

mod common;

use common::speech;

/// The encoder of `AudioInput`.
struct Mumble {
    state: *mut opus::OpusEncoder,
    reset: bool,
}

impl Mumble {
    /// The constructor of `AudioInput`, with "low delay" allowed as by default.
    fn new(bitrate: i32) -> Self {
        let application = if bitrate >= 64_000 {
            opus::OPUS_APPLICATION_RESTRICTED_LOWDELAY
        } else if bitrate >= 32_000 {
            opus::OPUS_APPLICATION_AUDIO
        } else {
            opus::OPUS_APPLICATION_VOIP
        };
        // SAFETY: libopus accepts null for the error; the assertion covers failure. The request
        // takes one integer.
        let state = unsafe {
            let state = opus::opus_encoder_create(48_000, 1, application, std::ptr::null_mut());
            assert!(!state.is_null());
            opus::opus_encoder_ctl(state, opus::OPUS_SET_VBR_REQUEST, 0 as c_int);
            state
        };
        Self { state, reset: true }
    }

    /// `encodeOpusFrame`.
    fn encode(&mut self, bitrate: i32, pcm: &[i16]) -> Vec<u8> {
        let mut buffer = [0; 960];
        // SAFETY: the state is valid, the requests take no argument and one integer, and the
        // lengths are those of the slices.
        let len = unsafe {
            if std::mem::take(&mut self.reset) {
                opus::opus_encoder_ctl(self.state, opus::OPUS_RESET_STATE);
            }
            opus::opus_encoder_ctl(self.state, opus::OPUS_SET_BITRATE_REQUEST, bitrate);
            opus::opus_encode(
                self.state,
                pcm.as_ptr(),
                pcm.len() as c_int,
                buffer.as_mut_ptr(),
                buffer.len() as i32,
            )
        };
        buffer[..usize::try_from(len).unwrap()].to_vec()
    }
}

impl Drop for Mumble {
    fn drop(&mut self) {
        // SAFETY: the state is valid and not used again.
        unsafe { opus::opus_encoder_destroy(self.state) }
    }
}

/// Speech as floats, with parts beyond full scale, and what `AudioInput::addMic` makes of it.
fn input(seconds: f32) -> (Vec<f32>, Vec<i16>) {
    let pcm: Vec<f32> = speech(seconds).iter().map(|s| s * 2.5).collect();
    let rounded = pcm
        .iter()
        .map(|s| (s * 32_768.0).clamp(-32_768.0, 32_767.0) as i16)
        .collect();
    (pcm, rounded)
}

/// Every position of Mumble's slider, 8 to 192 kb/s in steps of 1 kb/s, and the most that Opus
/// allows. The durations are separate tests, so that they run at the same time.
fn compare(frames: usize) {
    let (pcm, rounded) = input(1.2);
    let samples = frames * 480;
    let mut compared = 0;
    for bitrate in (8_000..=192_000).step_by(1_000).chain([510_000]) {
        let mut mumble = Mumble::new(bitrate);
        let mut encoder = Encoder::new(EncoderConfig::mumble(bitrate as u32)).unwrap();
        let mut buffer = [0; MAX_PACKET_BYTES];
        let inputs = pcm.chunks_exact(samples).zip(rounded.chunks_exact(samples));
        for (i, (pcm, rounded)) in inputs.enumerate() {
            let packet = encoder.encode(pcm, &mut buffer).unwrap();
            let expected = mumble.encode(bitrate, rounded);
            assert_eq!(packet, expected, "{bitrate} b/s, packet {i}");
            compared += 1;
        }
    }
    println!("{compared} packets of {} ms are equal", frames * 10);
}

#[test]
fn packets_of_10_ms_equal_those_of_mumble() {
    compare(1);
}

#[test]
fn packets_of_20_ms_equal_those_of_mumble() {
    compare(2);
}

#[test]
fn packets_of_40_ms_equal_those_of_mumble() {
    compare(4);
}

#[test]
fn packets_of_60_ms_equal_those_of_mumble() {
    compare(6);
}

/// A new limit of the server changes the bitrate of a running encoder, but not its application. And
/// every talk spurt starts with a reset.
#[test]
fn packets_stay_equal_after_a_change_and_a_reset() {
    let (pcm, rounded) = input(1.5);
    for (start, changes) in [
        (72_000, [40_000, 24_000]),
        (40_000, [16_000, 72_000]),
        (24_000, [64_000, 40_000]),
    ] {
        let mut mumble = Mumble::new(start);
        let mut config = EncoderConfig::mumble(start as u32);
        let mut encoder = Encoder::new(config).unwrap();
        let mut buffer = [0; MAX_PACKET_BYTES];
        let mut bitrate = start;
        for (i, (pcm, rounded)) in pcm
            .as_chunks::<480>()
            .0
            .iter()
            .zip(rounded.as_chunks::<480>().0)
            .enumerate()
        {
            match i {
                40 => bitrate = changes[0],
                80 => bitrate = changes[1],
                60 | 120 => {
                    mumble.reset = true;
                    encoder.reset().unwrap();
                }
                _ => {}
            }
            config.bitrate = bitrate as u32;
            encoder.configure(config).unwrap();
            let packet = encoder.encode(pcm, &mut buffer).unwrap();
            assert_eq!(packet, mumble.encode(bitrate, rounded), "packet {i}");
        }
    }
}

/// Shows that the comparison would notice a different setting.
#[test]
fn full_resolution_gives_other_packets() {
    let (pcm, _) = input(0.3);
    for bitrate in [24_000, 40_000, 72_000] {
        let mumble = common::encode(EncoderConfig::mumble(bitrate), &pcm, 480);
        let new = common::encode(EncoderConfig::new(bitrate), &pcm, 480);
        assert_ne!(mumble, new);
    }
}
