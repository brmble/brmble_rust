//! The sending side from outside: blocks of sound in, packets out.

use std::ops::Range;
use std::time::Duration;

use brmble_engine::capture::*;
use brmble_engine::codec::copies::{MAX_OPENED, Opened};
use brmble_engine::codec::{Decoder, Packet};
use brmble_engine::codec::{EncoderConfig, FRAME_SAMPLES, MAX_PACKET_SAMPLES};
use proptest::prelude::*;

mod common;

use common::{Noise, edge, encode, speech, vowel};

/// Times are rounded to whole nanoseconds, more than once.
const NEAR: Duration = Duration::from_nanos(10);

/// A packet with everything that belongs to it.
#[derive(Debug, Clone, PartialEq)]
struct Sent {
    sequence: u64,
    last: bool,
    opus: Vec<u8>,
    frames: usize,
    recorded: Duration,
    /// When it left.
    at: Duration,
}

impl Sent {
    /// When its last sample was recorded.
    fn end(&self) -> Duration {
        self.recorded + ms(10 * self.frames as u64)
    }

    /// How long that sample waited.
    fn behind(&self) -> Duration {
        self.at.saturating_sub(self.end())
    }
}

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

fn at(sample: usize) -> Duration {
    Duration::from_nanos(sample as u64 * 1_000_000_000 / 48_000)
}

/// A microphone on a virtual clock in front of the sending side.
struct Rig {
    capture: Capture,
    /// Samples since the start, with those that were lost.
    position: usize,
    lost: u64,
    first: bool,
    sent: Vec<Sent>,
}

impl Rig {
    fn new(config: CaptureConfig) -> Self {
        Self {
            capture: Capture::new(config).unwrap(),
            position: 0,
            lost: 0,
            first: true,
            sent: Vec::new(),
        }
    }

    fn now(&self) -> Duration {
        at(self.position)
    }

    fn push(&mut self, samples: &[f32]) {
        let input = Input {
            samples,
            time: self.now(),
            arrived: at(self.position + samples.len()),
            lost: std::mem::take(&mut self.lost),
            first: std::mem::take(&mut self.first),
        };
        self.position += samples.len();
        let now = self.now();
        let sent = &mut self.sent;
        self.capture
            .push(&input, &mut |packet| sent.push(keep(packet, now)));
    }

    /// Pushes everything in blocks of 10 ms.
    fn play(&mut self, sound: &[f32]) {
        for block in sound.chunks(FRAME_SAMPLES) {
            self.push(block);
        }
    }

    fn lose(&mut self, samples: usize) {
        self.position += samples;
        self.lost += samples as u64;
    }

    fn mute(&mut self) {
        let now = self.now();
        let sent = &mut self.sent;
        self.capture
            .mute(&mut |packet| sent.push(keep(packet, now)));
    }

    fn release(&mut self, at: Duration) {
        let now = self.now();
        let sent = &mut self.sent;
        self.capture
            .release(at, &mut |packet| sent.push(keep(packet, now)));
    }

    fn set_transmit(&mut self, transmit: Transmit, at: Duration) {
        let now = self.now();
        let sent = &mut self.sent;
        self.capture
            .set_transmit(transmit, at, &mut |packet| sent.push(keep(packet, now)));
    }

    /// The packets per utterance.
    fn utterances(&self) -> Vec<&[Sent]> {
        self.sent.split_inclusive(|packet| packet.last).collect()
    }
}

fn keep(packet: Outgoing<'_>, now: Duration) -> Sent {
    Sent {
        sequence: packet.sequence,
        last: packet.last,
        opus: packet.opus.to_vec(),
        frames: packet.frames,
        recorded: packet.recorded,
        at: now,
    }
}

/// Decodes packets as a receiver without delay would play them: every one in its place, counted
/// from the first.
fn listen(packets: &[Sent]) -> Vec<f32> {
    let mut decoder = Decoder::new().unwrap();
    let mut out = [0.0; MAX_PACKET_SAMPLES];
    let mut sound = Vec::new();
    for packet in packets {
        let place = (packet.sequence - packets[0].sequence) as usize * FRAME_SAMPLES;
        sound.resize(place, 0.0);
        let opus = Packet::parse(&packet.opus).unwrap();
        let count = decoder.decode(&opus, &mut out).unwrap();
        sound.extend_from_slice(&out[..count]);
    }
    sound
}

fn level(sound: &[f32]) -> f32 {
    let power: f32 = sound.iter().map(|sample| sample * sample).sum();
    10.0 * (power / sound.len().max(1) as f32).log10()
}

/// Noise of a quiet room, about -66 dBFS, with speech in the given places in ms.
fn room(length_ms: usize, words: &[(usize, usize)]) -> Vec<f32> {
    let mut noise = Noise::new(3);
    let mut sound: Vec<f32> = (0..length_ms * 48).map(|_| 0.0009 * noise.next()).collect();
    let voice = speech(3.0);
    for &(start, end) in words {
        let place = &mut sound[start * 48..end * 48];
        for (n, sample) in place.iter_mut().enumerate() {
            let edge = (n.min((end - start) * 48 - n) as f32 / 240.0).min(1.0);
            *sample += edge * voice[n % voice.len()];
        }
    }
    sound
}

fn config(transmit: Transmit) -> CaptureConfig {
    CaptureConfig {
        transmit,
        ..CaptureConfig::default()
    }
}

#[test]
fn continuous_sends_what_the_encoder_makes_of_the_same_sound() {
    let mut sound = speech(2.0);
    // Every utterance fades in for 2.5 ms, and silence hides that here.
    sound[..120].fill(0.0);
    let direct = encode(EncoderConfig::new(72_000), &sound, FRAME_SAMPLES);
    for block in [480, 336, 144, 128, 1024, 7] {
        let mut rig = Rig::new(config(Transmit::Continuous));
        for piece in sound.chunks(block) {
            rig.push(piece);
        }
        assert_eq!(rig.sent.len(), direct.len());
        for (n, (sent, direct)) in rig.sent.iter().zip(&direct).enumerate() {
            assert_eq!(sent.opus, *direct, "block {block}, packet {n}");
            assert_eq!(sent.sequence, n as u64);
            assert!(sent.recorded.abs_diff(at(n * FRAME_SAMPLES)) < NEAR);
            // It leaves with the block that has its last sample.
            assert!(sent.behind() < at(block), "{sent:?}");
            assert!(!sent.last);
        }
    }
}

#[test]
fn longer_packets_start_with_the_same_sample() {
    let sound = speech(1.2);
    for frames in [1, 2, 4, 6] {
        let mut settings = config(Transmit::Continuous);
        settings.format.frames_per_packet = frames as u32;
        let mut rig = Rig::new(settings);
        rig.play(&sound);
        assert_eq!(rig.sent.len(), 120 / frames);
        for (n, sent) in rig.sent.iter().enumerate() {
            assert_eq!(sent.frames, frames);
            assert_eq!(sent.sequence, (n * frames) as u64);
            assert_eq!(sent.behind(), Duration::ZERO);
        }
    }
}

#[test]
fn a_word_is_sent_from_its_start_to_after_its_end() {
    let words = [(1500, 2300), (4000, 4080), (5000, 7000)];
    let sound = room(8000, &words);
    for frames in [1, 2, 4] {
        let mut settings = config(Transmit::VoiceActivation);
        settings.format.frames_per_packet = frames;
        let mut rig = Rig::new(settings);
        rig.play(&sound);
        let utterances = rig.utterances();
        assert_eq!(utterances.len(), words.len());
        for (packets, &(start, end)) in utterances.iter().zip(&words) {
            let (first, last) = (packets.first().unwrap(), packets.last().unwrap());
            assert!(first.recorded <= ms(start as u64));
            assert!(first.recorded >= ms(start as u64 - 60));
            assert!(last.last && packets[..packets.len() - 1].iter().all(|p| !p.last));
            // 300 ms after the last sound, and that sound can be soft.
            let after = last.end().as_millis() as usize - end;
            assert!(
                (200..=300 + 10 * frames as usize).contains(&after),
                "{after}"
            );
        }
        assert_eq!(rig.capture.counters().utterances, 3);
    }
}

#[test]
fn numbers_follow_the_clock_and_the_delay_of_the_start_goes_away() {
    let mut rig = Rig::new(config(Transmit::VoiceActivation));
    rig.play(&room(5000, &[(1500, 2400), (3000, 4500)]));
    for packets in rig.utterances() {
        // Two frames before the first loud one and three after it.
        assert!(packets[0].behind() >= ms(30), "{:?}", packets[0].behind());
        for packet in packets {
            // No packet comes before or after its turn.
            assert_eq!(
                at((packet.sequence as usize + 1) * FRAME_SAMPLES),
                packet.at
            );
            if packet.at > packets[0].at + ms(500) {
                assert!(packet.behind() < ms(2), "{packet:?}");
            }
        }
    }
    let counters = rig.capture.counters();
    assert!(counters.caught_up > 2 * 30 * 48);
}

#[test]
fn catching_up_makes_no_click() {
    // A held vowel shows every corner.
    let voice = vowel(2.0);
    let mut sound = room(3500, &[]);
    for (sample, voice) in sound[48_000..].iter_mut().zip(&voice) {
        *sample += voice;
    }
    let mut rig = Rig::new(config(Transmit::VoiceActivation));
    rig.play(&sound);
    assert!(rig.capture.counters().caught_up > 0);
    let heard = listen(rig.utterances()[0]);
    let clean = listen_directly(&sound[48_000..]);
    // After the start, which is a real edge.
    let (start, end) = (60 * 48, 1500 * 48);
    let ratio = edge(&heard, start..end) / edge(&clean, start..end);
    assert!(ratio < 1.5, "{ratio}");
}

fn listen_directly(sound: &[f32]) -> Vec<f32> {
    let mut rig = Rig::new(config(Transmit::Continuous));
    rig.play(sound);
    listen(&rig.sent)
}

#[test]
fn numbers_start_again_after_five_seconds_of_silence_as_in_mumble() {
    let words = [(1500, 2000), (4000, 4500), (10_500, 11_000)];
    let mut rig = Rig::new(config(Transmit::VoiceActivation));
    rig.play(&room(12_000, &words));
    let first: Vec<u64> = rig.utterances().iter().map(|u| u[0].sequence).collect();
    assert!((150..160).contains(&first[0]), "{first:?}");
    assert!((400..410).contains(&first[1]), "{first:?}");
    assert_eq!(first[2], 0);
}

#[test]
fn a_quiet_microphone_works_and_is_called_weak() {
    let sound = room(4000, &[(1500, 3500)]);
    let mut settings = config(Transmit::VoiceActivation);
    settings.voice.hold = ms(200);
    for (gain, verdict) in [(1.0, Microphone::Good), (0.03, Microphone::Weak)] {
        let sound: Vec<f32> = sound.iter().map(|sample| gain * sample).collect();
        let mut rig = Rig::new(settings);
        rig.play(&sound[..1500 * 48]);
        let meter = rig.capture.meter();
        assert_eq!(meter.microphone, Microphone::Unknown);
        assert!(!meter.speech && !meter.sending && meter.clearness < 1.0);
        rig.play(&sound[1500 * 48..2500 * 48]);
        let meter = rig.capture.meter();
        assert_eq!(meter.microphone, verdict, "{meter:?}");
        assert!(meter.speech && meter.sending && meter.noise < meter.level);
        rig.play(&sound[2500 * 48..]);
        assert!(!rig.capture.meter().sending);
    }
    let mut rig = Rig::new(settings);
    rig.play(&vec![0.0; 2 * 48_000]);
    assert_eq!(rig.capture.meter().microphone, Microphone::Dead);
}

#[test]
fn the_key_decides_when_sound_leaves() {
    // Speech goes on from 1000 to 3000 ms.
    let sound = room(4000, &[(1000, 3000)]);
    for (press, release) in [(500, 3503), (1206, 2004), (1206, 2998)] {
        let mut rig = Rig::new(config(Transmit::PushToTalk));
        rig.play(&sound[..press / 10 * 480]);
        assert!(rig.sent.is_empty());
        rig.capture.press(ms(press as u64));
        rig.play(&sound[press / 10 * 480..release / 10 * 480]);
        rig.release(ms(release as u64));
        rig.play(&sound[release / 10 * 480..]);

        let utterances = rig.utterances();
        assert_eq!(utterances.len(), 1);
        let first = utterances[0].first().unwrap();
        // A piece of noise at the start may go at once.
        let start = first.recorded.as_millis() as usize;
        assert!((press - 21..press).contains(&start), "{start}");
        let last = utterances[0].last().unwrap();
        assert!(last.last);
        let end = last.end().as_millis() as usize;
        // Who still speaks has 200 ms more, or until the speech ends.
        let expected = match release {
            2004 => 2204..2215,
            2998 => 3000..3100,
            _ => 3503..3514,
        };
        assert!(expected.contains(&end), "{end}");
    }
}

#[test]
fn pressing_again_while_the_end_is_sent_goes_on() {
    let sound = room(4000, &[(1000, 3500)]);
    let mut rig = Rig::new(config(Transmit::PushToTalk));
    rig.capture.press(ms(1100));
    rig.play(&sound[..2000 * 48]);
    rig.release(ms(2000));
    rig.play(&sound[2000 * 48..2100 * 48]);
    rig.capture.press(ms(2100));
    rig.play(&sound[2100 * 48..2500 * 48]);
    assert!(rig.sent.iter().all(|packet| !packet.last));
    let numbers = rig.sent.windows(2);
    for pair in numbers {
        assert_eq!(pair[1].sequence, pair[0].sequence + 1);
    }
}

#[test]
fn a_second_release_opens_nothing() {
    let sound = room(4000, &[(1000, 3500)]);
    let mut rig = Rig::new(config(Transmit::PushToTalk));
    rig.capture.press(ms(0));
    rig.play(&sound[..500 * 48]);
    rig.release(ms(500));
    rig.play(&sound[500 * 48..2000 * 48]);
    let before = rig.sent.len();
    rig.release(ms(2000));
    rig.play(&sound[2000 * 48..]);
    assert!(before > 0 && rig.sent.len() == before);
}

#[test]
fn mute_ends_at_once_and_nothing_after_it_leaves() {
    let sound = speech(3.0);
    for frames in [1, 2, 4] {
        for block in [480, 336] {
            let mut settings = config(Transmit::Continuous);
            settings.format.frames_per_packet = frames;
            let mut rig = Rig::new(settings);
            let mut blocks = sound.chunks(block);
            blocks.by_ref().take(150).for_each(|b| rig.push(b));
            let (muted, before) = (rig.now(), rig.sent.len());
            rig.mute();
            rig.mute();
            // One packet, right away, that ends in silence.
            assert_eq!(rig.sent.len(), before + 1);
            assert!(rig.sent[before].last);
            let heard = listen(&rig.sent);
            assert!(level(&heard[heard.len() - 100..]) < -50.0);

            blocks.by_ref().take(20).for_each(|b| rig.push(b));
            assert_eq!(rig.sent.len(), before + 1);
            // The meter goes on, so that a program can say that the user is muted.
            assert!(rig.capture.meter().speech && !rig.capture.meter().sending);

            let open = rig.now();
            rig.capture.unmute(open);
            blocks.for_each(|b| rig.push(b));
            let after = &rig.sent[before + 1];
            // It may start in the middle of a frame, with silence before it.
            assert!(after.recorded + ms(10) > open && after.recorded < open + ms(10));
            assert!(after.sequence > rig.sent[before].sequence);
            assert!(rig.sent[..before].iter().all(|p| p.end() <= muted));
        }
    }
}

#[test]
fn sound_from_before_unmute_does_not_leave_through_the_look_back() {
    let sound = room(4000, &[(1500, 3500)]);
    let mut rig = Rig::new(config(Transmit::VoiceActivation));
    rig.mute();
    rig.play(&sound[..1700 * 48]);
    // Two blocks are still under way when the user unmutes.
    rig.capture.unmute(ms(1720));
    rig.play(&sound[1700 * 48..]);
    assert!(rig.sent[0].recorded + NEAR >= ms(1720), "{:?}", rig.sent[0]);
    assert!(rig.sent[0].recorded < ms(1800));
}

fn above_noise(above_noise: f32) -> VoiceConfig {
    VoiceConfig {
        above_noise,
        ..VoiceConfig::default()
    }
}

/// Somebody speaks while muted, or with the key up. A lower value that comes together with the unmute or
/// the change brings nothing along from before it.
#[test]
fn a_lower_value_opens_nothing_from_before_the_user_allowed_it() {
    let sound = room(4000, &[(1500, 3500)]);
    for transmit in [Transmit::VoiceActivation, Transmit::PushToTalk] {
        for value_first in [false, true] {
            for opened in (1530..1900).step_by(7) {
                let mut rig = Rig::new(config(transmit));
                rig.capture.set_voice(above_noise(7.0));
                if transmit == Transmit::VoiceActivation {
                    rig.mute();
                }
                rig.play(&sound[..opened * 48]);
                assert_eq!(rig.sent, []);
                let open = rig.now();
                if value_first {
                    rig.capture.set_voice(above_noise(0.0));
                }
                if transmit == Transmit::VoiceActivation {
                    rig.capture.unmute(open);
                } else {
                    rig.set_transmit(Transmit::VoiceActivation, open);
                }
                if !value_first {
                    rig.capture.set_voice(above_noise(0.0));
                }
                rig.play(&sound[opened * 48..]);
                let first = &rig.sent[0];
                // It can start in the middle of a frame, with silence before that.
                assert!(first.recorded + ms(10) > open, "{first:?} {open:?}");
                assert!(first.recorded < open + ms(400), "{first:?} {open:?}");
            }
        }
    }
}

/// The three values of the app. The noise of the room gets louder for half a second.
#[test]
fn a_higher_value_needs_a_louder_sound() {
    let opens = |value: f32, louder: u16| {
        let mut sound = room(3000, &[]);
        let gain = 10f32.powf(f32::from(louder) / 20.0);
        let burst = &mut sound[2000 * 48..2500 * 48];
        burst.iter_mut().for_each(|sample| *sample *= gain);
        let mut rig = Rig::new(config(Transmit::VoiceActivation));
        rig.capture.set_voice(above_noise(value));
        rig.play(&sound);
        !rig.sent.is_empty()
    };
    let needed = [0.0, 5.0, 7.0].map(|value| (0..40).find(|louder| opens(value, *louder)));
    println!("dB louder than the room: {needed:?}");
    let [Some(low), Some(normal), Some(high)] = needed else {
        panic!("{needed:?}");
    };
    assert!(0 < low && low < normal && normal < high, "{needed:?}");
}

#[test]
fn lost_sound_keeps_everything_after_it_in_its_place() {
    let sound = speech(2.0);
    for lost in [1, 100, 479, 480, 481, 1000, 3000, 4800, 4801, 9600] {
        for before in [48_000, 48_100] {
            let mut rig = Rig::new(config(Transmit::Continuous));
            rig.push(&sound[..before]);
            rig.lose(lost);
            rig.play(&sound[before + lost..]);
            let utterances = rig.utterances();
            assert_eq!(utterances.len(), if lost > 4800 { 2 } else { 1 });
            for pair in rig.sent.windows(2) {
                assert!(pair[1].sequence > pair[0].sequence);
            }
            // The numbers still tell the time, to within a frame after a long gap.
            let last = rig.sent.last().unwrap();
            let place = at(last.sequence as usize * FRAME_SAMPLES);
            let wrong = place.abs_diff(last.recorded);
            let allowed = if lost > 4800 {
                ms(5) + 5 * NEAR
            } else {
                5 * NEAR
            };
            assert!(wrong <= allowed, "lost {lost}: {wrong:?}");
            // Whole frames without sound are left to the receiver.
            let missing = 2 * 48_000 / FRAME_SAMPLES - rig.sent.len();
            assert!(missing <= lost / FRAME_SAMPLES + 1);
            assert_eq!(rig.capture.counters().lost, lost as u64);
        }
    }
}

#[test]
fn another_microphone_begins_a_new_utterance() {
    let sound = speech(2.0);
    let mut rig = Rig::new(config(Transmit::Continuous));
    rig.play(&sound[..48_000]);
    rig.position += 24_000;
    rig.first = true;
    rig.play(&sound[48_000..]);
    let utterances = rig.utterances();
    assert_eq!(utterances.len(), 2);
    let gap = utterances[1][0].sequence - utterances[0].last().unwrap().sequence;
    assert!((49..=51).contains(&gap), "{gap}");
}

#[test]
fn a_new_format_comes_with_the_next_packet_and_without_a_click() {
    let sound = vowel(3.0);
    let mut rig = Rig::new(config(Transmit::Continuous));
    let formats = [
        (72_000, 1),
        (43_000, 1),
        (49_000, 2),
        (24_000, 4),
        (72_000, 1),
    ];
    for (part, (bitrate, frames)) in sound.chunks(FRAME_SAMPLES * 60).zip(formats) {
        rig.capture.set_format(Format {
            bitrate,
            frames_per_packet: frames,
            copies: false,
        });
        let before = rig.sent.len();
        rig.play(part);
        let packets = &rig.sent[before..];
        let bytes: usize = packets.iter().map(|packet| packet.opus.len()).sum();
        assert_eq!(packets.len(), 60 / frames as usize);
        assert!((bytes * 8) as f32 / 0.6 <= bitrate as f32 * 1.01);
    }
    let heard = listen(&rig.sent);
    let clean = listen_directly(&sound);
    let part = 4800..heard.len() - 480;
    let ratio = edge(&heard, part.clone()) / edge(&clean, part);
    assert!(ratio < 1.5, "{ratio}");
}

#[test]
fn a_packet_carries_the_one_from_two_places_back() {
    let sound = room(4500, &[(1000, 1600), (2800, 3400)]);
    let play = |copies: bool| {
        let mut settings = config(Transmit::VoiceActivation);
        settings.format.copies = copies;
        let mut rig = Rig::new(settings);
        rig.play(&sound);
        rig
    };
    let (plain, with) = (play(false), play(true));
    assert_eq!(plain.utterances().len(), 2);
    let mut room = [0; MAX_OPENED];
    for (plain, with) in plain.utterances().iter().zip(with.utterances()) {
        assert_eq!(with.len(), plain.len());
        // The first two have nothing to carry, also when something was said before.
        assert_eq!(with[..2], plain[..2]);
        for (n, sent) in with.iter().enumerate().skip(2) {
            let opened = Opened::of(&sent.opus).unwrap();
            assert_eq!(opened.copy(), plain[n - 2].opus);
            assert_eq!(opened.carrier(&mut room).unwrap(), plain[n].opus);
            assert_eq!(
                (sent.sequence, sent.last),
                (plain[n].sequence, plain[n].last)
            );
        }
        assert_eq!(listen(with), listen(plain));
    }
    let counters = with.capture.counters();
    assert_eq!(counters.copies, counters.packets - 4);
    assert_eq!(plain.capture.counters().copies, 0);
}

/// Also when the next utterance begins at once, so that the numbers go on without a gap.
#[test]
fn no_copy_crosses_the_end_of_an_utterance() {
    let mut settings = config(Transmit::Continuous);
    settings.format.copies = true;
    let mut rig = Rig::new(settings);
    let sound = speech(3.0);
    for second in sound.chunks(48_000) {
        rig.play(second);
        rig.mute();
        let now = rig.now();
        rig.capture.unmute(now);
    }
    let utterances = rig.utterances();
    assert_eq!(utterances.len(), 3);
    for (n, utterance) in utterances.iter().enumerate() {
        let has_copy: Vec<bool> = utterance
            .iter()
            .map(|sent| Opened::of(&sent.opus).is_some())
            .collect();
        assert_eq!(has_copy[..3], [false, false, true], "{n}");
    }
    let follows = |pair: &[&[Sent]]| pair[1][0].sequence - pair[0].last().unwrap().sequence;
    assert!(utterances.windows(2).all(|pair| follows(pair) == 1));
}

/// After a mute only the last packet may leave, and packets that still wait are thrown away. A copy would bring one
/// of those back. So whatever is not allowed any more, at every place in a packet: the last one is alone.
#[test]
fn a_packet_that_a_restriction_ends_carries_no_copy() {
    type Restriction = (Transmit, fn(&mut Rig));
    // The program hears late of the last two, so a part of what they forbid has left by then.
    let restrictions: [Restriction; 3] = [
        (Transmit::Continuous, Rig::mute),
        (Transmit::PushToTalk, |rig| rig.release(rig.now() - ms(15))),
        (Transmit::Continuous, |rig| {
            rig.set_transmit(Transmit::PushToTalk, rig.now() - ms(15));
        }),
    ];
    let sound = speech(0.2);
    for (n, (transmit, restrict)) in restrictions.into_iter().enumerate() {
        for place in 0..FRAME_SAMPLES {
            let mut settings = config(transmit);
            settings.format.copies = true;
            settings.key.tail = Duration::ZERO;
            let mut rig = Rig::new(settings);
            if transmit == Transmit::PushToTalk {
                rig.capture.press(Duration::ZERO);
            }
            rig.play(&sound[..8 * FRAME_SAMPLES + place]);
            let before = rig.sent.len();
            assert!(Opened::of(&rig.sent[before - 1].opus).is_some());
            restrict(&mut rig);
            let [last] = &rig.sent[before..] else {
                panic!("restriction {n} at {place}: {:?}", &rig.sent[before..]);
            };
            assert!(last.last);
            let copy = Opened::of(&last.opus);
            assert_eq!(copy, None, "restriction {n} at {place}");
        }
    }
}

/// Sending copies begins and ends in the middle of a word, and takes the bitrate from 72 to 43 kb/s and back.
#[test]
fn copies_come_and_go_without_a_click_or_a_jump_in_level() {
    // As long as no other number of frames, so that it happens at all places of the speech.
    const PIECE: usize = 23 * FRAME_SAMPLES;
    let format = |copies: bool| Format {
        bitrate: if copies { 43_000 } else { 72_000 },
        frames_per_packet: 1,
        copies,
    };
    let play = |sound: &[f32], copies: &dyn Fn(usize) -> bool| {
        let mut rig = Rig::new(config(Transmit::Continuous));
        for (n, part) in sound.chunks(PIECE).enumerate() {
            rig.capture.set_format(format(copies(n)));
            rig.play(part);
        }
        listen(&rig.sent)
    };
    for (name, sound) in [("vowel", vowel(10.0)), ("speech", speech(10.0))] {
        let switched = play(&sound, &|n| n % 2 == 1);
        let (high, low) = (play(&sound, &|_| false), play(&sound, &|_| true));
        let (mut corner, mut jump) = (0.0f32, 0.0f32);
        for change in (PIECE..switched.len() - PIECE).step_by(PIECE) {
            // The look-ahead of the encoder is 2.5 ms, so the change is just after this.
            let around = change - 480..change + 960;
            let most = edge(&high, around.clone()).max(edge(&low, around.clone()));
            corner = corner.max(edge(&switched, around) / most);
            for part in [change..change + 480, change + 480..change + 960] {
                let levels = [&high, &low].map(|sound| level(&sound[part.clone()]));
                let now = level(&switched[part]);
                if levels[0] > -50.0 {
                    let above = now - levels[0].max(levels[1]);
                    let below = levels[0].min(levels[1]) - now;
                    jump = jump.max(above).max(below);
                }
            }
        }
        println!("{name}: corners {corner:.2} times as sharp, level {jump:.2} dB outside of both");
        assert!(corner < 1.5, "{name}: {corner}");
        assert!(jump < 1.0, "{name}: {jump}");
    }
}

/// The packets of before are twice as large as a copy may be. More loss is no moment for larger packets.
#[test]
fn no_packet_is_larger_when_copies_begin_in_the_middle_of_a_word() {
    let usual = Format::default();
    let mut rig = Rig::new(config(Transmit::Continuous));
    let sound = speech(3.0);
    for (n, part) in sound.chunks(25 * FRAME_SAMPLES).enumerate() {
        rig.capture.set_format(match n % 2 {
            0 => usual,
            _ => Format {
                bitrate: 33_600,
                copies: true,
                ..usual
            },
        });
        rig.play(part);
    }
    let sizes: Vec<usize> = rig.sent.iter().map(|sent| sent.opus.len()).collect();
    let most = usual.bitrate as usize / 8 / 100;
    assert!(sizes.iter().all(|size| *size <= most), "{most}: {sizes:?}");
    for part in rig.sent.chunks(25).skip(1).step_by(2) {
        let has_copy = |sent: &Sent| Opened::of(&sent.opus).is_some();
        // The first two have nothing to carry, as at the start of a word.
        assert!(!part[..2].iter().any(has_copy));
        assert!(part[2..].iter().all(has_copy));
    }
}

/// A server that lowers its limit throws away what is too much from then on.
#[test]
fn a_smaller_format_counts_for_the_packet_that_is_being_filled() {
    for filled in 1..6 {
        let mut settings = config(Transmit::Continuous);
        settings.format = Format {
            bitrate: 128_000,
            frames_per_packet: 6,
            copies: false,
        };
        let mut rig = Rig::new(settings);
        let sound = speech(1.0);
        rig.play(&sound[..(12 + filled) * FRAME_SAMPLES]);
        assert_eq!(rig.sent.len(), 2);
        rig.capture.set_format(Format {
            bitrate: 24_000,
            frames_per_packet: 2,
            copies: false,
        });
        rig.play(&sound[(12 + filled) * FRAME_SAMPLES..][..5 * FRAME_SAMPLES]);
        let next = &rig.sent[2];
        // The shortest length with room for what was there and the frame that came.
        assert_eq!(next.frames, [2, 4, 4, 6, 6][filled - 1]);
        assert!(next.opus.len() <= 30 * next.frames + 1, "{next:?}");
        assert_eq!(rig.sent[3].frames, 2);
    }
}

/// Everything runs behind at the start of a word. When speech is over after a short hold, all that
/// was recorded until then still has to leave.
#[test]
fn a_short_hold_does_not_cut_what_was_not_sent_yet() {
    for length in [60, 120, 200, 300] {
        let sound = room(3000, &[(1500, 1500 + length)]);
        for frames_per_packet in [1, 2, 4, 6] {
            for hold in [0, 10, 50, 300] {
                let mut settings = config(Transmit::VoiceActivation);
                settings.format.frames_per_packet = frames_per_packet;
                settings.voice.hold = ms(hold);
                let mut rig = Rig::new(settings);
                let (mut spoke, mut over) = (false, None);
                for block in sound.chunks(FRAME_SAMPLES) {
                    rig.push(block);
                    let speaks = rig.capture.meter().speech;
                    if spoke && !speaks {
                        over = Some(rig.now());
                    }
                    spoke = speaks;
                }
                let (last, over) = (rig.sent.last().unwrap(), over.unwrap());
                assert!(last.last);
                // Only here is the end exact. In a longer packet, sound can be taken out between
                // its start and its end.
                if frames_per_packet == 1 {
                    assert!(last.end() + 5 * NEAR >= over, "{last:?} {over:?}");
                    assert!(last.end() < over + ms(10), "{last:?} {over:?}");
                }
                assert!(last.end() <= over + ms(60), "{last:?} {over:?}");
            }
        }
    }
}

/// The key goes up while the sound still runs behind, less than a frame. The packet with the last
/// allowed sound is the last one, and none of only silence follows. Only if that packet was full, it
/// has left already, and another one has to say that this was the end.
#[test]
fn a_short_press_ends_with_its_sound() {
    let sound = speech(2.0);
    let mut settings = config(Transmit::PushToTalk);
    settings.key.tail = Duration::ZERO;
    for down in (0..480).step_by(60) {
        for length in (200..1600).step_by(90) {
            let mut rig = Rig::new(settings);
            rig.play(&sound[..48_000]);
            let (down, mut up) = (at(48_000 + down), at(48_000 + down + length));
            rig.capture.press(down);
            let mut held = true;
            for block in sound[48_000..].chunks(144) {
                // It counts at once, for all sound that did not come in yet.
                if held && rig.now() + ms(3) > up {
                    rig.release(up);
                    up = rig.now();
                    held = false;
                }
                rig.push(block);
            }
            let last = rig.sent.last().unwrap();
            assert!(last.last && last.end() + 5 * NEAR >= up, "{last:?} {up:?}");
            assert!(last.end() <= up + ms(10), "{last:?} {up:?}");
        }
    }
}

/// An utterance that ends while sound still waits leaves what came after it. The next word can begin
/// in there, without any gap.
#[test]
fn a_word_right_after_the_end_keeps_its_start() {
    let mut gaps = Vec::new();
    // For each place of the first word only one or two pauses leave no gap at all.
    let short = (1500..1510)
        .step_by(2)
        .flat_map(|first| (20..40).map(move |pause| (first, pause)));
    let long = (40..100).step_by(10).map(|pause| (1500, pause));
    for (first, pause) in short.chain(long) {
        let (end, next) = (first + 60, first + 60 + pause);
        let sound = room(2500, &[(first, end), (next, next + 300)]);
        let mut settings = config(Transmit::VoiceActivation);
        settings.voice.hold = ms(10);
        let mut rig = Rig::new(settings);
        rig.play(&sound);
        let utterances = rig.utterances();
        // Otherwise the pause was too short to end anything.
        if let [one, two] = utterances[..] {
            let (over, start) = (one.last().unwrap().end(), two[0].recorded);
            // Nothing leaves twice, and a start is found to 10 ms.
            assert!(
                start + 5 * NEAR >= over,
                "{first}, {pause}: {start:?} {over:?}"
            );
            assert!(
                start < ms(next as u64 + 20),
                "{first}, {pause}: {start:?} {over:?}"
            );
            gaps.push(start.saturating_sub(over));
        }
    }
    assert!(gaps.iter().min().unwrap() < &(5 * NEAR), "{gaps:?}");
}

/// Its blocks start earlier and earlier than the length of those before says.
#[test]
fn a_device_that_is_a_bit_too_fast_keeps_the_time() {
    // 0.1% is ten times as much as a bad one.
    let sound = speech(1.0);
    let mut rig = Rig::new(config(Transmit::Continuous));
    for n in 0..60_000u32 {
        let time = Duration::from_micros(9990) * n;
        let input = Input {
            samples: &sound[..480],
            time,
            arrived: time + ms(10),
            lost: 0,
            first: n == 0,
        };
        let mut last = Duration::ZERO;
        rig.capture
            .push(&input, &mut |packet| last = packet.recorded);
        assert!(last.abs_diff(time) < ms(1), "{n}: {last:?} {time:?}");
    }
}

/// A driver may say anything.
#[test]
fn absurd_numbers_are_no_reason_to_panic() {
    let times = [Duration::ZERO, ms(1000), Duration::MAX, ms(10)];
    let lost = [0, u64::MAX, 1, u64::MAX - 1, 4800, 4801];
    let sound = speech(0.1);
    for transmit in [
        Transmit::Continuous,
        Transmit::PushToTalk,
        Transmit::VoiceActivation,
    ] {
        for limit in [Duration::ZERO, Duration::MAX] {
            let mut settings = config(transmit);
            settings.voice.hold = limit;
            settings.key.lead = limit;
            settings.key.tail = limit;
            let mut rig = Rig::new(settings);
            for n in 0..500 {
                let time = times[n % times.len()];
                let input = Input {
                    samples: &sound[..n * 37 % 1000],
                    time,
                    arrived: times[n / 3 % times.len()],
                    lost: lost[n % lost.len()],
                    first: n % 7 == 0,
                };
                match n % 5 {
                    0 => rig.capture.press(time),
                    1 => rig.release(time),
                    2 => rig.set_transmit(transmit, time),
                    3 if n % 3 == 0 => rig.mute(),
                    _ => rig.capture.unmute(time),
                }
                let sent = &mut rig.sent;
                rig.capture
                    .push(&input, &mut |packet| sent.push(keep(packet, time)));
            }
            assert_eq!(rig.capture.counters().failed, 0);
        }
    }
}

#[test]
fn the_look_ahead_is_short_at_every_bitrate() {
    for bitrate in [0, 8_000, 24_000, 43_000, 72_000, 510_000, u32::MAX] {
        let mut settings = config(Transmit::Continuous);
        settings.format.bitrate = bitrate;
        let mut rig = Rig::new(settings);
        rig.play(&speech(0.2));
        assert_eq!(rig.capture.look_ahead(), 120);
        assert_eq!(rig.capture.counters().failed, 0);
    }
}

/// What can happen to the sending side.
#[derive(Debug, Clone)]
enum Step {
    Block(usize),
    Lose(usize),
    Restart,
    Mute,
    Unmute,
    Press,
    Release,
    Transmit(Transmit),
    Format(u32, u32),
}

fn step() -> impl Strategy<Value = Step> {
    let transmit = prop_oneof![
        Just(Transmit::Continuous),
        Just(Transmit::PushToTalk),
        Just(Transmit::VoiceActivation)
    ];
    prop_oneof![
        40 => (0usize..1500).prop_map(Step::Block),
        2 => (1usize..8000).prop_map(Step::Lose),
        1 => Just(Step::Restart),
        2 => Just(Step::Mute),
        3 => Just(Step::Unmute),
        2 => Just(Step::Press),
        2 => Just(Step::Release),
        1 => transmit.prop_map(Step::Transmit),
        2 => (0u32..600_000, 0u32..12).prop_map(|(b, f)| Step::Format(b, f)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// See [`keep_the_rules`].
    #[test]
    fn any_order_of_events_keeps_the_rules(steps in prop::collection::vec(step(), 1..300)) {
        keep_the_rules(steps)?;
    }
}

/// Whatever happens in whatever order: numbers only go up, every utterance ends once, nothing leaves
/// that was recorded while muted, and the delay stays within its bounds. What is in the packets is
/// checked in `permission.rs`.
fn keep_the_rules(steps: Vec<Step>) -> Result<(), TestCaseError> {
    let sound = room(3000, &[(300, 900), (1200, 1300), (1700, 2800)]);
    let mut rig = Rig::new(CaptureConfig::default());
    let mut muted: Option<Duration> = None;
    let mut closed: Vec<Range<Duration>> = Vec::new();
    for step in steps {
        match step {
            Step::Block(count) => {
                let start = rig.position % (sound.len() - 1500);
                rig.push(&sound[start..start + count]);
            }
            Step::Lose(count) => rig.lose(count),
            Step::Restart => rig.first = true,
            Step::Mute => {
                rig.mute();
                muted.get_or_insert(rig.now());
                prop_assert!(rig.sent.last().is_none_or(|packet| packet.last));
            }
            Step::Unmute => {
                let now = rig.now();
                rig.capture.unmute(now);
                closed.extend(muted.take().map(|from| from..now));
            }
            Step::Press => rig.capture.press(rig.now()),
            Step::Release => rig.release(rig.now()),
            Step::Transmit(transmit) => rig.set_transmit(transmit, rig.now()),
            Step::Format(bitrate, frames_per_packet) => {
                rig.capture.set_format(Format {
                    bitrate,
                    frames_per_packet,
                    copies: false,
                });
            }
        }
    }
    rig.mute();
    closed.extend(muted.map(|from| from..rig.now()));
    prop_assert!(rig.sent.last().is_none_or(|packet| packet.last));
    prop_assert_eq!(rig.capture.counters().failed, 0);
    prop_assert_eq!(rig.capture.counters().packets, rig.sent.len() as u64);
    prop_assert_eq!(
        rig.capture.counters().utterances,
        rig.utterances().len() as u64
    );
    let ends = rig.sent.windows(2).map(|pair| (&pair[0], &pair[1]));
    for (one, next) in ends {
        let follows = next.sequence >= one.sequence + one.frames as u64;
        let again = one.last && next.recorded > one.recorded + ms(4900);
        prop_assert!(follows || again, "{one:?} {next:?}");
    }
    for packet in &rig.sent {
        // Look back and block. The last packet before a gap can only leave after it.
        prop_assert!(packet.last || packet.behind() < ms(200), "{packet:?}");
        prop_assert!(Packet::parse(&packet.opus).is_ok());
        for range in &closed {
            // What left before the mute cannot hold anything that came after it. The first
            // packet after it may start with silence, for less than a frame.
            let before = packet.at <= range.start;
            let after = packet.recorded + ms(10) > range.end;
            prop_assert!(before || after, "{packet:?} {range:?}");
        }
    }
    Ok(())
}

/// Found by random input: a packet of 210 ms old left.
#[test]
fn a_change_to_the_key_after_a_gap_sends_nothing_old() {
    let before = [193, 753, 200].map(Step::Block);
    let held = [333, 981, 115, 1397, 307].map(Step::Block);
    let after = [
        Step::Release,
        Step::Block(1284),
        Step::Transmit(Transmit::PushToTalk),
        Step::Lose(3661),
        Step::Block(1336),
    ];
    let steps = before.into_iter().chain([Step::Press]).chain(held);
    keep_the_rules(steps.chain(after).collect()).unwrap();
}

/// With voice activation the key does nothing. What was not worth sending then does not leave when the
/// key becomes the rule, whether it was down or still is.
#[test]
fn the_key_brings_back_nothing_from_before_it_was_the_rule() {
    let sound = room(1000, &[]);
    for is_held in [false, true] {
        let mut rig = Rig::new(CaptureConfig::default());
        rig.play(&sound[..9600]);
        rig.capture.press(rig.now());
        rig.play(&sound[..4800]);
        if !is_held {
            rig.release(rig.now());
        }
        let change = rig.now();
        rig.set_transmit(Transmit::PushToTalk, change);
        rig.play(&sound[..9600]);
        assert_eq!(rig.sent.is_empty(), !is_held);
        for packet in &rig.sent {
            assert!(packet.recorded + ms(10) > change, "{packet:?} {change:?}");
            assert!(packet.behind() < ms(30), "{packet:?}");
        }
    }
}
