//! The control interface: a few HTTP requests on a loopback port, so that `urllib`, `curl` and
//! `docker exec` can all use it. Described in the crate README.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::json;

use super::stats::CounterReport;
use super::tcp::TcpReport;
use super::udp::Route;
use super::{Direction, Shared};
use crate::network::{Network, Phase};

const MAX_REQUEST: usize = 8 * 1024;
const MAX_START_IN_MS: u64 = 3_600_000;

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
    let now_us = shared.clock.now_us();
    let now = SystemTime::now();
    let in_ms = match query.split_once('=') {
        None if query.is_empty() => Some(0),
        Some(("in_ms", value)) => value.parse().ok().filter(|ms| *ms <= MAX_START_IN_MS),
        _ => None,
    };
    let Some(in_ms) = in_ms else {
        return error(
            "400 Bad Request",
            "the only parameter is in_ms, a whole number up to 3600000",
        );
    };
    if !shared.clock.start_at(now_us + in_ms as i64 * 1000) {
        return error(
            "409 Conflict",
            "already started; use a new process for a new run",
        );
    }
    let unix = now.duration_since(UNIX_EPOCH).unwrap_or_default() + Duration::from_millis(in_ms);
    json_response(
        "200 OK",
        &json!({ "in_ms": in_ms, "start_unix_ms": unix.as_micros() as f64 / 1000.0 }),
    )
}

#[derive(Serialize)]
struct Stats {
    /// `waiting`, `running`, or `ended` as soon as one of the traces has ended.
    phase: &'static str,
    /// Time on the scale of the trace; missing until the start signal.
    time_ms: Option<f64>,
    up: Option<TraceReport>,
    down: Option<TraceReport>,
    clients: Vec<ClientReport>,
    waiting_packets: usize,
    refused_packets: u64,
    receive_errors: u64,
    log_missed: u64,
    tcp: TcpReport,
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
    up: CounterReport,
    down: CounterReport,
}

fn stats(shared: &Shared) -> Stats {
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
    Stats {
        phase,
        time_ms: shared.clock.start_us().map(|_| time_us as f64 / 1000.0),
        up,
        down,
        clients: clients
            .iter()
            .map(|client| ClientReport {
                id: client.id,
                address: client.address.to_string(),
                up: client.up.report(),
                down: client.down.report(),
            })
            .collect(),
        waiting_packets: shared.up.waiting() + shared.down.waiting(),
        refused_packets: shared.totals.refused_packets.load(Relaxed),
        receive_errors: shared.totals.receive_errors.load(Relaxed),
        log_missed: shared.log.missed(),
        tcp: shared.tcp.report(),
    }
}
