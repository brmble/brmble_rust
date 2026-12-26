//! Command line of the network impairment proxy. See the README of this crate.

mod measure;

use std::error::Error;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use brmble_testkit::network::{Network, Summary};
use brmble_testkit::profiles::{self, DURATION_MS, NAMES, SEED};
use brmble_testkit::proxy::{Config, Proxy};
use brmble_testkit::trace::{NewSource, Trace};
use lexopt::prelude::*;
use serde_json::json;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "\
brmble-netproxy run --listen ADDR --server HOST:PORT [--control ADDR]
                    [--up TRACE] [--down TRACE] [--offset-ms N]
    Forward TCP and UDP. Prints one JSON line with the addresses when ready.
brmble-netproxy start --control ADDR [--in-ms N]
brmble-netproxy stats --control ADDR
brmble-netproxy packets --control ADDR
    Talk to a running proxy, for places without curl or Python.
brmble-netproxy generate [NAME] [--seed N] [--duration-ms N] [--dir DIR]
    Write trace files, all profiles unless NAME is given. DIR is `traces` by default.
brmble-netproxy check FILE...
    Check trace files and show what they do.
brmble-netproxy measure [--delay-ms N] [--seconds N] [--load-threads N]
    Measure the delay that the proxy itself adds on this machine, if asked with a busy CPU.";

fn main() -> ExitCode {
    match command() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("brmble-netproxy: {e}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Default)]
struct Options {
    words: Vec<String>,
    listen: Option<SocketAddr>,
    server: Option<String>,
    control: Option<SocketAddr>,
    up: Option<PathBuf>,
    down: Option<PathBuf>,
    dir: Option<PathBuf>,
    offset_ms: Option<u64>,
    in_ms: Option<u64>,
    seed: Option<u64>,
    duration_ms: Option<u64>,
    delay_ms: Option<u64>,
    seconds: Option<u64>,
    load_threads: Option<u64>,
}

fn command() -> Result<()> {
    let mut parser = lexopt::Parser::from_env();
    let mut o = Options::default();
    while let Some(argument) = parser.next()? {
        match argument {
            Value(word) => o.words.push(word.string()?),
            Long("listen") => o.listen = Some(parser.value()?.parse()?),
            Long("server") => o.server = Some(parser.value()?.string()?),
            Long("control") => o.control = Some(parser.value()?.parse()?),
            Long("up") => o.up = Some(parser.value()?.into()),
            Long("down") => o.down = Some(parser.value()?.into()),
            Long("dir") => o.dir = Some(parser.value()?.into()),
            Long("offset-ms") => o.offset_ms = Some(parser.value()?.parse()?),
            Long("in-ms") => o.in_ms = Some(parser.value()?.parse()?),
            Long("seed") => o.seed = Some(parser.value()?.parse()?),
            Long("duration-ms") => o.duration_ms = Some(parser.value()?.parse()?),
            Long("delay-ms") => o.delay_ms = Some(parser.value()?.parse()?),
            Long("load-threads") => o.load_threads = Some(parser.value()?.parse()?),
            Long("seconds") => o.seconds = Some(parser.value()?.parse()?),
            Short('h') | Long("help") => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => return Err(argument.unexpected().into()),
        }
    }
    let words: Vec<&str> = o.words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["run"] => run(&o),
        ["start"] => {
            let query = o.in_ms.map_or(String::new(), |ms| format!("?in_ms={ms}"));
            control(&o, &format!("POST /start{query}"))
        }
        ["stats"] => control(&o, "GET /stats"),
        ["packets"] => control(&o, "GET /packets"),
        ["generate"] => NAMES.iter().try_for_each(|name| generate(&o, name)),
        ["generate", name] => generate(&o, name),
        ["check", files @ ..] if !files.is_empty() => files.iter().try_for_each(|f| check(f)),
        ["measure"] => measure::run(
            o.delay_ms.unwrap_or(0),
            o.seconds.unwrap_or(60),
            o.load_threads.unwrap_or(0),
        ),
        _ => Err(USAGE.into()),
    }
}

fn run(o: &Options) -> Result<()> {
    let listen = o.listen.ok_or("--listen is missing")?;
    let server = resolve(o.server.as_deref().ok_or("--server is missing")?)?;
    let offset_ms = o.offset_ms.unwrap_or(0);
    let network = |file: &Option<PathBuf>| -> Result<Option<Network>> {
        let Some(file) = file else { return Ok(None) };
        Ok(Some(Network::new(&Trace::read(file)?, offset_ms)?))
    };
    let proxy = Proxy::start(Config {
        listen,
        server,
        control: o.control.unwrap_or((Ipv4Addr::LOCALHOST, 0).into()),
        up: network(&o.up)?,
        down: network(&o.down)?,
    })?;
    let ready = json!({
        "listen": proxy.listen.to_string(),
        "control": proxy.control.to_string(),
        "server": server.to_string(),
    });
    println!("{ready}");
    std::io::stdout().flush()?;
    loop {
        std::thread::park();
    }
}

/// TCP and UDP must reach the same address. Prefers IPv4, because `localhost` often gives an IPv6
/// address first while the server listens only on IPv4.
fn resolve(server: &str) -> Result<SocketAddr> {
    let mut addresses: Vec<SocketAddr> = server
        .to_socket_addrs()
        .map_err(|e| format!("--server {server}: {e}"))?
        .collect();
    addresses.sort_by_key(SocketAddr::is_ipv6);
    let first = addresses.into_iter().next();
    first.ok_or_else(|| format!("--server {server}: no address").into())
}

fn control(o: &Options, request: &str) -> Result<()> {
    let address = o.control.ok_or("--control is missing")?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))?;
    write!(stream, "{request} HTTP/1.1\r\nHost: {address}\r\n\r\n")?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    let (head, body) = answer.split_once("\r\n\r\n").ok_or("no HTTP answer")?;
    if !head.starts_with("HTTP/1.1 200") {
        return Err(body.trim().into());
    }
    std::io::stdout().write_all(body.as_bytes())?;
    Ok(())
}

fn generate(o: &Options, name: &str) -> Result<()> {
    let seed = o.seed.unwrap_or(SEED);
    let duration_ms = o.duration_ms.unwrap_or(DURATION_MS);
    let trace = profiles::generate(name, seed, duration_ms)
        .ok_or_else(|| format!("unknown profile {name}; known are {}", NAMES.join(", ")))?;
    Network::new(&trace, 0)?;
    let dir = o.dir.as_deref().unwrap_or(Path::new("traces"));
    let file = dir.join(format!("{name}.json"));
    std::fs::write(&file, trace.to_json()).map_err(|e| format!("{}: {e}", file.display()))?;
    println!("{}", file.display());
    Ok(())
}

fn check(file: &str) -> Result<()> {
    let trace = Trace::read(Path::new(file))?;
    let s = Summary::of(&Network::new(&trace, 0)?);
    println!(
        "{}: {} s, loss {:.2}% in bursts of {:.0} ms (longest {:.0}), delay {:.1} ms \
         (longest {:.1}), reordered {:.2}%, duplicated {:.2}%",
        trace.name,
        trace.duration_ms / 1000,
        s.loss * 100.0,
        s.mean_burst_ms,
        s.longest_burst_ms,
        s.mean_delay_ms,
        s.max_delay_ms,
        s.reordered * 100.0,
        s.duplicated * 100.0,
    );
    for period in &trace.periods {
        let start = period.start_ms as f64 / 1000.0;
        let end = start + period.duration_ms as f64 / 1000.0;
        if period.before_start {
            println!("  UDP is blocked from the first packet until {end} s");
        }
        if period.tcp_stalled {
            println!("  TCP stands still from {start} to {end} s");
        }
        match period.new_source {
            Some(NewSource::Port) => println!("  new UDP port at {start} s"),
            Some(NewSource::Address) => println!("  new source address at {start} s"),
            None => {}
        }
    }
    Ok(())
}
