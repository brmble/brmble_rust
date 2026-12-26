//! Encoder and decoder together, on a network without loss.

use brmble_engine::codec::{
    Application, Concealment, Decoder, Encoder, EncoderConfig, Error, FRAME_SAMPLES,
    MAX_PACKET_BYTES, MAX_PACKET_SAMPLES, Packet,
};

mod common;

use common::{DURATIONS, decode, edge, encode, look_ahead, snr, speech, vowel};

/// The lowest acceptable level of the signal above its error, in dB. It is a few dB below what
/// libopus 1.6.1 reaches. The speech coder keeps the sound but not the waveform, and VOIP mode
/// filters the input, so the values below 32 kb/s say little.
fn lowest_snr(bitrate: u32) -> f32 {
    match bitrate {
        96_000.. => 27.0,
        64_000.. => 23.0,
        48_000.. => 21.0,
        32_000.. => 14.0,
        16_000.. => 5.0,
        _ => 1.0,
    }
}

fn round_trip(bitrates: &[u32]) {
    let pcm = speech(1.2);
    for &bitrate in bitrates {
        for config in [EncoderConfig::mumble(bitrate), EncoderConfig::new(bitrate)] {
            let snr = DURATIONS.map(|frames| {
                let samples = frames * FRAME_SAMPLES;
                let packets = encode(config, &pcm, samples);
                let bytes = (bitrate as usize * frames / 800).min(MAX_PACKET_BYTES);
                for packet in &packets {
                    assert_eq!(Packet::parse(packet).unwrap().samples(), samples);
                    assert!(packet.len().abs_diff(bytes) <= 1, "{} bytes", packet.len());
                }
                let output = decode(&packets);
                assert_eq!(output.len(), packets.len() * samples);
                snr(&pcm, &output[look_ahead(config)..])
            });
            println!("{bitrate} b/s, {:?}: {snr:.1?} dB", config.application);
            assert!(snr.iter().all(|&snr| snr > lowest_snr(bitrate)));
        }
    }
}

#[test]
fn round_trip_at_low_bitrates() {
    round_trip(&[8_000, 16_000, 24_000, 32_000, 40_000]);
}

#[test]
fn round_trip_at_middle_bitrates() {
    round_trip(&[48_000, 56_000, 64_000, 72_000, 96_000]);
}

#[test]
fn round_trip_at_high_bitrates() {
    round_trip(&[128_000, 192_000, 256_000, 510_000]);
}

/// How far `output` lags behind `input` in samples, by the highest correlation.
fn delay(input: &[f32], output: &[f32]) -> usize {
    let correlation = |lag: usize| -> f32 {
        let pairs = input.iter().zip(&output[lag..]);
        pairs.map(|(a, b)| a * b).sum()
    };
    let lags = 0..500;
    lags.max_by(|&a, &b| correlation(a).total_cmp(&correlation(b)))
        .unwrap()
}

#[test]
fn delay_is_the_look_ahead() {
    let pcm = speech(0.36);
    // The filters of the speech coder and of VOIP mode shift the peak by a fraction of a period.
    for (application, expected, tolerance) in [
        (Application::Voip, 312, 10),
        (Application::Audio, 312, 4),
        (Application::LowDelay, 120, 0),
    ] {
        for bitrate in [16_000, 40_000, 96_000] {
            let config = EncoderConfig {
                application,
                ..EncoderConfig::new(bitrate)
            };
            assert_eq!(look_ahead(config), expected);
            let delays = DURATIONS.map(|frames| {
                let output = decode(&encode(config, &pcm, frames * FRAME_SAMPLES));
                delay(&pcm[..output.len() - 500], &output)
            });
            println!("{application:?} at {bitrate} b/s: {delays:?} samples");
            assert!(delays.iter().all(|d| d.abs_diff(expected) <= tolerance));
        }
    }
}

/// Encodes a held vowel, changes the settings in the middle and returns the worst edge there,
/// compared with the worst one elsewhere.
fn edge_at_change(before: (EncoderConfig, usize), after: (EncoderConfig, usize)) -> f32 {
    let change = 120 * FRAME_SAMPLES;
    let pcm = vowel(2.4);
    let mut encoder = Encoder::new(before.0).unwrap();
    let mut buffer = [0; MAX_PACKET_BYTES];
    let mut packets = Vec::new();
    let (start, rest) = pcm.split_at(change);
    for frame in start.chunks_exact(before.1 * FRAME_SAMPLES) {
        packets.push(encoder.encode(frame, &mut buffer).unwrap().to_vec());
    }
    encoder.configure(after.0).unwrap();
    for frame in rest.chunks_exact(after.1 * FRAME_SAMPLES) {
        packets.push(encoder.encode(frame, &mut buffer).unwrap().to_vec());
    }
    let output = decode(&packets);
    let usual = edge(&output, 9_600..change - 960).max(edge(&output, change + 9_600..output.len()));
    edge(&output, change - 480..change + 2_880) / usual
}

#[test]
fn settings_change_without_a_click() {
    let base = EncoderConfig::new(40_000);
    let voip = EncoderConfig {
        application: Application::Voip,
        ..base
    };
    let bitrate = |bitrate| EncoderConfig { bitrate, ..base };
    let protected = |config| EncoderConfig {
        fec: true,
        expected_loss: 10,
        ..config
    };
    let dred = EncoderConfig {
        dred_frames: 50,
        expected_loss: 10,
        ..base
    };
    let vbr = EncoderConfig { vbr: true, ..base };
    let simple = EncoderConfig {
        complexity: 0,
        ..base
    };
    let low_delay = EncoderConfig::new(72_000);
    for (what, a, b) in [
        ("bitrate 40 and 24", (base, 1), (bitrate(24_000), 1)),
        (
            "bitrate 56 and 8",
            (bitrate(56_000), 1),
            (bitrate(8_000), 1),
        ),
        (
            "bitrate 72 and 96",
            (low_delay, 1),
            (
                EncoderConfig {
                    bitrate: 96_000,
                    ..low_delay
                },
                1,
            ),
        ),
        ("VBR", (base, 1), (vbr, 1)),
        ("complexity", (base, 1), (simple, 1)),
        ("FEC", (base, 1), (protected(base), 1)),
        ("FEC, VOIP", (voip, 1), (protected(voip), 1)),
        ("DRED", (base, 1), (dred, 1)),
        ("10 and 20 ms", (base, 1), (base, 2)),
        ("10 and 60 ms", (protected(voip), 1), (protected(voip), 6)),
        ("10 and 20 ms, low delay", (low_delay, 1), (low_delay, 2)),
    ] {
        let edges = [edge_at_change(a, b), edge_at_change(b, a)];
        println!("{what}: {edges:.2?} times the usual edge");
        assert!(edges.iter().all(|&edge| edge < 1.5), "{what}");
    }
}

/// The documentation says so; if a later libopus does better, the text can go.
#[test]
fn application_change_does_click() {
    let audio = EncoderConfig::new(40_000);
    let low_delay = EncoderConfig {
        application: Application::LowDelay,
        ..audio
    };
    let edges = [
        edge_at_change((audio, 1), (low_delay, 1)),
        edge_at_change((low_delay, 1), (audio, 1)),
    ];
    println!("{edges:.2?} times the usual edge");
    assert!(edges.iter().all(|&edge| edge > 3.0));
}

/// DRED included, because the reset of libopus switches it off.
#[test]
fn reset_gives_a_fresh_start_with_the_same_settings() {
    let pcm = speech(0.6);
    for config in [
        EncoderConfig::mumble(40_000),
        EncoderConfig::mumble(72_000),
        EncoderConfig {
            fec: true,
            expected_loss: 10,
            dred_frames: 20,
            ..EncoderConfig::new(48_000)
        },
    ] {
        let fresh = encode(config, &pcm, 480);
        let mut encoder = Encoder::new(config).unwrap();
        let mut decoder = Decoder::new().unwrap();
        let mut buffer = [0; MAX_PACKET_BYTES];
        let mut out = [0.0; MAX_PACKET_SAMPLES];
        for _ in 0..2 {
            let mut output = Vec::new();
            for (frame, expected) in pcm.as_chunks::<480>().0.iter().zip(&fresh) {
                let packet = encoder.encode(frame, &mut buffer).unwrap();
                assert_eq!(packet, expected);
                let packet = Packet::parse(packet).unwrap();
                let samples = decoder.decode(&packet, &mut out).unwrap();
                output.extend_from_slice(&out[..samples]);
            }
            assert_eq!(output, decode(&fresh));
            encoder.reset().unwrap();
            assert_eq!(*encoder.config(), config);
            decoder.conceal(Concealment::Deep, &mut out[..480]).unwrap();
            decoder.reset().unwrap();
        }
    }
}

/// Changing `application` and creating an encoder with it are the same thing.
#[test]
fn new_application_equals_a_new_encoder() {
    let pcm = speech(0.3);
    let (from, to) = (EncoderConfig::new(40_000), EncoderConfig::new(72_000));
    let mut encoder = Encoder::new(from).unwrap();
    let mut buffer = [0; MAX_PACKET_BYTES];
    encoder.encode(&pcm[..480], &mut buffer).unwrap();
    encoder.configure(to).unwrap();
    assert_eq!(encoder.look_ahead(), 120);
    for (frame, expected) in pcm.as_chunks::<480>().0.iter().zip(encode(to, &pcm, 480)) {
        assert_eq!(encoder.encode(frame, &mut buffer).unwrap(), expected);
    }
}

/// Halfway through the stream, encoder and decoder go to another thread.
#[test]
fn same_input_gives_the_same_output_on_any_thread() {
    let pcm = speech(1.0);
    let config = EncoderConfig {
        fec: true,
        expected_loss: 10,
        ..EncoderConfig::new(40_000)
    };
    let run = |mut encoder: Encoder, mut decoder: Decoder, pcm: &[f32], offset: usize| {
        let mut buffer = [0; MAX_PACKET_BYTES];
        let mut out = [0.0; MAX_PACKET_SAMPLES];
        let mut result = Vec::new();
        for (i, frame) in pcm.as_chunks::<480>().0.iter().enumerate() {
            let packet = encoder.encode(frame, &mut buffer).unwrap();
            match (i + offset) % 10 {
                7 => decoder.conceal(Concealment::Plain, &mut out[..480]),
                8 => decoder.conceal(Concealment::Deep, &mut out[..480]),
                _ => decoder
                    .decode(&Packet::parse(packet).unwrap(), &mut out)
                    .map(|_| ()),
            }
            .unwrap();
            result.push((packet.to_vec(), out[..480].to_vec()));
        }
        (encoder, decoder, result)
    };
    let new = || (Encoder::new(config).unwrap(), Decoder::new().unwrap());

    let (encoder, decoder) = new();
    let whole = run(encoder, decoder, &pcm, 0).2;

    let (first, second) = pcm.split_at(50 * 480);
    let (encoder, decoder) = new();
    let (encoder, decoder, mut parts) = run(encoder, decoder, first, 0);
    let rest = std::thread::scope(|scope| {
        let moved = scope.spawn(move || run(encoder, decoder, second, 50).2);
        moved.join().unwrap()
    });
    parts.extend(rest);
    assert_eq!(parts, whole);
}

#[test]
fn wrong_use_is_refused() {
    let good = EncoderConfig::new(40_000);
    for bad in [
        EncoderConfig {
            bitrate: 7_999,
            ..good
        },
        EncoderConfig {
            bitrate: 510_001,
            ..good
        },
        EncoderConfig {
            bitrate: u32::MAX,
            ..good
        },
        EncoderConfig {
            complexity: 11,
            ..good
        },
        EncoderConfig {
            expected_loss: 101,
            ..good
        },
        EncoderConfig {
            dred_frames: 105,
            ..good
        },
    ] {
        assert_eq!(Encoder::new(bad).err(), Some(Error::InvalidConfig));
        let mut encoder = Encoder::new(good).unwrap();
        assert_eq!(encoder.configure(bad), Err(Error::InvalidConfig));
        assert_eq!(*encoder.config(), good);
    }

    let mut encoder = Encoder::new(good).unwrap();
    let mut buffer = [0; MAX_PACKET_BYTES];
    let pcm = [0.0; 9_600];
    for samples in [0, 1, 240, 479, 481, 1_440, 2_400, 3_360, 5_760, 9_600] {
        let result = encoder.encode(&pcm[..samples], &mut buffer);
        assert_eq!(result, Err(Error::InvalidLength), "{samples}");
    }

    let mut decoder = Decoder::new().unwrap();
    let mut out = [0.0; 9_600];
    let packet = encoder.encode(&pcm[..960], &mut buffer).unwrap();
    let packet = Packet::parse(packet).unwrap();
    let too_small = decoder.decode(&packet, &mut out[..959]);
    assert_eq!(too_small, Err(Error::InvalidLength));
    assert_eq!(decoder.decode_fec(&packet, &mut out), Err(Error::NoFec));
    for samples in [0, 1, 120, 479, 481, 6_240] {
        let result = decoder.conceal(Concealment::Plain, &mut out[..samples]);
        assert_eq!(result, Err(Error::InvalidLength), "{samples}");
    }
}

/// A broken effect or driver before the encoder must not reach the listeners for longer than it
/// lasts.
#[test]
fn encoder_survives_samples_that_are_no_numbers() {
    let pcm = speech(0.5);
    for config in [EncoderConfig::new(40_000), EncoderConfig::mumble(72_000)] {
        let mut encoder = Encoder::new(config).unwrap();
        let mut decoder = Decoder::new().unwrap();
        let mut buffer = [0; MAX_PACKET_BYTES];
        let mut out = [0.0; MAX_PACKET_SAMPLES];
        for bad in [f32::NAN, f32::INFINITY, f32::MAX, 1e10] {
            encoder.encode(&[bad; 480], &mut buffer).unwrap();
            let mut output = Vec::new();
            for frame in pcm.as_chunks::<480>().0 {
                let packet = encoder.encode(frame, &mut buffer).unwrap();
                let packet = Packet::parse(packet).unwrap();
                decoder.decode(&packet, &mut out).unwrap();
                output.extend_from_slice(&out[..480]);
            }
            let settled = 9_600;
            let snr = snr(
                &pcm[settled..pcm.len() - 480],
                &output[settled + encoder.look_ahead()..],
            );
            println!("after {bad}: {snr:.1} dB");
            assert!(snr > 12.0);
        }
    }
}
