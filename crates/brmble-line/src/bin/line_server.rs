//! The server of the line test. See the README of `brmble-line`.

use std::error::Error;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use brmble_line::code::{new_codes, random, read_codes};
use brmble_line::packet::SIZE;
use brmble_line::server::Server;
use socket2::SockRef;

const HELP: &str = "\
The server of the line test. It answers small packets of whoever has a code.

  line-server new-codes [COUNT]         print new codes, 8 if no count is given
  line-server --port PORT --codes FILE  answer until the time is over
      --hours N                         stop after so many hours, 6 if not given, 24 at most
      --minutes N                       the same in minutes, for tests

It prints no addresses and no codes. It ends by itself, also if somebody still measures.";

const TICK: Duration = Duration::from_millis(100);
const SECOND: Duration = Duration::from_secs(1);
/// Enough for some seconds of all clients.
const BUFFER: usize = 1 << 20;

struct Options {
    port: u16,
    codes: PathBuf,
    lasts: Duration,
}

enum Task {
    Help,
    NewCodes(usize),
    Serve(Options),
}

fn options() -> Result<Task, Box<dyn Error>> {
    use lexopt::prelude::*;

    let mut arguments = lexopt::Parser::from_env();
    let (mut port, mut codes, mut lasts) = (None, None, Duration::from_secs(6 * 3600));
    while let Some(argument) = arguments.next()? {
        match argument {
            Value(word) if word == "new-codes" => {
                let count = arguments
                    .optional_value()
                    .or(arguments.next()?.and_then(|next| match next {
                        Value(count) => Some(count),
                        _ => None,
                    }));
                return Ok(Task::NewCodes(count.map_or(Ok(8), |count| count.parse())?));
            }
            Long("port") => port = Some(arguments.value()?.parse()?),
            Long("codes") => codes = Some(arguments.value()?.into()),
            Long("hours") => lasts = Duration::from_secs(3600 * arguments.value()?.parse::<u64>()?),
            Long("minutes") => lasts = Duration::from_secs(60 * arguments.value()?.parse::<u64>()?),
            Long("help") | Short('h') => return Ok(Task::Help),
            other => return Err(other.unexpected().into()),
        }
    }
    if lasts.is_zero() || lasts > Duration::from_secs(24 * 3600) {
        return Err("it can last up to 24 hours".into());
    }
    match (port, codes) {
        (Some(port), Some(codes)) => Ok(Task::Serve(Options { port, codes, lasts })),
        _ => Err("it needs --port and --codes, see --help".into()),
    }
}

fn main() -> ExitCode {
    let result = options().and_then(|task| match task {
        Task::Help => {
            println!("{HELP}");
            Ok(())
        }
        Task::NewCodes(count) => {
            print!("{}", new_codes(count)?);
            Ok(())
        }
        Task::Serve(options) => serve(&options),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("line-server: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Packets that arrived for this port and that nobody read in time. The file is there on Linux only, and has a line for
/// each socket. The second word is the address with the port, the last one the count.
fn dropped(port: u16) -> Option<u64> {
    dropped_in(&std::fs::read_to_string("/proc/net/udp").ok()?, port)
}

fn dropped_in(table: &str, port: u16) -> Option<u64> {
    let ours = format!(":{port:04X}");
    let line = table.lines().skip(1).find(|line| {
        let mut words = line.split_whitespace();
        words.nth(1).is_some_and(|address| address.ends_with(&ours))
    })?;
    line.split_whitespace().last()?.parse().ok()
}

/// Wakes up every 10 ms on a thread of its own, and keeps how much too late that was at most.
fn watch_ourselves() -> Arc<AtomicU64> {
    let longest = Arc::new(AtomicU64::new(0));
    let ours = longest.clone();
    thread::spawn(move || {
        let wait = Duration::from_millis(10);
        loop {
            let before = Instant::now();
            thread::sleep(wait);
            let late = before.elapsed().saturating_sub(wait);
            ours.fetch_max(late.as_micros() as u64, Ordering::Relaxed);
        }
    });
    longest
}

fn serve(options: &Options) -> Result<(), Box<dyn Error>> {
    // No path in the error, and nothing of what is in the file.
    let file = std::fs::read_to_string(&options.codes)
        .map_err(|error| format!("the file with the codes: {}", error.kind()))?;
    let codes = read_codes(&file)?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, options.port))
        .map_err(|error| format!("the port: {}", error.kind()))?;
    socket.set_read_timeout(Some(TICK))?;
    // The system may give less, and then the count of dropped packets says so.
    SockRef::from(&socket).set_recv_buffer_size(BUFFER).ok();

    let clock = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut server = Server::new(&codes, &random()?, clock, options.lasts);
    let start = Instant::now();
    let stood = watch_ourselves();
    // The second before counts too, because an answer can come just after a new one began.
    let mut last_stood = 0;
    let mut looked = start;
    let counts = match dropped(options.port) {
        Some(_) => "it counts what it does not read in time",
        None => "it cannot count what it does not read in time",
    };
    let minutes = options.lasts.as_secs() / 60;
    println!("{} codes, for {minutes} minutes; {counts}", codes.len());

    // One byte more than a packet, so that a longer one is not taken for one.
    let mut bytes = [0; SIZE + 1];
    loop {
        let received = socket.recv_from(&mut bytes);
        let now = start.elapsed();
        // Errors are about an earlier answer that did not arrive, a wait that is over, or a packet that is too long.
        if let Ok((length, SocketAddr::V4(from))) = received
            && let Some(answer) = server.receive(now, from, &bytes[..length])
        {
            socket.send_to(&answer, from).ok();
        }
        if looked.elapsed() >= SECOND || server.is_over(now) {
            looked = Instant::now();
            server.set_dropped(dropped(options.port).unwrap_or_default());
            let stood = stood.swap(0, Ordering::Relaxed);
            server.set_stood(Duration::from_micros(stood.max(last_stood)));
            last_stood = stood;
            for line in server.news(now) {
                println!("{} {line}", time_of_day(clock + now.as_secs()));
            }
        }
        if server.is_over(now) {
            println!("{} the time is over", time_of_day(clock + now.as_secs()));
            return Ok(());
        }
    }
}

fn time_of_day(clock: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        clock / 3600 % 24,
        clock / 60 % 60,
        clock % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As in a container, with the socket of Docker's own names before ours.
    #[test]
    fn it_finds_the_line_of_its_own_port() {
        let table = "\
   sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops
  415: 0B00007F:C351 00000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 25551 2 0000000000000000 7
 1311: 00000000:2694 00000000:0000 07 00000000:00000000 00:00000000 00000000 65532        0 25553 2 0000000000000000 42
";
        assert_eq!(dropped_in(table, 0x2694), Some(42));
        assert_eq!(dropped_in(table, 0xC351), Some(7));
        assert_eq!(dropped_in(table, 0x694), None);
        assert_eq!(dropped_in("", 1), None);
    }
}
