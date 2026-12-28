//! Noise suppression on the way from the microphone to the network. That nothing leaves with it that may not
//! is tested in `permission.rs`, and that it does not allocate in `no_alloc.rs`. Whether speech stays whole
//! is measured with real voices, by the example `suppression` of the test kit.

use std::time::Duration;

use brmble_engine::capture::*;
use brmble_engine::codec::FRAME_SAMPLES;
use brmble_engine::playout::{Budget, Playout, PlayoutConfig, Received};
use brmble_noise::DenoiseState;

mod common;

use common::{Noise, speech, vowel};

fn at(sample: usize) -> Duration {
    Duration::from_nanos(sample as u64 * 1_000_000_000 / 48_000)
}

struct Sent {
    sequence: u64,
    /// The first sample, as a place in the recording.
    from: usize,
    last: bool,
    sound: Vec<f32>,
}

fn config(transmit: Transmit) -> CaptureConfig {
    CaptureConfig {
        transmit,
        noise_suppression: true,
        ..CaptureConfig::default()
    }
}

/// Gives it blocks of 10 ms. `before` can change something before each of them.
fn run(config: CaptureConfig, sound: &[f32], before: impl FnMut(usize, &mut Capture)) -> Vec<Sent> {
    run_with_rest(config, sound, 0, before)
}

/// The first block is `rest` samples longer, so that so many always wait for the next frame.
fn run_with_rest(
    config: CaptureConfig,
    sound: &[f32],
    rest: usize,
    mut before: impl FnMut(usize, &mut Capture),
) -> Vec<Sent> {
    let mut capture = Capture::new(config).unwrap();
    let mut sent = Vec::new();
    let (first, others) = sound.split_at(FRAME_SAMPLES + rest);
    let blocks = [first].into_iter().chain(others.chunks(FRAME_SAMPLES));
    let mut from = 0;
    for (n, block) in blocks.enumerate() {
        before(n, &mut capture);
        let input = Input {
            samples: block,
            time: at(from),
            arrived: at(from + block.len()),
            lost: 0,
            first: n == 0,
        };
        capture.push(&input, &mut |packet| {
            sent.push(Sent {
                sequence: packet.sequence,
                from: (packet.recorded.as_secs_f64() * 48_000.0).round() as usize,
                last: packet.last,
                sound: packet.sound.to_vec(),
            });
        });
        from += block.len();
    }
    assert_eq!(capture.counters().failed, 0);
    sent
}

fn in_noise(seconds: f32, level: f32) -> Vec<f32> {
    let mut noise = Noise::new(8);
    let mut sound = vec![0.0; 48_000];
    sound.extend(speech(seconds));
    // Nothing at the start, so that it does not matter how the first sound rises.
    let there = sound.iter_mut().skip(4800);
    there.for_each(|s| *s += level * noise.next());
    sound
}

/// What RNNoise makes of all of it. Each frame comes out one later.
fn original(sound: &[f32]) -> Vec<f32> {
    let mut original = DenoiseState::new();
    let mut all = Vec::new();
    for frame in sound.as_chunks::<FRAME_SAMPLES>().0 {
        let frame: Vec<f32> = frame.iter().map(|sample| sample * 32_768.0).collect();
        let mut out = [0.0; FRAME_SAMPLES];
        original.process_frame(&mut out, &frame);
        all.extend(out.map(|sample| sample / 32_768.0));
    }
    all
}

fn power(sound: &[f32]) -> f32 {
    sound.iter().map(|sample| sample * sample).sum::<f32>() / sound.len() as f32
}

#[test]
fn it_is_rnnoise_when_everything_may_leave() {
    let sound = in_noise(3.0, 0.01);
    let sent = run(config(Transmit::Continuous), &sound, |_, _| ());
    let got: Vec<f32> = sent
        .iter()
        .flat_map(|packet| packet.sound.clone())
        .collect();
    assert_eq!(got, original(&sound));
}

/// White noise is the hardest: before the first word the network can take it for speech for many seconds.
#[test]
fn after_a_second_of_speech_steady_noise_is_softer() {
    for level in [0.03, 0.01, 0.003] {
        let mut noise = Noise::new(8);
        let mut sound = speech(1.0);
        sound.resize(3 * 48_000, 0.0);
        sound.iter_mut().for_each(|s| *s += level * noise.next());
        let heard = |suppresses: bool| {
            let mut config = config(Transmit::Continuous);
            config.noise_suppression = suppresses;
            let sent = run(config, &sound, |_, _| ());
            let all: Vec<f32> = sent.into_iter().flat_map(|packet| packet.sound).collect();
            10.0 * power(&all[72_000..120_000]).log10()
        };
        let (without, with) = (heard(false), heard(true));
        println!("{without} dBFS, and {with} dBFS with it");
        assert!(with < without - 20.0, "{without} dBFS, and {with} with it");
    }
}

/// A packet says when its sound was recorded. The suppression has the sound longer, and the time has to know.
#[test]
fn every_packet_keeps_its_time() {
    let sound = in_noise(3.0, 0.0005);
    let filtered = &original(&sound)[FRAME_SAMPLES..];
    for transmit in [
        Transmit::VoiceActivation,
        Transmit::PushToTalk,
        Transmit::Continuous,
    ] {
        for frames_per_packet in [1, 4] {
            let mut config = config(transmit);
            config.format.frames_per_packet = frames_per_packet;
            // In the middle of a frame.
            let press = |n: usize, capture: &mut Capture| {
                if n == 115 {
                    capture.press(at(55_000));
                }
            };
            let sent = run(config, &sound, press);
            let mut judged = 0;
            for packet in &sent {
                let end = packet.from + packet.sound.len();
                // Loud enough, and not while time is made up for: there the sound is from two moments.
                if end + 200 > filtered.len() || packet.from < 90_000 || power(&packet.sound) < 1e-4
                {
                    continue;
                }
                let off = |place: usize| -> f32 {
                    let there = &filtered[place..place + packet.sound.len()];
                    let pairs = there.iter().zip(&packet.sound);
                    pairs.map(|(a, b)| (a - b) * (a - b)).sum()
                };
                let places = end - packet.sound.len() - 200..packet.from + 200;
                let best = places.min_by(|a, b| off(*a).total_cmp(&off(*b))).unwrap();
                assert!(best == packet.from, "{transmit:?}: {best} {}", packet.from);
                judged += 1;
            }
            assert!(judged > 20, "{transmit:?}: {judged}");
            let ahead = |two: &[Sent]| two[1].sequence > two[0].sequence;
            assert!(sent.windows(2).all(ahead));
        }
    }
}

/// The filter still owes a part of a frame then. That is no delay to make up for.
#[test]
fn a_start_in_the_middle_of_a_frame_has_no_hole() {
    let mut noise = Noise::new(3);
    let sound: Vec<f32> = (0..24_000).map(|_| 0.1 * noise.next()).collect();
    for frames_per_packet in [1, 2, 4] {
        for place in 0..FRAME_SAMPLES {
            let mut config = config(Transmit::PushToTalk);
            config.format.frames_per_packet = frames_per_packet;
            config.key.lead = Duration::ZERO;
            let press = |n: usize, capture: &mut Capture| {
                // Before the block that has its moment, as it comes in a call.
                if n == 20 {
                    capture.press(at(20 * FRAME_SAMPLES + place));
                }
            };
            let sent = run(config, &sound, press);
            let got: Vec<f32> = sent.iter().flat_map(|p| p.sound.clone()).collect();
            let first = got.iter().position(|sample| *sample != 0.0).unwrap();
            // The first sample of a fade is nothing.
            assert!(first <= 2 * FRAME_SAMPLES, "{place}: {first}");
            let holes = got[first..].iter().filter(|sample| **sample == 0.0).count();
            assert_eq!(holes, 0, "{frames_per_packet} frames, {place}");
        }
    }
}

/// The delay changes, so it waits for the end of what is being said. What is always sent has no end, and is
/// broken off after 2 s.
#[test]
fn switching_waits_for_the_end_of_an_utterance() {
    let sound = in_noise(5.0, 0.005);
    let changes = |n: usize, capture: &mut Capture| match n {
        10 => capture.press(at(n * FRAME_SAMPLES)),
        200 => capture.set_noise_suppression(false),
        300 => capture.release(at(n * FRAME_SAMPLES), &mut |_| ()),
        350 => capture.press(at(n * FRAME_SAMPLES)),
        450 => capture.set_noise_suppression(true),
        _ => {}
    };
    let equals = |packet: &Sent| {
        let there = &sound[packet.from..packet.from + packet.sound.len()];
        there == packet.sound
    };
    let by_key = run(config(Transmit::PushToTalk), &sound, changes);
    let unchanged = |from: usize, to: usize| {
        let part = by_key.iter();
        let part = part.filter(|packet| (from..to).contains(&(packet.from / FRAME_SAMPLES)));
        let part: Vec<bool> = part.map(equals).collect();
        assert!(part.len() > 20, "{from}: {}", part.len());
        part.iter().filter(|same| **same).count() as f32 / part.len() as f32
    };
    assert_eq!(unchanged(20, 290), 0.0, "still on until the key is up");
    assert_eq!(
        unchanged(380, 590),
        1.0,
        "off, and it stays off while the key is down"
    );

    let changes = |n: usize, capture: &mut Capture| match n {
        100 => capture.set_noise_suppression(false),
        350 => capture.set_noise_suppression(true),
        _ => {}
    };
    let always = run(config(Transmit::Continuous), &sound, changes);
    let ends: Vec<u64> = always
        .iter()
        .filter(|p| p.last)
        .map(|p| p.sequence)
        .collect();
    assert_eq!(ends.len(), 2, "{ends:?}");
    let step = |two: &[Sent]| two[1].sequence - two[0].sequence;
    assert!(always.windows(2).all(|two| step(two) == 1));
    let there = always.iter().filter(|packet| packet.from > 4800);
    let off = there.filter(|packet| equals(packet)).count();
    assert!((235..=250).contains(&off), "{off}");
}

/// So many frames after it was asked for, a change no longer waits for the end of the utterance.
const WAIT: usize = 200;

/// Something that the user does before the block with this number.
type Deed = (usize, fn(&mut Capture));

const ON: fn(&mut Capture) = |capture| capture.set_noise_suppression(true);
const OFF: fn(&mut Capture) = |capture| capture.set_noise_suppression(false);

/// Runs 5 s of speech in noise in which the microphone never closes by itself.
fn run_open(transmit: Transmit, frames: u32, starts_on: bool, deeds: &[Deed]) -> Vec<Sent> {
    let mut config = config(transmit);
    config.noise_suppression = starts_on;
    config.format.frames_per_packet = frames;
    config.voice.hold = Duration::from_secs(10);
    run(config, &in_noise(5.0, 0.005), |n, capture| {
        let now = deeds.iter().filter(|(at, _)| *at == n);
        now.for_each(|(_, act)| act(capture));
    })
}

fn is_same(one: &[Sent], two: &[Sent]) -> bool {
    let of = |sent: &Sent| (sent.sequence, sent.from, sent.last, sent.sound.clone());
    one.len() == two.len() && one.iter().zip(two).all(|(one, two)| of(one) == of(two))
}

/// In noise the microphone may never close. The change still has to come, and the break for it is short.
#[test]
fn an_utterance_that_does_not_end_is_broken_off_once() {
    let end = 200 + WAIT;
    for transmit in [Transmit::VoiceActivation, Transmit::Continuous] {
        for (starts_on, act) in [(false, ON), (true, OFF)] {
            for frames in [1, 2, 4, 6] {
                let case = format!("{transmit:?}, on at first: {starts_on}, {frames} frames");
                let usual = run_open(transmit, frames, starts_on, &[]);
                let sent = run_open(transmit, frames, starts_on, &[(200, act)]);
                let lasts = |sent: &[Sent]| sent.iter().filter(|packet| packet.last).count();
                assert_eq!((lasts(&usual), lasts(&sent)), (0, 1), "{case}");
                let place = sent.iter().position(|packet| packet.last).unwrap();
                assert!(is_same(&usual[..place], &sent[..place]), "{case}");

                // No number is missing, or the listener would make up sound for it.
                let length = |packet: &Sent| (packet.sound.len() / FRAME_SAMPLES) as u64;
                let next = |two: &[Sent]| two[0].sequence + length(&two[0]) == two[1].sequence;
                assert!(sent.windows(2).all(next), "{case}");
                // It goes on with the frame in which it was broken off. Without the suppression the delay is
                // shorter, so then it can leave a part out at once, as after every start.
                let later = sent[place + 1].from - end * FRAME_SAMPLES;
                let most_gone = if starts_on && frames == 1 {
                    FRAME_SAMPLES
                } else {
                    0
                };
                assert!(later <= most_gone, "{case}: {later}");

                // What was left of the old one is there, apart from what the filter had.
                let kept = end - usize::from(starts_on);
                let filled = kept * FRAME_SAMPLES - sent[place].from;
                let two = sent[place..place + 2].iter();
                let two: Vec<f32> = two.flat_map(|packet| packet.sound.clone()).collect();
                let silent = two[filled..].iter().skip_while(|sample| **sample != 0.0);
                let silent = silent.take_while(|sample| **sample == 0.0).count();
                println!("{case}: {} ms of silence", silent as f32 / 48.0);
                let most = if frames < 4 { 480 } else { 960 };
                assert!((300..most).contains(&silent), "{case}: {silent}");

                // Without the suppression the delay is one frame shorter. A longer packet has room for that frame.
                // Otherwise it is taken out, in some steps. That shows in the time of the packet, or of the next one
                // if it was not at the start.
                let after = &sent[place + 1..];
                let ends = after.iter().map(|packet| packet.from + packet.sound.len());
                let ends = [end * FRAME_SAMPLES].into_iter().chain(ends);
                let gone: Vec<usize> = after
                    .iter()
                    .zip(ends)
                    .map(|(p, end)| p.from - end)
                    .collect();
                assert_eq!(gone.iter().sum::<usize>(), most_gone, "{case}: {gone:?}");
                // All other sound is that of the microphone, after the 2.5 ms in which it fades in.
                let sound = in_noise(5.0, 0.005);
                for (n, packet) in after.iter().enumerate() {
                    let fade = if n == 0 { 120 } else { 0 };
                    let part = packet.from + fade..packet.from + packet.sound.len();
                    let is_original = sound.get(part) == Some(&packet.sound[fade..]);
                    let whole = gone[n] == 0 && gone.get(n + 1).is_none_or(|gone| *gone == 0);
                    if whole || !starts_on {
                        assert_eq!(is_original, starts_on, "{case}: {}", packet.from);
                    }
                }
            }
        }
    }
}

/// The same break at the other end, on a network without delay. A loudspeaker that asks for `round` samples at a
/// time plays a held vowel. Returns the longest time in which nothing of it is heard, in samples.
fn longest_break(starts_on: bool, change: Option<fn(&mut Capture)>, round: usize) -> usize {
    let mut config = config(Transmit::Continuous);
    config.noise_suppression = starts_on;
    let mut capture = Capture::new(config).unwrap();
    let mut playout = Playout::new(PlayoutConfig::default()).unwrap();
    let mut noise = Noise::new(8);
    let sound = vowel(6.0).into_iter().map(|s| s + 0.0005 * noise.next());
    let sound: Vec<f32> = sound.collect();
    let mut heard: Vec<f32> = Vec::new();
    for (n, block) in sound.chunks(FRAME_SAMPLES).enumerate() {
        let (from, to) = (n * FRAME_SAMPLES, (n + 1) * FRAME_SAMPLES);
        while heard.len() + round < to {
            let mut out = vec![0.0; round];
            playout.render(&mut out, at(heard.len() + round), Budget::NONE);
            heard.extend(out);
        }
        if let Some(act) = change.filter(|_| n == 200) {
            act(&mut capture);
        }
        let input = Input {
            samples: block,
            time: at(from),
            arrived: at(to),
            lost: 0,
            first: n == 0,
        };
        capture.push(&input, &mut |packet| {
            playout.insert(&Received {
                talker: 1,
                sequence: packet.sequence,
                last: packet.last,
                opus: packet.opus,
                arrival: at(to),
            });
        });
    }
    let there = heard[300 * FRAME_SAMPLES..550 * FRAME_SAMPLES].split(|s| s.abs() > 0.02);
    there.map(<[f32]>::len).max().unwrap()
}

#[test]
fn a_listener_hears_a_short_break() {
    for (starts_on, act) in [(false, ON), (true, OFF)] {
        for round in [128, 480, 1024] {
            let usual = longest_break(starts_on, None, round);
            let with = longest_break(starts_on, Some(act), round);
            let ms = |samples: usize| samples as f32 / 48.0;
            println!(
                "on at first: {starts_on}, {round} samples: {} ms, and {} ms without a change",
                ms(with),
                ms(usual)
            );
            // In a vowel there is always something, so without a change this is less than one period of it.
            assert!(usual < 320 && with > 320, "{round}: {with}, {usual}");
            assert!(with < 30 * 48, "{round}: {} ms", ms(with));
        }
    }
}

#[test]
fn a_talk_key_that_stays_down_is_not_broken_off() {
    let press: Deed = (10, |capture| capture.press(at(10 * FRAME_SAMPLES)));
    let release: Deed = (560, |capture| {
        capture.release(at(560 * FRAME_SAMPLES), &mut |_| ());
    });
    for (starts_on, act) in [(false, ON), (true, OFF)] {
        let run = |deeds: &[Deed]| run_open(Transmit::PushToTalk, 1, starts_on, deeds);
        let (usual, sent) = (run(&[press, release]), run(&[press, (100, act), release]));
        assert!(sent.len() > 500 && is_same(&usual, &sent), "{starts_on}");
    }
}

#[test]
fn only_the_last_choice_counts() {
    for transmit in [Transmit::VoiceActivation, Transmit::Continuous] {
        let run = |deeds: &[Deed]| run_open(transmit, 1, false, deeds);
        let usual = run(&[]);
        let others: [&[Deed]; 3] = [
            &[(200, ON), (200 + WAIT - 1, OFF)],
            &[(200, ON), (200, OFF)],
            &[
                (200, ON),
                (250, OFF),
                (300, ON),
                (400, OFF),
                (450, ON),
                (590, OFF),
            ],
        ];
        for deeds in others {
            assert!(is_same(&usual, &run(deeds)), "{transmit:?}");
        }
        // The time begins again with it.
        let sent = run(&[(200, ON), (300, OFF), (350, ON)]);
        let lasts = sent.iter().filter(|packet| packet.last);
        let lasts: Vec<usize> = lasts.map(|packet| packet.from / FRAME_SAMPLES).collect();
        assert_eq!(lasts, [350 + WAIT], "{transmit:?}");
    }
}

/// A mute ends the utterance, so there is nothing to go on with: not while the change waits, and not between
/// the old utterance and the new one either.
#[test]
fn after_a_mute_nothing_goes_on() {
    const MUTE: fn(&mut Capture) = |capture| capture.mute(&mut |_| ());
    for place in [300, 200 + WAIT, 200 + WAIT + 1, 200 + WAIT + 2] {
        for transmit in [Transmit::VoiceActivation, Transmit::Continuous] {
            let deeds = &[(200, ON), (place, MUTE)];
            let sent = run_open(transmit, 1, false, deeds);
            let latest = sent.last().unwrap().from / FRAME_SAMPLES;
            assert!(latest <= place, "{transmit:?}, {place}: {latest}");
        }
    }
    // What came before the mute stays here, also if the user speaks again at once.
    let sent = run_open(
        Transmit::Continuous,
        1,
        false,
        &[
            (200, ON),
            (200 + WAIT + 1, |capture| {
                capture.mute(&mut |_| ());
                capture.unmute(at((200 + WAIT + 1) * FRAME_SAMPLES));
            }),
        ],
    );
    let place = sent.iter().position(|packet| packet.last).unwrap();
    assert!(sent[place + 1].from + FRAME_SAMPLES >= (200 + WAIT + 1) * FRAME_SAMPLES);
}

/// Two seconds of speech, and then only noise in which the microphone stays open. A mute between the old utterance
/// and the new one ends that, also if the user unmutes at once: then it takes new speech to open it.
#[test]
fn after_a_short_mute_it_takes_new_speech() {
    const BETWEEN: usize = 200 + WAIT + 1;
    let mut noise = Noise::new(9);
    let mut sound = in_noise(2.0, 0.005);
    sound.extend((0..3 * 48_000).map(|_| 0.005 * noise.next()));
    let mut config = config(Transmit::VoiceActivation);
    config.noise_suppression = false;
    config.voice.hold = Duration::from_secs(10);
    for mutes in [false, true] {
        let sent = run(config, &sound, |n, capture| {
            if n == 200 {
                capture.set_noise_suppression(true);
            }
            if mutes && n == BETWEEN {
                capture.mute(&mut |_| ());
                capture.unmute(at(BETWEEN * FRAME_SAMPLES));
            }
        });
        let latest = sent.last().unwrap().from / FRAME_SAMPLES;
        assert_eq!(latest < BETWEEN, mutes, "{latest}");
        assert!(mutes || latest > 590, "{latest}");
    }
}

/// Between two utterances the engine leaves out samples that only wait, to be faster. Here somebody can be
/// speaking, so all sound stays.
#[test]
fn a_break_leaves_out_no_sound_that_waits() {
    let mut config = config(Transmit::Continuous);
    config.noise_suppression = false;
    let sound = in_noise(5.0, 0.005);
    let sent = run_with_rest(config, &sound, 220, |n, capture| {
        if n == 200 {
            capture.set_noise_suppression(true);
        }
    });
    let place = sent.iter().position(|packet| packet.last).unwrap();
    assert!((390..410).contains(&place), "{place}");
    // The packet that fades out has no new sound, so the next one begins at the same moment.
    assert_eq!(sent[place].from, sent[place + 1].from);
    let step = |two: &[Sent]| two[1].from - two[0].from;
    let whole = |sent: &[Sent]| sent.windows(2).all(|two| step(two) == FRAME_SAMPLES);
    assert!(whole(&sent[..=place]) && whole(&sent[place + 1..]));
}
