//! The live proxy: moves bytes between clients and a Mumble server and applies [`Network`]
//! decisions to UDP. TCP passes through unchanged.
//!
//! One process is one run: there is one start signal, and nothing is reset or cleaned up before
//! the process ends. The threads that forward UDP never print, write files or wait for a lock.

mod control;
mod stats;
mod tcp;
mod udp;

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use crate::network::Network;
use stats::{Log, Totals};
use tcp::TcpCounters;
use udp::{Client, Route};

pub struct Config {
    /// Where clients connect, for TCP and UDP. Port 0 picks a free one.
    pub listen: SocketAddr,
    pub server: SocketAddr,
    /// Control interface; must be a loopback address.
    pub control: SocketAddr,
    /// Impairment from client to server. `None` forwards untouched.
    pub up: Option<Network>,
    /// Impairment from server to client.
    pub down: Option<Network>,
}

impl Config {
    /// Free local ports and no impairment.
    pub fn local(server: SocketAddr) -> Config {
        let any = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        Config {
            listen: any,
            server,
            control: any,
            up: None,
            down: None,
        }
    }
}

/// Addresses of a running proxy. It keeps running until the process ends.
#[derive(Debug, Clone, Copy)]
pub struct Proxy {
    pub listen: SocketAddr,
    pub control: SocketAddr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Up,
    Down,
}

impl Direction {
    fn name(self) -> &'static str {
        match self {
            Direction::Up => "up",
            Direction::Down => "down",
        }
    }
}

struct Shared {
    clock: Clock,
    server: SocketAddr,
    /// The UDP socket that clients send to.
    socket: UdpSocket,
    up: Route,
    down: Route,
    /// Every client seen. The forwarding threads lock this only to add one.
    clients: Mutex<Vec<Arc<Client>>>,
    totals: Totals,
    log: Log,
    tcp: TcpCounters,
}

impl Shared {
    fn route(&self, direction: Direction) -> &Route {
        match direction {
            Direction::Up => &self.up,
            Direction::Down => &self.down,
        }
    }
}

/// Microseconds since the proxy began, and when the start signal falls on that scale.
struct Clock {
    began: Instant,
    start_us: AtomicI64,
}

const NOT_STARTED: i64 = i64::MAX;

impl Clock {
    fn now_us(&self) -> i64 {
        self.began.elapsed().as_micros() as i64
    }

    fn start_us(&self) -> Option<i64> {
        let start = self.start_us.load(Ordering::Acquire);
        (start != NOT_STARTED).then_some(start)
    }

    /// Trace time for a moment. Far below zero as long as there is no start signal.
    fn trace_time_us(&self, at_us: i64) -> i64 {
        self.start_us().map_or(i64::MIN / 4, |start| at_us - start)
    }

    /// Returns false if the start was already given.
    fn start_at(&self, start_us: i64) -> bool {
        self.start_us
            .compare_exchange(NOT_STARTED, start_us, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

impl Proxy {
    pub fn start(config: Config) -> io::Result<Proxy> {
        if !config.control.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("control address {} is not loopback", config.control),
            ));
        }
        let (tcp, socket) = bind_same_port(config.listen)?;
        let control = TcpListener::bind(config.control)?;
        let proxy = Proxy {
            listen: tcp.local_addr()?,
            control: control.local_addr()?,
        };

        let (up_sender, up_queue) = sync_channel(udp::QUEUE_LIMIT);
        let (down_sender, down_queue) = sync_channel(udp::QUEUE_LIMIT);
        let shared = Arc::new(Shared {
            clock: Clock {
                began: Instant::now(),
                start_us: AtomicI64::new(NOT_STARTED),
            },
            server: config.server,
            socket,
            up: Route::new(config.up, up_sender),
            down: Route::new(config.down, down_sender),
            clients: Mutex::default(),
            totals: Totals::default(),
            log: Log::new(),
            tcp: TcpCounters::default(),
        });

        let run = |name: &str, body: Box<dyn FnOnce(Arc<Shared>) + Send>| {
            let shared = shared.clone();
            thread::Builder::new()
                .name(name.into())
                .spawn(move || body(shared))
        };
        run("log", Box::new(|s| s.log.collect_forever()))?;
        run(
            "release-up",
            Box::new(|s| udp::release_forever(&s, Direction::Up, up_queue)),
        )?;
        run(
            "release-down",
            Box::new(|s| udp::release_forever(&s, Direction::Down, down_queue)),
        )?;
        run("clients", Box::new(|s| udp::receive_from_clients(&s)))?;
        run("tcp", Box::new(move |s| tcp::accept_forever(&s, &tcp)))?;
        run(
            "control",
            Box::new(move |s| control::serve_forever(&s, &control)),
        )?;
        Ok(proxy)
    }
}

/// Mumble uses one port number for TCP and UDP.
fn bind_same_port(address: SocketAddr) -> io::Result<(TcpListener, UdpSocket)> {
    let mut attempts = if address.port() == 0 { 50 } else { 1 };
    loop {
        let tcp = TcpListener::bind(address)?;
        attempts -= 1;
        match UdpSocket::bind(tcp.local_addr()?) {
            Ok(udp) => return Ok((tcp, udp)),
            Err(e) if attempts == 0 => return Err(e),
            Err(_) => {}
        }
    }
}
