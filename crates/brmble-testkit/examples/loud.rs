//! How loud every frame of speech comes out when packets are lost, next to what was said. `compare/loud.py` reads it.
//!
//! `cargo run --release -p brmble-testkit --example loud -- CELL SPEECH.wav TRACE.json FRAMES.json [CALL]`
//!
//! The cells are those of `compare/README.md`: A72, M72, E43, E34 with copies at 33.6 kb/s, and X34 with those only
//! while the server says that much gets lost. `-deep` behind it is with deep concealment. CALL is 0 or how many times
//! the length of the speech to begin later in the trace. There is no playout here, so M72 is the coder and the
//! concealment of Mumble, not the way it plays. Ours fades out as the program does, see `ConcealConfig`.
//!
//! A frame has 10 ms. FRAMES.json gets one row for each frame in which somebody speaks, as voice activation has it:
//! its number, its kind (0 concealed, 1 the first that came after a gap, 2 restored from a copy, 3 the rest), its place
//! in the gap, how far it is above the loudest and above the softest place of the original within 5 ms, the same two
//! without any loss, its level, and the level of the last frame before the gap. The original counts as at least
//! -50 dBFS.

use std::error::Error;
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use brmble_engine::codec::{
    Application, Concealment, Decoder, Encoder, EncoderConfig, FRAME_SAMPLES, MAX_PACKET_BYTES,
    Packet,
};
use brmble_engine::playout::ConcealConfig;
use brmble_testkit::network::Network;
use brmble_testkit::sim::{Live, Speech, When, read_wav, spurts};
use brmble_testkit::trace::Trace;

/// How many packets later a copy comes.
const WAIT: usize = 2;
/// -50 dBFS.
const FLOOR: f64 = 1e-5;
/// 5 ms.
const AROUND: isize = 240;

/// When there are copies.
#[derive(Clone, Copy, PartialEq)]
enum Copies {
    Never,
    Always,
    Switched,
}

struct Way {
    bitrate: u32,
    copies: Copies,
    ours: bool,
    how: Concealment,
}

fn way(cell: &str) -> Result<Way, Box<dyn Error>> {
    let (name, how) = match cell.strip_suffix("-deep") {
        Some(name) => (name, Concealment::Deep),
        None => (cell, Concealment::Plain),
    };
    let (bitrate, copies, ours) = match name {
        "A72" => (72_000, Copies::Never, true),
        "M72" => (72_000, Copies::Never, false),
        "E43" => (43_000, Copies::Always, true),
        "E34" => (33_600, Copies::Always, true),
        "X34" => (72_000, Copies::Switched, true),
        _ => return Err(format!("no cell is called {cell}").into()),
    };
    Ok(Way {
        bitrate,
        copies,
        ours,
        how,
    })
}

/// For each frame whether copies are on. With the switch, that is when they are in a call of the simulator.
fn when_on(way: &Way, speech: &[f32], network: &Network) -> Result<Vec<bool>, Box<dyn Error>> {
    let frames = speech.len() / FRAME_SAMPLES;
    if way.copies != Copies::Switched {
        return Ok(vec![way.copies == Copies::Always; frames]);
    }
    let length = Duration::from_millis(10 * frames as u64);
    let mut said = Speech::new(speech.to_vec(), length);
    said.voice_activity = true;
    said.config = EncoderConfig {
        application: Application::LowDelay,
        ..EncoderConfig::mumble(way.bitrate)
    };
    let live = Live::talk(&said, 1, network, None, When::SWITCH)?;
    let mut on = vec![false; frames];
    for Range { start, end } in &live.copies[0] {
        // The packet of a frame leaves when that frame is over.
        let [start, end] = [start, end].map(|at| (at.as_millis() as usize / 10).saturating_sub(1));
        on[start..end.min(frames)].fill(true);
    }
    Ok(on)
}

fn power(samples: &[f32]) -> f64 {
    samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / samples.len() as f64
}

fn decibels(ratio: f64) -> f64 {
    10.0 * ratio.max(1e-12).log10()
}

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let (arguments, call) = match arguments.as_slice() {
        [arguments @ .., call] if arguments.len() == 4 => (arguments, call.parse()?),
        arguments => (arguments, 0),
    };
    let [cell, speech, trace, frames] = arguments else {
        return Err("CELL SPEECH.wav TRACE.json FRAMES.json [CALL]".into());
    };
    let way = way(cell)?;
    let speech = read_wav(Path::new(speech))?;
    let trace = Trace::read(Path::new(trace))?;
    let length = speech.len() as u64 / 48;
    let network = Network::new(&trace, call * length)?;
    let on = when_on(&way, &speech, &network)?;
    let config = ConcealConfig::default();
    let [from, to] = [config.fade_from, config.fade_to].map(|time| time.as_millis() as usize * 48);

    let config = |bitrate| EncoderConfig {
        application: Application::LowDelay,
        ..EncoderConfig::mumble(bitrate)
    };
    let mut encoder = Encoder::new(config(way.bitrate))?;
    let look_ahead = encoder.look_ahead();
    let mut packets = Vec::new();
    for (n, frame) in speech.as_chunks::<FRAME_SAMPLES>().0.iter().enumerate() {
        if let (Copies::Switched, When::Switch { bitrate, .. }) = (way.copies, When::SWITCH) {
            let now = config(if on[n] { bitrate } else { way.bitrate });
            if now != *encoder.config() {
                encoder.configure(now)?;
            }
        }
        let mut room = [0; MAX_PACKET_BYTES];
        packets.push(encoder.encode(frame, &mut room)?.to_vec());
    }
    let came: Vec<bool> = (0..packets.len())
        .map(|n| !network.decide(n as i64 * 10_000).lost)
        .collect();

    let (mut whole, mut torn) = (Decoder::new()?, Decoder::new()?);
    let (mut without_loss, mut heard) = (Vec::new(), Vec::new());
    // For each frame its kind, and how many frames of the gap have passed with it.
    let mut kinds: Vec<(u8, usize)> = Vec::new();
    for (n, packet) in packets.iter().enumerate() {
        let packet = Packet::parse(packet)?;
        let mut out = [0.0; FRAME_SAMPLES];
        whole.decode(&packet, &mut out)?;
        without_loss.extend_from_slice(&out);
        let gap = kinds.last().map_or(0, |(_, gap)| *gap);
        // Both were made while copies were on, see `Live`.
        let has_copy = on[n] && on.get(n + WAIT).copied().unwrap_or(false);
        let copy = has_copy && came.get(n + WAIT).copied().unwrap_or(false);
        if came[n] || copy {
            torn.decode(&packet, &mut out)?;
            let kind = match (came[n], gap) {
                (false, _) => 2,
                (true, 0) => 3,
                (true, _) => 1,
            };
            kinds.push((kind, 0));
        } else {
            let done = gap * FRAME_SAMPLES;
            out = [0.0; FRAME_SAMPLES];
            if !way.ours {
                torn.conceal(way.how, &mut out)?;
            } else if done < to {
                torn.conceal(way.how, &mut out)?;
                for (n, sample) in out.iter_mut().enumerate() {
                    let past = (done + n).saturating_sub(from) as f32;
                    *sample *= 1.0 - (past / (to - from) as f32).min(1.0);
                }
            }
            kinds.push((0, gap + 1));
        }
        heard.extend_from_slice(&out);
    }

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
    for n in spurts(&speech, 1).into_iter().flatten() {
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
        let ratios = [
            played / loudest,
            above_softest(played),
            whole / loudest,
            above_softest(whole),
            played,
            last,
        ];
        rows.push((n, kind, gap, ratios.map(decibels)));
    }
    std::fs::write(frames, serde_json::to_string(&rows)?)?;
    Ok(())
}
