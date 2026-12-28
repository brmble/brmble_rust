//! The model of Mumble's microphone has two preprocessors: one as in Mumble, and one without its volume
//! control. What the second shows has to be what the first does to the noise. Whether the first is really what
//! Mumble does is checked against recordings of the client, see the README.

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod common;

use brmble_engine::codec::FRAME_SAMPLES;
use brmble_testkit::suppression::clicks::Dice;
use brmble_testkit::suppression::mumble::{Frame, Microphone, Noise};

const ALL: [Noise; 4] = [Noise::Off, Noise::Speex, Noise::Rnnoise, Noise::Both];

fn frames(noise: Noise, sound: &[f32]) -> Vec<Frame> {
    let mut microphone = Microphone::new(noise);
    let frames = sound.as_chunks::<FRAME_SAMPLES>().0.iter();
    frames.map(|frame| microphone.frame(frame)).collect()
}

/// In dB of full scale.
fn level(sound: &[i16]) -> f32 {
    let power = sound.iter().map(|s| (f32::from(*s) / 32_768.0).powi(2));
    10.0 * (power.sum::<f32>() / sound.len() as f32).max(1e-12).log10()
}

/// The volume control does nothing in the first 20 frames. After that it also goes up in noise, because Speex takes
/// that for a voice until it knows it.
#[test]
fn before_the_volume_changes_both_are_the_same() {
    let mut dice = Dice::new(3);
    let noise: Vec<f32> = (0..240_000).map(|_| dice.between(-0.003, 0.003)).collect();
    let before = level(&[(0.003 * 32_768.0 / 3.0f32.sqrt()) as i16]);
    for kind in ALL {
        let found = frames(kind, &noise);
        let start = &found[..20];
        assert!(
            start.iter().all(|f| f.gain == 0 && f.sent == f.flat),
            "{kind:?}"
        );
        assert!(found[20..].iter().any(|f| f.sent != f.flat), "{kind:?}");
        let after: Vec<i16> = found[300..].iter().flat_map(|frame| frame.flat).collect();
        let less = before - level(&after);
        match kind {
            Noise::Off => assert!(less.abs() < 0.5, "{less}"),
            _ => assert!(less > 15.0, "{kind:?} {less}"),
        }
    }
}

#[test]
fn without_suppression_only_the_time_changes() {
    let speech = common::speech(3.0);
    let found = frames(Noise::Off, &speech);
    let flat = found.iter().flat_map(|frame| frame.flat);
    let late = flat.skip(Microphone::delay(Noise::Off));
    for (n, (after, before)) in late.zip(&speech).enumerate() {
        assert!((f32::from(after) - before * 32_768.0).abs() < 2.0, "{n}");
    }
}

/// Its gain for a frame is that before it or that after it, or between them.
#[test]
fn the_volume_control_is_only_a_factor() {
    let speech: Vec<f32> = common::speech(12.0).iter().map(|s| s * 0.1).collect();
    for kind in ALL {
        let found = frames(kind, &speech);
        let most = found.iter().map(|frame| frame.gain).max();
        assert!(
            most > Some(5),
            "{kind:?}: the volume goes up by {most:?} dB"
        );
        let mut compared = 0;
        for (n, near) in found.windows(3).enumerate() {
            let [_, frame, next] = near else { continue };
            // Mumble makes a frame softer if its highest sample would be above 28,000.
            let loud = near
                .iter()
                .flat_map(|f| f.sent)
                .any(|s| s.unsigned_abs() > 20_000);
            if loud || level(&frame.flat) < -60.0 {
                continue;
            }
            let louder = level(&frame.sent) - level(&frame.flat);
            let gains = [frame.gain, next.gain].map(|gain| gain as f32);
            let range = gains[0].min(gains[1]) - 1.0..gains[0].max(gains[1]) + 1.0;
            assert!(
                range.contains(&louder),
                "{kind:?}, frame {n}: {louder} {range:?}"
            );
            compared += 1;
        }
        assert!(compared > 300, "{kind:?}: only {compared} frames");
    }
}
