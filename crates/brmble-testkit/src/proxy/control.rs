//! The control interface: a few HTTP requests on a loopback port, so that `urllib`, `curl` and
//! `docker exec` can all use it. Described in the crate README.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use serde::Serialize;
use serde_json::json;

use super::clock::{MIN_LEAD_MS, StartError};
use super::socket::TimedSocket;
use super::stats::{CounterReport, LagReport};
use super::tcp::TcpReport;
use super::udp::Route;
use super::{Direction, Shared};
use crate::network::{Network, Phase};

const MAX_REQUEST: usize = 8 * 1024;
const MAX_START_IN_MS: u64 = 3_600_000;
const MIN_PROBES_PER_SECOND: f64 = 50.0;

pub(super) fn serve_forever(shared: &Shared, listener: &TcpListener) {
    for stream in listener.incoming().flatten() {
        // A caller that hangs up early only hurts itself.
        let _ = serve(shared, stream);
    }
}

struct Response {
    status: &'static str,
    content_type: &'static str,
    body: String,
}

fn json_response(status: &'static str, body: &impl Serialize) -> Response {
    let mut body = serde_json::to_string_pretty(body).expect("reports are plain data");
    body.push('\n');
    Response {
        status,
        content_type: "application/json",
        body,
    }
}

fn error(status: &'static str, message: &str) -> Response {
    json_response(status, &json!({ "error": message }))
}

fn serve(shared: &Shared, mut stream: TcpStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let response = match read_request_line(&mut stream)? {
        Some(line) => answer(shared, &line),
        None => error("400 Bad Request", "this is not an HTTP request"),
    };
    write!(
        stream,
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        response.status,
        response.content_type,
        response.body.len(),
        response.body
    )?;
    // Take in what the caller still sends, such as a body, or closing could cut off the answer.
    stream.shutdown(Shutdown::Write)?;
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    io::copy(&mut stream.take(MAX_REQUEST as u64), &mut io::sink())?;
    Ok(())
}

/// Reads up to the empty line that ends the headers and returns the first line.
fn read_request_line(stream: &mut TcpStream) -> io::Result<Option<String>> {
    let mut request = Vec::new();
    let mut buffer = [0; 1024];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let length = stream.read(&mut buffer)?;
        if length == 0 || request.len() + length > MAX_REQUEST {
            return Ok(None);
        }
        request.extend_from_slice(&buffer[..length]);
    }
    let line = request.split(|byte| *byte == b'\r').next();
    Ok(line.and_then(|line| String::from_utf8(line.to_vec()).ok()))
}

fn answer(shared: &Shared, request_line: &str) -> Response {
    let mut words = request_line.split(' ');
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    match (method, path) {
        ("POST", "/start") => start(shared, query),
        ("GET", "/stats") => json_response("200 OK", &stats(shared)),
        ("GET", "/packets") => match shared.clock.start_us() {
            Some(start_us) => Response {
                status: "200 OK",
                content_type: "text/csv",
                body: shared.log.csv(start_us),
            },
            None => error("409 Conflict", "not started, so packets have no time yet"),
        },
        (_, "/start" | "/stats" | "/packets") => error(
            "405 Method Not Allowed",
            "use POST for /start, GET for the others",
        ),
        _ => error("404 Not Found", "known are /start, /stats and /packets"),
    }
}

fn start(shared: &Shared, query: &str) -> Response {
    let in_ms = match query.split_once('=') {
        None if query.is_empty() => Some(MIN_LEAD_MS),
        Some(("in_ms", value)) => value.parse().ok(),
        _ => None,
    };
    let Some(in_ms) = in_ms.filter(|ms| (MIN_LEAD_MS..=MAX_START_IN_MS).contains(ms)) else {
        return error(
            "400 Bad Request",
            "the only parameter is in_ms, a whole number from 20 to 3600000",
        );
    };
    match shared.clock.start_in(in_ms as i64 * 1000) {
        Ok(start_us) => {
            let wall = shared.clock.wall_clock();
            let ms = |ns: i64| (ns / 1000) as f64 / 1000.0;
            json_response(
                "200 OK",
                &json!({
                    "in_ms": in_ms,
                    "start_unix_ms": ms(wall.began_unix_ns + start_us * 1000),
                    // Rounded up, so it never promises too much.
                    "uncertainty_ms": ms(wall.uncertainty_ns + 1999),
                }),
            )
        }
        Err(StartError::AlreadyStarted) => error(
            "409 Conflict",
            "already started; use a new process for a new run",
        ),
        Err(StartError::Missed) => error(
            "503 Service Unavailable",
            "the machine was too busy to start in time; use a new process",
        ),
    }
}

#[derive(Serialize)]
pub(super) struct Stats {
    /// Why the results of this run cannot be used. Empty if they can.
    problems: Vec<String>,
    /// `waiting`, `running`, or `ended` as soon as one of the traces has ended.
    phase: &'static str,
    /// Time on the scale of the trace; missing until the start signal.
    time_ms: Option<f64>,
    up: Option<TraceReport>,
    down: Option<TraceReport>,
    receive_lag: ReceiveLag,
    clients: Vec<ClientReport>,
    refused_packets: u64,
    receive_errors: u64,
    server_gone: u64,
    client_gone: u64,
    log_missed: u64,
    tcp: TcpReport,
}

#[derive(Serialize)]
struct ReceiveLag {
    /// `kernel`: measured for every packet, and corrected. `probes`: measured between them.
    method: &'static str,
    up: LagReport,
    down: LagReport,
}

#[derive(Serialize)]
struct TraceReport {
    trace: String,
    seed: u64,
    offset_ms: i64,
    duration_ms: i64,
}

#[derive(Serialize)]
struct ClientReport {
    id: u32,
    address: String,
    /// Where the server saw this client, oldest first. `null` if there is no route to the server.
    sources: Vec<Option<String>>,
    up: CounterReport,
    down: CounterReport,
}

pub(super) fn stats(shared: &Shared) -> Stats {
    let time_us = shared.clock.trace_time_us(shared.clock.now_us());
    let network = |direction| -> Option<&Network> {
        let route: &Route = shared.route(direction);
        route.network.as_ref()
    };
    let traces = [network(Direction::Up), network(Direction::Down)];
    let ended = |network: &&Network| network.decide(time_us).phase == Phase::Ended;
    let phase = if time_us < 0 {
        "waiting"
    } else if traces.iter().flatten().any(ended) {
        "ended"
    } else {
        "running"
    };
    let [up, down] = traces.map(|network| {
        network.map(|n| TraceReport {
            trace: n.name().into(),
            seed: n.seed(),
            offset_ms: n.offset_ms(),
            duration_ms: n.duration_ms(),
        })
    });
    // Copy the list, so a new client never waits for this report.
    let clients = shared.clients.lock().unwrap().clone();
    let mut stats = Stats {
        problems: Vec::new(),
        phase,
        time_ms: shared.clock.start_us().map(|_| time_us as f64 / 1000.0),
        up,
        down,
        clients: clients
            .iter()
            .map(|client| ClientReport {
                id: client.id,
                address: client.address.to_string(),
                sources: client
                    .sources()
                    .into_iter()
                    .map(|address| Some(address?.to_string()))
                    .collect(),
                up: client.up.report(),
                down: client.down.report(),
            })
            .collect(),
        receive_lag: ReceiveLag {
            method: TimedSocket::METHOD,
            up: shared.up.lag.report(),
            down: shared.down.lag.report(),
        },
        refused_packets: shared.totals.refused_packets.load(Relaxed),
        receive_errors: shared.totals.receive_errors.load(Relaxed),
        server_gone: shared.totals.server_gone.load(Relaxed),
        client_gone: shared.totals.client_gone.load(Relaxed),
        log_missed: shared.log.missed(),
        tcp: shared.tcp.report(),
    };
    stats.problems = problems(shared, &stats);
    stats
}

fn problems(shared: &Shared, stats: &Stats) -> Vec<String> {
    let mut problems = Vec::new();
    let mut check = |wrong: bool, text: &str| {
        if wrong {
            problems.push(text.to_string());
        }
    };
    check(
        shared.clock.start_missed(),
        "the start signal came too late for its own trace time 0",
    );
    check(stats.phase == "ended", "the trace ended during the run");
    check(stats.refused_packets > 0, "there were too many clients");
    check(stats.receive_errors > 0, "receiving failed");
    check(stats.server_gone > 0, "the server was gone for a while");
    check(stats.client_gone > 0, "a client was gone for a while");
    check(stats.log_missed > 0, "the packet log is incomplete");
    // With a time from the kernel, a late thread changes no decision. What it does to the sending
    // shows up in the lateness below.
    if TimedSocket::NEEDS_PROBES {
        let ReceiveLag { up, down, .. } = &stats.receive_lag;
        // The thread that sends the probes suffers from a busy machine too. It aims at one every
        // 5 ms for each socket.
        let seconds = stats.time_ms.unwrap_or(0.0) / 1000.0;
        check(
            seconds > 1.0 && (up.samples as f64) < seconds * MIN_PROBES_PER_SECOND,
            "the receive lag was measured too rarely",
        );
        check(up.too_much(), "up: packets were received too late");
        check(down.too_much(), "down: packets were received too late");
    }
    for client in &stats.clients {
        for (direction, counters) in [("up", &client.up), ("down", &client.down)] {
            for problem in counters.problems() {
                check(
                    true,
                    &format!("client {} {direction}: {problem}", client.id),
                );
            }
        }
    }
    problems
}
