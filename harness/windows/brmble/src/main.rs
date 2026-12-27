//! The voice path of Brmble as a client of the harness, next to official Mumble.
//!
//! m1win-brmble talker|listener HOST PORT NAME CERTIFICATE DEVICE VOLUME LOUDEST SECONDS [--imagined]
//!
//! It is `brmble talk` without its keyboard and with two differences, both for the measurement: the talker
//! sends the signal of the harness and never the microphone (`inject.rs`), and the numbers come out as one line
//! of JSON every 0.1 s, with the time on the performance counter. The harness ends the process; SECONDS is a
//! second stop. No sample that goes to the loudspeaker is beyond LOUDEST, where full scale is 1.
//!
//! CERTIFICATE is the SHA-256 of the server's certificate. The password is in `BRMBLE_PASSWORD`. With
//! `--imagined` the devices are imagined too, so a dry run needs no sound card. The first line then says what
//! the clock of those devices reads at a moment of the performance counter, in seconds.

mod inject;

use std::error::Error;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use brmble_client::call::{Call, CallConfig, StartedCall, Transmit};
use brmble_client::process::avoid_crash_reports;
use brmble_client::{
    ClientConfig, Credentials, Fingerprint, Identity, OfflineReason, ServerAddress, TransmitMode,
    VoiceSettings,
};
use brmble_device::fake::{Fake, Spec};
use brmble_device::{DeviceId, Direction, Selection, Stats, Status, StreamConfig, system};
use m1win_plugin::{connect, ticks};

use crate::inject::Injecting;

/// Between two lines of numbers.
const EVERY: Duration = Duration::from_millis(100);
/// An imagined loudspeaker needs this long to open.
const OPENING: Duration = Duration::from_millis(80);
/// The longest that we wait for a loudspeaker.
const PATIENCE: Duration = Duration::from_secs(10);
/// Of the performance counter, on every PC with Windows 10 or later.
const TICKS_PER_SECOND: f64 = 1e7;

fn main() -> Result<(), Box<dyn Error>> {
    avoid_crash_reports();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let text: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let (text, imagined) = match &text[..] {
        [rest @ .., "--imagined"] => (rest, true),
        all => (all, false),
    };
    let &[
        role,
        host,
        port,
        name,
        certificate,
        device,
        volume,
        loudest,
        seconds,
    ] = text
    else {
        return Err("wrong arguments, see main.rs".into());
    };
    let talks = match role {
        "talker" => true,
        "listener" => false,
        _ => return Err("talker or listener".into()),
    };
    let (seconds, volume, loudest): (u64, f32, f32) =
        (seconds.parse()?, volume.parse()?, loudest.parse()?);
    let scale = 0.0..=1.0;
    if !(1..=120).contains(&seconds) || !scale.contains(&volume) || !scale.contains(&loudest) {
        return Err("at most 120 seconds, and never louder than it is".into());
    }

    let mut device = DeviceId(device.into());
    let mut clock = None;
    let mut real = system();
    if imagined {
        let fake = Fake::new(1);
        let direction = match talks {
            true => Direction::Capture,
            false => Direction::Playback,
        };
        device = fake.add(direction, "imagined", Spec::default());
        if !talks {
            // A real one is not there at once either.
            fake.unplug(&device);
            let (fake, device) = (fake.clone(), device.clone());
            thread::spawn(move || {
                thread::sleep(OPENING);
                fake.plug_in(&device);
            });
        }
        clock = Some(fake.follow_real_time()?);
        real = fake;
    }
    let link = match talks {
        // Without a harness there is no signal, so then there is no sound either.
        true => Some(connect().ok_or("there is no harness")?),
        false => None,
    };
    let backend = Arc::new(Injecting {
        real,
        link,
        ticks,
        loudest,
    });

    let mut config = CallConfig {
        volume,
        ..CallConfig::default()
    };
    config.capture.transmit = Transmit::Continuous;
    let chosen = |stream: Option<StreamConfig>| {
        let device = Selection::Fixed(device);
        stream.map(|stream| StreamConfig { device, ..stream })
    };
    if talks {
        config.microphone = chosen(config.microphone);
        config.loudspeaker = None;
    } else {
        config.loudspeaker = chosen(config.loudspeaker);
        config.microphone = None;
    }
    let client = ClientConfig {
        server: ServerAddress {
            host: host.into(),
            port: port.parse()?,
        },
        identity: Identity::create()?,
        credentials: Credentials {
            username: name.into(),
            password: std::env::var("BRMBLE_PASSWORD").ok(),
            tokens: vec![],
        },
        certificate: Some(Fingerprint(
            from_hex(certificate).ok_or("a SHA-256 in hex")?,
        )),
        release: format!("Brmble harness {}", env!("CARGO_PKG_VERSION")),
        voice: VoiceSettings {
            self_mute: !talks,
            self_deaf: false,
            transmit_mode: TransmitMode::VoiceActivity,
            channel: None,
        },
    };
    let StartedCall {
        call, mut events, ..
    } = Call::start(backend, client, config)?;
    // As Mumble, which opens its audio when it starts. Otherwise the voice of others is there before the
    // loudspeaker is, and the start of it is lost.
    let begin = Instant::now();
    while !talks && !matches!(call.report().loudspeaker, Some((Status::Running(_), _))) {
        if begin.elapsed() > PATIENCE {
            return Err("the loudspeaker did not open".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    call.connect();

    let (end, mut next) = (
        Instant::now() + Duration::from_secs(seconds),
        Instant::now(),
    );
    let (mut route, mut lost) = (String::from("none"), 0);
    while Instant::now() < end {
        while let Some(event) = events.try_recv() {
            use brmble_client::Event;
            match event {
                Event::Route(now) => route = format!("{now:?}"),
                Event::Offline { reason, .. } if reason != OfflineReason::Requested => lost += 1,
                _ => {}
            }
        }
        if Instant::now() >= next {
            println!("{}", line(&call, &route, lost));
            next += EVERY;
        }
        thread::sleep(Duration::from_millis(10));
    }
    drop(call);
    drop(clock);
    Ok(())
}

fn from_hex(text: &str) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(bytes)
}

/// All numbers since the start. Nothing here comes from the sound in the room.
fn line(call: &Call, route: &str, connections_lost: u32) -> String {
    let report = call.report();
    let (sent, heard) = (&report.sending, &report.receiving);
    let impossible: Vec<String> = [
        ("microphone", &sent.microphone),
        ("encoded", &sent.waited),
        ("queued", &sent.queued),
        ("buffered", &heard.buffered),
        ("loudspeaker", &heard.loudspeaker),
    ]
    .iter()
    .filter(|(_, times)| times.impossible > 0)
    .map(|(name, times)| format!("{name}, {} of {}", times.impossible, times.count))
    .collect();
    let device = |device: &Option<(Status, Stats)>| match device {
        Some((Status::Running(info), stats)) => format!(
            "{{\"period_frames\": {}, \"buffer_frames\": {}, \"realtime\": {}, \"clean\": {}}}",
            info.period,
            info.buffer,
            info.realtime,
            stats.is_clean()
        ),
        Some(_) => "{\"clean\": false}".into(),
        None => "null".into(),
    };
    [
        format!("{{\"at\": {:.4}", ticks() as f64 / TICKS_PER_SECOND),
        format!("\"route\": \"{route}\", \"connections_lost\": {connections_lost}"),
        format!("\"bitrate\": {}", sent.format.bitrate),
        format!("\"frames_per_packet\": {}", sent.format.frames_per_packet),
        format!("\"packets_sent\": {}", sent.counters.packets),
        format!("\"packets_heard\": {}", heard.counters.packets),
        format!("\"packets_late\": {}", heard.counters.late),
        format!(
            "\"concealed\": {}",
            heard.counters.deep + heard.counters.plain
        ),
        format!("\"unheard\": {}", heard.unheard),
        format!("\"from_packets\": {}", heard.counters.from_packets),
        format!("\"impossible_times\": {impossible:?}"),
        // The second one is counted from the microphone too, so it contains the first.
        format!("\"microphone_ms\": {:.3}", sent.microphone.mean),
        format!("\"encoded_ms\": {:.3}", sent.waited.mean),
        format!("\"queued_ms\": {:.3}", sent.queued.mean),
        format!("\"buffered_ms\": {:.3}", heard.buffered.mean),
        format!("\"loudspeaker_ms\": {:.3}", heard.loudspeaker.mean),
        format!("\"microphone\": {}", device(&report.microphone)),
        format!("\"loudspeaker\": {}}}", device(&report.loudspeaker)),
    ]
    .join(", ")
}
