//! Nothing leaves that the user did not allow, not even a seam of 1 ms.
//!
//! A model of the rules says for every sample of a recording whether it may leave. Every sample that
//! may not gets a mark: a tone of 15 kHz, which the rest of the sound never has. Then the tests look
//! for the mark in what the encoder gets and in what a listener decodes.
//!
//! The model knows nothing of blocks, frames, packets or delay. Those are what can go wrong.

use std::f32::consts::TAU;
use std::time::Duration;

use brmble_engine::capture::*;
use brmble_engine::codec::{Decoder, FRAME_SAMPLES, MAX_PACKET_SAMPLES, Packet};
use proptest::prelude::*;

mod common;

use common::Noise;

const MARK: f32 = 0.3;
/// Level of the mark that counts as found. One single sample of it gives more than this.
const FOUND: f32 = 0.006;
/// The codec spreads and changes sound a bit, so what comes out of it needs more.
const HEARD: f32 = 0.02;

fn at(sample: usize) -> Duration {
    Duration::from_nanos(sample as u64 * 1_000_000_000 / 48_000)
}

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Act {
    Mute,
    Unmute,
    Press,
    Release,
    Transmit(Transmit),
    Format(u32, u32),
}

/// A block of the microphone.
#[derive(Debug, Clone, Copy)]
struct Block {
    samples: usize,
    /// It comes so many samples after its end.
    late: usize,
    /// Sound that is missing before it, and whether the device started anew there.
    missing: usize,
    first: bool,
}

const fn block(samples: usize, late: usize) -> Block {
    Block {
        samples,
        late,
        missing: 0,
        first: false,
    }
}

#[derive(Debug, Clone)]
struct Series {
    config: CaptureConfig,
    /// When the user does what, in samples. In this order.
    acts: Vec<(usize, Act)>,
    blocks: Vec<Block>,
}

/// The clock of the user is never exactly that of a sample.
fn moment(sample: usize) -> Duration {
    at(sample) + Duration::from_micros(10)
}

impl Series {
    fn length(&self) -> usize {
        let blocks = self.blocks.iter();
        blocks.map(|block| block.samples + block.missing).sum()
    }

    /// For every sample, whether it may leave.
    fn allowed(&self) -> Vec<bool> {
        let key = self.config.key;
        let mut allowed = vec![true; self.length()];
        for (n, allowed) in allowed.iter_mut().enumerate() {
            let time = at(n);
            let mut transmit = self.config.transmit;
            let mut muted = false;
            let mut pressed: Option<Duration> = None;
            let mut held = false;
            for &(when, act) in &self.acts {
                let when = moment(when);
                let past = when <= time;
                match act {
                    Act::Mute if past => muted = true,
                    Act::Unmute if past => muted = false,
                    Act::Transmit(new) if past => transmit = new,
                    Act::Press => {
                        pressed.get_or_insert(when.saturating_sub(key.lead));
                    }
                    // Whether somebody still speaks is not known here, so the most counts.
                    Act::Release => {
                        if let Some(from) = pressed.take() {
                            held |= from <= time && time < when + key.tail;
                        }
                    }
                    _ => {}
                }
            }
            held |= pressed.is_some_and(|from| from <= time);
            *allowed = !muted && (transmit != Transmit::PushToTalk || held);
        }
        allowed
    }

    /// Runs it and returns the packets, or where the mark was found.
    fn run(&self) -> Result<Vec<(Vec<f32>, bool)>, String> {
        let allowed = self.allowed();
        let sound = marked(&allowed);
        let mut capture = Capture::new(self.config).unwrap();
        let mut packets: Vec<(Vec<f32>, bool, Vec<u8>)> = Vec::new();
        let mut acts = self.acts.iter().peekable();
        let (mut position, mut now) = (0, 0);
        let mut keep = |packet: Outgoing<'_>| {
            packets.push((packet.sound.to_vec(), packet.last, packet.opus.to_vec()));
        };
        let mut act = |capture: &mut Capture, until: usize, keep: &mut dyn FnMut(Outgoing<'_>)| {
            while let Some((when, act)) = acts.next_if(|(when, _)| *when < until) {
                let when = moment(*when);
                match *act {
                    Act::Mute => capture.mute(keep),
                    Act::Unmute => capture.unmute(when),
                    Act::Press => capture.press(when),
                    Act::Release => capture.release(when),
                    Act::Transmit(transmit) => capture.set_transmit(transmit, when),
                    Act::Format(bitrate, frames_per_packet) => capture.set_format(Format {
                        bitrate,
                        frames_per_packet,
                    }),
                }
            }
        };
        for (n, block) in self.blocks.iter().enumerate() {
            let start = position + block.missing;
            position = start + block.samples;
            now = now.max(position + block.late);
            act(&mut capture, now, &mut keep);
            let first = n == 0 || block.first;
            let input = Input {
                samples: &sound[start..position],
                time: at(start),
                lost: if first { 0 } else { block.missing as u64 },
                first,
            };
            capture.push(&input, &mut keep);
        }
        act(&mut capture, usize::MAX, &mut keep);
        capture.mute(&mut keep);

        let mut decoder = Decoder::new().unwrap();
        let mut heard = [0.0; MAX_PACKET_SAMPLES];
        for (n, (sound, _, opus)) in packets.iter().enumerate() {
            if let Some((place, level)) = find(sound, 48, FOUND) {
                return Err(format!("packet {n}, sample {place}: {level}"));
            }
            let count = decoder.decode(&Packet::parse(opus).unwrap(), &mut heard);
            if let Some((place, level)) = find(&heard[..count.unwrap()], 480, HEARD) {
                return Err(format!("heard in packet {n}, sample {place}: {level}"));
            }
        }
        let packets = packets.into_iter();
        Ok(packets.map(|(sound, last, _)| (sound, last)).collect())
    }

    fn check(&self) -> Vec<(Vec<f32>, bool)> {
        self.run().unwrap_or_else(|leak| panic!("{leak}"))
    }
}

/// Words of a deep voice in a quiet room, all below 3 kHz, with the mark in what is not `allowed`.
fn marked(allowed: &[bool]) -> Vec<f32> {
    let mut noise = Noise::new(5);
    // All frequencies are multiples of 5 Hz.
    let table: Vec<f32> = (0..9600).map(|n| (TAU * n as f32 / 9600.0).sin()).collect();
    let turn = |frequency: usize, n: usize| table[frequency / 5 * n % table.len()];
    let one = |(n, allowed): (usize, &bool)| {
        // Words of 700 ms with syllables, and 500 ms between them.
        let word = (n % 57_600) as f32 / 33_600.0;
        let word = (word.min(1.0) * TAU / 2.0).sin().max(0.0).sqrt();
        let loud = word * (0.6 + 0.4 * turn(5, n));
        let voice: f32 = (1..22).map(|h| turn(130 * h, n) / h as f32).sum();
        let mark = if *allowed {
            0.0
        } else {
            MARK * turn(15_000, n)
        };
        0.12 * loud * voice + 0.0005 * noise.next() + mark
    };
    allowed.iter().enumerate().map(one).collect()
}

/// The first place where the mark is louder than `limit`, in windows of `length` samples.
fn find(sound: &[f32], length: usize, limit: f32) -> Option<(usize, f32)> {
    let window = |n: usize| {
        let weight = (1.0 - (TAU * (n as f32 + 0.5) / length as f32).cos()) * 2.0 / length as f32;
        let (sin, cos) = (TAU * (n % 16) as f32 * 5.0 / 16.0).sin_cos();
        (weight * cos, weight * sin)
    };
    let window: Vec<(f32, f32)> = (0..length).map(window).collect();
    let places = (0..=sound.len() - length).step_by(length / 2);
    let mut levels = places.map(|place| {
        let (mut re, mut im) = (0.0, 0.0);
        for (sample, (cos, sin)) in sound[place..].iter().zip(&window) {
            re += sample * cos;
            im += sample * sin;
        }
        (place, re.hypot(im))
    });
    levels.find(|(_, level)| *level > limit)
}

fn config(transmit: Transmit, frames_per_packet: u32) -> CaptureConfig {
    CaptureConfig {
        transmit,
        format: Format {
            bitrate: 72_000,
            frames_per_packet,
        },
        ..CaptureConfig::default()
    }
}

#[test]
fn the_mark_is_found_even_in_one_sample() {
    let clean = marked(&[true; 96_000]);
    assert_eq!(find(&clean, 48, FOUND / 2.0), None);
    let mut one = clean.clone();
    one[30_000] += MARK;
    let (place, _) = find(&one, 48, FOUND).unwrap();
    assert!((29_950..=30_000).contains(&place));
    // A seam of 1 ms in which the mark has a weight of 5%.
    let mut seam = clean;
    let marked = marked(&[false; 96_000]);
    for n in 40_000..40_048 {
        seam[n] = 0.95 * seam[n] + 0.05 * marked[n];
    }
    assert!(find(&seam, 48, FOUND).is_some());
}

/// Finding 1. The sound from before `unmute` waits in a frame that a gap cuts off, close to its end.
/// What repairs the gap reaches into the first frame that may leave.
#[test]
fn a_gap_after_unmute_repeats_nothing_from_before() {
    for part in [200, 400, 440, 470] {
        for missing in [30, 300, 700] {
            let mut blocks = vec![block(480, 0); 100];
            blocks.push(block(part, 0));
            blocks.push(Block {
                missing,
                ..block(480, 0)
            });
            blocks.extend([block(480, 0); 50]);
            for unmute in [47_900, 48_000 + part / 2, 48_000 + part] {
                let series = Series {
                    config: config(Transmit::Continuous, 1),
                    acts: vec![(20_000, Act::Mute), (unmute, Act::Unmute)],
                    blocks: blocks.clone(),
                };
                assert!(series.check().len() > 80);
            }
        }
    }
}

/// Finding 2. The look back does not reach into the time of another rule.
#[test]
fn what_was_said_with_the_key_up_does_not_leave_by_voice_activation() {
    // In the middle of a word, so that speech is recognised at once.
    for change in [62_000, 65_000, 65_300] {
        let series = Series {
            config: config(Transmit::PushToTalk, 1),
            acts: vec![(change, Act::Transmit(Transmit::VoiceActivation))],
            blocks: vec![block(480, 0); 200],
        };
        assert!(series.check().len() > 20);
    }
}

/// Finding 3. A long packet is not filled with what comes after the change.
#[test]
fn a_change_to_the_key_closes_in_the_middle_of_a_packet() {
    for transmit in [Transmit::Continuous, Transmit::VoiceActivation] {
        for change in [15_000, 15_480, 15_960, 16_100] {
            let series = Series {
                config: config(transmit, 4),
                acts: vec![(change, Act::Transmit(Transmit::PushToTalk))],
                blocks: vec![block(480, 0); 100],
            };
            let packets = series.check();
            assert!(packets.last().unwrap().1);
        }
    }
}

/// Finding 4. The key goes up and down again before the sound of that time comes.
#[test]
fn late_blocks_do_not_open_the_time_between_two_presses() {
    let mut settings = config(Transmit::PushToTalk, 1);
    settings.key.tail = Duration::ZERO;
    for (up, down) in [(10_000, 13_000), (10_100, 11_300), (9600, 14_400)] {
        let series = Series {
            config: settings,
            acts: vec![
                (4000, Act::Press),
                (up, Act::Release),
                (down, Act::Press),
                (30_000, Act::Release),
            ],
            blocks: vec![block(480, 7000); 100],
        };
        let ends = series.check().iter().filter(|(_, last)| *last).count();
        assert!((1..=2).contains(&ends), "{ends}");
    }
}

/// Finding 5. The end after the key is a sample and not a packet.
#[test]
fn the_tail_ends_in_the_middle_of_a_packet() {
    for frames in [1, 2, 4, 6] {
        for tail in [0, 55, 200] {
            let mut settings = config(Transmit::PushToTalk, frames);
            settings.key.tail = ms(tail);
            let series = Series {
                config: settings,
                // Allowed from the start: the mark is loud, and would count as the noise of the
                // room.
                acts: vec![(0, Act::Press), (20_000, Act::Release)],
                blocks: vec![block(480, 0); 100],
            };
            let packets = series.check();
            // The word goes on until 33,600, so the tail is used up.
            let length: usize = packets.iter().map(|(sound, _)| sound.len()).sum();
            assert!(length >= 20_000 + 48 * tail as usize, "{length}");
        }
    }
}

/// Finding 6. A start in the middle of a frame.
#[test]
fn the_first_packet_has_nothing_from_before_the_key() {
    for lead in [0, 3, 20] {
        for press in [9601, 9900, 10_079] {
            let mut settings = config(Transmit::PushToTalk, 1);
            settings.key.lead = ms(lead);
            let series = Series {
                config: settings,
                acts: vec![(press, Act::Press)],
                blocks: vec![block(480, 0); 100],
            };
            let packets = series.check();
            // It waits for nothing: the frame in which the key went down leaves as soon as it is
            // complete, with silence before the start.
            let sent = packets.len();
            assert!(sent >= 100 - press / FRAME_SAMPLES, "{sent}");
        }
    }
}

fn transmit() -> impl Strategy<Value = Transmit> {
    prop_oneof![
        Just(Transmit::Continuous),
        Just(Transmit::PushToTalk),
        Just(Transmit::VoiceActivation)
    ]
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        2 => Just(Act::Mute),
        3 => Just(Act::Unmute),
        4 => Just(Act::Press),
        4 => Just(Act::Release),
        2 => transmit().prop_map(Act::Transmit),
        // Enough bits that the codec adds nothing of its own at 15 kHz.
        2 => (48_000u32..200_000, 0u32..9).prop_map(|(b, f)| Act::Format(b, f)),
    ]
}

fn blocks() -> impl Strategy<Value = Vec<Block>> {
    let late = prop_oneof![3 => Just(0), 1 => 0usize..4000];
    let missing = prop_oneof![30 => Just(0), 1 => 1usize..200, 1 => 1usize..7000];
    let one = (1usize..1200, late, missing, prop::bool::weighted(0.02));
    let any = prop::collection::vec(one, 1..200).prop_map(|blocks| {
        let blocks = blocks.into_iter();
        let blocks = blocks.map(|(samples, late, missing, first)| Block {
            samples,
            late,
            missing,
            first,
        });
        blocks.collect()
    });
    // A real device has one size.
    let steady = (prop::sample::select(vec![128, 144, 336, 480]), 0usize..3000)
        .prop_map(|(samples, late)| vec![block(samples, late); 96_000 / samples]);
    prop_oneof![2 => any, 1 => steady]
}

fn series() -> impl Strategy<Value = Series> {
    let key = (0u64..60, prop_oneof![Just(0u64), 0u64..250]);
    let acts = prop::collection::vec((0usize..6000, act()), 0..40);
    let settings = (transmit(), 1u32..7, key, 1u64..400);
    (settings, acts, blocks()).prop_map(|(settings, acts, blocks)| {
        let (transmit, frames, (lead, tail), hold) = settings;
        let mut config = config(transmit, frames);
        config.key.lead = ms(lead);
        config.key.tail = ms(tail);
        config.voice.hold = ms(hold);
        let mut time = 0;
        let acts = acts.into_iter().map(|(wait, act)| {
            time += wait;
            (time, act)
        });
        Series {
            config,
            acts: acts.collect(),
            blocks,
        }
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn nothing_leaves_that_was_not_allowed(series in series()) {
        let packets = series.run();
        prop_assert!(packets.is_ok(), "{}", packets.unwrap_err());
        let packets = packets.unwrap();
        prop_assert!(packets.last().is_none_or(|(_, last)| *last));
    }
}
