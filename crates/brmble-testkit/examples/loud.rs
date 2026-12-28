//! How loud every frame of speech comes out when packets are lost, next to what was said. `compare/loud.py` reads it.
//!
//! `cargo run --release -p brmble-testkit --example loud -- CELL SPEECH.wav TRACE.json FRAMES.json [CALL [SOUND.wav]]`
//!
//! The cells are those of `compare/README.md`: A72, M72, E43, E34 with copies at 33.6 kb/s, and X34 with those only
//! while the server says that much gets lost. MX34 is somebody with Mumble who gets the packets of X34 and does not use
//! the copies. A48 and A24 are A72 with less. `-deep` behind it is with deep concealment. CALL is 0 or how many times
//! the length of the speech to begin later in the trace. The packets are those of a call of the simulator, see [`Live`]:
//! when they leave, where speech begins and ends, and the copies that are in them. There is no playout here, so M72 is
//! the coder and the concealment of Mumble, not the way it plays. Ours fades out as the program does, see
//! `ConcealConfig`, and Mumble gives up after 11 lost frames, see `sim/mumble.rs`.
//!
//! A frame has 10 ms. FRAMES.json gets one row for each frame that is sent and for the 200 ms after each piece of
//! speech: its number, its kind (0 concealed or silent, 1 the first that came after a gap, 2 restored from a copy, 3
//! the rest), its place in the gap, nine levels in dB, whether it was sent at all, and whether that was with copies on.
//! The levels are how far it is above the loudest and above the softest place of the original within 5 ms, the same two
//! without any loss, its own level, that of the last frame before the gap, what is above 8 kHz without any loss and in
//! the original, and that loudest place of the original. The original counts as at least -50 dBFS.
//!
//! SOUND.wav gets what was heard and what comes out without any loss, as two channels. Both are moved to where they were
//! in SPEECH.wav, because a coder delays the sound. `compare/above-8-khz.md` says what that is for.

use std::error::Error;
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use brmble_engine::codec::copies::{DISTANCE, Opened};
use brmble_engine::codec::{
    Application, Concealment, Decoder, EncoderConfig, FRAME_SAMPLES, Packet, SAMPLE_RATE,
};
use brmble_engine::playout::ConcealConfig;
use brmble_testkit::network::Network;
use brmble_testkit::sim::{Live, Speech, When, read_wav, spurts, write_wav};
use brmble_testkit::trace::Trace;

/// -50 dBFS.
const FLOOR: f64 = 1e-5;
/// 5 ms.
const AROUND: isize = 240;

/// After so many lost frames Mumble gives up, and the next packet gets a new decoder: `iMissCount > 10` in
/// `AudioOutputSpeech::prepareSampleBuffer`, src/mumble/AudioOutputSpeech.cpp:333 of Mumble 1.5.939.
const MUMBLE_GIVES_UP: usize = 11;
/// So many frames are looked at after each piece of speech.
const AFTER: usize = 20;

struct Way {
    bitrate: u32,
    copies: When,
    ours: bool,
    how: Concealment,
}

fn way(cell: &str) -> Result<Way, Box<dyn Error>> {
    let (name, how) = match cell.strip_suffix("-deep") {
        Some(name) => (name, Concealment::Deep),
        None => (cell, Concealment::Plain),
    };
    let (bitrate, copies, ours) = match name {
        "A72" => (72_000, When::Never, true),
        "A48" => (48_000, When::Never, true),
        "A24" => (24_000, When::Never, true),
        "M72" => (72_000, When::Never, false),
        "E43" => (43_000, When::Always, true),
        "E34" => (33_600, When::Always, true),
        "X34" => (72_000, When::Switch, true),
        "MX34" => (72_000, When::Switch, false),
        _ => return Err(format!("no cell is called {cell}").into()),
    };
    Ok(Way {
        bitrate,
        copies,
        ours,
        how,
    })
}

/// One frame of speech as it was sent, and what arrived of it.
struct Sent<'a> {
    opus: &'a [u8],
    came: bool,
    /// From the packet that carries it, if that one came.
    copy: Option<&'a [u8]>,
    copies_on: bool,
}

/// For each frame what was sent, or nothing in silence.
fn sent<'a>(live: &'a Live, network: &Network, frames: usize) -> Vec<Option<Sent<'a>>> {
    let mut sent: Vec<Option<Sent>> = (0..frames).map(|_| None).collect();
    for packet in &live.talkers[0].packets {
        let came = !network.decide(packet.sent.as_micros() as i64).lost;
        let opened = Opened::of(&packet.opus).filter(|_| came);
        let older = packet.sequence.checked_sub(DISTANCE);
        if let (Some(opened), Some(older)) = (opened, older)
            && let Some(Some(older)) = sent.get_mut(older as usize)
        {
            older.copy = Some(opened.copy());
        }
        sent[packet.sequence as usize] = Some(Sent {
            opus: &packet.opus,
            came,
            copy: None,
            copies_on: live.copies[0].iter().any(|on| on.contains(&packet.sent)),
        });
    }
    sent
}

/// What is above 8 kHz: a Butterworth filter of the eighth order, twice.
fn above_8_khz(sound: &[f32]) -> Vec<f32> {
    let turn = std::f64::consts::TAU * 8000.0 / f64::from(SAMPLE_RATE);
    let mut sound = sound.to_vec();
    for section in (0..4).cycle().take(8) {
        let quality = 0.5 / (std::f64::consts::PI * f64::from(2 * section + 1) / 16.0).cos();
        let alpha = turn.sin() / (2.0 * quality);
        let all = 1.0 + alpha;
        let outer = (1.0 + turn.cos()) / 2.0 / all;
        let (first, second) = (-2.0 * turn.cos() / all, (1.0 - alpha) / all);
        let (mut one, mut two) = (0.0, 0.0);
        for sample in &mut sound {
            let x = f64::from(*sample);
            let y = outer * x + one;
            one = -2.0 * outer * x - first * y + two;
            two = outer * x - second * y;
            *sample = y as f32;
        }
    }
    sound
}

fn power(samples: &[f32]) -> f64 {
    samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / samples.len() as f64
}

fn decibels(ratio: f64) -> f64 {
    10.0 * ratio.max(1e-12).log10()
}

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let (arguments, sound) = match arguments.as_slice() {
        [arguments @ .., sound] if arguments.len() == 5 => (arguments, Some(sound)),
        arguments => (arguments, None),
    };
    let (arguments, call) = match arguments {
        [arguments @ .., call] if arguments.len() == 4 => (arguments, call.parse()?),
        arguments => (arguments, 0),
    };
    let [cell, speech, trace, frames] = arguments else {
        return Err("CELL SPEECH.wav TRACE.json FRAMES.json [CALL [SOUND.wav]]".into());
    };
    let way = way(cell)?;
    let speech = read_wav(Path::new(speech))?;
    let trace = Trace::read(Path::new(trace))?;
    let length = speech.len() as u64 / 48;
    let network = Network::new(&trace, call * length)?;
    let mut said = Speech::new(speech.clone(), Duration::from_millis(length));
    said.voice_activity = true;
    said.config = EncoderConfig {
        application: Application::LowDelay,
        ..EncoderConfig::mumble(way.bitrate)
    };
    let live = Live::talk(&said, 1, &network, None, way.copies)?;
    let frames_of_speech = speech.len() / FRAME_SAMPLES;
    let sent = sent(&live, &network, frames_of_speech);
    let look_ahead = (live.talkers[0].codec_delay.as_secs_f64() * f64::from(SAMPLE_RATE)).round();
    let config = ConcealConfig::default();
    let [from, to] = [config.fade_from, config.fade_to].map(|time| time.as_millis() as usize * 48);

    let (mut whole, mut torn) = (Decoder::new()?, Decoder::new()?);
    let silence = vec![0.0; speech.len()];
    let (mut without_loss, mut heard) = (silence.clone(), silence);
    // For each frame its kind, and how many frames of the gap have passed with it.
    let mut kinds = vec![(0u8, 0usize); frames_of_speech];
    let pieces = spurts(&speech, 1);
    // The frames that are looked at.
    let looks: Vec<Range<usize>> = (0..pieces.len())
        .map(|number| {
            let next = pieces
                .get(number + 1)
                .map_or(frames_of_speech, |next| next.start);
            pieces[number].start..(pieces[number].end + AFTER).min(next)
        })
        .collect();
    // Where speech ended, how many frames were lost up to there, and nothing before the first.
    let mut before: Option<(usize, usize)> = None;
    for (piece, looks) in pieces.iter().zip(&looks) {
        whole.reset()?;
        // Only who got the last packet knows that speech ended. Without it ours waits for a second.
        let still = before.filter(|(end, lost)| {
            let pause = piece.start - end;
            let gives_up = match way.ours {
                true => pause > 100,
                false => lost + pause >= MUMBLE_GIVES_UP,
            };
            *lost > 0 && !gives_up
        });
        // Nothing is concealed before the first packet that comes.
        let (mut gap, mut plays) = match still {
            Some((end, lost)) => (lost + piece.start - end, true),
            None => {
                torn.reset()?;
                (0, false)
            }
        };
        for n in looks.clone() {
            let place = n * FRAME_SAMPLES..(n + 1) * FRAME_SAMPLES;
            let frame = sent[n].as_ref();
            if let Some(frame) = frame {
                whole.decode(
                    &Packet::parse(frame.opus)?,
                    &mut without_loss[place.clone()],
                )?;
            }
            let out = &mut heard[place];
            let came = frame.filter(|frame| frame.came).map(|frame| frame.opus);
            // Mumble does not know that there are copies.
            let copy = frame.and_then(|frame| frame.copy).filter(|_| way.ours);
            if let Some(opus) = came.or(copy) {
                if !way.ours && gap >= MUMBLE_GIVES_UP {
                    torn.reset()?;
                }
                torn.decode(&Packet::parse(opus)?, out)?;
                let kind = match (came, gap) {
                    (None, _) => 2,
                    (_, 0) => 3,
                    _ => 1,
                };
                kinds[n] = (kind, 0);
                (gap, plays) = (0, true);
                continue;
            }
            if frame.is_none() && gap == 0 {
                // The last packet came, so all know that it is over.
                continue;
            }
            let done = gap * FRAME_SAMPLES;
            if way.ours && plays && done < to {
                torn.conceal(way.how, out)?;
                for (n, sample) in out.iter_mut().enumerate() {
                    let past = (done + n).saturating_sub(from) as f32;
                    *sample *= 1.0 - (past / (to - from) as f32).min(1.0);
                }
            } else if !way.ours && plays && gap < MUMBLE_GIVES_UP {
                torn.conceal(way.how, out)?;
            }
            gap += 1;
            kinds[n] = (0, gap);
        }
        let lost = (piece.start..piece.end)
            .rev()
            .take_while(|n| kinds[*n].0 == 0);
        before = Some((piece.end, lost.count()));
    }
    let above = [&without_loss, &speech].map(|sound| above_8_khz(sound));

    // The sound comes out `look_ahead` samples after it went in.
    let original = |n: usize| {
        let first = (n * FRAME_SAMPLES) as isize - look_ahead as isize;
        let around = (-AROUND..=AROUND).step_by(24);
        let places = around.filter_map(|shift| {
            let first = usize::try_from(first + shift).ok()?;
            speech.get(first..first + FRAME_SAMPLES).map(power)
        });
        places.fold((FLOOR, f64::INFINITY), |(high, low), place| {
            (high.max(place), low.min(place))
        })
    };
    let frame = |sound: &[f32], n: usize| power(&sound[n * FRAME_SAMPLES..][..FRAME_SAMPLES]);
    let mut rows = Vec::new();
    for n in looks.into_iter().flatten() {
        let (loudest, softest) = original(n);
        // Nothing is too soft next to silence.
        let above_softest = |played: f64| {
            if softest > FLOOR {
                played / softest
            } else {
                1.0
            }
        };
        let (kind, gap) = kinds[n];
        let (played, whole) = (frame(&heard, n), frame(&without_loss, n));
        let last = frame(&heard, n.saturating_sub(gap.max(1)));
        let begin = (n * FRAME_SAMPLES).checked_sub(look_ahead as usize);
        let above_in_original =
            begin.map_or(0.0, |begin| power(&above[1][begin..][..FRAME_SAMPLES]));
        let ratios = [
            played / loudest,
            above_softest(played),
            whole / loudest,
            above_softest(whole),
            played,
            last,
            frame(&above[0], n),
            above_in_original,
            loudest,
        ];
        let on = sent[n].as_ref().map(|frame| frame.copies_on);
        rows.push((
            n,
            kind,
            gap,
            ratios.map(decibels),
            on.is_some(),
            on == Some(true),
        ));
    }
    std::fs::write(frames, serde_json::to_string(&rows)?)?;
    if let Some(sound) = sound {
        let [heard, without_loss] =
            [&heard, &without_loss].map(|sound| &sound[(look_ahead as usize).min(sound.len())..]);
        write_wav(Path::new(sound), &[heard, without_loss])?;
    }
    Ok(())
}
