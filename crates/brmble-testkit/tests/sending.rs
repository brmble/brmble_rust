//! From mouth to ear with both of our own sides: a microphone, the sending side, a trace, the
//! receiving side and a loudspeaker. And proof that these tests notice a broken sending side.

use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use brmble_engine::capture::{CaptureConfig, Format, Transmit};
use brmble_engine::codec::Packet;
use brmble_engine::playout::PlayoutConfig;
use brmble_proto::bandwidth::AudioFormat;
use brmble_testkit::network::Network;
use brmble_testkit::sim::{Act, Brmble, Call, Device, Microphone, Recording, record};
use brmble_testkit::trace::Trace;

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod common;

/// Start and end of each word in ms. One is short, and the pauses differ.
const WORDS: [(usize, usize); 4] = [(1500, 3100), (4000, 4120), (5000, 6500), (9500, 11_000)];

/// The words in a quiet room, with noise of -66 dBFS.
static SPEECH: LazyLock<Vec<f32>> = LazyLock::new(|| {
    let mut noise = common::Noise::new(3);
    let mut sound: Vec<f32> = (0..12_000 * 48).map(|_| 0.0009 * noise.next()).collect();
    let voice = common::speech(8.0);
    let mut from = 0;
    for (start, end) in WORDS {
        let place = &mut sound[start * 48..end * 48];
        for (sample, voice) in place.iter_mut().zip(&voice[from..]) {
            *sample += voice;
        }
        from += (end - start) * 48;
    }
    sound
});

fn network(name: &str) -> Network {
    let file = format!("../../traces/{name}.json");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
    Network::new(&Trace::read(&path).unwrap(), 0).unwrap()
}

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

struct Heard {
    recording: Recording,
    sound: Vec<f32>,
    /// Samples that the receiver had to make up.
    concealed: u64,
}

fn call(
    network: &Network,
    microphone: &Microphone,
    config: CaptureConfig,
    acts: &[(Duration, Act)],
) -> Heard {
    let recording = record(SPEECH.clone(), microphone, config, acts).unwrap();
    let mut receiver = Brmble::new(PlayoutConfig::default()).unwrap();
    let talkers = std::slice::from_ref(&recording.talker);
    let (mut sound, _) = Call::new(talkers, network).play(&mut receiver, &Device::default());
    sound.resize(SPEECH.len() + 48_000, 0.0);
    let counters = *receiver.playout.counters();
    Heard {
        recording,
        sound,
        concealed: counters.deep + counters.plain,
    }
}

impl Heard {
    /// How much later the listener hears the 20 ms from `start`, in ms, and how much it sounds like
    /// what was said, from 0 to 1.
    fn find(&self, start: usize) -> (f32, f32) {
        let said = &SPEECH[start * 48..(start + 20) * 48];
        let power = |sound: &[f32]| sound.iter().map(|s| s * s).sum::<f32>();
        let likeness = |late: usize| {
            let from = start * 48 + late;
            let heard = &self.sound[from..from + said.len()];
            let both: f32 = said.iter().zip(heard).map(|(a, b)| a * b).sum();
            both / (power(said) * power(heard)).sqrt().max(1e-9)
        };
        let better = |a: (usize, f32), b: (usize, f32)| if b.1 > a.1 { b } else { a };
        let all = (0..200 * 48).map(|late| (late, likeness(late)));
        let (late, likeness) = all.fold((0, 0.0), better);
        // The delay of the loudspeaker is not in here: it is virtual.
        (late as f32 / 48.0, likeness)
    }

    /// Everything that has to be right about speech with voice activation.
    fn check(&self) -> Result<(), String> {
        let packets = &self.recording.talker.packets;
        for packet in packets {
            let place = ms(10 * (packet.sequence + packet.units as u64));
            if packet.sent.abs_diff(place) > ms(15) {
                return Err(format!(
                    "number {} left at {:?}",
                    packet.sequence, packet.sent
                ));
            }
        }
        let ends = packets.iter().filter(|packet| packet.last).count();
        if ends != WORDS.len() {
            return Err(format!("{ends} ends for {} words", WORDS.len()));
        }
        if self.concealed > 0 {
            return Err(format!("{} samples concealed", self.concealed));
        }
        for (start, end) in WORDS {
            for (place, name) in [(start, "start"), (end - 20, "end")] {
                let (_, likeness) = self.find(place);
                if likeness < 0.8 {
                    return Err(format!("{name} of the word at {start}: {likeness}"));
                }
            }
            if end - start > 1000 {
                // By then nothing is left of the delay of the start. What stays: 10 ms for the
                // packet, 2.5 ms look-ahead, the trace and the buffer of the receiver.
                let (late, _) = self.find(start + 1000);
                if late > 60.0 {
                    return Err(format!("{late} ms late in the word at {start}"));
                }
            }
        }
        Ok(())
    }
}

fn faulty(change: impl FnOnce(&mut CaptureConfig)) -> Result<(), String> {
    let mut config = CaptureConfig::default();
    change(&mut config);
    call(&network("N1"), &Microphone::default(), config, &[]).check()
}

#[test]
fn every_word_arrives_whole_and_on_time() {
    // The shortest period of a real device, one that converts from 44.1 kHz, and a busy computer.
    let microphones = [
        Microphone::default(),
        Microphone {
            block: 336,
            first_block: 336,
            ..Microphone::default()
        },
        Microphone {
            first_block: 100,
            late: ms(3),
            ..Microphone::default()
        },
    ];
    std::thread::scope(|scope| {
        for microphone in &microphones {
            for name in ["N0", "N1"] {
                scope.spawn(move || {
                    let config = CaptureConfig::default();
                    let heard = call(&network(name), microphone, config, &[]);
                    heard
                        .check()
                        .unwrap_or_else(|error| panic!("{name} {microphone:?}: {error}"));
                });
            }
        }
    });
}

#[test]
fn a_cut_first_word_is_noticed() {
    let error = faulty(|config| config.faults.no_look_back = true).unwrap_err();
    assert!(error.contains("start of the word"), "{error}");
}

#[test]
fn a_lost_end_is_noticed() {
    let error = faulty(|config| config.faults.no_last = true).unwrap_err();
    assert!(error.contains("ends for"), "{error}");
    let error = faulty(|config| config.faults.no_hold = true).unwrap_err();
    assert!(error.contains("ends for"), "{error}");
}

#[test]
fn wrong_numbers_are_noticed() {
    let error = faulty(|config| config.faults.count_packets = true).unwrap_err();
    assert!(error.contains("number"), "{error}");
}

#[test]
fn delay_that_stays_is_noticed() {
    let error = faulty(|config| config.faults.keep_delay = true).unwrap_err();
    assert!(error.contains("late in the word"), "{error}");
}

/// The key and mute in the middle of a word: the listener hears that part and no more.
#[test]
fn only_what_was_allowed_is_heard() {
    let part = |from: usize, to: usize, sound: &[f32]| {
        let power: f32 = sound[from * 48..to * 48].iter().map(|s| s * s).sum();
        10.0 * (power / ((to - from) * 48) as f32).log10()
    };
    let config = CaptureConfig {
        transmit: Transmit::PushToTalk,
        ..CaptureConfig::default()
    };
    let acts = [(ms(1800), Act::Press), (ms(2600), Act::Release)];
    let heard = call(&network("N1"), &Microphone::default(), config, &acts);
    // With 200 ms after the release and 100 ms on the way.
    assert!(part(0, 1780, &heard.sound) < -90.0);
    assert!(part(1900, 2600, &heard.sound) > -40.0);
    assert!(part(2900, 12_000, &heard.sound) < -90.0);
    assert_eq!(heard.concealed, 0);

    let acts = [(ms(2000), Act::Mute), (ms(5500), Act::Unmute)];
    let config = CaptureConfig::default();
    let heard = call(&network("N1"), &Microphone::default(), config, &acts);
    assert!(part(1700, 2000, &heard.sound) > -40.0);
    assert!(part(2100, 5500, &heard.sound) < -90.0);
    assert!(part(5700, 6500, &heard.sound) > -40.0);
    assert_eq!(heard.concealed, 0);
}

/// A lower bitrate alone goes by unnoticed.
#[test]
fn another_bitrate_costs_nothing() {
    let format = |bitrate| {
        Act::Format(Format {
            bitrate,
            frames_per_packet: 1,
            copies: false,
        })
    };
    let acts = [
        (ms(2000), format(43_000)),
        (ms(5500), format(24_000)),
        (ms(10_000), format(72_000)),
        (ms(11_900), Act::Mute),
    ];
    let config = CaptureConfig {
        transmit: Transmit::Continuous,
        ..CaptureConfig::default()
    };
    let heard = call(&network("N0"), &Microphone::default(), config, &acts);
    assert_eq!(heard.concealed, 0);
}

/// Bits per second of packets like this one, as a server counts them.
fn rate(opus: &[u8]) -> u32 {
    let samples = Packet::parse(opus).unwrap().samples();
    ((opus.len() + 32) * 8 * 48_000 / samples) as u32
}

/// The calculation and the sending side mean the same format, and what leaves fits.
#[test]
fn every_format_is_sent_as_it_was_calculated() {
    let sound = common::speech(0.3);
    for frames_per_packet in 0..=13 {
        for bitrate in [0, 8_000, 24_000, 72_000, 510_000] {
            for limit in [
                13_500, 15_800, 20_000, 24_000, 30_000, 48_000, 130_000, 558_000,
            ] {
                let wanted = AudioFormat {
                    bitrate,
                    frames_per_packet,
                };
                let format = wanted.quickest_within(limit);
                let config = CaptureConfig {
                    transmit: Transmit::Continuous,
                    format: Format {
                        bitrate: format.bitrate,
                        frames_per_packet: format.frames_per_packet,
                        copies: false,
                    },
                    ..CaptureConfig::default()
                };
                let sent = record(sound.clone(), &Microphone::default(), config, &[]);
                let packets = sent.unwrap().talker.packets;
                assert!(packets.len() >= 5);
                for packet in packets {
                    let samples = Packet::parse(&packet.opus).unwrap().samples();
                    assert_eq!(samples, 480 * format.frames_per_packet as usize);
                    let rate = rate(&packet.opus);
                    assert!(
                        rate <= limit,
                        "{rate} at {limit} for {wanted:?}: {format:?}"
                    );
                }
            }
        }
    }
}

/// The server lowers its limit during a word and raises it again. Every packet after that fits, and
/// the listener misses nothing.
#[test]
fn the_format_follows_the_limit_of_the_server() {
    let wanted = AudioFormat {
        bitrate: 72_000,
        frames_per_packet: 1,
    };
    let limits = [
        (0, 558_000),
        (2000, 72_000),
        (5300, 48_000),
        (10_000, 558_000),
    ];
    let mut acts = limits
        .map(|(at, limit)| {
            let format = wanted.quickest_within(limit);
            let format = Format {
                bitrate: format.bitrate,
                frames_per_packet: format.frames_per_packet,
                copies: false,
            };
            (ms(at), Act::Format(format))
        })
        .to_vec();
    // Otherwise the call ends in the middle of the sound, and the receiver waits for more.
    acts.push((ms(11_900), Act::Mute));
    let config = CaptureConfig {
        transmit: Transmit::Continuous,
        ..CaptureConfig::default()
    };
    let heard = call(&network("N0"), &Microphone::default(), config, &acts);
    // The first long packet comes 10 ms after the moment that a short one would have come. The
    // receiver bridges that once, and nothing else.
    assert!(heard.concealed <= 40 * 48, "{}", heard.concealed);
    for (n, (from, limit)) in limits.iter().enumerate() {
        let to = limits.get(n + 1).map_or(11_900, |next| next.0);
        let range = ms(*from)..ms(to);
        for packet in &heard.recording.talker.packets {
            if range.contains(&packet.sent) {
                let rate = rate(&packet.opus);
                assert!(rate <= *limit, "{rate} at {limit}, {:?}", packet.sent);
            }
        }
    }
    for (start, end) in WORDS {
        assert!(heard.find(end - 20).1 > 0.8, "word at {start}");
    }
}

/// A gap in the recording costs that piece and nothing after it.
#[test]
fn sound_that_the_microphone_lost_moves_nothing() {
    let microphone = Microphone {
        gaps: vec![(ms(2000), 700), (ms(5500), 2400), (ms(10_000), 9600)],
        ..Microphone::default()
    };
    let config = CaptureConfig {
        transmit: Transmit::Continuous,
        ..CaptureConfig::default()
    };
    let heard = call(&network("N0"), &microphone, config, &[]);
    let (before, _) = heard.find(1600);
    // Until the next pause a frame does not end with a block, and that costs up to a block.
    for (place, more) in [
        (2100, 15.0),
        (2900, 15.0),
        (4020, 6.0),
        (5700, 6.0),
        (6300, 6.0),
        (10_600, 6.0),
    ] {
        let (late, likeness) = heard.find(place);
        assert!(likeness > 0.8, "{place}: {likeness}");
        let change = (late - before).abs();
        assert!(change < more, "{place}: {late}, at first {before}");
    }
    assert_eq!(heard.recording.counters.lost, 12_700);
}
