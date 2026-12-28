//! The measure for noise suppression has to refuse what is bad, and to accept what is good.
//!
//! On synthetic speech, so it says nothing about the candidates. For that there is
//! `examples/suppression.rs`.

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod common;

use std::ops::Range;

use brmble_testkit::suppression::clicks::Dice;
use brmble_testkit::suppression::measure::{Found, Hears, Trial, Verdict, Way};
use brmble_testkit::suppression::mumble::Noise;
use brmble_testkit::suppression::{EMPTY_FRAMES, Kind, part_of_a_mix};
use sonora::config::NoiseSuppressionLevel;

const RNNOISE: Kind = Kind::Rnnoise { floor: None };
const WEBRTC: Kind = Kind::WebRtc {
    level: NoiseSuppressionLevel::Moderate,
};

/// 24 sentences, so 8 clicks far from speech and 4 pairs in words.
fn trial() -> Trial {
    trial_with(|_| {})
}

/// The same, after `change` on the speech of each sentence.
fn trial_with(change: impl Fn(&mut [f32])) -> Trial {
    let speech = common::speech(30.0);
    let sentences: Vec<Vec<f32>> = (0..24)
        .map(|n| {
            // Each begins and ends with another sound.
            let from = 480 * (13 * n + 1);
            let mut sentence = vec![0.0; 9600];
            sentence.extend(&speech[from..from + 48_000]);
            change(&mut sentence[9600..]);
            sentence.extend([0.0; 9600]);
            sentence
        })
        .collect();
    Trial::new(&sentences, 1).expect("there is speech in all of them")
}

fn judge(kind: Kind) -> Found {
    trial().judge(Way {
        kind,
        hears: Hears::Everything,
    })
}

#[test]
fn a_suppressor_that_does_nothing_keeps_speech_and_takes_out_no_click() {
    let found = judge(Kind::Nothing);
    let verdict = Verdict::of([&found]);
    assert!(verdict.keeps_speech(), "{verdict:?}");
    assert_eq!(verdict.takes_out_clicks(), Some(false), "{verdict:?}");
    assert_eq!(verdict.gone, (0, 8));
    assert!(found.clicks.iter().all(|click| click.weaker.abs() < 0.1));
    assert!(found.voice.abs() < 0.01 && found.treble.abs() < 0.01);
}

#[test]
fn a_suppressor_that_mutes_everything_takes_out_clicks_and_keeps_no_speech() {
    let verdict = Verdict::of([&judge(Kind::Mute)]);
    assert!(!verdict.keeps_speech(), "{verdict:?}");
    assert_eq!(verdict.takes_out_clicks(), Some(true), "{verdict:?}");
    let (cut, all) = verdict.starts[0];
    assert_eq!((cut, all), (24, 24));
}

/// Not only the two extremes: what fades in slowly cuts starts, and what ducks speech because of a click
/// hurts it, although both leave the rest alone.
#[test]
fn smaller_faults_are_found_as_well() {
    let trial = trial();
    let sentences = trial.speech().1;
    let slow = trial.judge_with(Hears::Everything, |sound| {
        let mut sound = sound.to_vec();
        for part in &sentences {
            sound[part.start..part.start + 1920].fill(0.0);
        }
        sound
    });
    let verdict = Verdict::of([&slow]);
    assert!(verdict.starts[0].0 > 12, "{verdict:?}");
    assert_eq!(verdict.ends[0].0, 0, "{verdict:?}");
    assert!(!verdict.keeps_speech());

    let plain = trial.judge(Way {
        kind: Kind::Nothing,
        hears: Hears::Everything,
    });
    let ducks = trial.judge_with(Hears::Everything, |sound| {
        // It hears a click by comparing with the sound without one, and only knows the quiet room.
        let mut out = sound.to_vec();
        let differs = |n: usize| (sound[n] - plain.room[n]).abs() > 1e-4;
        if (0..sound.len()).filter(|n| differs(*n)).count() > sound.len() / 10 {
            return out;
        }
        let mut quiet = 0;
        for (n, sample) in out.iter_mut().enumerate() {
            quiet = if differs(n) {
                4800
            } else {
                quiet - quiet.min(1)
            };
            if quiet > 0 {
                *sample *= 0.1;
            }
        }
        out
    });
    let verdict = Verdict::of([&ducks]);
    assert!(verdict.hurt.0 >= 3, "{verdict:?}");
    assert_eq!(verdict.starts[0].0, 0, "{verdict:?}");
}

/// The noise that stays may not hide speech that is gone. The first 60 ms are 7 dB below the voice here,
/// so 8 dB above the noise of -15 dB: if they go completely, the sound only gets some 9 dB weaker.
#[test]
fn soft_starts_that_are_gone_while_the_noise_stays_are_found() {
    const SOFT: usize = 2880;
    let level = |sound: &[f32]| {
        let sum: f32 = sound.iter().map(|sample| sample * sample).sum();
        (sum / sound.len() as f32).sqrt()
    };
    let trial = trial_with(|sentence| {
        let voice = level(sentence);
        for piece in sentence[..SOFT].as_chunks_mut::<240>().0 {
            let gain = 0.45 * voice / level(piece);
            piece.iter_mut().for_each(|sample| *sample *= gain);
        }
    });
    let (speech, sentences) = trial.speech();
    let found = trial.judge_with(Hears::Everything, |sound| {
        // The speech can be upside down.
        let alike: f32 = sound.iter().zip(speech).map(|(a, b)| a * b).sum();
        let mut out = sound.to_vec();
        for part in &sentences {
            for at in part.start..part.start + SOFT {
                out[at] -= speech[at] * alike.signum();
            }
        }
        out
    });
    let verdict = Verdict::of([&found]);
    assert_eq!(verdict.starts[..2], [(24, 24); 2], "{verdict:?}");
    assert_eq!(verdict.ends[..2], [(0, 24); 2], "{verdict:?}");
}

/// Otherwise nothing could pass, and a refusal would say nothing.
#[test]
fn a_perfect_suppressor_passes() {
    let trial = trial();
    let plain = trial.judge(Way {
        kind: Kind::Nothing,
        hears: Hears::Everything,
    });
    let perfect = trial.judge_with(Hears::Everything, |sound| {
        // It knows the sound without clicks, and that is the quiet room.
        let close = |(now, plain): (&f32, &f32)| (now - plain).abs() < 0.2;
        let same = sound.iter().zip(&plain.room).all(close);
        if same {
            plain.room.clone()
        } else {
            sound.to_vec()
        }
    });
    let verdict = Verdict::of([&perfect]);
    assert!(verdict.keeps_speech(), "{verdict:?}");
    assert_eq!(verdict.takes_out_clicks(), Some(true), "{verdict:?}");
}

/// With a wrong delay every start would count as cut, or none.
#[test]
fn the_delays_are_right() {
    let speech = common::speech(4.0);
    // Without the low tones: the filter against rumble in `nnnoiseless` shifts those by a sample.
    let steps = |sound: &[f32], n: usize| f64::from(sound[n] - sound[n - 1]);
    let mumble = [Noise::Off, Noise::Speex, Noise::Rnnoise, Noise::Both];
    let mumble = mumble.map(|noise| (Kind::Mumble { noise }, true));
    let others = [(RNNOISE, true), (WEBRTC, false)];
    for (kind, exact) in others.into_iter().chain(mumble) {
        let out = kind.run(&speech);
        let fits = |shift: isize| {
            let pair = |n: usize| (steps(&speech, n), steps(&out, n.strict_add_signed(shift)));
            let pairs = (96_000..180_000).map(pair);
            let sums = pairs.fold((0.0f64, 0.0f64, 0.0f64), |sums, (a, b)| {
                (sums.0 + a * b, sums.1 + a * a, sums.2 + b * b)
            });
            sums.0 / (sums.1 * sums.2).sqrt()
        };
        let best = (-600..=600).max_by(|a, b| fits(*a).total_cmp(&fits(*b)));
        let best = best.expect("there are shifts");
        // The filters of WebRTC shift each frequency by another time.
        let limit = if exact { 0 } else { 48 };
        assert!(best.abs() <= limit, "{} is off by {best}", kind.name());
    }
}

/// This is why a suppressor may only hear what may leave: what it hears just before the gate opens comes
/// out after it. Behind the gate there is nothing of it.
#[test]
fn nothing_from_before_the_gate_comes_out_behind_it() {
    let speech = common::speech(4.0);
    let open = 96_000..144_000;
    let mut other = speech.clone();
    for sample in &mut other[..open.start] {
        *sample = -*sample;
    }
    let differs = |a: &[f32], b: &[f32]| {
        let both = a[open.clone()].iter().zip(&b[open.clone()]);
        both.filter(|(a, b)| a != b).count()
    };
    assert!(differs(&RNNOISE.run(&speech), &RNNOISE.run(&other)) > 100);
    let gated = |sound: &[f32]| RNNOISE.run_behind_the_gate(sound, std::slice::from_ref(&open));
    assert_eq!(differs(&gated(&speech), &gated(&other)), 0);
    assert!(
        gated(&speech)[open.end..]
            .iter()
            .all(|sample| *sample == 0.0)
    );
}

/// Also not from one opening to the next, except for what the network learnt.
#[test]
fn the_empty_frames_push_out_everything_from_the_opening_before() {
    let speech = common::speech(4.0);
    let mut sound = speech[..96_000].to_vec();
    sound.extend([0.0; 48_000]);
    let out = RNNOISE.run_behind_the_gate(&sound, &[0..96_000, 96_000..144_000]);
    // The sound is silent after the first opening, and the first opening ended in the middle of a word.
    assert!(out[..96_000].iter().any(|sample| sample.abs() > 0.01));
    // Its filter against rumble rings on for a while, below the steps of 16-bit samples (-90 dB).
    assert!(out[96_000..].iter().all(|sample| sample.abs() < 1e-5));
    assert_eq!(EMPTY_FRAMES, 4);
}

/// The engine has the same suppressor, and says when each packet was recorded. With a key it only sends what is
/// under that key, and there the first word is filtered as if it had always been open.
#[test]
fn the_engine_does_the_same_as_rnnoise() {
    let mut noise = Dice::new(21);
    let voice = |n: usize| (n % 96_000 > 30_000) as u8 as f32 * (n as f32 * 0.02).sin();
    let sound = (0..240_000).map(|n| 0.2 * voice(n) + noise.between(-0.02, 0.02));
    let sound: Vec<f32> = sound.collect();
    let expected = RNNOISE.run(&sound);
    let off = |got: &[f32], part: Range<usize>| {
        let pairs = got[part.clone()].iter().zip(&expected[part]);
        pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
    };
    let all = off(&Kind::Engine.run(&sound), 48_000..230_000);
    assert!(all < 1e-4, "{all}");
    let open = 125_100..200_000;
    let part = Kind::Engine.run_behind_the_gate(&sound, std::slice::from_ref(&open));
    // The last window of the filter can still sound in the frame in which the key goes up.
    let outside = part[..open.start].iter().chain(&part[open.end + 480..]);
    assert!(outside.into_iter().all(|sample| *sample == 0.0));
    let within = off(&part, open.start + 2000..open.end - 1000);
    assert!(within < 1e-4, "{within}");

    // The measure that takes the two parts of the suppressor apart does what the engine does.
    let everything = 0..sound.len();
    for (open, engine) in [(open, part), (everything, Kind::Engine.run(&sound))] {
        let apart = part_of_a_mix(&sound, &sound, Some(std::slice::from_ref(&open)));
        let judged = open.start..open.end - 1000;
        assert!(apart[judged.clone()] == engine[judged], "{open:?}");
    }
}
