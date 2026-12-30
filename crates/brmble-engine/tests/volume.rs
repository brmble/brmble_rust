//! The automatic volume. That nothing of what may not leave changes it is tested in `permission.rs`, and that
//! it does not allocate in `no_alloc.rs`. How it does with real voices, beside Mumble, is measured by the
//! test kit. The speech here is made, so the limits are wide.

use std::time::Duration;

use brmble_engine::capture::*;
use brmble_engine::codec::FRAME_SAMPLES;

mod common;

use common::{Noise, speech, vowel};

/// The highest sample that may leave: -1 dB of full scale.
const TOP: f32 = 0.8911;
/// So much further than the sound itself a sample may be from the one before it: a twentieth of the highest.
const STEP: f32 = 0.05;
/// The fastest change of the gain, in dB per frame.
const FASTEST: f32 = 0.6;
const SECOND: usize = 48_000;

fn config(transmit: Transmit) -> CaptureConfig {
    CaptureConfig {
        transmit,
        automatic_volume: true,
        ..CaptureConfig::default()
    }
}

struct Sent {
    sequence: u64,
    recorded: Duration,
    last: bool,
    sound: Vec<f32>,
}

struct Run {
    sent: Vec<Sent>,
    /// The gain after each block, in dB.
    gains: Vec<f32>,
}

impl Run {
    /// All sound, one packet after the other. With [`Transmit::Continuous`] it lines up with what went in.
    fn sound(&self) -> Vec<f32> {
        let sent = self.sent.iter();
        sent.flat_map(|packet| packet.sound.iter().copied())
            .collect()
    }
}

/// Gives it blocks of 10 ms. `before` can change something before each of them.
fn run(config: CaptureConfig, sound: &[f32], mut before: impl FnMut(usize, &mut Capture)) -> Run {
    let mut capture = Capture::new(config).unwrap();
    let (mut sent, mut gains) = (Vec::new(), Vec::new());
    for (n, samples) in sound.as_chunks::<FRAME_SAMPLES>().0.iter().enumerate() {
        before(n, &mut capture);
        let time = Duration::from_millis(10 * n as u64);
        let input = Input {
            samples,
            time,
            arrived: time + Duration::from_millis(10),
            lost: 0,
            first: n == 0,
        };
        capture.push(&input, &mut |packet| {
            sent.push(Sent {
                sequence: packet.sequence,
                recorded: packet.recorded,
                last: packet.last,
                sound: packet.sound.to_vec(),
            });
        });
        capture.all_left_but(0);
        gains.push(capture.gain());
    }
    assert_eq!(capture.counters().failed, 0);
    Run { sent, gains }
}

fn factor(level: f32) -> f32 {
    10f32.powf(level / 20.0)
}

/// In dB of full scale.
fn level(sound: &[f32]) -> f32 {
    let power = sound.iter().map(|s| s * s).sum::<f32>() / sound.len() as f32;
    10.0 * (power + 1e-12).log10()
}

/// Made speech in a quiet room. The level is the mean power of all of it.
fn voice(seconds: f32, loud: f32) -> Vec<f32> {
    let mut sound = speech(seconds);
    let change = factor(loud - level(&sound));
    let mut noise = Noise::new(4);
    for sample in &mut sound {
        *sample = *sample * change + factor(loud - 45.0) * noise.next();
    }
    sound
}

/// A fan: noise that is strongest at the bottom.
fn fan(seconds: f32, loud: f32) -> Vec<f32> {
    let (mut noise, mut low) = (Noise::new(9), 0.0);
    let one = |_| {
        low += (noise.next() - low) * 0.06;
        low
    };
    let mut sound: Vec<f32> = (0..(seconds * SECOND as f32) as usize).map(one).collect();
    let change = factor(loud - level(&sound));
    sound.iter_mut().for_each(|sample| *sample *= change);
    sound
}

/// How much louder each frame came out, in dB. Nothing for frames that are too soft to say it.
fn changes(before: &[f32], after: &[f32]) -> Vec<Option<f32>> {
    let frames = before.as_chunks::<FRAME_SAMPLES>().0.iter();
    let pairs = frames.zip(after.as_chunks::<FRAME_SAMPLES>().0);
    let levels = pairs.map(|(one, two)| (level(one), level(two)));
    levels
        .map(|(one, two)| (one > -75.0).then_some(two - one))
        .collect()
}

fn largest_step(changes: &[Option<f32>]) -> f32 {
    let pairs = changes
        .windows(2)
        .filter_map(|pair| Some(pair[1]? - pair[0]?));
    pairs.fold(0.0, |most, step| most.max(step.abs()))
}

fn highest(sound: &[f32]) -> f32 {
    sound
        .iter()
        .fold(0.0, |most, sample| most.max(sample.abs()))
}

#[test]
fn it_is_off_unless_somebody_asks_for_it() {
    assert!(!CaptureConfig::default().automatic_volume);
    let sound = voice(3.0, -40.0);
    let mut settings = config(Transmit::Continuous);
    settings.automatic_volume = false;
    let run = run(settings, &sound, |_, _| ());
    assert!(run.gains.iter().all(|gain| *gain == 0.0));
    // But for the first 2.5 ms, which rise from silence.
    assert_eq!(run.sound()[120..], sound[120..]);
}

#[test]
fn soft_and_loud_talkers_come_out_equally_loud() {
    for noise_suppression in [false, true] {
        let outcome = [-45.0, -30.0, -14.0].map(|loud| {
            let mut settings = config(Transmit::Continuous);
            settings.noise_suppression = noise_suppression;
            let sound = run(settings, &voice(25.0, loud), |_, _| ()).sound();
            assert!(highest(&sound) <= TOP);
            level(&sound[15 * SECOND..])
        });
        let most = outcome.iter().copied().fold(f32::MIN, f32::max);
        let least = outcome.iter().copied().fold(f32::MAX, f32::min);
        assert!(most - least < 1.0, "{noise_suppression}: {outcome:?}");
    }
}

/// The gain is steady while somebody speaks on, it never jumps, and it does not bring the pauses closer to the
/// voice. The first Brmble gave every 10 ms a gain of their own, which made voices choppy, and nothing noticed
/// that (brmble/brmble#457).
#[test]
fn a_steady_talker_gets_a_steady_gain() {
    let sound = voice(25.0, -36.0);
    let good = run(config(Transmit::Continuous), &sound, |_, _| ());
    let all = is_steady(&sound, &good.sound());
    assert_eq!(all, [true; 3]);
    let late = &good.gains[1500..];
    let most = late.iter().copied().fold(f32::MIN, f32::max);
    let least = late.iter().copied().fold(f32::MAX, f32::min);
    assert!(most - least < 1.5, "{least} to {most}");
}

#[cfg(feature = "faults")]
#[test]
fn a_gain_of_its_own_for_every_frame_is_noticed() {
    let sound = voice(25.0, -36.0);
    let mut settings = config(Transmit::Continuous);
    settings.faults.gain_per_frame = true;
    let bad = run(settings, &sound, |_, _| ());
    assert_eq!(is_steady(&sound, &bad.sound()), [false; 3]);
}

/// Whether the gain moves slowly, whether it stays where it is after 15 s, and whether the pauses keep their
/// distance to the voice.
fn is_steady(before: &[f32], after: &[f32]) -> [bool; 3] {
    let changes = changes(before, after);
    // A frame says it a bit differently from the gain itself, which goes up within the frame.
    let slow = largest_step(&changes[1..]) < FASTEST + 0.3;
    let mut late: Vec<f32> = changes[1500..].iter().copied().flatten().collect();
    late.sort_by(f32::total_cmp);
    let part = |part: usize| late[late.len() * part / 100];
    let steady = part(98) - part(2) < 2.0;
    let distance = |sound: &[f32]| {
        let frames = sound[15 * SECOND..].as_chunks::<FRAME_SAMPLES>().0;
        let mut levels: Vec<f32> = frames.iter().map(|frame| level(frame)).collect();
        levels.sort_by(f32::total_cmp);
        levels[levels.len() * 9 / 10] - levels[levels.len() / 20]
    };
    let keeps = distance(before) - distance(after) < 1.0;
    println!(
        "step {}, moves {}, distance {} to {}",
        largest_step(&changes[1..]),
        part(98) - part(2),
        distance(before),
        distance(after)
    );
    [slow, steady, keeps]
}

/// The same packets leave at the same moments, whether it is on or not.
#[test]
fn it_opens_and_closes_nothing() {
    let mut sound = vec![0.0; SECOND];
    for loud in [-50.0, -20.0, -35.0] {
        sound.extend(voice(3.0, loud));
        sound.extend(fan(1.5, loud - 40.0));
    }
    for transmit in [Transmit::VoiceActivation, Transmit::Continuous] {
        let when = |automatic_volume| {
            let settings = CaptureConfig {
                automatic_volume,
                ..config(transmit)
            };
            let sent = run(settings, &sound, |_, _| ()).sent.into_iter();
            sent.map(|packet| (packet.sequence, packet.recorded, packet.last))
                .collect::<Vec<_>>()
        };
        assert_eq!(when(true), when(false));
    }
}

#[test]
fn what_is_no_voice_does_not_change_it() {
    let mut knock = vec![0.0; 4 * SECOND];
    let mut noise = Noise::new(2);
    for (n, sample) in knock[2 * SECOND..][..SECOND / 8].iter_mut().enumerate() {
        *sample = 0.05 * noise.next() * (-(n as f32) / 2000.0).exp();
    }
    let mut starts = vec![0.0; SECOND];
    starts.extend(fan(8.0, -45.0));
    let mut hum = vowel(6.0);
    let change = factor(-45.0 - level(&hum));
    hum.iter_mut().for_each(|sample| *sample *= change);
    for (what, sound) in [
        ("a fan", fan(8.0, -45.0)),
        ("a fan that starts", starts),
        ("a knock", knock),
        ("a held tone", hum),
        ("silence", vec![0.0; 4 * SECOND]),
    ] {
        let run = run(config(Transmit::Continuous), &sound, |_, _| ());
        assert_eq!(run.gains.last(), Some(&0.0), "{what}");
    }
}

/// A click of so many ms with its peak at about `loud`.
fn click(sound: &mut [f32], length: usize, loud: f32) {
    let mut noise = Noise::new(7);
    let length = length * SECOND / 1000;
    for (n, sample) in sound[..length].iter_mut().enumerate() {
        *sample += factor(loud) * noise.next() * (-3.0 * n as f32 / length as f32).exp();
    }
}

/// Some microphones, or the programs behind them, close between sounds and then give nothing at all, or next to
/// nothing. After that every sound stands out, also the click of the talk key.
#[test]
fn a_microphone_that_is_silent_between_sounds_is_no_problem() {
    let all = [0.0, factor(-134.0)].map(|rest| [25, 60, 125].map(|length| (rest, length)));
    for (rest, length) in all.into_iter().flatten() {
        let mut noise = Noise::new(3);
        let mut silence = |seconds: f32| -> Vec<f32> {
            let samples = 0..(seconds * SECOND as f32) as usize;
            samples.map(|_| rest * noise.next()).collect()
        };
        // Somebody tries the key and says nothing.
        let mut clicks = Vec::new();
        for _ in 0..15 {
            clicks.extend(silence(0.5));
            let at = clicks.len();
            clicks.extend(silence(0.5));
            click(&mut clicks[at..], length, -25.0);
        }
        let tried = run(config(Transmit::Continuous), &clicks, |_, _| ());
        assert_eq!(tried.gains.last(), Some(&0.0), "{rest} {length}");

        // The same voice with silence around each sentence and a click before it.
        let mut sentences = Vec::new();
        for _ in 0..8 {
            let at = sentences.len();
            sentences.extend(silence(0.4));
            click(&mut sentences[at..], length, -42.0);
            sentences.extend(voice(2.0, -34.0));
            sentences.extend(silence(1.0));
        }
        let gated = run(config(Transmit::Continuous), &sentences, |_, _| ());
        let whole = run(config(Transmit::Continuous), &voice(25.0, -34.0), |_, _| ());
        let (gated, whole) = (&gated.gains[1000..], whole.gains[2499]);
        assert!(gated.iter().all(|gain| (gain - whole).abs() < 1.5));
    }
}

/// Somebody is louder, or softer, from one moment to the next. Returns after how many frames the gain stays
/// `near` what it has at the end, in dB.
fn time_to_follow(from: f32, to: f32, near: f32) -> usize {
    let mut sound = voice(12.0, from);
    let start = sound.len() / FRAME_SAMPLES;
    sound.extend(voice(15.0, to));
    let run = run(config(Transmit::Continuous), &sound, |_, _| ());
    assert!(highest(&run.sound()) <= TOP);
    let after = &run.gains[start..];
    let end = after[after.len() - 1];
    assert!((end - run.gains[start - 1]).abs() > 10.0);
    let away = after.iter().rposition(|gain| (gain - end).abs() > near);
    away.map_or(0, |away| away + 1)
}

#[test]
fn it_follows_somebody_who_becomes_louder_or_softer() {
    // Down in about a second.
    let louder = time_to_follow(-38.0, -24.0, 3.0);
    assert!(louder <= 120, "{louder}");
    // Up later: somebody who pauses for a breath is not softer.
    let softer = time_to_follow(-24.0, -38.0, 1.0);
    assert!(softer <= 450, "{softer}");
    println!("louder {louder}, softer {softer} frames");
}

/// A shout goes down, and what is said after it is as loud as what was said before it.
#[test]
fn after_a_shout_all_is_as_before() {
    let mut sound = voice(12.0, -34.0);
    let shout = sound.len() / FRAME_SAMPLES;
    sound.extend(voice(1.5, -14.0));
    let after = sound.len() / FRAME_SAMPLES;
    sound.extend(voice(4.0, -34.0));
    let run = run(config(Transmit::Continuous), &sound, |_, _| ());
    assert!(highest(&run.sound()) <= TOP);
    let before = run.gains[shout - 1];
    assert!(run.gains[after - 1] < before - 8.0, "{before}");
    let back = &run.gains[after + 120..];
    assert!(back.iter().all(|gain| (gain - before).abs() < 2.0));
}

/// Somebody is excited for eleven seconds of speech and calms down. The level from before is still known then.
#[test]
fn after_a_long_loud_part_all_is_as_before() {
    let mut sound = voice(12.0, -38.0);
    let loud = sound.len() / FRAME_SAMPLES;
    sound.extend(voice(11.0, -21.0));
    let after = sound.len() / FRAME_SAMPLES;
    sound.extend(voice(6.0, -38.0));
    let run = run(config(Transmit::Continuous), &sound, |_, _| ());
    let before = run.gains[loud - 1];
    assert!(run.gains[after - 1] < before - 12.0, "{before}");
    let back = &run.gains[after + 300..];
    assert!(back.iter().all(|gain| (gain - before).abs() < 3.0));
}

/// Somebody became softer and then says something softer still. That is no sign that the loud voice is back.
#[test]
fn a_quiet_phrase_does_not_bring_an_old_level_back() {
    let mut sound = voice(12.0, -24.0);
    sound.extend(voice(4.0, -38.0));
    let phrase = sound.len() / FRAME_SAMPLES;
    sound.extend(voice(0.8, -46.0));
    sound.extend(voice(3.0, -38.0));
    let run = run(config(Transmit::Continuous), &sound, |_, _| ());
    let before = run.gains[phrase - 1];
    assert!(before - run.gains[1199] > 10.0);
    let mut after = run.gains[phrase..].iter();
    assert!(after.all(|gain| *gain > before - 2.0));
}

/// Somebody else in the room is speech too. While that is much softer than the one at the microphone, it is not
/// raised to the same level, also not when the two take turns.
#[test]
fn somebody_further_away_is_not_made_as_loud() {
    let mut sound = voice(8.0, -30.0);
    let start = sound.len() / FRAME_SAMPLES;
    for _ in 0..4 {
        sound.extend(voice(3.0, -52.0));
        sound.extend(voice(3.0, -30.0));
    }
    let run = run(config(Transmit::Continuous), &sound, |_, _| ());
    let before = run.gains[start - 1];
    let mut after = run.gains[start..].iter();
    assert!(before > 8.0 && after.all(|gain| (gain - before).abs() < 2.0));
}

/// Nothing is learned while nothing leaves, and the value stays.
#[test]
fn mute_leaves_it_where_it_is() {
    let sound = voice(20.0, -38.0);
    let run = run(config(Transmit::Continuous), &sound, |n, capture| match n {
        800 => capture.mute(&mut |_| ()),
        1400 => capture.unmute(Duration::from_secs(14)),
        _ => {}
    });
    assert!(run.gains[799] > 10.0);
    assert!(
        run.gains[800..1400]
            .iter()
            .all(|gain| *gain == run.gains[799])
    );
    assert!((run.gains[1500] - run.gains[799]).abs() < 1.0);
}

/// On and off count at once and without a click, and when it is off every sample is as it came in.
#[test]
fn it_can_be_switched_in_the_middle_of_a_word() {
    let mut sound = vowel(1.0);
    sound.iter_mut().for_each(|sample| *sample *= 0.05);
    let speech = voice(12.0, -38.0);
    let sound = [speech, sound.repeat(3)].concat();
    let run = run(config(Transmit::Continuous), &sound, |n, capture| {
        if n == 1230 {
            capture.set_automatic_volume(false);
        }
    });
    assert!(run.gains[1229] > 10.0);
    let changes = changes(&sound, &run.sound());
    assert!(largest_step(&changes[1229..]) < FASTEST + 0.1);
    let off = run.gains.iter().skip(1230).position(|gain| *gain == 0.0);
    let off = 1230 + off.unwrap();
    assert!(off < 1230 + 60, "{off}");
    let from = (off + 1) * FRAME_SAMPLES;
    assert_eq!(run.sound()[from..], sound[from..]);
}

/// The packet before a peak has left, so a peak that comes early in the next one leaves no time to turn down. That
/// may bend the peak, but it may make no step at the edge: that is a click.
#[test]
fn a_peak_makes_no_jump_wherever_it_is_in_a_packet() {
    for frames_per_packet in [1, 2, 6] {
        let before = voice(9.0, -38.0);
        let start = before.len();
        // Long enough for the guard to come back, and a whole number of packets.
        let length = 72 * FRAME_SAMPLES;
        let mut sound = before;
        for place in (0..frames_per_packet * FRAME_SAMPLES).step_by(12 * frames_per_packet) {
            // From a level that just needs no guard it rises to five times that in 40 samples, so in 0.8 ms.
            let bump = (0..length).map(|n| {
                let away = n as f32 - (48 * FRAME_SAMPLES + place) as f32;
                let near = (1.0 - away.abs() / 40.0).max(0.0);
                0.07 + 0.28 * near * near * (3.0 - 2.0 * near)
            });
            sound.extend(bump);
        }
        let mut settings = config(Transmit::Continuous);
        settings.format.frames_per_packet = frames_per_packet as u32;
        let run = run(settings, &sound, |_, _| ());
        let after = run.sound();
        let gain = factor(run.gains[start / FRAME_SAMPLES]);
        assert!(gain * 0.35 > 2.0 * TOP, "{gain}: there is nothing to guard");
        assert!(highest(&after[start..]) < TOP);
        // Only a peak in the first 2 ms of a packet may get a flat top: later there is time enough.
        let is_flat = |part: &[f32]| part.iter().all(|sample| *sample > 0.8909);
        let packets = after[start..].chunks(frames_per_packet * FRAME_SAMPLES);
        let flat = packets.filter_map(|packet| packet.windows(5).position(is_flat));
        let latest = flat.max();
        println!("{frames_per_packet} frames: flat at {latest:?} at the latest");
        assert!(latest.is_none_or(|place| place < 96), "{latest:?}");

        // How far the sound itself goes from one sample to the next, and how much further it went.
        let steps = |sound: &[f32]| -> Vec<f32> {
            let pairs = sound[start..].windows(2);
            pairs.map(|pair| (pair[1] - pair[0]).abs()).collect()
        };
        let pairs = steps(&sound).into_iter().zip(steps(&after)).enumerate();
        let further = pairs.map(|(n, (own, sent))| (sent - own * gain, n));
        let (most, place) = further.max_by(|one, two| one.0.total_cmp(&two.0)).unwrap();
        println!(
            "{frames_per_packet} frames: at most {most} further, at {}",
            place % 2880
        );
        assert!(
            most < STEP,
            "{frames_per_packet} frames: {most} at {}",
            place % 2880
        );
    }
}

/// It keeps everything below -1 dB, but a sound at full scale has to get there without a step.
#[test]
fn switching_it_on_makes_no_step_in_a_sound_at_full_scale() {
    // Its highest and lowest samples are at the edges of the packets.
    let one = |n: usize| 0.999 * (std::f32::consts::TAU * n as f32 / 960.0).cos();
    let sound: Vec<f32> = (0..2 * SECOND).map(one).collect();
    for on in [50, 51] {
        let mut settings = config(Transmit::Continuous);
        settings.automatic_volume = false;
        let run = run(settings, &sound, |n, capture| {
            if n == on {
                capture.set_automatic_volume(true);
            }
        });
        let after = run.sound();
        let on = on * FRAME_SAMPLES;
        // Every utterance begins with a short fade.
        assert_eq!(after[FRAME_SAMPLES..on], sound[FRAME_SAMPLES..on]);
        let largest = |sound: &[f32]| {
            let pairs = sound[FRAME_SAMPLES..].windows(2);
            let steps = pairs.map(|pair| (pair[1] - pair[0]).abs());
            steps.fold(0f32, f32::max)
        };
        let (own, sent) = (largest(&sound), largest(&after));
        assert!(sent < own + 0.005, "{sent} instead of {own}");
        assert!(highest(&after[on + FRAME_SAMPLES..]) < TOP);
    }
}

/// Also while a sound at full scale goes on. The guard has work until the gain is at 0, and none after that.
#[test]
fn when_it_is_off_a_sound_at_full_scale_stays_as_it_is() {
    let loud = vowel(1.0);
    let change = 0.999 / highest(&loud);
    let loud: Vec<f32> = loud.iter().map(|sample| sample * change).collect();
    let sound = [voice(9.0, -38.0), loud.repeat(3)].concat();
    let off = 910;
    let with = run(config(Transmit::Continuous), &sound, |n, capture| {
        if n == off {
            capture.set_automatic_volume(false);
        }
    });
    assert!(with.gains[off - 1] > 10.0);
    let mut never = config(Transmit::Continuous);
    never.automatic_volume = false;
    let without = run(never, &sound, |_, _| ());
    // Half a second for the gain, and as long for the guard.
    let from = (off + 100) * FRAME_SAMPLES;
    assert!(highest(&sound[from..]) > TOP);
    assert_eq!(with.sound()[from..], without.sound()[from..]);
}

#[test]
fn another_microphone_starts_at_nothing() {
    let sound = voice(8.0, -38.0);
    let mut capture = Capture::new(config(Transmit::Continuous)).unwrap();
    let push = |capture: &mut Capture, n: usize, first: bool| {
        let time = Duration::from_millis(10 * n as u64);
        let input = Input {
            samples: &sound[n % 800 * FRAME_SAMPLES..][..FRAME_SAMPLES],
            time,
            arrived: time + Duration::from_millis(10),
            lost: 0,
            first,
        };
        capture.push(&input, &mut |_| ());
    };
    for n in 0..800 {
        push(&mut capture, n, n == 0);
    }
    assert!(capture.gain() > 10.0);
    push(&mut capture, 800, true);
    assert_eq!(capture.gain(), 0.0);
}
