//! Opens a real device and reports its period, delay and dropouts.
//!
//! Without `--open` it opens nothing: it lists the devices, or shows which ones it would open. With
//! `--open` it plays **zeros** and throws the recording away: nothing can be heard and nothing is
//! kept. Only `--tone` makes a sound. It never picks a device by itself.
//!
//! ```text
//! cargo run --release -p brmble-device --example audio_check
//! cargo run --release -p brmble-device --example audio_check -- --playback "Speakers (USB"
//! cargo run --release -p brmble-device --example audio_check -- --playback "Speakers (USB" --open
//! ```

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use brmble_device::{
    Backend, CaptureReader, ClockRate, Connection, DeviceInfo, Direction, Event, Period,
    PlaybackWriter, Processing, Role, Selection, Stats, Status, Stream, StreamConfig, capture,
    playback, system,
};

const HELP: &str = "\
audio_check: what does a real audio device do?

  (nothing)           list the devices and open none
  --capture DEVICE    a microphone: its id, its name or a part of the name
  --playback DEVICE   a loudspeaker, in the same way
  --open              really open them, silently. Without this it only shows them
  --allow-bluetooth   also open a device that is, or may be, connected with
                      Bluetooth. The microphone of a Bluetooth headset switches
                      the WHOLE HEADSET to the quality of a telephone, FOR ALL
                      PROGRAMS, until this program ends
  --seconds N         how long, 1 to 600 (default 10)
  --default-period    do not ask for the shortest period
  --raw               ask for sound without effects of Windows and the driver
  --work N            let the thread that makes the sound be busy for N
                      microseconds each round, like an engine (default 0)
  --tone              play a very soft tone of 440 Hz (-50 dBFS). THIS CAN BE HEARD
";

struct Options {
    open: bool,
    allow_bluetooth: bool,
    capture: Option<String>,
    playback: Option<String>,
    seconds: u64,
    period: Period,
    processing: Processing,
    tone: bool,
    work: Duration,
}

fn options() -> Result<Option<Options>, lexopt::Error> {
    use lexopt::prelude::*;

    let mut options = Options {
        open: false,
        allow_bluetooth: false,
        capture: None,
        playback: None,
        seconds: 10,
        period: Period::Shortest,
        processing: Processing::System,
        tone: false,
        work: Duration::ZERO,
    };
    let mut parser = lexopt::Parser::from_env();
    while let Some(argument) = parser.next()? {
        match argument {
            Long("open") => options.open = true,
            Long("allow-bluetooth") => options.allow_bluetooth = true,
            Long("capture") => options.capture = Some(parser.value()?.string()?),
            Long("playback") => options.playback = Some(parser.value()?.string()?),
            Long("seconds") => options.seconds = parser.value()?.parse()?,
            Long("default-period") => options.period = Period::Default,
            Long("raw") => options.processing = Processing::Raw,
            Long("tone") => options.tone = true,
            Long("work") => options.work = Duration::from_micros(parser.value()?.parse()?),
            Long("help") | Short('h') => return Ok(None),
            other => return Err(other.unexpected()),
        }
    }
    if !(1..=600).contains(&options.seconds) {
        return Err("--seconds must be from 1 to 600".into());
    }
    if options.open && options.capture.is_none() && options.playback.is_none() {
        return Err("--open needs --capture, --playback or both".into());
    }
    Ok(Some(options))
}

/// The one device that `wanted` means. More than one is an error, never a guess.
fn find(devices: Vec<DeviceInfo>, wanted: &str) -> Result<DeviceInfo, String> {
    let part = wanted.to_lowercase();
    let exact = |device: &DeviceInfo| device.id.0 == wanted || device.name == wanted;
    let mut found: Vec<_> = if devices.iter().any(exact) {
        devices.into_iter().filter(exact).collect()
    } else {
        let named = |device: &DeviceInfo| device.name.to_lowercase().contains(&part);
        devices.into_iter().filter(named).collect()
    };
    match (found.pop(), found.len()) {
        (Some(device), 0) => Ok(device),
        (None, _) => Err(format!("no device is called \"{wanted}\"")),
        (Some(_), others) => Err(format!("{} devices match \"{wanted}\"", others + 1)),
    }
}

/// The devices that the user named, in the order in which they are opened.
fn choose(backend: &dyn Backend, options: &Options) -> Result<Vec<DeviceInfo>, Box<dyn Error>> {
    let named = [
        (Direction::Capture, &options.capture),
        (Direction::Playback, &options.playback),
    ];
    let mut chosen = Vec::new();
    for (direction, wanted) in named {
        if let Some(wanted) = wanted {
            chosen.push(find(backend.devices(direction)?, wanted)?);
        }
    }
    Ok(chosen)
}

/// Why this device should not be opened, unless the user allows it.
fn objection(device: &DeviceInfo) -> Option<&'static str> {
    match device.connection {
        Connection::BuiltIn | Connection::Usb | Connection::Virtual => None,
        Connection::Bluetooth => Some("connected with Bluetooth"),
        Connection::Unknown => Some("connected in an unknown way, perhaps with Bluetooth"),
        Connection::Unread => Some("perhaps connected with Bluetooth: the system did not tell"),
    }
}

fn list(backend: &dyn Backend) -> Result<(), Box<dyn Error>> {
    for direction in [Direction::Capture, Direction::Playback] {
        println!("{direction:?}");
        let default = |role| backend.default_device(direction, role).ok().flatten();
        let (voice, media) = (default(Role::Voice), default(Role::Media));
        for device in backend.devices(direction)? {
            let voice = voice.as_ref() == Some(&device.id);
            let media = media.as_ref() == Some(&device.id);
            let mark = match (voice, media) {
                (true, true) => "  [default]",
                (true, false) => "  [default for calls]",
                (false, true) => "  [default for media]",
                (false, false) => "",
            };
            show(&device, mark);
        }
    }
    Ok(())
}

fn show(device: &DeviceInfo, mark: &str) {
    println!("  {}{mark}", device.name);
    println!("    {:?}, connection {:?}", device.kind, device.connection);
    println!("    {}", device.id);
}

fn in_ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
}

/// What a thread of the engine side measured.
struct Measured {
    clock: Option<ClockRate>,
    /// How much sound waits for a loudspeaker, at the end.
    ready: Option<Duration>,
    converter: Duration,
    /// For a microphone from the first sample of a packet until we have it, for a loudspeaker from
    /// the moment that a sample is written until it is heard. In ms, sorted.
    delays: Vec<f64>,
}

fn listen(mut reader: CaptureReader, backend: &dyn Backend, stop: &AtomicBool) -> Measured {
    let _priority = backend.raise_priority();
    let mut delays = Vec::with_capacity(1 << 20);
    while !stop.load(Ordering::Relaxed) {
        reader.wait(Duration::from_millis(100));
        reader.read(|piece| {
            // For each piece, because the first ones take time that the later ones wait for.
            let now = backend.now();
            if delays.len() < delays.capacity() {
                delays.push(in_ms(now.saturating_sub(piece.time)));
            }
            // The recording ends here.
        });
    }
    Measured {
        clock: reader.clock(),
        ready: None,
        converter: reader.converter_delay(),
        delays,
    }
}

fn play(
    mut writer: PlaybackWriter,
    backend: &dyn Backend,
    stop: &AtomicBool,
    tone: bool,
    work: Duration,
) -> Measured {
    let _priority = backend.raise_priority();
    let mut delays = Vec::with_capacity(1 << 20);
    let mut phase = 0.0f32;
    while !stop.load(Ordering::Relaxed) {
        writer.wait(Duration::from_millis(100));
        if let Some(heard) = writer.heard_at()
            && delays.len() < delays.capacity()
        {
            delays.push(in_ms(heard.saturating_sub(backend.now())));
        }
        writer.fill(|out| {
            out.fill(0.0);
            let begin = Instant::now();
            while begin.elapsed() < work {
                std::hint::spin_loop();
            }
            if tone {
                for sample in out {
                    phase = (phase + 440.0 / 48_000.0).fract();
                    *sample = (phase * std::f32::consts::TAU).sin() * 0.003;
                }
            }
        });
    }
    Measured {
        clock: writer.clock(),
        ready: Some(Duration::from_secs_f64(writer.level() as f64 / 48_000.0)),
        converter: writer.converter_delay(),
        delays,
    }
}

fn report(name: &str, status: &Status, stats: Stats, mut measured: Measured) {
    println!("\n{name}");
    let Status::Running(info) = status else {
        println!("  NOT RUNNING AT THE END: {status:?}");
        return;
    };
    let frames = |count: u32| in_ms(info.time(count as usize));
    println!("  device     {}", info.device);
    println!("  format     {} Hz, {:?}", info.rate, info.layout);
    println!(
        "  period     {} frames = {:.2} ms at the end (asked for {} = {:.2} ms, default {} = {:.2} ms)",
        info.period,
        frames(info.period),
        info.longest,
        frames(info.longest),
        info.default_period,
        frames(info.default_period)
    );
    println!(
        "  buffer     {} frames = {:.2} ms",
        info.buffer,
        frames(info.buffer)
    );
    println!("  system     {:.2} ms, says Windows", in_ms(info.latency));
    println!("  converter  {:.2} ms", in_ms(measured.converter));
    if let Some(ready) = measured.ready {
        println!(
            "  ready      {:.2} ms before each round, slowest {:.2} ms, tight {} of {} rounds",
            in_ms(ready),
            in_ms(stats.slowest),
            stats.tight,
            stats.rounds
        );
    }
    println!("  raw        {}", info.raw);
    println!("  realtime   {}", info.realtime);
    measured.delays.sort_by(f64::total_cmp);
    let delays = &measured.delays;
    if let Some(last) = delays.len().checked_sub(1) {
        let at = |share: f64| delays[(last as f64 * share) as usize];
        println!(
            "  delay      median {:.2} ms, 1% {:.2}, 99% {:.2}, most {:.2}",
            at(0.5),
            at(0.01),
            at(0.99),
            at(1.0)
        );
    }
    match measured.clock {
        Some(clock) => println!("  clock      {:+.1} ppm, +/- {:.1}", clock.ppm, clock.error),
        None => println!("  clock      not known yet"),
    }
    println!("  {stats:?}");
    println!(
        "  {}",
        if stats.is_clean() {
            "no dropouts"
        } else {
            "DROPOUTS"
        }
    );
}

fn main() -> Result<(), Box<dyn Error>> {
    let Some(options) = options()? else {
        print!("{HELP}");
        return Ok(());
    };
    let backend = system();
    let chosen = choose(&*backend, &options)?;
    if chosen.is_empty() {
        list(&*backend)?;
    }
    for device in &chosen {
        println!("{:?}", device.direction);
        show(device, "");
    }
    // Look at all of them before the first one opens.
    let objections: Vec<_> = chosen.iter().filter_map(objection).collect();
    if let (Some(why), false) = (objections.first(), options.allow_bluetooth) {
        return Err(format!("{why}. Nothing was opened. See --allow-bluetooth in --help").into());
    }
    if !options.open {
        println!("\nNothing was opened. See --help.");
        return Ok(());
    }

    let config = |device: DeviceInfo| StreamConfig {
        device: Selection::Fixed(device.id),
        period: options.period,
        processing: options.processing,
        ..StreamConfig::default()
    };
    let stop = Arc::new(AtomicBool::new(false));
    let begin = Instant::now();
    let mut parts = Vec::new();
    for device in chosen {
        if device.direction == Direction::Capture {
            let asked = Instant::now();
            let (driver, reader) = capture(backend.clone(), config(device), move |event| {
                println!(
                    "{:8.3} s capture   {event:?}",
                    begin.elapsed().as_secs_f64()
                );
                if matches!(event, Event::Started(_)) {
                    let took = in_ms(asked.elapsed());
                    println!("           capture   runs {took:.1} ms after it was asked for");
                }
            });
            let (stream, backend, stop) = (driver.spawn()?, backend.clone(), stop.clone());
            let thread = thread::spawn(move || listen(reader, &*backend, &stop));
            parts.push(("capture", stream, thread));
        } else {
            let asked = Instant::now();
            let (driver, writer) = playback(backend.clone(), config(device), move |event| {
                println!(
                    "{:8.3} s playback  {event:?}",
                    begin.elapsed().as_secs_f64()
                );
                if matches!(event, Event::Started(_)) {
                    let took = in_ms(asked.elapsed());
                    println!("           playback  runs {took:.1} ms after it was asked for");
                }
            });
            let (stream, backend, stop) = (driver.spawn()?, backend.clone(), stop.clone());
            let (tone, work) = (options.tone, options.work);
            let thread = thread::spawn(move || play(writer, &*backend, &stop, tone, work));
            parts.push(("playback", stream, thread));
        }
    }
    thread::sleep(Duration::from_secs(options.seconds));
    // Look before the end, which must not count as a dropout.
    let state = |stream: &Stream| (stream.status(), stream.stats());
    let states: Vec<_> = parts.iter().map(|part| state(&part.1)).collect();
    stop.store(true, Ordering::Relaxed);
    for ((name, stream, thread), (status, stats)) in parts.into_iter().zip(states) {
        let measured = thread.join().map_err(|_| "a thread failed")?;
        stream.close();
        report(name, &status, stats, measured);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use brmble_device::fake::{Fake, Spec};

    use super::*;

    fn options(capture: Option<&str>, playback: Option<&str>) -> Options {
        Options {
            open: true,
            allow_bluetooth: false,
            capture: capture.map(Into::into),
            playback: playback.map(Into::into),
            seconds: 1,
            period: Period::Shortest,
            processing: Processing::System,
            tone: false,
            work: Duration::ZERO,
        }
    }

    #[test]
    fn only_a_device_with_a_clear_name_is_chosen() {
        let fake = Fake::new(1);
        let add = |direction, name| fake.add(direction, name, Spec::default());
        let desk = add(Direction::Playback, "Speakers (Desk)");
        let usb = add(Direction::Playback, "Speakers (USB Headset)");
        add(Direction::Capture, "Microphone (USB Headset)");
        let chosen = |capture, playback| {
            let chosen = choose(&*fake, &options(capture, playback)).ok()?;
            Some(
                chosen
                    .into_iter()
                    .map(|device| device.id)
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(chosen(None, None), Some(vec![]));
        assert_eq!(chosen(None, Some("usb")), Some(vec![usb.clone()]));
        assert_eq!(chosen(None, Some("Speakers (Desk)")), Some(vec![desk]));
        assert_eq!(chosen(None, Some(&usb.0)), Some(vec![usb.clone()]));
        assert_eq!(chosen(None, Some("speakers")), None);
        assert_eq!(chosen(None, Some("microphone")), None);
        assert_eq!(chosen(Some("desk"), None), None);
        assert_eq!(
            chosen(Some("usb"), Some("usb")).map(|all| all.len()),
            Some(2)
        );
    }

    #[test]
    fn bluetooth_is_refused_and_so_is_what_may_be_bluetooth() {
        let fake = Fake::new(2);
        let refused = |connection| {
            let spec = Spec {
                connection,
                ..Spec::default()
            };
            let name = format!("{connection:?}");
            fake.add(Direction::Capture, &name, spec);
            let chosen = choose(&*fake, &options(Some(&name), None)).unwrap();
            objection(&chosen[0]).is_some()
        };
        assert!(refused(Connection::Bluetooth) && refused(Connection::Unknown));
        assert!(refused(Connection::Unread));
        assert!(!refused(Connection::BuiltIn) && !refused(Connection::Usb));
        assert!(!refused(Connection::Virtual));
    }
}
