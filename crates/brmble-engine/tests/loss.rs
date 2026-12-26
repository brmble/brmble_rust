//! What the decoder makes of missing packets.

use brmble_engine::codec::{
    Application, Concealment, Decoder, EncoderConfig, Error, MAX_PACKET_SAMPLES, Packet,
};

mod common;

use common::{band_distance, coder, decode, edge, encode, snr, speech, vowel};

/// How a test fills a gap.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fill {
    Plain,
    Deep,
    /// The last packet of the gap from the next one if that has a copy, the rest with plain
    /// concealment. libopus makes no copy of silence.
    Fec,
    /// Silence and an untouched decoder, as a yardstick for a gap that nobody hides.
    Hole,
}

/// Decodes with gaps of `gap` packets after every `good` packets. Returns the audio and the ranges
/// of the gaps in it.
fn with_gaps(
    packets: &[Vec<u8>],
    good: usize,
    gap: usize,
    fill: impl Fn(usize) -> Fill,
) -> (Vec<f32>, Vec<std::ops::Range<usize>>) {
    let mut decoder = Decoder::new().unwrap();
    let mut out = [0.0; MAX_PACKET_SAMPLES];
    let samples = Packet::parse(&packets[0]).unwrap().samples();
    let (mut pcm, mut gaps) = (Vec::new(), Vec::new());
    for run in packets.chunks_exact(good + gap) {
        for packet in &run[..good] {
            let packet = Packet::parse(packet).unwrap();
            decoder.decode(&packet, &mut out).unwrap();
            pcm.extend_from_slice(&out[..samples]);
        }
        // The packet after the gap comes from the next run; the last gap has none.
        let next = packets.get(pcm.len() / samples + gap);
        gaps.push(pcm.len()..pcm.len() + gap * samples);
        for i in 0..gap {
            let part = &mut out[..samples];
            match fill(i) {
                Fill::Plain => decoder.conceal(Concealment::Plain, part).unwrap(),
                Fill::Deep => decoder.conceal(Concealment::Deep, part).unwrap(),
                Fill::Hole => part.fill(0.0),
                Fill::Fec => {
                    let next = next.filter(|_| i + 1 == gap);
                    let next = next.map(|next| Packet::parse(next).unwrap());
                    match next.filter(|next| decoder.fec_samples(next) == samples) {
                        Some(next) => assert_eq!(decoder.decode_fec(&next, part), Ok(samples)),
                        None => decoder.conceal(Concealment::Plain, part).unwrap(),
                    }
                }
            }
            pcm.extend_from_slice(part);
        }
    }
    (pcm, gaps)
}

fn protected(bitrate: u32) -> EncoderConfig {
    EncoderConfig {
        application: Application::Voip,
        fec: true,
        expected_loss: 10,
        ..EncoderConfig::new(bitrate)
    }
}

/// Both measures compare the last packet of each gap with the same audio without loss: the level of
/// the audio above the difference (more is better), and the difference in spectrum (less is better).
#[test]
fn fec_restores_more_than_concealment() {
    let pcm = speech(6.0);
    for bitrate in [40_000, 64_000] {
        for (samples, gap) in [(480, 1), (960, 1), (480, 3), (960, 3)] {
            let packets = encode(protected(bitrate), &pcm, samples);
            let clean = decode(&packets);
            let [plain, deep, fec] = [Fill::Plain, Fill::Deep, Fill::Fec].map(|fill| {
                let (output, gaps) = with_gaps(&packets, 7, gap, |_| fill);
                let (mut expected, mut actual) = (Vec::new(), Vec::new());
                // The last gap has no next packet.
                for range in &gaps[..gaps.len() - 1] {
                    let last = range.end - samples..range.end;
                    expected.extend_from_slice(&clean[last.clone()]);
                    actual.extend_from_slice(&output[last]);
                }
                (snr(&expected, &actual), band_distance(&expected, &actual))
            });
            println!(
                "{bitrate} b/s, {} ms packets, {gap} lost (level, spectrum in dB): \
                 plain {plain:.1?}, deep {deep:.1?}, FEC {fec:.1?}",
                samples / 48
            );
            // After a longer gap the restored waveform has another phase, so only the spectrum counts.
            if gap == 1 {
                assert!(fec.0 > plain.0.max(deep.0) + 6.0);
                assert!(fec.1 < plain.1.min(deep.1));
            } else {
                assert!(fec.1 < plain.1 - 1.5 && fec.1 < deep.1);
            }
        }
    }
}

#[test]
fn fec_is_refused_where_there_is_none() {
    let pcm = speech(0.5);
    let mut out = [0.0; MAX_PACKET_SAMPLES];

    // Not asked for, and impossible with low delay.
    let low_delay = EncoderConfig {
        application: Application::LowDelay,
        ..protected(72_000)
    };
    let celt = encode(low_delay, &pcm, 480);
    for packets in [&encode(EncoderConfig::mumble(24_000), &pcm, 480), &celt] {
        for packet in packets {
            let packet = Packet::parse(packet).unwrap();
            let mut decoder = Decoder::new().unwrap();
            assert_eq!(decoder.fec_samples(&packet), 0);
            assert_eq!(decoder.decode_fec(&packet, &mut out), Err(Error::NoFec));
        }
    }

    // The flag is there, but libopus conceals without telling when the first frame has one byte.
    let packet = Packet::parse(&[0x00, 0x40]).unwrap();
    let mut decoder = Decoder::new().unwrap();
    assert_eq!(decoder.fec_samples(&packet), 0);
    assert_eq!(decoder.decode_fec(&packet, &mut out), Err(Error::NoFec));
    let packet = Packet::parse(&[0x00, 0x40, 0x00]).unwrap();
    assert_eq!(decoder.fec_samples(&packet), 480);

    // It also does so after a packet of the low-delay coder.
    let speech_coder = encode(protected(40_000), &pcm, 480);
    let next = Packet::parse(&speech_coder[20]).unwrap();
    let mut decoder = Decoder::new().unwrap();
    assert_eq!(decoder.fec_samples(&next), 480);
    let packet = Packet::parse(&celt[18]).unwrap();
    decoder.decode(&packet, &mut out).unwrap();
    assert_eq!(decoder.fec_samples(&next), 0);
}

/// A packet of 40 ms consists of two frames of 20 ms here, and the copy covers the second one.
#[test]
fn fec_restores_only_the_end_of_a_long_packet() {
    let packets = encode(protected(40_000), &speech(6.0), 1920);
    let clean = decode(&packets);
    let [plain, fec] = [false, true].map(|use_fec| {
        let mut decoder = Decoder::new().unwrap();
        let mut out = [0.0; MAX_PACKET_SAMPLES];
        let (mut expected, mut actual) = (Vec::new(), Vec::new());
        for (i, packet) in packets.iter().enumerate() {
            let next = packets.get(i + 1).map(|next| Packet::parse(next).unwrap());
            let Some(next) = next.filter(|next| i % 4 == 3 && decoder.fec_samples(next) > 0) else {
                let packet = Packet::parse(packet).unwrap();
                decoder.decode(&packet, &mut out).unwrap();
                continue;
            };
            assert_eq!(decoder.fec_samples(&next), 960);
            let (start, end) = out[..1920].split_at_mut(960);
            decoder.conceal(Concealment::Plain, start).unwrap();
            if use_fec {
                assert_eq!(decoder.decode_fec(&next, end), Ok(960));
            } else {
                decoder.conceal(Concealment::Plain, end).unwrap();
            }
            expected.extend_from_slice(&clean[i * 1920 + 960..][..960]);
            actual.extend_from_slice(end);
        }
        (snr(&expected, &actual), band_distance(&expected, &actual))
    });
    println!("second half (level, spectrum in dB): plain {plain:.1?}, FEC {fec:.1?}");
    assert!(fec.0 > plain.0 + 2.0 && fec.1 < plain.1 - 1.0);
}

/// Measured on a held vowel, which has no edges of its own. A hole shows what a real click is.
#[test]
fn concealment_has_no_edges() {
    use Fill::{Deep, Fec, Hole, Plain};
    let pcm = vowel(4.0);
    let speech_coder = protected(40_000);
    let low_delay = EncoderConfig::new(72_000);
    for (config, name) in [(speech_coder, "hybrid"), (low_delay, "CELT")] {
        for samples in [480, 960] {
            let packets = encode(config, &pcm, samples);
            assert!(packets.iter().all(|packet| coder(packet) == name));
            let clean = decode(&packets);
            let usual = edge(&clean, 4_800..clean.len());
            type Pattern = (&'static str, usize, fn(usize) -> Fill);
            let patterns: [Pattern; 8] = [
                ("hole", 1, |_| Hole),
                ("plain", 1, |_| Plain),
                ("deep", 1, |_| Deep),
                ("FEC", 1, |_| Fec),
                ("plain, 12 packets", 12, |_| Plain),
                ("deep, 12 packets", 12, |_| Deep),
                ("plain and deep in turn", 4, |i| [Plain, Deep][i % 2]),
                ("deep and plain in turn", 4, |i| [Deep, Plain][i % 2]),
            ];
            for (what, gap, fill) in patterns {
                if name == "CELT" && what == "FEC" {
                    continue;
                }
                let (output, gaps) = with_gaps(&packets, 20, gap, fill);
                let worst = |part: fn(&std::ops::Range<usize>) -> std::ops::Range<usize>| {
                    let ends = gaps.iter().filter(|gap| gap.end + 480 <= output.len());
                    let edges = ends.map(|gap| edge(&output, part(gap)));
                    edges.fold(0.0, f32::max) / usual
                };
                // The start, and everything up to the last sample of the gap.
                let inside = worst(|gap| gap.start - 24..gap.end);
                let end = worst(|gap| gap.end..gap.end + 480);
                println!(
                    "{name}, {} ms, {what}: {inside:.1} times the usual edge up to the end, \
                     {end:.1} at the end",
                    samples / 48
                );
                if fill(0) == Hole {
                    assert!(inside > 10.0 && end > 10.0);
                    continue;
                }
                assert!(inside < 2.0);
                // The speech coder of libopus does not blend the first packet after a gap with the
                // concealment. It is the same without deep PLC compiled in.
                assert!(end < if name == "CELT" { 2.0 } else { 8.0 });
            }
        }
    }
}

/// Deep concealment is really used, the choice counts per frame, and decoding does not depend on it.
#[test]
fn choice_of_concealment_counts_per_frame() {
    let pcm = speech(2.0);
    for config in [protected(40_000), EncoderConfig::new(72_000)] {
        for samples in [480, 960] {
            let packets = encode(config, &pcm, samples);
            let run = |fill: fn(usize) -> Fill| with_gaps(&packets, 20, 2, fill);
            let (plain, gaps) = run(|_| Fill::Plain);
            let (deep, _) = run(|_| Fill::Deep);
            let (mixed, _) = run(|i| [Fill::Plain, Fill::Deep][i]);
            let gap = gaps[1].clone();
            let (first, second) = (gap.start..gap.start + samples, gap.start + samples..gap.end);
            // Up to the first gap nothing differs.
            assert_eq!(plain[..gaps[0].start], deep[..gaps[0].start]);
            assert_ne!(plain[first.clone()], deep[first.clone()]);
            let first = gaps[0].start..gaps[0].start + samples;
            assert_eq!(plain[first.clone()], mixed[first]);
            assert_ne!(plain[second.clone()], mixed[second]);
        }
    }
}

/// Before the first packet there is nothing to continue.
#[test]
fn concealment_starts_as_silence() {
    for how in [Concealment::Plain, Concealment::Deep] {
        let mut decoder = Decoder::new().unwrap();
        let mut out = [1.0; 960];
        decoder.conceal(how, &mut out).unwrap();
        assert_eq!(out, [0.0; 960]);
    }
}

/// A talker who disappears becomes silent, whatever the length of the parts asked for. (A sound that
/// never changes would not: libopus takes it for background noise and keeps a part of it.)
#[test]
fn concealment_fades_out() {
    let level = |part: &[f32]| (part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32).sqrt();
    for config in [protected(40_000), EncoderConfig::new(72_000)] {
        let packets = encode(config, &speech(3.0)[..(2.6 * 48_000.0) as usize], 480);
        for how in [Concealment::Plain, Concealment::Deep] {
            for samples in [480, 960, 2_880, 5_760] {
                let mut decoder = Decoder::new().unwrap();
                let mut out = [0.0; MAX_PACKET_SAMPLES];
                for packet in &packets {
                    let packet = Packet::parse(packet).unwrap();
                    decoder.decode(&packet, &mut out).unwrap();
                }
                let speaking = level(&out[..480]);
                let mut tail = Vec::new();
                while tail.len() < 48_000 {
                    decoder.conceal(how, &mut out[..samples]).unwrap();
                    tail.extend_from_slice(&out[..samples]);
                }
                let after = |ms: usize| level(&tail[ms * 48..ms * 48 + 480]) / speaking;
                let levels = [0, 100, 300, 900].map(after);
                println!("{how:?} in parts of {} ms: {levels:.3?}", samples / 48);
                assert!(levels[0] > 0.5 && levels[2] < 0.05 && levels[3] < 0.005);
            }
        }
    }
}
