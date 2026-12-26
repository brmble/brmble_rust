//! Opens a real device and reports its period, delay and dropouts.
//!
//! Without `--open` it only lists devices. With `--open` it plays **zeros** and throws the recording
//! away: nothing can be heard and nothing is kept. Only `--tone` makes a sound.
//!
//! ```text
//! cargo run --release -p brmble-device --example audio_check
//! cargo run --release -p brmble-device --example audio_check -- --open --seconds 30
//! ```

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use brmble_device::{
    Backend, CaptureReader, ClockRate, DeviceId, Direction, Period, PlaybackWriter, Processing,
    Role, Selection, Stats, StreamConfig, StreamInfo, capture, playback, raise_priority, system,
};

const HELP: &str = "\
audio_check: what does a real audio device do?

  (nothing)           list the devices and open none
  --open              open the default microphone and loudspeaker, silently
  --only DIRECTION    only `capture` or only `playback`
  --capture ID        this microphone and not the default one
  --playback ID       this loudspeaker and not the default one
  --seconds N         how long, 1 to 600 (default 10)
  --default-period    do not ask for the shortest period
  --raw               ask for sound without effects of Windows and the driver
  --tone              play a very soft tone of 440 Hz (-50 dBFS). THIS CAN BE HEARD
";

struct Options {
    open: bool,
    capture: Option<Selection>,
    playback: Option<Selection>,
    seconds: u64,
    period: Period,
    processing: Processing,
    tone: bool,
}

fn options() -> Result<Option<Options>, lexopt::Error> {
    use lexopt::prelude::*;

    let default = Some(Selection::Default(Role::Voice));
    let mut options = Options {
        open: false,
        capture: default.clone(),
        playback: default,
        seconds: 10,
        period: Period::Shortest,
        processing: Processing::System,
        tone: false,
    };
    let mut parser = lexopt::Parser::from_env();
    while let Some(argument) = parser.next()? {
        match argument {
            Long("open") => options.open = true,
            Long("only") => match parser.value()?.string()?.as_str() {
                "capture" => options.playback = None,
                "playback" => options.capture = None,
                other => return Err(format!("unknown direction {other}").into()),
            },
            Long("capture") => {
                let id = DeviceId(parser.value()?.string()?);
                options.capture = Some(Selection::Fixed(id));
            }
            Long("playback") => {
                let id = DeviceId(parser.value()?.string()?);
                options.playback = Some(Selection::Fixed(id));
            }
            Long("seconds") => options.seconds = parser.value()?.parse()?,
            Long("default-period") => options.period = Period::Default,
            Long("raw") => options.processing = Processing::Raw,
            Long("tone") => options.tone = true,
            Long("help") | Short('h') => return Ok(None),
            other => return Err(other.unexpected()),
        }
    }
    if !(1..=600).contains(&options.seconds) {
        return Err("--seconds must be from 1 to 600".into());
    }
    Ok(Some(options))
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
            println!(
                "  {} ({:?}){mark}\n    {}",
                device.name, device.kind, device.id
            );
        }
    }
    Ok(())
}

fn in_ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
}

/// What a thread of the engine side measured.
struct Measured {
    info: Option<StreamInfo>,
    clock: Option<ClockRate>,
    converter: Duration,
    /// For a microphone from the first sample of a packet until we have it, for a loudspeaker from
    /// the moment that a sample is written until it is heard. In ms, sorted.
    delays: Vec<f64>,
}

fn listen(mut reader: CaptureReader, backend: &dyn Backend, stop: &AtomicBool) -> Measured {
    let _priority = raise_priority();
    let mut delays = Vec::with_capacity(1 << 20);
    while !stop.load(Ordering::Relaxed) {
        reader.wait(Duration::from_millis(100));
        let now = backend.now();
        reader.read(|piece| {
            if delays.len() < delays.capacity() {
                delays.push(in_ms(now.saturating_sub(piece.time)));
            }
            // The recording ends here.
        });
    }
    Measured {
        info: reader.info().cloned(),
        clock: reader.clock(),
        converter: reader.converter_delay(),
        delays,
    }
}

fn play(
    mut writer: PlaybackWriter,
    backend: &dyn Backend,
    stop: &AtomicBool,
    tone: bool,
) -> Measured {
    let _priority = raise_priority();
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
            if tone {
                for sample in out {
                    phase = (phase + 440.0 / 48_000.0).fract();
                    *sample = (phase * std::f32::consts::TAU).sin() * 0.003;
                }
            }
        });
    }
    Measured {
        info: writer.info().cloned(),
        clock: writer.clock(),
        converter: writer.converter_delay(),
        delays,
    }
}

fn report(name: &str, mut measured: Measured, stats: Stats) {
    println!("\n{name}");
    let Some(info) = &measured.info else {
        println!("  never opened");
        return;
    };
    let frames = |count: u32| in_ms(info.time(count as usize));
    println!("  device     {}", info.device);
    println!("  format     {} Hz, {:?}", info.rate, info.layout);
    println!(
        "  period     {} frames = {:.2} ms (default {} = {:.2} ms)",
        info.period,
        frames(info.period),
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
    if !options.open {
        list(&*backend)?;
        println!("\nNothing was opened. See --help.");
        return Ok(());
    }

    let config = |device| StreamConfig {
        device,
        period: options.period,
        processing: options.processing,
        ..StreamConfig::default()
    };
    let stop = Arc::new(AtomicBool::new(false));
    let begin = Instant::now();
    let mut parts = Vec::new();
    if let Some(device) = options.capture {
        let (driver, reader) = capture(backend.clone(), config(device), move |event| {
            println!(
                "{:8.3} s capture   {event:?}",
                begin.elapsed().as_secs_f64()
            );
        });
        let (stream, backend, stop) = (driver.spawn()?, backend.clone(), stop.clone());
        let thread = thread::spawn(move || listen(reader, &*backend, &stop));
        parts.push(("capture", stream, thread));
    }
    if let Some(device) = options.playback {
        let (driver, writer) = playback(backend.clone(), config(device), move |event| {
            println!(
                "{:8.3} s playback  {event:?}",
                begin.elapsed().as_secs_f64()
            );
        });
        let (stream, backend, stop) = (driver.spawn()?, backend.clone(), stop.clone());
        let tone = options.tone;
        let thread = thread::spawn(move || play(writer, &*backend, &stop, tone));
        parts.push(("playback", stream, thread));
    }
    thread::sleep(Duration::from_secs(options.seconds));
    // Read the counts before the end, which must not count as a dropout.
    let stats: Vec<Stats> = parts.iter().map(|part| part.1.stats()).collect();
    stop.store(true, Ordering::Relaxed);
    for ((name, stream, thread), stats) in parts.into_iter().zip(stats) {
        let measured = thread.join().map_err(|_| "a thread failed")?;
        stream.close();
        report(name, measured, stats);
    }
    Ok(())
}
