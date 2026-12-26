//! Packets from someone who does not mean well.

use std::sync::OnceLock;

use brmble_engine::codec::{
    Application, Concealment, Decoder, EncoderConfig, Error, FRAME_SAMPLES, MAX_PACKET_SAMPLES,
    Packet,
};
use proptest::collection::vec;
use proptest::prelude::*;

mod common;

use common::{decode, encode, snr, speech};

/// Real packets of every coder and duration, with and without FEC and DRED.
fn real_packets() -> &'static [Vec<u8>] {
    static PACKETS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    PACKETS.get_or_init(|| {
        use Application::{Audio, LowDelay, Voip};
        let pcm = speech(1.2);
        let streams = [
            (Voip, 12_000, 1, false, 0),
            (Voip, 24_000, 6, true, 0),
            (Voip, 40_000, 4, true, 0),
            (Audio, 40_000, 1, true, 0),
            (Audio, 40_000, 2, true, 50),
            (LowDelay, 96_000, 1, false, 0),
            (LowDelay, 64_000, 4, false, 30),
        ];
        let streams = streams.map(|(application, bitrate, frames, fec, dred_frames)| {
            let config = EncoderConfig {
                application,
                fec,
                expected_loss: 10,
                dred_frames,
                ..EncoderConfig::new(bitrate)
            };
            encode(config, &pcm, frames * FRAME_SAMPLES)
        });
        streams.concat()
    })
}

/// Random bytes, or a real packet with some bytes changed and perhaps cut off.
fn packet() -> impl Strategy<Value = Vec<u8>> {
    let random = vec(any::<u8>(), 0..300);
    let index = any::<prop::sample::Index>;
    let changes = vec((index(), any::<u8>()), 0..6);
    let broken = (index(), changes, prop::option::of(index())).prop_map(|(which, changes, cut)| {
        let mut packet = which.get(real_packets()).clone();
        for (at, byte) in changes {
            *at.get_mut(&mut packet) = byte;
        }
        if let Some(cut) = cut {
            packet.truncate(cut.index(packet.len()));
        }
        packet
    });
    prop_oneof![1 => random, 3 => broken]
}

proptest! {
    /// One decoder gets a series, because damage in its state would show in later calls.
    #[test]
    fn broken_packets_do_no_harm(series in vec((packet(), 0..4), 1..40)) {
        let mut decoder = Decoder::new().unwrap();
        // The part behind the output must stay untouched.
        let mut out = vec![0.0; MAX_PACKET_SAMPLES + 1];
        for (packet, way) in &series {
            out.fill(9.0);
            let samples = match Packet::parse(packet) {
                Ok(packet) => {
                    prop_assert!(packet.samples().is_multiple_of(FRAME_SAMPLES));
                    prop_assert!((1..=MAX_PACKET_SAMPLES).contains(&packet.samples()));
                    let restored = decoder.fec_samples(&packet);
                    prop_assert!(restored <= packet.samples());
                    if *way == 0 && restored > 0 {
                        prop_assert_eq!(decoder.decode_fec(&packet, &mut out), Ok(restored));
                        restored
                    } else {
                        prop_assert_eq!(decoder.decode(&packet, &mut out), Ok(packet.samples()));
                        packet.samples()
                    }
                }
                Err(error) => {
                    prop_assert_eq!(error, Error::InvalidPacket);
                    let how = [Concealment::Plain, Concealment::Deep][usize::from(*way == 0)];
                    decoder.conceal(how, &mut out[..960]).unwrap();
                    960
                }
            };
            prop_assert!(out[..samples].iter().all(|sample| sample.abs() <= 4.0));
            prop_assert!(out[samples..].iter().all(|&sample| sample == 9.0));
        }
    }
}

#[test]
fn malformed_packets_are_refused() {
    let real = &real_packets()[0];
    let cases: [(&str, &[u8]); 9] = [
        ("empty", &[]),
        ("2.5 ms", &[0x80, 1, 2, 3]),
        ("5 ms", &[0x88, 1, 2, 3]),
        (
            "two frames of unequal size in an even number of bytes",
            &[0x09, 1, 2, 3],
        ),
        ("no length of the first frame", &[0x0a]),
        ("first frame longer than the packet", &[0x0a, 200, 1]),
        ("no number of frames", &[0x0b]),
        ("zero frames", &[0x0b, 0]),
        ("three frames of 60 ms", &[0x1b, 3, 1, 1, 1]),
    ];
    for (what, packet) in cases {
        let result = Packet::parse(packet);
        assert_eq!(result.err(), Some(Error::InvalidPacket), "{what}");
    }
    let too_long = vec![real[0]; 1_277];
    assert_eq!(Packet::parse(&too_long).err(), Some(Error::InvalidPacket));
    assert!(Packet::parse(real).is_ok());
}

/// Four frames of 2.5 ms are 10 ms, so official Mumble plays them.
#[test]
fn short_frames_that_add_up_are_accepted() {
    let packet = Packet::parse(&[0x83, 4, 1, 1, 1, 1]).unwrap();
    assert_eq!(packet.samples(), 480);
    let mut out = [0.0; MAX_PACKET_SAMPLES];
    let mut decoder = Decoder::new().unwrap();
    assert_eq!(decoder.decode(&packet, &mut out), Ok(480));
}

/// A packet of only its first byte, or with empty frames, means silence or loss to libopus.
#[test]
fn empty_frames_give_audio_of_the_right_length() {
    for first in 0..=255u8 {
        for packet in [vec![first], vec![first, 0x02], vec![first, 0x01, 0]] {
            let Ok(packet) = Packet::parse(&packet) else {
                continue;
            };
            let mut decoder = Decoder::new().unwrap();
            let mut out = [0.0; MAX_PACKET_SAMPLES];
            assert_eq!(decoder.decode(&packet, &mut out), Ok(packet.samples()));
            assert!(out.iter().all(|sample| sample.abs() <= 4.0));
        }
    }
}

/// Official Mumble plays stereo, so clients and bots may send it.
#[test]
fn stereo_becomes_mono() {
    use opusic_sys as opus;
    let mono = speech(1.0);
    let stereo: Vec<f32> = mono.iter().flat_map(|&s| [s, s]).collect();
    let mut packets = Vec::new();
    // SAFETY: the state is used while it exists; 480 samples of two channels are in each chunk, and
    // libopus writes at most the given number of bytes.
    unsafe {
        let application = opus::OPUS_APPLICATION_RESTRICTED_LOWDELAY;
        let state = opus::opus_encoder_create(48_000, 2, application, std::ptr::null_mut());
        assert!(!state.is_null());
        opus::opus_encoder_ctl(state, opus::OPUS_SET_BITRATE_REQUEST, 128_000);
        for frame in stereo.as_chunks::<960>().0 {
            let mut buffer = vec![0; 960];
            let len = opus::opus_encode_float(state, frame.as_ptr(), 480, buffer.as_mut_ptr(), 960);
            buffer.truncate(usize::try_from(len).unwrap());
            packets.push(buffer);
        }
        opus::opus_encoder_destroy(state);
    }
    assert!(packets.iter().any(|packet| packet[0] & 4 != 0));
    assert!(snr(&mono, &decode(&packets)[120..]) > 20.0);
}
