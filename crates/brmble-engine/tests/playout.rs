//! Playout of whole talkers, from packets to samples.

use std::collections::BTreeSet;
use std::time::Duration;

use brmble_engine::codec::copies::Copier;
use brmble_engine::codec::{
    Application, Concealment, Decoder, EncoderConfig, FRAME_SAMPLES, MAX_PACKET_BYTES,
    MAX_PACKET_SAMPLES, Packet,
};
use brmble_engine::output::output_queue;
use brmble_engine::playout::{
    Arrived, Budget, ConcealConfig, Costs, Counters, Event, Level, MAX_RECEIVED_BYTES, Playout,
    PlayoutConfig, Received, Source, Stop,
};
use proptest::prelude::*;

mod common;

use common::{DURATIONS, Noise, encode, speech, vowel};

const FRAME: usize = FRAME_SAMPLES;

/// Packets of `units` times 10 ms, numbered from 0 in units of 10 ms.
fn packets(audio: &[f32], units: usize) -> Vec<(u64, Vec<u8>)> {
    let packets = encode(EncoderConfig::mumble(40_000), audio, units * FRAME);
    let number = |(n, packet)| ((n * units) as u64, packet);
    packets.into_iter().enumerate().map(number).collect()
}

/// The same with a copy of the packet from two places back in each.
fn with_copies(packets: &[(u64, Vec<u8>)]) -> Vec<(u64, Vec<u8>)> {
    let mut copier = Copier::default();
    let mut room = [0; MAX_PACKET_BYTES];
    let attach = |(sequence, opus): &(u64, Vec<u8>)| {
        let with_copy = copier.attach(*sequence, opus, &mut room);
        let sent = with_copy.unwrap_or(opus).to_vec();
        copier.keep(*sequence, opus);
        (*sequence, sent)
    };
    packets.iter().map(attach).collect()
}

/// A playout with a clock of its own, in rounds of 10 ms.
struct Rig {
    playout: Playout,
    round: u64,
    budget: Budget,
    sound: Vec<f32>,
    events: Vec<(u64, Event)>,
}

impl Rig {
    fn new(config: PlayoutConfig) -> Rig {
        Rig {
            playout: Playout::new(config).unwrap(),
            round: 0,
            budget: Budget::UNLIMITED,
            sound: Vec::new(),
            events: Vec::new(),
        }
    }

    fn small() -> Rig {
        Rig::new(PlayoutConfig {
            talkers: 4,
            ..PlayoutConfig::default()
        })
    }

    /// With deep concealment, which is off by default.
    fn deep(talkers: usize) -> Rig {
        Rig::new(PlayoutConfig {
            talkers,
            conceal: ConcealConfig {
                deep: true,
                ..ConcealConfig::default()
            },
            ..PlayoutConfig::default()
        })
    }

    /// 5 ms before the next round.
    fn insert(&mut self, talker: u32, sequence: u64, last: bool, opus: &[u8]) -> Arrived {
        self.playout.insert(&Received {
            talker,
            sequence,
            last,
            opus,
            arrival: Duration::from_millis(self.round * 10),
        })
    }

    fn round(&mut self) -> &[f32] {
        let start = self.sound.len();
        self.sound.resize(start + FRAME, 0.0);
        let now = Duration::from_millis(self.round * 10 + 5);
        let (round, events) = (self.round, &mut self.events);
        let out = &mut self.sound[start..];
        self.playout
            .render_with(out, now, self.budget, &mut |event| {
                events.push((round, event))
            });
        self.round += 1;
        &self.sound[start..]
    }

    fn rounds(&mut self, count: usize) {
        for _ in 0..count {
            self.round();
        }
    }

    /// Nobody asks for sound for `count` rounds, and talker 1 says something meanwhile: when it comes in ms
    /// from now, its number, whether it is the last one, and the sound. Then the time passes as in the
    /// client: ten rounds for nobody, and the rest at once.
    fn held_up(&mut self, count: u64, packets: &[(u64, u64, bool, &[u8])]) {
        let begin = self.round * 10;
        for (after, sequence, last, opus) in packets {
            let arrived = self.playout.insert(&Received {
                talker: 1,
                sequence: *sequence,
                last: *last,
                opus,
                arrival: Duration::from_millis(begin + after),
            });
            assert!(
                matches!(arrived, Arrived::Stored | Arrived::Duplicate),
                "{arrived:?}"
            );
        }
        let made = count.min(10);
        self.rounds(made as usize);
        let now = Duration::from_millis(self.round * 10 + 5);
        let (round, events) = (self.round, &mut self.events);
        let mut note = |event| events.push((round, event));
        let left = (count - made) as usize * FRAME;
        self.playout.skip(now, left, &mut note);
        self.playout.resume(&mut note);
        self.round += count - made;
    }

    /// The packets that were played, whole or in part, and also if that was for nobody.
    fn played(&self) -> BTreeSet<u64> {
        let from_packet = |(_, event): &(u64, Event)| match event {
            Event::Frame {
                source: Source::Packet,
                sequence,
                ..
            } => Some(*sequence),
            _ => None,
        };
        self.events.iter().filter_map(from_packet).collect()
    }

    fn counters(&self) -> Counters {
        *self.playout.counters()
    }

    fn stops(&self) -> Vec<Stop> {
        let stop = |(_, event): &(u64, Event)| match event {
            Event::Stopped { why, .. } => Some(*why),
            _ => None,
        };
        self.events.iter().filter_map(stop).collect()
    }
}

fn concealed(counters: &Counters) -> u64 {
    counters.deep + counters.plain
}

/// Somebody who says words, and which of the packets are lost in each. Everything counts in packets of 10 ms.
struct Words {
    what: &'static str,
    word: usize,
    /// How much of the word and of the silence after it is sent.
    sent: usize,
    every: usize,
    /// The first lost packet, and the first that comes again.
    gaps: &'static [(usize, usize)],
}

/// Where the network of libopus goes wrong: the talker goes quiet in a gap, and an earlier gap left something behind.
const WORDS: [Words; 3] = [
    Words {
        what: "a gap at the end of a word",
        word: 30,
        sent: 50,
        every: 50,
        gaps: &[(27, 33)],
    },
    Words {
        what: "two gaps within a second",
        word: 60,
        sent: 80,
        every: 80,
        gaps: &[(20, 25), (57, 63)],
    },
    Words {
        what: "a gap right after a reset",
        word: 12,
        sent: 25,
        every: 140,
        gaps: &[(9, 15)],
    },
];

/// How many frames of 10 ms are more than 6 dB louder than the loudest place within 5 ms of the same sound without
/// loss, which counts as at least -50 dBFS. All of it through the playout, with its fade.
fn loud_frames(words: &Words, conceal: ConcealConfig) -> usize {
    const TIMES: usize = 60;
    let mut audio = speech((TIMES * words.every) as f32 / 100.0);
    for (n, sample) in audio.iter_mut().enumerate() {
        let at = n % (words.every * FRAME);
        let left = (words.word * FRAME).saturating_sub(at);
        // In 10 ms from and to the noise of a quiet room.
        *sample *= (at.min(left) as f32 / FRAME as f32).clamp(0.001, 1.0);
    }
    let packets = encode(EncoderConfig::new(72_000), &audio, FRAME);
    let [clean, torn] = [false, true].map(|lossy| {
        let mut rig = patient_with(conceal);
        for (n, opus) in packets.iter().enumerate() {
            let at = n % words.every;
            let lost = lossy && words.gaps.iter().any(|gap| (gap.0..gap.1).contains(&at));
            if at < words.sent && !lost {
                let last = at + 1 == words.sent && words.sent < words.every;
                rig.insert(1, n as u64, last, opus);
            }
            rig.round();
        }
        let counters = rig.counters();
        assert_eq!(concealed(&counters) > 0, lossy);
        // Otherwise the two are not at the same place.
        assert_eq!((counters.stretched, counters.speed_changes), (0, 0));
        rig.sound
    });
    let is_loud = |frame: &usize| {
        let around = (frame - FRAME / 2..=frame + FRAME / 2).step_by(24);
        let places = around.filter_map(|at| clean.get(at..at + FRAME));
        let loudest = places.map(power).fold(1e-5, f32::max);
        power(&torn[*frame..][..FRAME]) > 10.0_f32.powf(0.6) * loudest
    };
    let frames = (FRAME..torn.len()).step_by(FRAME);
    frames.filter(is_loud).count()
}

/// Mumble has plain concealment. Quality scores hardly hear it when a gap is filled with something far too loud, so
/// this counts it.
#[test]
fn what_fills_a_gap_is_no_louder_than_with_the_concealment_of_mumble() {
    let ours = ConcealConfig::default();
    let plain = ConcealConfig {
        deep: false,
        ..ours
    };
    for words in &WORDS {
        assert!(
            loud_frames(words, ours) <= loud_frames(words, plain),
            "{}",
            words.what
        );
    }
}

/// The network of libopus 1.6.1 starts a gap with what is left of an earlier one: 191 to 228 loud frames in each of
/// these cases, and 48 to 78 with plain concealment. If this fails after an update of libopus, that is probably
/// repaired. Then deep concealment deserves a new trial, see "Lost packets" in the README.
#[test]
fn deep_concealment_is_still_too_loud() {
    let counts = WORDS.each_ref().map(|words| {
        let [plain, deep] = [false, true].map(|deep| {
            let conceal = ConcealConfig {
                deep,
                ..ConcealConfig::default()
            };
            loud_frames(words, conceal)
        });
        println!(
            "{}: {plain} loud frames, {deep} with deep concealment",
            words.what
        );
        deep > plain
    });
    assert_eq!(counts, [true; 3]);
}

fn power(samples: &[f32]) -> f32 {
    samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32
}

#[test]
fn on_a_steady_network_the_sound_is_exactly_what_the_decoder_makes() {
    for units in DURATIONS {
        let packets = packets(&speech(3.0), units);
        let mut decoder = Decoder::new().unwrap();
        let mut expected = Vec::new();
        let mut buffer = [0.0; MAX_PACKET_SAMPLES];
        for (_, opus) in &packets {
            let packet = Packet::parse(opus).unwrap();
            let count = decoder.decode(&packet, &mut buffer).unwrap();
            expected.extend_from_slice(&buffer[..count]);
        }
        let mut config = PlayoutConfig {
            talkers: 1,
            ..PlayoutConfig::default()
        };
        config.delay.start = Duration::ZERO;
        let mut rig = Rig::new(config);
        for (n, (sequence, opus)) in packets.iter().enumerate() {
            assert_eq!(
                rig.insert(1, *sequence, n + 1 == packets.len(), opus),
                Arrived::Stored
            );
            rig.rounds(units);
        }
        rig.rounds(5);
        assert_eq!(concealed(&rig.counters()), 0, "{units}");
        let counters = rig.counters();
        let speed = (counters.faster, counters.slower + counters.speed_changes);
        assert_eq!((counters.stretched, counters.taken_back), (0, 0), "{units}");
        assert_eq!(speed, (0, 0), "{units}");
        assert_eq!(rig.stops(), [Stop::Terminator]);
        // Only the fades at both ends differ.
        let middle = &expected[FRAME..expected.len() - FRAME];
        let start = (0..rig.sound.len() - expected.len() + 1)
            .find(|start| rig.sound[start + FRAME..][..middle.len()] == *middle);
        assert!(start.is_some_and(|start| start <= 48), "{units}: {start:?}");
    }
}

/// Nobody asks for sound for a while, and what is said meanwhile comes in or never does. Then speech goes on
/// where it is by then, and nothing of that time is delay.
#[test]
fn time_that_was_skipped_is_no_delay_afterwards() {
    let all = packets(&speech(4.0), 1);
    let waits = |rig: &Rig, newest: u64| {
        let head = rig.playout.playhead(1).unwrap();
        (newest - head.sequence) as i64 * FRAME as i64 - head.samples as i64
    };
    for (skipped, comes) in [
        (3, true),
        (13, true),
        (30, true),
        (3, false),
        (30, false),
        (200, false),
    ] {
        let mut rig = Rig::small();
        for (sequence, opus) in &all[..150] {
            rig.insert(1, *sequence, false, opus);
            rig.round();
        }
        let before = waits(&rig, 149);
        let begin = Duration::from_millis(rig.round * 10 + 5);
        for (sequence, opus) in &all[150..150 + skipped] {
            if comes {
                rig.insert(1, *sequence, false, opus);
            }
            rig.round += 1;
        }
        rig.playout.skip(begin, skipped * FRAME, &mut |_| ());
        let next = 150 + skipped;
        for (n, (sequence, opus)) in all[next..next + 30].iter().enumerate() {
            rig.insert(1, *sequence, false, opus);
            rig.round();
            if n >= 2 {
                let after = waits(&rig, *sequence);
                assert!(
                    (after - before).abs() <= 48,
                    "{skipped}, {comes}: {before}, {after}"
                );
            }
        }
        let counters = rig.counters();
        assert_eq!(
            (counters.late, concealed(&counters)),
            (0, 0),
            "{skipped}, {comes}"
        );
        assert_eq!(counters.spurts, 2);
    }
}

/// Somebody says something short while nobody asks for sound for 300 ms, and is silent after that. Each packet
/// is played or counted, and nothing is guessed. He was speaking already, or he begins then.
#[test]
fn what_was_said_while_nobody_asked_is_played_or_counted() {
    let all = packets(&speech(1.0), 1);
    for before in [0, 50] {
        for spoken in [1, 5, 10, 15, 20, 25, 29] {
            let mut rig = Rig::small();
            for (sequence, opus) in &all[..before] {
                rig.insert(1, *sequence, false, opus);
                rig.round();
            }
            let said: Vec<_> = all[before..before + spoken]
                .iter()
                .enumerate()
                .map(|(n, (sequence, opus))| {
                    (n as u64 * 10, *sequence, n + 1 == spoken, opus.as_slice())
                })
                .collect();
            rig.held_up(30, &said);
            rig.rounds(100);
            let counters = rig.counters();
            let came = (before + spoken) as u64;
            assert_eq!(counters.packets, came);
            assert_eq!(
                rig.played().len() as u64 + counters.discarded,
                came,
                "{spoken} after {before}: {counters:?}"
            );
            assert_eq!(concealed(&counters), 0, "{spoken} after {before}");
            assert_eq!(rig.stops().last(), Some(&Stop::Terminator));
            let taken_back = rig.events.iter().map(|(_, event)| match event {
                Event::TakenBack { samples, .. } => *samples as u64,
                _ => 0,
            });
            assert_eq!(counters.taken_back, taken_back.sum::<u64>());
        }
    }
}

/// Somebody who was not heard before says something of only 10 ms, at the end of 300 ms in which nobody asks
/// for sound. That it ends there is still known when it plays, so nothing is guessed after it.
#[test]
fn the_end_of_speech_is_known_after_nobody_asked() {
    let opus = &packets(&speech(0.5), 1)[20].1;
    for after in (200..300).step_by(5) {
        let mut rig = Rig::small();
        rig.rounds(20);
        rig.held_up(30, &[(after, 7, true, opus)]);
        rig.rounds(100);
        let counters = rig.counters();
        assert_eq!(concealed(&counters), 0, "{after} ms: {counters:?}");
        assert_eq!(
            rig.played().len() as u64 + counters.discarded,
            1,
            "{after} ms"
        );
        assert_eq!(rig.stops().last(), Some(&Stop::Terminator), "{after} ms");
    }
}

/// Some clients take no numbers for silence. If nobody asked for sound when their speech ended, the next piece
/// is still complete.
#[test]
fn speech_after_an_end_that_was_skipped_is_complete() {
    let all = packets(&speech(2.0), 1);
    for pause in [5, 20, 60, 90] {
        let mut rig = Rig::small();
        for (sequence, opus) in &all[..50] {
            rig.insert(1, *sequence, false, opus);
            rig.round();
        }
        let said: Vec<_> = (0..20)
            .map(|n| {
                (
                    n as u64 * 10,
                    all[50 + n].0,
                    n == 19,
                    all[50 + n].1.as_slice(),
                )
            })
            .collect();
        rig.held_up(30, &said);
        rig.rounds(pause);
        let before = rig.counters();
        for (n, (sequence, opus)) in all[70..130].iter().enumerate() {
            rig.insert(1, *sequence, n == 59, opus);
            rig.round();
        }
        rig.rounds(10);
        let counters = rig.counters();
        let played = counters.from_packets - before.from_packets;
        assert_eq!(played, 60 * FRAME as u64, "{pause}: {counters:?}");
        assert_eq!(concealed(&counters), 0, "{pause}");
    }
}

/// Speech ends while nobody asks for sound, and begins again after a pause. Only what was over by then is
/// left out.
///
/// A client that takes no numbers for silence loses more. That is known and not repaired, see the README.
/// This says how much it is today: what is lost, and what is guessed, in ms.
#[test]
fn speech_that_begins_while_nobody_asks_goes_on_where_it_is_by_then() {
    let all = packets(&speech(6.0), 1);
    for (held, pause, known) in [
        (300, 30, (20, 0)),
        (300, 90, (20, 0)),
        (300, 200, (20, 0)),
        (600, 400, (435, 340)),
    ] {
        for numbered in [true, false] {
            let mut worst = (0, 0);
            for begins in (pause + 10..held).step_by(20).chain([held - 20, held - 10]) {
                let mut rig = Rig::small();
                for (sequence, opus) in &all[..400] {
                    rig.insert(1, *sequence, false, opus);
                    rig.round();
                }
                // When each packet comes, its number, whether it is a last one, and the sound.
                let first = (begins - pause) / 10;
                let silence = if numbered { pause / 10 } else { 0 };
                let ends = (0..first).map(|n| (n * 10, 400 + n, n + 1 == first));
                let begins_again =
                    (0..60).map(|n| (begins + n * 10, 400 + first + silence + n, n == 59));
                let said: Vec<_> = ends
                    .chain(begins_again)
                    .zip(&all[400..])
                    .map(|((after, sequence, last), (_, opus))| {
                        (after, sequence, last, opus.as_slice())
                    })
                    .collect();
                let (meanwhile, later) = said.split_at((first + (held - begins) / 10) as usize);
                rig.held_up(held / 10, meanwhile);
                let before = rig.counters();
                for (_, sequence, last, opus) in later {
                    rig.insert(1, *sequence, *last, opus);
                    rig.round();
                }
                rig.rounds(50);
                let counters = rig.counters();
                let case = format!("{held} ms, {pause} ms before {begins}, numbered: {numbered}");
                let heard = counters.from_packets - before.from_packets;
                let due = (later.len() * FRAME) as u64;
                assert!(heard <= due + 48, "{case}: {heard} of {due}");
                if numbered {
                    assert!(heard + 48 >= due, "{case}: {heard} of {due}");
                    assert_eq!(concealed(&counters), concealed(&before), "{case}");
                }
                worst.0 = worst.0.max(due.saturating_sub(heard) / 48);
                worst.1 = worst
                    .1
                    .max((concealed(&counters) - concealed(&before)) / 48);
                assert_eq!(
                    rig.played().len() + counters.discarded as usize,
                    400 + said.len(),
                    "{case}: {counters:?}"
                );
            }
            if !numbered {
                assert_eq!(worst, known, "{held} ms, pause {pause} ms");
            }
        }
    }
}

/// What the network does with packets while nobody asks for sound does not move the numbers. An attempt to
/// find silence without numbers by when packets came failed in each of these.
#[test]
fn nothing_that_comes_while_nobody_asks_moves_the_numbers() {
    let all = packets(&speech(6.0), 1);
    /// When a packet comes, its number, and whether it is a last one. Number 400 is due at 0 ms.
    type Comes = (u64, u64, bool);
    let cases: [(&str, u64, &[Comes]); 6] = [
        (
            "a copy of the end after the next piece began",
            200,
            &[(0, 400, true), (100, 401, false), (110, 400, true)],
        ),
        (
            "a long pause",
            2020,
            &[(0, 400, true), (2000, 401, false), (2010, 402, false)],
        ),
        (
            "a copy of the end, and then a gap of the network",
            200,
            &[
                (0, 400, true),
                (10, 401, false),
                (20, 402, false),
                (25, 400, true),
                (90, 403, false),
                (91, 404, false),
            ],
        ),
        (
            "the second packet first",
            100,
            &[(0, 400, true), (95, 402, false), (96, 401, false)],
        ),
        (
            "two short pieces",
            200,
            &[(0, 400, true), (60, 401, true), (120, 402, false)],
        ),
        (
            "silence with numbers, and a network that is late",
            200,
            &[
                (0, 400, true),
                (100, 405, false),
                (101, 406, false),
                (102, 407, false),
            ],
        ),
    ];
    let mut wrong = Vec::new();
    for (name, held, said) in cases {
        let mut rig = Rig::small();
        for (sequence, opus) in &all[..400] {
            rig.insert(1, *sequence, false, opus);
            rig.round();
        }
        let usual = rig.playout.playhead(1).unwrap();
        let usual = (399 - usual.sequence) as i64 * FRAME as i64 - usual.samples as i64;
        let opus = |sequence: u64| all[sequence as usize].1.as_slice();
        let mut meanwhile: Vec<_> = said
            .iter()
            .map(|(after, n, last)| (*after, *n, *last, opus(*n)))
            .collect();
        // Then he goes on without a pause, and the network is as fast as usual.
        let (after, newest, _) = *said
            .iter()
            .max_by_key(|(_, sequence, _)| *sequence)
            .unwrap();
        let numbered = name.contains("network");
        let mut sequence = newest + 1;
        let mut comes = if numbered {
            (sequence - 400) * 10
        } else {
            after + 10
        };
        let latest = said.iter().map(|(after, ..)| *after).max().unwrap();
        while comes < held {
            meanwhile.push((comes.max(latest), sequence, false, opus(sequence)));
            (comes, sequence) = (comes + 10, sequence + 1);
        }
        let mut sent: BTreeSet<_> = (0..400).collect();
        sent.extend(meanwhile.iter().map(|(_, sequence, ..)| *sequence));
        rig.held_up(held / 10, &meanwhile);
        for _ in 0..60 {
            rig.insert(1, sequence, false, opus(sequence));
            rig.round();
            sent.insert(sequence);
            sequence += 1;
        }
        let counters = rig.counters();
        let head = rig.playout.playhead(1).unwrap();
        let wait = (sequence - 1 - head.sequence) as i64 * FRAME as i64 - head.samples as i64;
        let copies = said.len()
            - said
                .iter()
                .map(|(_, sequence, _)| *sequence)
                .collect::<BTreeSet<_>>()
                .len();
        let fine = [
            ("a wrong number", rig.played().is_subset(&sent)),
            (
                "not counted",
                rig.played().len() + counters.discarded as usize == sent.len(),
            ),
            ("copies", counters.duplicates == copies as u64),
            ("strays", counters.strays == 0),
            ("the wait", (wait - usual).abs() <= 48),
        ];
        wrong.extend(
            fine.iter()
                .filter(|(_, fine)| !fine)
                .map(|(what, _)| format!("{name}: {what}")),
        );
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The longest hold-ups: more comes in than there is room for, and the numbers start again. Still each packet is
/// played or counted.
#[test]
fn nothing_is_lost_without_a_count_after_a_long_hold_up() {
    for units in [1, 2] {
        let all = packets(&speech(8.0), units);
        let regular = 400 / units;
        for held in [300, 640, 660, 700, 1000, 2000] {
            let mut rig = Rig::small();
            for (sequence, opus) in &all[..regular] {
                rig.insert(1, *sequence, false, opus);
                rig.rounds(units);
            }
            let came = regular + held / 10 / units;
            let begin = Duration::from_millis(rig.round * 10);
            for (n, (sequence, opus)) in all[regular..came].iter().enumerate() {
                rig.playout.insert(&Received {
                    talker: 1,
                    sequence: *sequence,
                    last: false,
                    opus,
                    arrival: begin + Duration::from_millis((n * units * 10) as u64),
                });
            }
            rig.held_up(held as u64 / 10, &[]);
            rig.rounds(100);
            let counters = rig.counters();
            assert_eq!(
                rig.played().len() as u64 + counters.discarded + counters.strays,
                came as u64,
                "{held} ms, packets of {units}: {counters:?}"
            );
        }
    }
}

/// The network held up speech that was given up, and all of it is over when it comes. It is counted.
#[test]
fn speech_that_comes_after_it_was_over_is_counted() {
    let all = packets(&speech(1.0), 1);
    let mut rig = Rig::small();
    for (sequence, opus) in &all[..50] {
        rig.insert(1, *sequence, false, opus);
        rig.round();
    }
    rig.rounds(40);
    assert_eq!(rig.stops(), [Stop::Lost]);
    let before = rig.counters();
    for (sequence, opus) in &all[50..60] {
        rig.insert(1, *sequence, false, opus);
    }
    rig.rounds(10);
    let counters = rig.counters();
    assert_eq!(counters.discarded - before.discarded, 10, "{counters:?}");
    assert_eq!(counters.from_packets, before.from_packets);
    assert_eq!(counters.spurts, 1);
}

/// `brmble-device` lowers the delay of the loudspeaker by asking for nothing in one round. It throws
/// nothing away, so the packets wait longer here instead. That may not be heard, and it has to go
/// away, or nothing was won.
#[test]
fn a_round_without_a_question_makes_the_delay_shorter_and_is_not_heard() {
    // Samples in a round of a device with 7 ms, and in one of 10 ms.
    for (period, sound, most) in [
        (336, speech(20.0), 336),
        (480, speech(20.0), 480),
        (336, vowel(20.0), 0),
        (480, vowel(20.0), 0),
    ] {
        let packets = packets(&sound, 1);
        let mut rig = Rig::small();
        let mut buffer = vec![0.0; period];
        // Everything in samples: when the next packet comes, and from when the device plays what it
        // asks for now.
        let (mut sent, mut now, mut ready) = (0, 0, 2 * period);
        // From the microphone to the ear.
        let mut delays = Vec::new();
        let mut before = rig.counters();
        while sent < packets.len() {
            now += period;
            while sent < packets.len() && sent * FRAME <= now {
                let (sequence, opus) = &packets[sent];
                rig.playout.insert(&Received {
                    talker: 1,
                    sequence: *sequence,
                    last: false,
                    opus,
                    arrival: Duration::from_micros((sent * FRAME) as u64 * 1_000 / 48),
                });
                sent += 1;
            }
            if now / period == 8 * 48_000 / period {
                ready -= period;
                before = rig.counters();
                continue;
            }
            if let Some(head) = rig.playout.playhead(1).filter(|_| now > 48_000) {
                let position = head.sequence as usize * FRAME + head.samples;
                delays.push((now, now + ready - position));
            }
            let time = Duration::from_micros(now as u64 * 1_000 / 48);
            let events = &mut rig.events;
            rig.playout
                .render_with(&mut buffer, time, rig.budget, &mut |event| {
                    events.push(((now / 48) as u64, event))
                });
        }
        let at = |second: usize| {
            let part = delays.iter().filter(|(now, _)| now / 48_000 == second);
            let (count, sum) = part.fold((0, 0), |(n, sum), (_, delay)| (n + 1, sum + delay));
            sum as f64 / count as f64 / 48.0
        };
        let step = period as f64 / 48.0;
        // Not at the moment itself.
        assert!((at(9) - at(7)).abs() < 0.5, "{} {}", at(7), at(9));
        assert!((at(7) - at(18) - step).abs() < 0.5, "{} {}", at(7), at(18));
        // No sample is missing. In speech the rest goes at once where it is quiet, and never more than
        // that. Who does not pause for breath is only played a little faster.
        let counters = rig.counters();
        assert_eq!((concealed(&counters), counters.late), (0, 0));
        let taken: i32 = rig
            .events
            .iter()
            .map(|(ms, event)| match event {
                Event::Stretched { samples, .. } if *ms >= 8_000 => -samples,
                _ => 0,
            })
            .sum();
        assert!((0..=most).contains(&taken), "{taken}");
        // The counters tell where the rest went, to within 1 ms.
        let faster = (counters.faster - before.faster) as i32;
        let slower = (counters.slower - before.slower) as i32;
        let left = period as i32 - taken - (faster - slower);
        assert!(left.abs() < 48, "{taken} {faster} {slower}");
        let changes = counters.speed_changes - before.speed_changes;
        assert!(most > 0 || changes > 0, "{changes}");
    }
}

#[test]
fn order_and_copies_do_not_matter_if_there_is_time() {
    let packets = packets(&speech(4.0), 1);
    let mut rig = Rig::small();
    // Every pair comes in the wrong order, 10 ms late, and every packet twice.
    for pair in packets.as_chunks::<2>().0 {
        rig.round();
        for (sequence, opus) in pair.iter().rev() {
            assert_ne!(rig.insert(1, *sequence, false, opus), Arrived::Duplicate);
            assert_eq!(rig.insert(1, *sequence, false, opus), Arrived::Duplicate);
        }
        rig.round();
    }
    assert_eq!(rig.counters().duplicates, packets.len() as u64);
    let concealed_at = |(round, event): &(u64, Event)| match event {
        Event::Frame { source, .. } if *source != Source::Packet => Some(*round),
        _ => None,
    };
    let last = rig.events.iter().filter_map(concealed_at).max();
    assert!(last.unwrap_or(0) < 50, "{last:?}");
}

#[test]
fn numbers_can_wrap_jump_and_start_again() {
    let packets = packets(&speech(3.0), 1);
    let mut rig = Rig::small();
    let starts = [u64::MAX - 49, 7_000_000, 0, u64::MAX / 2 + 3, 1 << 40];
    for (n, start) in starts.into_iter().enumerate() {
        for (sequence, opus) in &packets[n * 50..(n + 1) * 50] {
            rig.insert(1, start.wrapping_add(sequence - n as u64 * 50), false, opus);
            rig.round();
        }
    }
    let counters = rig.counters();
    // The first packet of every new numbering is not trusted yet.
    assert_eq!(counters.strays, 4);
    assert_eq!(rig.stops(), [Stop::Jump; 4]);
    assert!(concealed(&counters) <= 4 * 3 * FRAME as u64, "{counters:?}");
    assert!(counters.from_packets >= 240 * FRAME as u64, "{counters:?}");
}

#[test]
fn one_absurd_number_changes_nothing() {
    let packets = packets(&speech(1.0), 1);
    let mut rig = Rig::small();
    for (sequence, opus) in &packets {
        rig.insert(1, *sequence, false, opus);
        if *sequence == 50 {
            for number in [u64::MAX - 999, u64::MAX / 2, 1 << 62, 1_000_000] {
                assert_eq!(rig.insert(1, number, true, opus), Arrived::Stray);
            }
        }
        rig.round();
    }
    assert_eq!(concealed(&rig.counters()), 0);
    assert_eq!(rig.stops(), []);
}

#[test]
fn speech_ends_with_and_without_its_last_packet() {
    let packets = packets(&speech(2.0), 1);
    let mut rig = Rig::small();
    let spurt = |rig: &mut Rig, from: usize, last: bool| {
        for (sequence, opus) in &packets[from..from + 40] {
            rig.insert(1, *sequence, last && *sequence == from as u64 + 39, opus);
            rig.round();
        }
        rig.rounds(30);
    };
    spurt(&mut rig, 0, true);
    assert_eq!(concealed(&rig.counters()), 0);
    assert_eq!(rig.round(), [0.0; FRAME]);
    // The numbers run on through silence.
    spurt(&mut rig, 70, false);
    let fade = PlayoutConfig::default().conceal.fade_to.as_millis() as u64 * 48;
    assert_eq!(concealed(&rig.counters()), fade);
    assert_eq!(rig.round(), [0.0; FRAME]);
    spurt(&mut rig, 140, true);
    assert_eq!(
        rig.stops(),
        [Stop::Terminator, Stop::Lost, Stop::Terminator]
    );
    assert_eq!(rig.counters().from_packets, 120 * FRAME as u64);
}

/// Somebody can speak before the loudspeaker is ready, and right after the volume was changed.
#[test]
fn a_volume_that_was_chosen_in_silence_counts_from_the_first_sample() {
    let packets = packets(&speech(1.0), 1);
    let quiet: [fn(&mut Playout); 2] = [|p| p.set_volume(0.0), |p| p.set_deafened(true)];
    for choose in quiet {
        for rounds in [0, 20] {
            let mut rig = Rig::small();
            rig.rounds(rounds);
            choose(&mut rig.playout);
            for (sequence, opus) in &packets {
                rig.insert(1, *sequence, false, opus);
                rig.round();
            }
            assert!(rig.sound.iter().all(|sample| *sample == 0.0), "{rounds}");
            assert!(rig.counters().from_packets > 90 * FRAME as u64);
        }
    }
}

/// The first packet of somebody and the choice to mute them can come in the same round, in that order.
/// Also with a later word, after they were heard.
#[test]
fn a_level_counts_for_all_that_was_not_heard_yet() {
    let packets = packets(&speech(1.0), 1);
    let mute = Level {
        muted: true,
        ..Level::default()
    };
    // Two words with a pause. Returns the rounds with sound.
    let play = |muted_in: Option<usize>| {
        let mut rig = Rig::small();
        for round in 0..160 {
            let packet = match round {
                10..40 => Some((round, round == 39)),
                90..120 => Some((round, round == 119)),
                _ => None,
            };
            if let Some((sequence, last)) = packet {
                rig.insert(1, sequence as u64, last, &packets[sequence % 50 + 10].1);
            }
            if muted_in == Some(round) {
                rig.playout.set_level(1, mute).unwrap();
            }
            rig.round();
        }
        let rounds = rig.sound.chunks(FRAME).enumerate();
        let loud = rounds.filter(|(_, sound)| sound.iter().any(|sample| *sample != 0.0));
        loud.map(|(round, _)| round).collect::<Vec<_>>()
    };
    let heard = play(None);
    let second = *heard.iter().find(|round| **round >= 90).unwrap();
    assert!(heard[0] < 20 && second < 100, "{heard:?}");
    assert_eq!(play(Some(heard[0])), [0; 0]);
    assert!(play(Some(second)).iter().all(|round| *round < 90));
}

/// Brmble before this one counts what it sends, so after silence its numbers go on where they were.
#[test]
fn speech_after_silence_without_numbers_is_complete() {
    for units in [1, 2] {
        let packets = packets(&speech(2.0), units);
        // Less than 40 ms could be the network, and nobody pauses for so short.
        for pause in (4..=130).step_by(units) {
            let mut rig = Rig::small();
            for spurt in packets.chunks(40 / units) {
                for (n, (sequence, opus)) in spurt.iter().enumerate() {
                    rig.insert(1, *sequence, n + 1 == spurt.len(), opus);
                    rig.rounds(units);
                }
                rig.rounds(pause);
            }
            rig.rounds(10);
            let counters = rig.counters();
            assert_eq!(counters.from_packets, 200 * FRAME as u64, "{pause}");
            assert_eq!(concealed(&counters), 0, "{pause}");
        }
    }
}

#[test]
fn an_old_last_packet_does_not_end_new_speech() {
    let packets = packets(&speech(2.0), 1);
    let mut rig = Rig::small();
    for (sequence, opus) in &packets {
        if (40..70).contains(sequence) {
            rig.round();
            continue;
        }
        rig.insert(1, *sequence, *sequence == 39, opus);
        if *sequence == 90 {
            rig.insert(1, 39, true, &packets[39].1);
        }
        rig.round();
    }
    assert_eq!(rig.stops(), [Stop::Terminator]);
    assert_eq!(concealed(&rig.counters()), 0);
}

#[test]
fn two_ends_of_speech_can_wait_at_the_same_time() {
    let packets = packets(&speech(1.0), 1);
    let mut rig = Rig::small();
    // The network stood still, and two whole pieces of speech come at once.
    for (first, last) in [(0, 19), (35, 54)] {
        for sequence in first..=last {
            let opus = &packets[sequence as usize].1;
            rig.insert(1, sequence, sequence == last, opus);
        }
    }
    rig.rounds(100);
    assert_eq!(rig.stops(), [Stop::Terminator; 2]);
    assert_eq!(concealed(&rig.counters()), 0);
}

#[test]
fn a_last_packet_that_comes_too_late_does_not_end_the_next_speech() {
    let packets = packets(&speech(1.0), 1);
    let mut rig = Rig::small();
    // Speech ends with 39, which comes when the next piece, from 45 on, is playing.
    for (sequence, opus) in &packets[..80] {
        if !(39..45).contains(sequence) {
            rig.insert(1, *sequence, *sequence == 79, opus);
        }
        if *sequence == 60 {
            rig.insert(1, 39, true, &packets[39].1);
        }
        rig.round();
    }
    rig.rounds(20);
    assert_eq!(rig.stops(), [Stop::Terminator]);
    assert_eq!(rig.counters().spurts, 1);
}

#[test]
fn a_talker_can_count_from_0_again_at_any_time() {
    let packets = packets(&speech(2.0), 1);
    // Official Mumble does so when its sound input restarts. The new numbers were used less than a
    // second ago, so they look like copies.
    for (before, pause) in [(50, 0), (90, 0), (50, 20)] {
        let mut rig = Rig::small();
        for (sequence, opus) in &packets[..before] {
            let last = pause > 0 && *sequence == before as u64 - 1;
            rig.insert(1, *sequence, last, opus);
            rig.round();
        }
        rig.rounds(pause);
        let old = rig.counters().from_packets;
        for (sequence, opus) in &packets[100..200] {
            rig.insert(1, sequence - 100, false, opus);
            rig.round();
            if let Some(playhead) = rig.playout.playhead(1) {
                let sequence = playhead.sequence as i64;
                assert!((-1..200).contains(&sequence), "{playhead:?}");
            }
        }
        let counters = rig.counters();
        let frames = (counters.from_packets - old) / FRAME as u64;
        assert!(frames >= 95, "{before} {pause}: {counters:?}");
        assert_eq!(counters.duplicates, 0);
        // Only in the middle of speech, one number is not enough to be sure.
        assert_eq!(counters.strays, u64::from(pause == 0));
    }
}

#[test]
fn speech_that_comes_twice_plays_once() {
    let packets = packets(&speech(1.0), 1);
    let mut rig = Rig::small();
    for (sequence, opus) in &packets[..50] {
        rig.insert(1, *sequence, *sequence == 49, opus);
        rig.round();
    }
    // The same packets on a second path, 300 ms later and at the pace of speech.
    for (sequence, opus) in &packets[20..50] {
        let arrived = rig.insert(1, *sequence, *sequence == 49, opus);
        assert_eq!(arrived, Arrived::Duplicate);
        rig.round();
    }
    rig.rounds(20);
    assert_eq!(rig.counters().from_packets, 50 * FRAME as u64);
    assert_eq!(rig.stops(), [Stop::Terminator]);
}

#[test]
fn who_is_muted_stays_silent_when_everybody_goes() {
    let packets = packets(&speech(1.0), 1);
    let mut rig = Rig::small();
    let level = Level {
        muted: true,
        ..Level::default()
    };
    rig.playout.set_level(1, level).unwrap();
    for (sequence, opus) in &packets[..50] {
        rig.insert(1, *sequence, false, opus);
        rig.round();
    }
    rig.playout.clear();
    rig.rounds(5);
    assert_eq!(rig.playout.talkers(), 0);
    assert!(rig.sound.iter().all(|sample| *sample == 0.0));
}

/// A talker whose clock runs 0.4% fast, so playback is fast too and now and then needs two frames in
/// one round. Returns for every round how many deep gaps began, the deep frames, and all concealed
/// ones.
fn fast_talker(
    rounds: u64,
    lost: impl Fn(u64) -> bool,
    budget: impl Fn(u64) -> Budget,
) -> Vec<(usize, usize, usize)> {
    let packets = packets(&speech(4.0), 1);
    let mut rig = Rig::deep(4);
    let mut sequence = 0;
    for round in 0..rounds {
        while sequence * 996 / 1000 <= round {
            if !lost(sequence) {
                let opus = &packets[sequence as usize % packets.len()].1;
                rig.insert(1, sequence, false, opus);
            }
            sequence += 1;
        }
        rig.budget = budget(round);
        rig.round();
    }
    let mut used = vec![(0, 0, 0); rounds as usize];
    let mut before = Source::Packet;
    for (round, event) in &rig.events {
        let Event::Frame { source, .. } = event else {
            continue;
        };
        let used = &mut used[*round as usize];
        if *source == Source::Deep {
            used.0 += usize::from(before != Source::Deep);
            used.1 += 1;
        }
        used.2 += usize::from(*source != Source::Packet);
        before = *source;
    }
    used
}

#[test]
fn every_deep_frame_is_paid_for() {
    let budget = Budget {
        starts: 1,
        frames: 1,
    };
    let used = fast_talker(3000, |sequence| sequence % 20 >= 10, |_| budget);
    assert!(used.iter().any(|(_, _, all)| *all == 2), "nothing to test");
    assert_eq!(used.iter().map(|(_, deep, _)| *deep).max(), Some(1));
}

#[test]
fn a_packet_in_between_makes_it_a_new_gap() {
    let packets = packets(&speech(3.0), 1);
    let mut rig = Rig::deep(4);
    for (sequence, opus) in &packets[..250] {
        rig.insert(1, *sequence, false, opus);
        rig.round();
    }
    let (mut sources, mut taken_back) = (Vec::new(), Vec::new());
    let mut render = |rig: &mut Rig, count: usize, budget: Budget| {
        let now = Duration::from_millis(rig.round * 10 + 5);
        let mut note = |event| match event {
            Event::Frame {
                source, samples, ..
            } => sources.push((source, samples)),
            Event::TakenBack { samples, .. } => taken_back.push(samples),
            _ => {}
        };
        let mut out = [0.0; FRAME];
        rig.playout
            .render_with(&mut out[..count], now, budget, &mut note);
    };
    // 250 comes when half of its concealment has played, and 251 is lost.
    render(&mut rig, FRAME / 2, Budget::UNLIMITED);
    rig.insert(1, 250, false, &packets[250].1);
    let budget = Budget {
        starts: 0,
        frames: 5,
    };
    render(&mut rig, FRAME, budget);
    let [replaced] = taken_back[..] else {
        panic!("{taken_back:?}");
    };
    assert_eq!(rig.counters().taken_back, replaced as u64);
    assert!((FRAME / 4..FRAME).contains(&replaced), "{replaced}");
    let expected = [
        (Source::Deep, FRAME),
        (Source::Packet, replaced),
        (Source::Plain, FRAME),
    ];
    assert_eq!(sources, expected);
}

#[test]
fn with_enough_budget_every_gap_is_deep() {
    let used = fast_talker(3000, |sequence| sequence % 2 == 1, |_| Budget::UNLIMITED);
    for (round, (_, deep, all)) in used.iter().enumerate() {
        assert_eq!(deep, all, "round {round}");
    }
}

#[test]
fn a_removed_talker_fades_out_and_can_come_back() {
    let packets = packets(&speech(1.0), 1);
    let mut rig = Rig::small();
    for (sequence, opus) in &packets {
        if *sequence == 50 {
            rig.playout.remove(1);
        }
        // From here on it is a new session with the same id.
        rig.insert(1, sequence % 50, false, opus);
        rig.round();
    }
    assert_eq!(rig.stops(), [Stop::Removed]);
    assert_eq!(rig.playout.talkers(), 1);
    rig.playout.clear();
    rig.rounds(3);
    assert_eq!(rig.playout.talkers(), 0);
    assert_eq!(rig.playout.playhead(1), None);
}

#[test]
fn sound_that_was_ready_when_somebody_leaves_counts_once() {
    let packets = packets(&speech(1.0), 1);
    let mut rig = Rig::small();
    for (sequence, opus) in &packets {
        rig.insert(1, *sequence, false, opus);
        rig.round();
    }
    // A short round, so the rest of a frame is ready. Of that only a fade of 5 ms is played.
    let (mut taken_back, mut head) = (Vec::new(), None);
    let mut now = Duration::from_millis(rig.round * 10 + 5);
    for count in [FRAME / 4, FRAME, FRAME, FRAME] {
        if count == FRAME {
            head = head.or(rig.playout.playhead(1));
            rig.playout.remove(1);
        }
        let mut note = |event| {
            if let Event::TakenBack { samples, .. } = event {
                taken_back.push(samples);
            }
        };
        let mut out = [0.0; FRAME];
        rig.playout
            .render_with(&mut out[..count], now, rig.budget, &mut note);
        now += Duration::from_micros(count as u64 * 1_000 / 48);
    }
    // All that was decoded, without what was heard, the 16 samples around that and the fade.
    let head = head.unwrap();
    let heard = head.sequence as usize * FRAME + head.samples;
    let ready = rig.counters().from_packets as usize - heard;
    assert_eq!(taken_back, [ready - 16 - 240]);
    assert_eq!(rig.counters().taken_back, taken_back[0] as u64);
}

/// The next one with this id is somebody else, whom nobody muted.
#[test]
fn a_level_goes_with_whoever_leaves() {
    let packets = packets(&speech(1.0), 1);
    let muted = Level {
        muted: true,
        ..Level::default()
    };
    for speaks in [true, false] {
        let mut rig = Rig::small();
        rig.playout.set_level(1, muted).unwrap();
        for (sequence, opus) in packets.iter().filter(|_| speaks) {
            rig.insert(1, *sequence, false, opus);
            rig.round();
        }
        rig.playout.remove(1);
        rig.rounds(10);
        assert!(rig.sound.iter().all(|sample| *sample == 0.0));
        for (sequence, opus) in &packets {
            rig.insert(1, *sequence, false, opus);
            rig.round();
        }
        assert!(rig.sound.iter().any(|sample| sample.abs() > 0.05));
    }
}

#[test]
fn a_thousand_people_come_and_go_in_a_few_places() {
    let packets = packets(&speech(0.5), 1);
    let mut rig = Rig::small();
    for talker in 0..1000 {
        for (sequence, opus) in &packets[..5] {
            rig.insert(talker, *sequence, *sequence == 4, opus);
            rig.round();
        }
        if talker % 3 == 0 {
            rig.round();
            rig.playout.remove(talker);
        }
        assert!(rig.playout.talkers() <= 4);
    }
    let counters = rig.counters();
    assert_eq!(counters.no_room, 0, "{counters:?}");
    assert_eq!(counters.from_packets, 5000 * FRAME as u64);
}

#[test]
fn who_is_talking_keeps_the_place() {
    let packets = packets(&speech(0.5), 1);
    let mut rig = Rig::small();
    for (sequence, opus) in &packets {
        for talker in 0..6 {
            let expected = if talker < 4 {
                Arrived::Stored
            } else {
                Arrived::NoRoom
            };
            assert_eq!(rig.insert(talker, *sequence, false, opus), expected);
        }
        rig.round();
    }
    rig.rounds(6100);
    assert_eq!(
        rig.playout.talkers(),
        0,
        "silence for a minute frees the places"
    );
}

#[test]
fn volume_mute_and_deafen() {
    let packets = packets(&speech(4.0), 1);
    let sound = |change: &dyn Fn(&mut Playout)| {
        let mut rig = Rig::small();
        change(&mut rig.playout);
        for (sequence, opus) in &packets {
            rig.insert(1, *sequence, false, opus);
            rig.round();
        }
        rig.sound
    };
    let level = |volume: f32, muted: bool| Level { volume, muted };
    let normal = sound(&|_| {});
    let half = sound(&|playout| playout.set_level(1, level(0.5, false)).unwrap());
    let master = sound(&|playout| playout.set_volume(0.5));
    // The volume of everything glides from its default at the start.
    for (n, sample) in normal.iter().enumerate().skip(4800) {
        assert_eq!(half[n], sample * 0.5);
        assert_eq!(master[n], sample * 0.5);
    }
    let muted = sound(&|playout| playout.set_level(1, level(1.0, true)).unwrap());
    assert!(muted.iter().all(|sample| *sample == 0.0));
    let deafened = sound(&|playout| playout.set_deafened(true));
    assert!(deafened[4800..].iter().all(|sample| *sample == 0.0));
    let other = sound(&|playout| playout.set_level(2, level(0.0, true)).unwrap());
    assert_eq!(other, normal);
}

/// Two people shout, nobody asks for sound for seven seconds, and then others speak: one who needs no limit, and
/// two who do. After that time the old peaks are below -120 dB, which counts as over.
#[test]
fn the_limiter_forgets_loud_talkers_while_nobody_asks() {
    let voice = speech(2.0);
    let peak = voice.iter().fold(0.0f32, |peak, x| peak.max(x.abs()));
    let as_loud_as = |level: f32, part: &[f32]| {
        let part: Vec<f32> = part.iter().map(|x| x * level / peak).collect();
        packets(&part, 1)
    };
    let loud = [
        as_loud_as(0.9, &voice[..48_000]),
        as_loud_as(0.9, &voice[48_000..]),
    ];
    let quiet = [as_loud_as(0.3, &voice[..48_000])];
    let sound = |muted: bool, after: &[Vec<(u64, Vec<u8>)>]| {
        let mut rig = Rig::small();
        for (talker, packets) in (1..).zip(&loud) {
            let level = Level { volume: 1.0, muted };
            rig.playout.set_level(talker, level).unwrap();
            assert_eq!(packets.len(), 100);
        }
        for n in 0..100 {
            for (talker, packets) in (1..).zip(&loud) {
                rig.insert(talker, packets[n].0, n == 99, &packets[n].1);
            }
            rig.round();
        }
        let limited = rig.counters().limited;
        assert_eq!(limited == 0, muted);
        let now = Duration::from_millis(rig.round * 10 + 5);
        rig.playout.skip(now, 700 * FRAME, &mut |_| ());
        rig.round += 700;
        let start = rig.sound.len();
        for n in 0..100 {
            for (talker, packets) in (3..).zip(after) {
                rig.insert(talker, packets[n].0, false, &packets[n].1);
            }
            rig.round();
        }
        let limited = rig.counters().limited - limited;
        (rig.sound.split_off(start), limited)
    };
    let (alone, limited) = sound(true, &quiet);
    assert!(power(&alone) > 0.0);
    assert_eq!(limited, 0);
    assert_eq!(sound(false, &quiet), (alone, 0));

    let (fresh, limited) = sound(true, &loud);
    assert!(limited > 0);
    assert_eq!(sound(false, &loud).0, fresh);
}

/// Ten talkers all lose the same three packets.
fn shared_loss(budget: Budget) -> Rig {
    let packets = packets(&speech(1.0), 1);
    let mut rig = Rig::deep(10);
    rig.budget = budget;
    for (sequence, opus) in &packets {
        for talker in 0..10 {
            if !(50..53).contains(sequence) {
                rig.insert(talker, *sequence, false, opus);
            }
        }
        rig.round();
    }
    rig
}

#[test]
fn deep_concealment_starts_a_few_at_a_time_and_goes_on() {
    let rig = shared_loss(Budget {
        starts: 2,
        frames: 10,
    });
    let mut deep: Vec<(u64, usize)> = Vec::new();
    for (round, event) in &rig.events {
        if let Event::Frame { source, .. } = event
            && *source == Source::Deep
        {
            match deep.last_mut() {
                Some((last, count)) if last == round => *count += 1,
                _ => deep.push((*round, 1)),
            }
        }
    }
    let counts: Vec<usize> = deep.iter().map(|(_, count)| *count).collect();
    assert_eq!(counts, [2, 4, 6]);
    assert_eq!(concealed(&rig.counters()), 30 * FRAME as u64);
    assert_eq!(rig.counters().over_budget, 3);
    assert_eq!(shared_loss(Budget::NONE).counters().deep, 0);
    assert_eq!(shared_loss(Budget::UNLIMITED).counters().plain, 0);
}

#[test]
fn nobody_spends_time_on_a_muted_talker() {
    let packets = packets(&speech(1.0), 1);
    let mut rig = Rig::deep(4);
    let muted = Level {
        muted: true,
        ..Level::default()
    };
    rig.playout.set_level(1, muted).unwrap();
    for (sequence, opus) in packets.iter().filter(|(sequence, _)| sequence % 10 != 9) {
        while rig.round < *sequence {
            rig.round();
        }
        rig.insert(1, *sequence, false, opus);
        rig.round();
    }
    assert_eq!(rig.counters().deep, 0);
    assert!(rig.counters().plain > 0);
}

#[test]
fn the_budget_fits_in_the_time() {
    let us = Duration::from_micros;
    let costs = Costs {
        talker: us(60),
        deep_start: us(2000),
        deep_next: us(150),
    };
    for (time, talkers) in [
        (3000, 1),
        (3000, 10),
        (5000, 10),
        (5000, 40),
        (100, 3),
        (0, 0),
    ] {
        let budget = Budget::fit(us(time), talkers, &costs);
        let going_on = budget.frames - budget.starts;
        let spent = costs.talker * talkers as u32
            + costs.deep_start * budget.starts as u32
            + costs.deep_next * going_on as u32;
        assert!(
            budget == Budget::NONE || spent <= us(time),
            "{time} {talkers} {budget:?}"
        );
    }
    // The advice in the README.
    let costs_here = Costs {
        talker: us(70),
        deep_start: us(1400),
        deep_next: us(150),
    };
    assert_eq!(
        Budget::fit(us(5000), 10, &costs_here),
        Budget {
            starts: 2,
            frames: 12
        }
    );
    assert_eq!(
        Budget::fit(us(3000), 1, &costs),
        Budget {
            starts: 1,
            frames: 2
        }
    );
}

#[test]
fn a_gap_is_filled_with_something_like_the_speech_around_it() {
    let packets = packets(&speech(2.0), 1);
    let play = |lost: std::ops::Range<u64>| {
        let mut rig = Rig::deep(4);
        for (sequence, opus) in &packets {
            if !lost.contains(sequence) {
                rig.insert(1, *sequence, false, opus);
            }
            rig.round();
        }
        rig
    };
    let (whole, gap) = (play(0..0), play(100..103));
    let range = 100 * FRAME + 600..102 * FRAME + 600;
    let ratio = power(&gap.sound[range.clone()]) / power(&whole.sound[range]);
    assert!((0.1..4.0).contains(&ratio), "{ratio}");
    // The gap did not change the delay.
    let after = 110 * FRAME..180 * FRAME;
    let error: Vec<f32> = gap.sound[after.clone()]
        .iter()
        .zip(&whole.sound[after.clone()])
        .map(|(a, b)| a - b)
        .collect();
    assert!(power(&error) < 0.01 * power(&whole.sound[after]));
}

/// Plain concealment can be 13 dB softer than what was said, as in the place of the test above, and Mumble has the same.
/// So this does not compare with the speech, but bit for bit with a decoder beside it that loses the same packets.
#[test]
fn a_gap_is_filled_with_all_that_plain_concealment_gives() {
    let packets = packets(&speech(3.0), 1);
    // Once in nearly each of the ten sounds of the speech.
    for first in (100..200).step_by(10) {
        let mut rig = patient_with(ConcealConfig {
            deep: false,
            ..ConcealConfig::default()
        });
        let mut decoder = Decoder::new().unwrap();
        let mut expected = Vec::new();
        for (sequence, opus) in &packets {
            let mut out = [0.0; MAX_PACKET_SAMPLES];
            // 30 ms, so it ends before the fade begins.
            if (first..first + 3).contains(sequence) {
                let gap = &mut out[..FRAME];
                decoder.conceal(Concealment::Plain, gap).unwrap();
            } else {
                rig.insert(1, *sequence, false, opus);
                let packet = Packet::parse(opus).unwrap();
                decoder.decode(&packet, &mut out).unwrap();
            }
            expected.extend_from_slice(&out[..FRAME]);
            rig.round();
        }
        assert_eq!(rig.counters().plain, 3 * FRAME as u64);
        let heard = &rig.sound;
        let from = first as usize * FRAME;
        // Where the sound before the gap is, without the fade at its start.
        let before = &expected[FRAME..from];
        let start = (0..10 * FRAME)
            .find(|start| heard[start + FRAME..][..before.len()] == *before)
            .expect("the sound before the gap");
        // The gap, and 170 ms after it.
        let part = from..from + 20 * FRAME;
        assert!(heard[start..][part.clone()] == expected[part], "{first}");
    }
}

#[test]
fn the_copy_in_the_next_packet_is_used_if_playback_waits_for_it() {
    let config = EncoderConfig {
        application: Application::Voip,
        fec: true,
        expected_loss: 20,
        ..EncoderConfig::new(32_000)
    };
    let packets = encode(config, &speech(6.0), FRAME);
    let play = |wait_for_fec: bool| {
        let mut config = PlayoutConfig {
            talkers: 1,
            ..PlayoutConfig::default()
        };
        config.delay.wait_for_fec = wait_for_fec;
        let mut rig = Rig::new(config);
        for (n, opus) in packets.iter().enumerate() {
            if n % 12 != 11 {
                rig.insert(1, n as u64, false, opus);
            }
            rig.round();
        }
        rig.counters()
    };
    let (without, with) = (play(false), play(true));
    // Both have some delay to spare in the first seconds.
    assert!(with.from_fec > 2 * without.from_fec, "{with:?} {without:?}");
    assert!(
        concealed(&with) < concealed(&without) / 2,
        "{with:?} {without:?}"
    );
}

/// Always as long behind as it takes until the copy of a packet is there, with nothing to learn about the delay.
fn patient() -> Rig {
    patient_with(ConcealConfig::default())
}

fn patient_with(conceal: ConcealConfig) -> Rig {
    let mut config = PlayoutConfig {
        talkers: 4,
        conceal,
        ..PlayoutConfig::default()
    };
    config.delay.margin = Duration::from_millis(40);
    config.delay.start = Duration::ZERO;
    Rig::new(config)
}

#[test]
fn what_is_lost_comes_back_from_the_copies() {
    let packets = packets(&speech(6.0), 1);
    let play = |packets: &[(u64, Vec<u8>)], lost: &dyn Fn(u64) -> bool| {
        let mut rig = patient();
        for (sequence, opus) in packets {
            if !lost(*sequence) {
                rig.insert(1, *sequence, false, opus);
            }
            rig.round();
        }
        rig
    };
    let sent = with_copies(&packets);
    let all = play(&packets, &|_| false);
    assert_eq!(all.counters().copies, 0);
    // A copy that nobody needs changes nothing.
    let with = play(&sent, &|_| false);
    assert_eq!((&with.sound, with.counters()), (&all.sound, all.counters()));
    // 20 ms at a time: nobody can hear that. So seldom that playback does not wait longer for it.
    let twenty = |sequence: u64| (6..8).contains(&(sequence % 100));
    let repaired = play(&sent, &twenty);
    let counters = repaired.counters();
    assert_eq!(counters.copies, 2 * (packets.len() / 100) as u64);
    assert_eq!(counters.late + counters.duplicates, 0, "{counters:?}");
    assert!(repaired.sound == all.sound);
    assert!(concealed(&play(&packets, &twenty).counters()) > 0);
    // At the very start speech begins later, and is complete.
    let counters = play(&sent, &|sequence| sequence < 2).counters();
    assert_eq!((counters.copies, concealed(&counters)), (2, 0));
    // Of 40 ms the first half is in packets that are lost too.
    let counters = play(&sent, &|sequence| sequence % 25 >= 21).counters();
    let half = 2 * (packets.len() / 25 * FRAME) as u64;
    assert!(
        concealed(&counters).abs_diff(half) <= 2 * FRAME as u64,
        "{counters:?}"
    );
}

/// A copy that comes too late for its packet, or does not belong to it, is no reason to do anything.
#[test]
fn only_a_missing_packet_is_taken_from_a_copy() {
    let other = packets(&vowel(4.0), 1);
    let packets = packets(&speech(4.0), 1);
    let play = |sent: &dyn Fn(usize) -> Vec<u8>, twice: bool| {
        let mut rig = patient();
        for (n, (sequence, opus)) in packets.iter().enumerate() {
            assert_eq!(rig.insert(1, *sequence, false, &sent(n)), Arrived::Stored);
            if twice {
                let again = rig.insert(1, *sequence, false, opus);
                assert_eq!(again, Arrived::Duplicate);
            }
            rig.round();
        }
        rig
    };
    let plain = play(&|n| packets[n].1.clone(), false);
    // Copies of something else that was never said.
    let mut room = [0; MAX_PACKET_BYTES];
    let false_copies: Vec<Vec<u8>> = (0..packets.len())
        .map(|n| {
            let mut copier = Copier::default();
            let opus = &packets[n].1;
            let Some(before) = n.checked_sub(2) else {
                return opus.clone();
            };
            copier.keep(packets[before].0, &other[before].1);
            let sent = copier.attach(packets[n].0, opus, &mut room);
            sent.expect("both are packets of 10 ms").to_vec()
        })
        .collect();
    let with = play(&|n| false_copies[n].clone(), false);
    assert_eq!(with.counters(), plain.counters());
    assert_eq!(with.sound, plain.sound);
    // A packet that comes a second time without its copy is still the same one.
    let sent = with_copies(&packets);
    let twice = play(&|n| sent[n].1.clone(), true);
    assert_eq!(twice.counters().duplicates, packets.len() as u64);
    assert_eq!(twice.sound, plain.sound);
}

/// When each piece of this talker plays, as its number with the round.
fn times(rig: &Rig, who: u32) -> Vec<(u64, u64)> {
    let time = |(round, event): &(u64, Event)| match event {
        Event::Frame {
            talker, sequence, ..
        } if *talker == who => Some((*sequence, *round)),
        _ => None,
    };
    rig.events.iter().filter_map(time).collect()
}

/// Somebody who loses much makes nobody else wait, not while they talk and not when they fell silent.
#[test]
fn the_wait_for_copies_belongs_to_one_talker() {
    let said = packets(&speech(12.0), 1);
    let sent = with_copies(&said);
    // Their words end after 3 s. The other goes on for 9 s.
    let play = |unlucky: bool, lucky: bool| {
        let mut rig = Rig::small();
        for (n, (sequence, opus)) in sent.iter().enumerate() {
            if unlucky && n < 300 && n % 8 < 6 {
                rig.insert(1, *sequence, n == 299, opus);
            }
            if lucky {
                rig.insert(2, *sequence, false, opus);
            }
            rig.round();
        }
        rig
    };
    let (both, alone) = (play(true, true), play(false, true));
    assert!(both.counters().copies > 50, "{:?}", both.counters());
    assert_eq!(times(&both, 2), times(&alone, 2));
    // And the other way round.
    assert_eq!(times(&both, 1), times(&play(true, false), 1));
    // Nobody else is there to be mixed with after the first talker is done, so there every sample is the same.
    let after = both.sound.len() / 2;
    assert!(both.sound[after..] == alone.sound[after..]);
}

/// Playback goes 20 ms further behind while packets with copies get lost, and comes back.
#[test]
fn playback_waits_for_copies_while_packets_get_lost() {
    let said = packets(&speech(24.0), 1);
    let sent = with_copies(&said);
    // From 4 to 12 s two of every 20 packets are lost.
    let lost = |n: usize| (400..1200).contains(&n) && n % 20 < 2;
    let play = |packets: &[(u64, Vec<u8>)]| {
        let mut rig = Rig::small();
        for (n, (sequence, opus)) in packets.iter().enumerate() {
            if !lost(n) {
                rig.insert(1, *sequence, false, opus);
            }
            rig.round();
        }
        rig
    };
    let (with, without) = (play(&sent), play(&said));
    let behind = |rig: &Rig, number: u64| {
        let time = times(rig, 1).into_iter().find(|(n, _)| *n == number);
        time.map(|(_, round)| round as i64 - number as i64)
    };
    let later = |number| behind(&with, number).unwrap() - behind(&without, number).unwrap();
    assert_eq!([later(390), later(1190), later(2390)], [0, 2, 0]);
    assert_eq!(without.counters().copies, 0);
    // The first few get lost before playback knows that it has to wait.
    let count = with.counters().copies;
    assert!((70..=80).contains(&count), "{:?}", with.counters());
    assert!(concealed(&with.counters()) < concealed(&without.counters()) / 5);
}

/// Our sender never puts a copy of the last speech into the next. Whoever does it gets nothing for it.
#[test]
fn a_copy_never_crosses_the_end_of_speech() {
    let said = packets(&speech(4.0), 1);
    let sent = with_copies(&said);
    // One piece ends with number 199, the next begins at once with 200. Number 198 got lost.
    let play = |packets: &[(u64, Vec<u8>)]| {
        let mut rig = patient();
        for (n, (sequence, opus)) in packets.iter().enumerate() {
            if n != 198 {
                rig.insert(1, *sequence, n == 199, opus);
            }
            rig.round();
        }
        rig
    };
    let (with, without) = (play(&sent), play(&said));
    assert_eq!(with.counters(), without.counters());
    assert!(with.sound == without.sound);
    assert_eq!(with.counters().copies, 0);
    // Without the end it comes back.
    let mut rig = patient();
    for (n, (sequence, opus)) in sent.iter().enumerate() {
        if n != 198 {
            rig.insert(1, *sequence, false, opus);
        }
        rig.round();
    }
    assert_eq!(rig.counters().copies, 1);
}

/// A later packet overtakes an earlier one and says something else about it than what it was.
#[test]
fn the_packet_itself_wins_over_its_copy() {
    let other = packets(&vowel(4.0), 1);
    let said = packets(&speech(4.0), 1);
    let mut room = [0; MAX_PACKET_BYTES];
    let play = |with_false_copies: bool, room: &mut [u8; MAX_PACKET_BYTES]| {
        let mut rig = patient();
        for n in 0..said.len() {
            // Number 98 comes after 100, which claims to have it, and so on. Both are in time. It is seldom enough
            // that playback does not wait longer for copies.
            let n = match n % 100 {
                98 if n + 2 < said.len() => n + 2,
                0 if n > 0 => n - 2,
                _ => n,
            };
            let (sequence, opus) = &said[n];
            let mut sent = opus.clone();
            if with_false_copies && n >= 2 && n % 100 == 0 {
                let mut copier = Copier::default();
                copier.keep(sequence - 2, &other[n - 2].1);
                sent = copier.attach(*sequence, opus, room).unwrap().to_vec();
            }
            let arrived = rig.insert(1, *sequence, false, &sent);
            let after_copy = with_false_copies && n % 100 == 98 && n + 2 < said.len();
            let expected = if after_copy {
                Arrived::Duplicate
            } else {
                Arrived::Stored
            };
            assert_eq!(arrived, expected, "{n}");
            rig.round();
        }
        rig
    };
    let (with, without) = (play(true, &mut room), play(false, &mut room));
    assert_eq!(with.counters().copies, said.len() as u64 / 100 - 1);
    assert_eq!((with.counters().strays, with.counters().discarded), (0, 0));
    assert!(with.sound == without.sound);
}

/// A packet that a copy of it overtook is still a packet: what it carries itself is used, and when it came says how
/// slow the network is.
#[test]
fn an_overtaken_packet_counts_by_itself_too() {
    let said = packets(&speech(8.0), 1);
    let sent = with_copies(&said);
    // Number 100 is lost, and 104 comes before 102. So 104 has 102, and only 102 has 100.
    let mut rig = patient();
    let order = (0..200).filter(|n| *n != 100).map(|n| match n {
        102 => 104,
        104 => 102,
        n => n,
    });
    for (round, n) in order.enumerate() {
        rig.insert(1, sent[n].0, false, &sent[n].1);
        // The gap of the lost packet passes as well.
        for _ in 0..1 + usize::from(round == 100) {
            rig.round();
        }
    }
    let counters = rig.counters();
    assert_eq!((counters.copies, counters.duplicates), (2, 1));
    assert_eq!(concealed(&counters), 0, "{counters:?}");

    // One in 50 is 40 ms late, so its copy comes first. The delay has to grow as if there were no copies.
    let play = |packets: &[(u64, Vec<u8>)]| {
        let mut rig = Rig::small();
        for n in 0..packets.len() {
            if n % 50 != 10 {
                rig.insert(1, packets[n].0, false, &packets[n].1);
            }
            if n % 50 == 14 {
                rig.insert(1, packets[n - 4].0, false, &packets[n - 4].1);
            }
            rig.round();
        }
        rig
    };
    let (with, without) = (play(&sent), play(&said));
    assert!(with.counters().duplicates >= 15, "{:?}", with.counters());
    // A piece that was missing at first can come in two parts, so look between those moments.
    let steady = |rig: &Rig| -> Vec<(u64, u64)> {
        let times = times(rig, 1).into_iter();
        times.filter(|(number, _)| number % 50 >= 25).collect()
    };
    assert_eq!(steady(&with), steady(&without));
}

/// Whoever counts from 0 again says something else with the same numbers, also if those came as copies before.
#[test]
fn a_talker_can_count_again_over_numbers_that_came_as_copies() {
    let said = packets(&speech(2.0), 1);
    let sent = with_copies(&said);
    for pause in [0, 20] {
        let mut rig = patient();
        // The first two are lost, so they only come as copies.
        for (n, (sequence, opus)) in sent[..80].iter().enumerate() {
            if n >= 2 {
                rig.insert(1, *sequence, pause > 0 && n == 79, opus);
            }
            rig.round();
        }
        rig.rounds(pause);
        let before = rig.counters();
        assert_eq!((before.copies, before.duplicates), (2, 0));
        for (n, (_, opus)) in said[100..150].iter().enumerate() {
            let arrived = rig.insert(1, n as u64, n == 49, opus);
            // Only in the middle of speech, one number is not enough to be sure.
            let expected = if n == 0 && pause == 0 {
                Arrived::Stray
            } else {
                Arrived::Stored
            };
            assert_eq!(arrived, expected, "{pause} {n}");
            rig.round();
        }
        rig.rounds(20);
        let frames = (rig.counters().from_packets - before.from_packets) / FRAME as u64;
        assert!(frames >= 50 - u64::from(pause == 0), "{pause}: {frames}");
    }
}

/// Playback only repeats a piece of the sound to get further behind if a packet itself was late.
#[test]
fn a_late_copy_is_no_reason_to_hurry() {
    let said = packets(&speech(12.0), 1);
    let sent = with_copies(&said);
    // One in 50 is lost, too few to wait for copies, so those come too late. After 6 s the network becomes a bit
    // slower for one in 5, but all of them are in time.
    let play = |packets: &[(u64, Vec<u8>)]| {
        let mut rig = Rig::small();
        for (n, (sequence, opus)) in packets.iter().enumerate() {
            let slower = if n >= 600 && n % 5 == 0 { 4 } else { 0 };
            if n % 50 != 10 {
                let arrived = rig.playout.insert(&Received {
                    talker: 1,
                    sequence: *sequence,
                    last: false,
                    opus,
                    arrival: Duration::from_millis(rig.round * 10 + slower),
                });
                assert_eq!(arrived, Arrived::Stored);
            }
            rig.round();
        }
        rig
    };
    let (with, without) = (play(&sent), play(&said));
    let (late, repeated) = (with.counters().late, |rig: &Rig| -> Vec<(u64, i32)> {
        let longer = |(round, event): &(u64, Event)| match event {
            Event::Stretched { samples, .. } if *samples > 0 => Some((*round, *samples)),
            _ => None,
        };
        rig.events.iter().filter_map(longer).collect()
    });
    assert!(late >= 20, "{:?}", with.counters());
    assert_eq!((repeated(&with), repeated(&without)), (vec![], vec![]));
    // The delay did grow.
    assert!(with.counters().slower > 48, "{:?}", with.counters());
}

/// A device that takes 1 ms at a time, and a few packets that come `LATER` than the others, a bit too late. What
/// is repeated then makes the delay at most 7 ms longer than they ask for. It was up to 12 ms, whatever was needed.
#[test]
fn packets_that_are_a_bit_late_repeat_a_bit() {
    const ROUND: usize = 48;
    const LATER: u64 = 3;
    let said = packets(&speech(6.0), 1);
    let (mut repeats, mut lates) = (0, 0);
    for first in (300..500).step_by(10) {
        let mut playout = Playout::new(PlayoutConfig::default()).unwrap();
        let mut out = [0.0; ROUND];
        let (mut now, mut next) = (0u64, 0);
        let mut longer = Vec::new();
        while next < said.len() {
            // Every packet has 2 ms of room. That comes back too, so what is needed is up to `LATER`.
            let late = first..first + 3;
            let arrival = |n: usize| n as u64 * 10 + if late.contains(&n) { LATER } else { 0 };
            while next < said.len() && arrival(next) <= now {
                playout.insert(&Received {
                    talker: 1,
                    sequence: said[next].0,
                    last: false,
                    opus: &said[next].1,
                    arrival: Duration::from_millis(arrival(next)),
                });
                next += 1;
            }
            let time = Duration::from_micros(now * 1000 + 500);
            playout.render_with(&mut out, time, Budget::UNLIMITED, &mut |event| {
                if let Event::Stretched { samples, .. } = event
                    && samples > 0
                {
                    longer.push(samples);
                }
            });
            now += 1;
        }
        lates += playout.counters().late;
        repeats += longer.len();
        for samples in longer {
            assert!(samples as u64 <= 48 * (LATER + 7), "{first}: {samples}");
        }
    }
    println!("{lates} late packets, {repeats} repeats");
    assert!(repeats >= 5, "{lates} {repeats}");
}

/// The tunnel can bring more than a datagram. That is refused before anything looks into it.
#[test]
fn a_packet_that_is_too_long_is_refused_with_its_copy() {
    let said = packets(&speech(1.0), 1);
    let sent = with_copies(&said);
    // Zeros at the end are padding of one byte each.
    let padded = |n: usize, length: usize| {
        let (carrier, copy) = (&said[n].1, &said[n - 2].1);
        // A number of 255 stands for 254 bytes and one more number.
        let rest = length - 1 - carrier.len();
        let more = (0..).find(|more| rest - (more + 1) - 254 * more <= 254);
        let more = more.unwrap();
        let mut packet = vec![carrier[0] | 3, 0x41];
        packet.extend(vec![255; more]);
        packet.push((rest - (more + 1) - 254 * more) as u8);
        packet.extend(&carrier[1..]);
        packet.extend([121 << 1 | 1, 2 + copy.len() as u8, b'B', 1]);
        packet.extend(copy);
        packet.extend(vec![0; length - packet.len()]);
        packet
    };
    for (length, arrived) in [
        (MAX_RECEIVED_BYTES, Arrived::Stored),
        (MAX_RECEIVED_BYTES + 1, Arrived::Invalid),
        (5000, Arrived::Invalid),
    ] {
        let mut rig = patient();
        for (n, (sequence, opus)) in sent.iter().enumerate().take(50) {
            match n {
                20 => {}
                22 => assert_eq!(rig.insert(1, *sequence, false, &padded(n, length)), arrived),
                _ => assert_eq!(rig.insert(1, *sequence, false, opus), Arrived::Stored),
            }
            rig.round();
        }
        let copies = rig.counters().copies;
        // The one that was refused is missing too, and 24 has it.
        assert_eq!(copies, 1, "{length}");
        let lost = u64::from(arrived == Arrived::Invalid) * FRAME as u64;
        assert_eq!(concealed(&rig.counters()), lost, "{length}");
    }
}

#[test]
fn a_late_packet_is_the_same_as_its_copy() {
    let packets = packets(&speech(4.0), 1);
    let sent = with_copies(&packets);
    let mut rig = patient();
    for (n, (sequence, opus)) in sent.iter().enumerate() {
        // Every tenth comes 100 ms late, when its copy was played already.
        if n % 10 != 5 {
            rig.insert(1, *sequence, false, opus);
        }
        if n % 10 == 5 && n > 10 {
            let (sequence, opus) = &sent[n - 10];
            assert_eq!(rig.insert(1, *sequence, false, opus), Arrived::Duplicate);
        }
        rig.round();
    }
    let counters = rig.counters();
    assert_eq!(counters.copies, packets.len() as u64 / 10);
    assert_eq!(concealed(&counters) + counters.late, 0, "{counters:?}");
}

#[test]
fn the_queue_is_filled_to_its_level_and_no_further() {
    let packets = packets(&speech(0.5), 1);
    let config = PlayoutConfig {
        talkers: 1,
        ..PlayoutConfig::default()
    };
    let mut playout = Playout::new(config).unwrap();
    let (mut writer, mut reader) = output_queue(2048);
    let mut out = [0.0; 441];
    for (sequence, opus) in &packets {
        let now = Duration::from_millis(sequence * 10 + 5);
        playout.insert(&Received {
            talker: 1,
            sequence: *sequence,
            last: false,
            opus,
            arrival: now - Duration::from_millis(5),
        });
        playout.fill(&mut writer, 700, now, Budget::UNLIMITED);
        assert_eq!(writer.queued(), 700);
        assert_eq!(reader.read(&mut out), 441);
    }
    playout.fill(
        &mut writer,
        usize::MAX,
        Duration::from_secs(1),
        Budget::NONE,
    );
    assert_eq!(writer.queued(), writer.capacity());
    assert_eq!(writer.missed(), 0);
}

/// Something that comes from outside.
#[derive(Debug, Clone)]
enum Step {
    Packet {
        talker: u32,
        sequence: u64,
        last: bool,
        opus: Vec<u8>,
    },
    /// A packet of real speech, some units after the one before it.
    Speech {
        talker: u32,
        step: i64,
        last: bool,
        which: usize,
    },
    Render(usize),
    Remove(u32),
    Clear,
    Volume(u32, f32, bool),
    Deafen(bool),
    NewRounds,
    Resume,
    ShiftRounds(i64),
    /// Time passes without a round.
    Skip(usize),
    /// The network delivers nothing for a while.
    Wait(usize),
}

fn step() -> impl Strategy<Value = Step> {
    let talker = 0..5u32;
    let sequence = prop_oneof![
        any::<u64>(),
        0..100u64,
        (0..100u64).prop_map(|n| u64::MAX - n)
    ];
    let opus = prop::collection::vec(any::<u8>(), 0..1100);
    let speech = (
        talker.clone(),
        prop_oneof![8 => 1..2i64, 2 => -8..12i64, 1 => any::<i64>()],
        prop::bool::weighted(0.05),
        any::<usize>(),
    );
    prop_oneof![
        1 => (talker.clone(), sequence, any::<bool>(), opus).prop_map(
            |(talker, sequence, last, opus)| Step::Packet { talker, sequence, last, opus }
        ),
        12 => speech.prop_map(
            |(talker, step, last, which)| Step::Speech { talker, step, last, which }
        ),
        6 => (1..4097usize).prop_map(Step::Render),
        1 => talker.clone().prop_map(Step::Remove),
        1 => Just(Step::Clear),
        1 => (talker, any::<f32>(), any::<bool>()).prop_map(|(t, v, m)| Step::Volume(t, v, m)),
        1 => any::<bool>().prop_map(Step::Deafen),
        1 => Just(Step::NewRounds),
        1 => Just(Step::Resume),
        1 => prop_oneof![9 => -9600..9600i64, 1 => any::<i64>()].prop_map(Step::ShiftRounds),
        1 => prop_oneof![0..20_000usize, any::<u32>().prop_map(|n| n as usize)].prop_map(Step::Skip),
        1 => (0..100usize).prop_map(Step::Wait),
    ]
}

/// Plays the steps and returns all sound.
fn run(steps: &[Step], real: &[Vec<u8>]) -> (Vec<f32>, Counters) {
    let mut config = PlayoutConfig {
        talkers: 3,
        ..PlayoutConfig::default()
    };
    config.delay.wait_for_fec = steps.len().is_multiple_of(2);
    let mut playout = Playout::new(config).unwrap();
    let mut now = Duration::ZERO;
    let mut next = [0u64; 5];
    let mut sound = Vec::new();
    // Packets that were played, and packets without sound.
    let (mut played, mut empty) = (0, 0);
    let mut out = vec![0.0; 4096];
    for (n, step) in steps.iter().enumerate() {
        let mut render = |playout: &mut Playout, now: &mut Duration, count: usize| {
            *now += Duration::from_micros(count as u64 * 125 / 6);
            let budget = Budget {
                starts: n % 3,
                frames: n % 5,
            };
            let mut made = 0;
            playout.render_with(&mut out[..count], *now, budget, &mut |event| {
                made += 1;
                played += u64::from(is_packet(&event));
            });
            assert!(made < 2000, "{made} events in one round");
            assert!(out[..count].iter().all(|sample| sample.abs() <= 1.0));
            sound.extend_from_slice(&out[..count]);
        };
        match step {
            Step::Packet {
                talker,
                sequence,
                last,
                opus,
            } => {
                let arrived = playout.insert(&Received {
                    talker: *talker,
                    sequence: *sequence,
                    last: *last,
                    opus,
                    arrival: now,
                });
                empty += u64::from(opus.is_empty() && arrived == Arrived::Stored);
            }
            Step::Speech {
                talker,
                step,
                last,
                which,
            } => {
                let next = &mut next[*talker as usize];
                *next = next.wrapping_add_signed(*step);
                playout.insert(&Received {
                    talker: *talker,
                    sequence: *next,
                    last: *last,
                    opus: &real[which % real.len()],
                    arrival: now,
                });
            }
            Step::Render(count) => render(&mut playout, &mut now, *count),
            Step::Wait(count) => {
                for _ in 0..*count {
                    render(&mut playout, &mut now, FRAME);
                }
            }
            Step::Remove(talker) => playout.remove(*talker),
            Step::Clear => playout.clear(),
            Step::Volume(talker, volume, muted) => {
                let level = Level {
                    volume: *volume,
                    muted: *muted,
                };
                playout.set_level(*talker, level).unwrap();
            }
            Step::Deafen(deafened) => playout.set_deafened(*deafened),
            Step::NewRounds => playout.new_rounds(),
            Step::Resume => playout.resume(&mut |_| ()),
            Step::ShiftRounds(count) => playout.shift_rounds(*count),
            Step::Skip(count) => {
                playout.skip(now, *count, &mut |_| ());
                now += Duration::from_micros(*count as u64 * 125 / 6);
            }
        }
        for talker in 0..5 {
            playout.playhead(talker);
        }
        assert!(playout.talkers() <= 3);
    }
    let counters = *playout.counters();

    // When nobody is left, each packet with sound was played or is counted.
    playout.clear();
    for _ in 0..20 {
        let budget = Budget::UNLIMITED;
        now += Duration::from_millis(10);
        playout.render_with(&mut out[..FRAME], now, budget, &mut |event| {
            played += u64::from(is_packet(&event));
        });
    }
    assert_eq!(playout.talkers(), 0);
    let end = playout.counters();
    assert_eq!(
        played + end.discarded,
        end.packets + end.late - empty,
        "{end:?}"
    );
    (sound, counters)
}

/// A packet was played. Each is played at most once.
fn is_packet(event: &Event) -> bool {
    matches!(
        event,
        Event::Frame {
            source: Source::Packet,
            ..
        }
    )
}

/// Packets of every length, with and without copies of the one before, and some with a copy of an older one.
fn real_packets() -> Vec<Vec<u8>> {
    let mut real = Vec::new();
    for units in DURATIONS {
        let few = packets(&speech(0.5), units).into_iter().skip(1).take(4);
        real.extend(few.map(|(_, opus)| opus));
        let config = EncoderConfig {
            application: Application::Voip,
            fec: true,
            expected_loss: 20,
            ..EncoderConfig::new(32_000)
        };
        let few = encode(config, &speech(0.5), units * FRAME).into_iter();
        real.extend(few.skip(1).take(4));
    }
    let more = with_copies(&packets(&speech(0.5), 1)).into_iter();
    real.extend(more.skip(1).take(12).map(|(_, opus)| opus));
    real
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    /// Whatever comes in: no panic, no sound beyond full scale, never more talkers than places,
    /// and the same again from the same input.
    #[test]
    fn nothing_from_the_network_breaks_it(steps in prop::collection::vec(step(), 1..150)) {
        thread_local!(static REAL: Vec<Vec<u8>> = real_packets());
        REAL.with(|real| {
            let first = run(&steps, real);
            assert_eq!(first, run(&steps, real));
        });
    }

    /// Every sample of sound comes from somewhere: nothing is lost or made twice in the buffers.
    #[test]
    fn all_that_was_said_is_played(seed in any::<u32>(), most_late in 0..60u64) {
        let mut noise = Noise::new(seed);
        thread_local!(static REAL: Vec<(u64, Vec<u8>)> = packets(&speech(2.0), 1));
        REAL.with(|real| {
            let mut random = |limit: u64| ((noise.next() * 0.5 + 0.5) * limit as f32) as u64;
            let mut arrivals: Vec<(u64, usize)> =
                (0..real.len()).map(|n| (n as u64 * 10 + random(most_late + 1), n)).collect();
            arrivals.sort_unstable();
            let mut rig = Rig::small();
            let mut waiting = arrivals.into_iter().peekable();
            for _ in 0..real.len() + 30 {
                while let Some((_, n)) = waiting.next_if(|(at, _)| *at <= rig.round * 10) {
                    rig.insert(1, n as u64, n + 1 == real.len(), &real[n].1);
                }
                rig.round();
            }
            let counters = rig.counters();
            let played = counters.from_packets + counters.discarded * FRAME as u64;
            let all = (real.len() * FRAME) as u64;
            prop_assert!(played <= all + counters.late * FRAME as u64, "{counters:?}");
            prop_assert_eq!(counters.packets + counters.late, real.len() as u64);
            if most_late < 5 {
                prop_assert_eq!(counters.from_packets, all, "{:?}", counters);
            }
            Ok(())
        })?;
    }
}
