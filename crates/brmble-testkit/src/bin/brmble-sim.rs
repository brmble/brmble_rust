//! Compares jitter buffers on the same packets. See the README of this crate.

use std::error::Error;
use std::num::NonZero;
use std::ops::Range;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use brmble_engine::codec::{Application, EncoderConfig};
use brmble_engine::playout::PlayoutConfig;
use brmble_testkit::network::Network;
use brmble_testkit::sim::{
    Blocks, Brmble, Call, CopyWait, Device, Line, Live, Log, Mumble, Narrow, NetEq, News,
    Percentiles, Receiver, Report, Scene, Sending, Speech, Talker, When, read_wav, write_wav,
};
use brmble_testkit::trace::Trace;
use lexopt::prelude::*;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const USAGE: &str = "\
brmble-sim --speech FILE [options] TRACE...
    Play speech through each trace to each receiver, and compare them.

    --speech FILE       WAV, 48 kHz, one channel. Repeated until it is long enough
    --receivers LIST    Separated by commas. All of them by default:
                        brmble          our engine, packets of 10 ms
                        brmble-20       the same with packets of 20 ms
                        brmble-deep     with deep concealment, as the program was until 2026-12-28
                        brmble-late     deep concealment from the second lost packet on
                        mumble-default  model of official Mumble, packets of 20 ms
                        mumble-tuned    the same with packets of 10 ms
                        neteq           WebRTC, packets of 10 ms
    --minutes N         Length for each trace, 60 by default
    --runs N            Divide that over N calls, 5 by default. Each has its own part of the trace
                        and its own phase between packets and callbacks
    --talkers N         1 by default
    --voice-activity    Send only during speech
    --bitrate N         40000 by default
    --coder NAME        low-delay or speech. By default what Mumble uses at this bitrate
    --fec PERCENT       The speech coder adds its own coarse copy of the packet before, for this much expected
                        loss
    --copies LIST       Every packet also carries the packets that are so many before it, as 1,2. This only
                        imitates it, there is no such format. Only our engine makes use of it
    --copy-wait-ms N    How long our engine waits for them, or for those of --fec, while packets are lost.
                        0 by default
    --copy-wait-always  It always waits so long
    --line-kbps N       All packets share a line this fast, with everything around the sound. A packet that would
                        wait longer than 100 ms is lost
    --sender WHEN       Make the packets during the call, with real copies at 43 kb/s. The client does not do this:
                        news (while the server says that packets get lost), no-guard (the same without the guard),
                        always, never, or switch (what the client does with `--copies loss`: at 33.6 kb/s, so
                        that a packet with a copy is as large as one of 72 kb/s without)
    --line-at SIDE      With --sender, who has the line: the talkers together, so that the server hears what gets
                        lost (server, the default), or the listener
    --own-clocks        With --sender, everybody begins at another moment, with a clock that runs up to 50 ppm faster
                        or slower. Otherwise all talkers send at the same moments
    --upload            With --sender, a large file goes over the line of --line-kbps as well
    --bad N             With --sender, only the first N talkers have the network of the trace
    --good TRACE        That of the others
    --apart SECONDS     With --sender, every next talker is so much further in the trace, 0 by default
    --lead-ms N         Time that our playout thread gets for its work, 0 by default
    --set NAME=MS       Change a setting of our jitter buffer: margin, up, down, start, loss-cost,
                        reorder-cost, window, max, fade-from or fade-to
    --drift-ppm N       How much faster the clock of the listener runs
    --block N           Samples for each callback of the device, 480 by default
    --threads N         4 by default
    --out DIR           Write the sound of every call (left what was said, right what was heard)
                        and its log
    --json              Print lines of JSON and no table: one for each call, and one with `run` null
                        for all calls of a receiver on a trace together";

struct Options {
    speech: Option<PathBuf>,
    receivers: Vec<String>,
    traces: Vec<PathBuf>,
    minutes: f64,
    runs: usize,
    talkers: usize,
    voice_activity: bool,
    encoder: EncoderConfig,
    sending: Sending,
    sender: Option<When>,
    own_clocks: bool,
    upload: bool,
    bad: usize,
    good: Option<PathBuf>,
    apart: u64,
    line_at_listener: bool,
    copy_wait: Duration,
    copy_wait_always: bool,
    lead: Duration,
    config: PlayoutConfig,
    drift_ppm: f64,
    block: usize,
    threads: usize,
    out: Option<PathBuf>,
    json: bool,
}

fn main() -> ExitCode {
    match options().and_then(|options| options.map_or(Ok(()), |options| compare(&options))) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("brmble-sim: {e}");
            ExitCode::FAILURE
        }
    }
}

fn options() -> Result<Option<Options>> {
    let mut o = Options {
        speech: None,
        receivers: Vec::new(),
        traces: Vec::new(),
        minutes: 60.0,
        runs: 5,
        talkers: 1,
        voice_activity: false,
        encoder: EncoderConfig::mumble(40_000),
        sending: Sending::default(),
        sender: None,
        own_clocks: false,
        upload: false,
        bad: usize::MAX,
        good: None,
        apart: 0,
        line_at_listener: false,
        copy_wait: Duration::ZERO,
        copy_wait_always: false,
        lead: Duration::ZERO,
        config: PlayoutConfig::default(),
        drift_ppm: 0.0,
        block: 480,
        threads: 4,
        out: None,
        json: false,
    };
    let mut coder = None;
    let mut fec = 0;
    let mut parser = lexopt::Parser::from_env();
    while let Some(argument) = parser.next()? {
        match argument {
            Value(trace) => o.traces.push(trace.into()),
            Long("speech") => o.speech = Some(parser.value()?.into()),
            Long("receivers") => {
                let list = parser.value()?.string()?;
                o.receivers = list.split(',').map(str::to_owned).collect();
            }
            Long("minutes") => o.minutes = parser.value()?.parse()?,
            Long("runs") => o.runs = parser.value()?.parse::<NonZero<usize>>()?.get(),
            Long("talkers") => o.talkers = parser.value()?.parse()?,
            Long("voice-activity") => o.voice_activity = true,
            Long("bitrate") => o.encoder = EncoderConfig::mumble(parser.value()?.parse()?),
            Long("coder") => {
                coder = Some(match parser.value()?.string()?.as_str() {
                    "low-delay" => Application::LowDelay,
                    "speech" => Application::Voip,
                    name => return Err(format!("no coder is called {name}").into()),
                });
            }
            Long("fec") => fec = parser.value()?.parse()?,
            Long("copies") => {
                let list = parser.value()?.string()?;
                let copies: std::result::Result<_, _> = list.split(',').map(str::parse).collect();
                o.sending.copies = copies?;
            }
            Long("copy-wait-ms") => o.copy_wait = milliseconds(parser.value()?.parse()?)?,
            Long("copy-wait-always") => o.copy_wait_always = true,
            Long("line-kbps") => {
                let kbps: f64 = parser.value()?.parse()?;
                if !(kbps.is_finite() && kbps > 0.0) {
                    return Err("the line needs a rate above 0".into());
                }
                o.sending.line = Some(Line {
                    rate: kbps * 1000.0,
                    queue: Duration::from_millis(100),
                });
            }
            Long("own-clocks") => o.own_clocks = true,
            Long("upload") => o.upload = true,
            Long("bad") => o.bad = parser.value()?.parse()?,
            Long("good") => o.good = Some(parser.value()?.into()),
            Long("apart") => o.apart = parser.value()?.parse()?,
            Long("sender") => {
                o.sender = Some(match parser.value()?.string()?.as_str() {
                    "news" => When::News,
                    "no-guard" => When::NewsWithoutGuard,
                    "always" => When::Always,
                    "never" => When::Never,
                    "switch" => When::Switch,
                    name => return Err(format!("no sender is called {name}").into()),
                });
            }
            Long("line-at") => {
                o.line_at_listener = match parser.value()?.string()?.as_str() {
                    "server" => false,
                    "listener" => true,
                    name => return Err(format!("no side is called {name}").into()),
                };
            }
            Long("lead-ms") => o.lead = milliseconds(parser.value()?.parse()?)?,
            Long("set") => {
                let setting = parser.value()?.string()?;
                let (name, ms) = setting.split_once('=').ok_or("--set wants NAME=MS")?;
                let (delay, conceal) = (&mut o.config.delay, &mut o.config.conceal);
                let value = match name {
                    "margin" => &mut delay.margin,
                    "up" => &mut delay.up,
                    "down" => &mut delay.down,
                    "start" => &mut delay.start,
                    "loss-cost" => &mut delay.loss_cost,
                    "reorder-cost" => &mut delay.reorder_cost,
                    "window" => &mut delay.window,
                    "max" => &mut delay.max,
                    "fade-from" => &mut conceal.fade_from,
                    "fade-to" => &mut conceal.fade_to,
                    _ => return Err(format!("no setting is called {name}").into()),
                };
                *value = milliseconds(ms.parse()?)?;
            }
            Long("drift-ppm") => o.drift_ppm = parser.value()?.parse()?,
            Long("block") => o.block = parser.value()?.parse::<NonZero<usize>>()?.get(),
            Long("threads") => o.threads = parser.value()?.parse()?,
            Long("out") => o.out = Some(parser.value()?.into()),
            Long("json") => o.json = true,
            Short('h') | Long("help") => {
                println!("{USAGE}");
                return Ok(None);
            }
            _ => return Err(argument.unexpected().into()),
        }
    }
    if o.receivers.is_empty() {
        o.receivers = NAMES.map(str::to_owned).into();
    }
    if let Some(coder) = coder {
        o.encoder.application = coder;
    }
    if fec > 0 {
        o.encoder.fec = true;
        o.encoder.expected_loss = fec;
    }
    if let Some(name) = o
        .receivers
        .iter()
        .find(|name| !NAMES.contains(&name.as_str()))
    {
        return Err(format!("no receiver is called {name}").into());
    }
    if o.sender.is_some() {
        if !o.sending.copies.is_empty() {
            return Err("--sender makes its own copies, so not with --copies".into());
        }
        if o.receivers.iter().any(|name| units(name) != 1) {
            return Err("--sender makes packets of 10 ms only".into());
        }
    } else if o.own_clocks || o.upload || o.good.is_some() || o.bad != usize::MAX || o.apart > 0 {
        return Err("--own-clocks, --upload, --bad, --good and --apart need --sender".into());
    }
    if o.upload && o.sending.line.is_none() {
        return Err("--upload needs a line, --line-kbps".into());
    }
    if (o.bad != usize::MAX) != o.good.is_some() {
        return Err("--bad and --good need each other".into());
    }
    Ok(Some(o))
}

fn milliseconds(ms: f64) -> Result<Duration> {
    Ok(Duration::try_from_secs_f64(ms / 1e3)?)
}

const NAMES: [&str; 7] = [
    "brmble",
    "brmble-20",
    "brmble-deep",
    "brmble-late",
    "mumble-default",
    "mumble-tuned",
    "neteq",
];

/// Length of the packets for this receiver, in units of 10 ms.
fn units(name: &str) -> usize {
    match name {
        "brmble-20" | "mumble-default" => 2,
        _ => 1,
    }
}

fn receiver(name: &str, options: &Options) -> Result<Box<dyn Receiver>> {
    let brmble = |config: PlayoutConfig| -> Result<Box<dyn Receiver>> {
        let mut brmble = Brmble::new(config)?;
        brmble.lead = options.lead;
        brmble.start_late = name == "brmble-late";
        brmble.copy_wait = match options.copy_wait {
            Duration::ZERO => CopyWait::Never,
            wait if options.copy_wait_always => CopyWait::Always(wait),
            wait => CopyWait::WithLoss(wait),
        };
        Ok(Box::new(brmble))
    };
    let mut config = PlayoutConfig {
        talkers: options.talkers,
        ..options.config
    };
    match name {
        "brmble-deep" | "brmble-late" => {
            config.conceal.deep = true;
            brmble(config)
        }
        "mumble-default" | "mumble-tuned" => Ok(Box::new(Mumble::new(options.talkers, 1))),
        "neteq" => Ok(Box::new(NetEq::new(options.talkers))),
        _ => brmble(config),
    }
}

/// The results of all runs of one receiver on one trace.
struct Cell {
    trace: usize,
    receiver: usize,
    run: usize,
    log: Log,
    sent: Option<Seen>,
    /// In %, those that did not come by themselves.
    packets_lost: f64,
}

/// What the talkers knew and did, for each of them.
struct Seen {
    /// Seconds from and until which copies were on.
    copies: Vec<Vec<[f64; 2]>>,
    /// Mean percentage of their packets that the server missed, in its reports.
    lost: Vec<f64>,
    news: Vec<Vec<Told>>,
    /// Packets that the server got and missed in the whole call, pings too.
    packets: Vec<(u32, u32)>,
    /// Percentage of the packets with speech that were made while copies were on.
    while_on: Vec<f64>,
    /// Percentage of the speech of each that is missing.
    missing: Vec<f64>,
}

/// Second, packets that the server got and missed, median and shortest round trip in ms, and whether copies were on.
type Told = (f64, u32, u32, Option<f64>, Option<f64>, bool);

impl Seen {
    fn of(live: &Live, log: &Log) -> Seen {
        let ms = |time: Duration| (time.as_secs_f64() * 1e4).round() / 10.0;
        let news = live.reports.iter().map(|reports| {
            let one = |news: &News| {
                let middle = news.trips.map(|(middle, _)| ms(middle));
                let least = news.trips.map(|(_, least)| ms(least));
                let (good, lost) = news.counted;
                (ms(news.at) / 1e3, good, lost, middle, least, news.on)
            };
            reports.iter().map(one).collect()
        });
        let missing = (0..live.talkers.len()).map(|talker| {
            let (mut all, mut gone) = (0, 0);
            for (_, kind) in log.speech(talker) {
                all += 1;
                gone += usize::from(kind.is_missing());
            }
            100.0 * gone as f64 / f64::from(all.max(1))
        });
        let copies = live.copies.iter().map(|on| {
            let seconds = |on: &Range<Duration>| [on.start.as_secs_f64(), on.end.as_secs_f64()];
            on.iter().map(seconds).collect()
        });
        let lost = live.reports.iter().map(|reports| {
            let sum: f64 = reports.iter().map(|news| news.lost).sum();
            100.0 * sum / reports.len().max(1) as f64
        });
        let while_on = live.made_while_on.iter().zip(&live.talkers);
        let while_on =
            while_on.map(|(on, talker)| 100.0 * *on as f64 / talker.packets.len().max(1) as f64);
        Seen {
            packets: live.counted.clone(),
            while_on: while_on.collect(),
            copies: copies.collect(),
            lost: lost.collect(),
            news: news.collect(),
            missing: missing.collect(),
        }
    }
}

fn compare(options: &Options) -> Result<()> {
    let path = options.speech.as_ref().ok_or("--speech is missing")?;
    let audio = read_wav(path)?;
    let traces: Result<Vec<Trace>> = options.traces.iter().map(|p| Ok(Trace::read(p)?)).collect();
    let traces = traces?;
    let good = options.good.as_deref().map(Trace::read).transpose()?;
    let mut all = traces.iter().chain(&good);
    if let Some(trace) = all.find(|t| t.changes_connection()) {
        let name = &trace.name;
        return Err(format!("{name} changes the connection, and there is none here").into());
    }
    if let Some(out) = &options.out {
        std::fs::create_dir_all(out)?;
    }
    // One run on one thread, with all traces, so that it encodes the speech only once.
    let next = AtomicUsize::new(0);
    let cells = Mutex::new(Vec::new());
    let failed = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..options.threads.min(options.runs) {
            scope.spawn(|| {
                loop {
                    let run = next.fetch_add(1, Ordering::Relaxed);
                    if run >= options.runs {
                        return;
                    }
                    match play(options, &audio, &traces, good.as_ref(), run) {
                        Ok(new) => cells.lock().expect("no panic").extend(new),
                        Err(error) => *failed.lock().expect("no panic") = Some(error),
                    }
                }
            });
        }
    });
    if let Some(error) = failed.into_inner()? {
        return Err(error);
    }
    let mut cells = cells.into_inner()?;
    cells.sort_by_key(|cell| (cell.trace, cell.receiver, cell.run));
    print(options, &traces, cells)
}

fn length(options: &Options) -> Duration {
    Duration::from_secs_f64(options.minutes * 60.0 / options.runs as f64)
}

/// When the first callback of a call comes. Spread evenly over the 10 ms between two packets.
fn phase(options: &Options, run: usize) -> Duration {
    Duration::from_micros((run as u64 * 2 + 1) * 5000 / options.runs as u64)
}

/// Where in the trace a call starts.
fn offset_ms(options: &Options, run: usize) -> u64 {
    run as u64 * length(options).as_millis() as u64
}

fn play(
    options: &Options,
    audio: &[f32],
    traces: &[Trace],
    good: Option<&Trace>,
    run: usize,
) -> Result<Vec<Cell>> {
    let length = length(options);
    let speech = |units: usize| {
        let mut speech = Speech::new(audio.to_vec(), length);
        speech.config = options.encoder;
        speech.units = units;
        speech.voice_activity = options.voice_activity;
        speech
    };
    let mut said: [Option<Vec<Talker>>; 2] = [None, None];
    let mut cells = Vec::new();
    let device = Device {
        blocks: Blocks::Fixed(options.block),
        drift_ppm: options.drift_ppm,
        phase: phase(options, run),
        ..Device::default()
    };
    for (trace, file) in traces.iter().enumerate() {
        let network = Network::new(file, offset_ms(options, run))?;
        for (number, name) in options.receivers.iter().enumerate() {
            let units = units(name);
            let live;
            let call = if let Some(when) = options.sender {
                let line = options.sending.line;
                let narrow = line.map(if options.line_at_listener {
                    Narrow::ToListener
                } else {
                    Narrow::ToServer
                });
                // With `--apart` at another place in the trace. Those after `--bad` have the good network.
                let networks: std::result::Result<Vec<Network>, _> = (0..options.talkers)
                    .map(|n| {
                        let good = good.filter(|_| n >= options.bad);
                        let file = good.unwrap_or(file);
                        Network::new(
                            file,
                            offset_ms(options, run) + n as u64 * options.apart * 1000,
                        )
                    })
                    .collect();
                let networks = networks?;
                live = Some(Live::play_scene(
                    &speech(1),
                    &Scene {
                        networks: networks.iter().collect(),
                        narrow,
                        when,
                        own_clocks: options.own_clocks,
                        upload: options.upload,
                    },
                )?);
                live.as_ref().ok_or("no call")?.call()
            } else {
                live = None;
                let said = &mut said[units - 1];
                if said.is_none() {
                    *said = Some(speech(units).talkers(options.talkers)?);
                }
                let talkers = said.as_ref().ok_or("no speech")?;
                Call::sent_as(talkers, &network, &options.sending)
            };
            let packets_lost = call.lost();
            let (sound, log) = call.play(receiver(name, options)?.as_mut(), &device);
            if let Some(out) = &options.out {
                let file = format!("{}.{name}.{run}", file.name);
                write_wav(
                    &out.join(format!("{file}.wav")),
                    &[&call.talkers[0].speech, &sound],
                )?;
                log.write(&out.join(format!("{file}.log")))?;
            }
            let sent = live.as_ref().map(|live| Seen::of(live, &log));
            cells.push(Cell {
                trace,
                receiver: number,
                run,
                log,
                sent,
                packets_lost,
            });
        }
    }
    Ok(cells)
}

fn print(options: &Options, traces: &[Trace], mut cells: Vec<Cell>) -> Result<()> {
    if !options.json {
        println!(
            "| Trace | Receiver | Codec | Delay without it p50 | p95 | p99 | max | Run medians \
             | Missing % | FEC % | Cut ms/min | Repeated | Extra | Gaps/min | Longest ms \
             | Jumps/min |"
        );
        println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    }
    while !cells.is_empty() {
        let (trace, receiver) = (cells[0].trace, cells[0].receiver);
        let same = cells.partition_point(|cell| (cell.trace, cell.receiver) == (trace, receiver));
        let packets_lost: Vec<f64> = cells[..same].iter().map(|c| c.packets_lost).collect();
        let (logs, sent): (Vec<Log>, Vec<Option<Seen>>) = cells
            .drain(..same)
            .map(|cell| (cell.log, cell.sent))
            .unzip();
        let report = Log::report_all(&logs);
        let mut medians: Vec<f32> = logs
            .iter()
            .map(|l| l.report().delay_without_codec.p50 as f32)
            .collect();
        let runs = Percentiles::of(&mut medians);
        let (trace, receiver) = (&traces[trace].name, &options.receivers[receiver]);
        if options.json {
            let line = |run: Option<usize>, report: &Report| {
                let mut line = serde_json::json!({
                    "trace": trace,
                    "receiver": receiver,
                    "voice_activity": options.voice_activity,
                    "block": options.block,
                    "run": run,
                    "phase_us": run.map(|run| phase(options, run).as_micros() as u64),
                    "offset_ms": run.map(|run| offset_ms(options, run)),
                    "report": report,
                    "packets_lost": run.map(|run| packets_lost[run]),
                });
                if let Some(seen) = run.and_then(|run| sent[run].as_ref()) {
                    line["copies"] = serde_json::json!(seen.copies);
                    line["lost"] = serde_json::json!(seen.lost);
                    line["news"] = serde_json::json!(seen.news);
                    line["packets"] = serde_json::json!(seen.packets);
                    line["while_on"] = serde_json::json!(seen.while_on);
                    line["missing"] = serde_json::json!(seen.missing);
                }
                println!("{line}");
            };
            for (run, log) in logs.iter().enumerate() {
                line(Some(run), &log.report());
            }
            line(None, &report);
            continue;
        }
        let d = report.delay_without_codec;
        let minutes = report.speech_ms as f64 / 60_000.0;
        let per_minute = |count: u64| count as f64 / minutes;
        println!(
            "| {trace} | {receiver} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1}-{:.1} | {:.2} \
             | {:.2} | {:.0} | {:.0} | {:.0} | {:.1} | {} | {:.1} |",
            report.codec_ms,
            d.p50,
            d.p95,
            d.p99,
            d.max,
            medians.first().unwrap_or(&0.0),
            runs.max,
            report.missing(),
            report.fec_ms as f64 * 100.0 / report.speech_ms.max(1) as f64,
            per_minute(report.cut_ms),
            per_minute(report.repeated_ms),
            per_minute(report.extra_ms),
            per_minute(report.gaps),
            report.longest_gap_ms,
            per_minute(report.jumps),
        );
    }
    Ok(())
}
