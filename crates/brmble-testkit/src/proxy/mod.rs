//! The live proxy: moves bytes between clients and a Mumble server and applies [`Network`]
//! decisions to UDP. TCP passes through unchanged, unless the trace says that it stands still or
//! that the clients have another address.
//!
//! One process is one run: there is one start signal, and nothing is reset or cleaned up before
//! the process ends. The threads that forward UDP never print, write files or wait for a lock.

mod clock;
mod control;
mod socket;
mod stats;
mod tcp;
mod udp;

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::network::{ConnectionChanges, Network, Source};
use clock::Clock;
use socket::TimedSocket;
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

/// A running proxy. It keeps running until the process ends.
pub struct Proxy {
    pub listen: SocketAddr,
    pub control: SocketAddr,
    shared: Arc<Shared>,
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
    socket: TimedSocket,
    up: Route,
    down: Route,
    /// The trace that says what happens to the connection, if one of the two does.
    connection: Option<Network>,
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

    /// Where the server sees the clients at this moment.
    fn source(&self, at_us: i64) -> Source {
        let network = self.connection.as_ref();
        network.map_or(Source::default(), |network| {
            network.source(self.clock.trace_time_us(at_us))
        })
    }

    fn tcp_stalled(&self) -> bool {
        let time_us = self.clock.trace_time_us(self.clock.now_us());
        self.connection
            .as_ref()
            .is_some_and(|network| network.tcp_stalled(time_us))
    }
}

/// The trace that says what happens to the connection. That has no direction, so one of the two is
/// enough. If both do it, they have to agree.
fn connection_trace(config: &Config) -> io::Result<Option<&Network>> {
    let error = |message| Err(io::Error::new(io::ErrorKind::InvalidInput, message));
    let networks = [&config.up, &config.down].into_iter().flatten();
    let changing: Vec<&Network> = networks
        .filter(|network| network.connection_changes() != ConnectionChanges::default())
        .collect();
    if let [up, down] = changing[..]
        && up.connection_changes() != down.connection_changes()
    {
        return error("the two traces do different things to the connection".into());
    }
    // Another address for the clients is another one of this machine. Only loopback has enough.
    let needed = changing.first().map_or(0, |n| n.new_addresses());
    let last = match config.server.ip() {
        IpAddr::V4(ip) => Ipv4Addr::from(u32::from(ip).saturating_add(needed)),
        IpAddr::V6(_) => Ipv4Addr::UNSPECIFIED,
    };
    if needed > 0 && !(config.server.ip().is_loopback() && last.is_loopback()) {
        let server = config.server;
        return error(format!(
            "a new source address needs a server on 127.0.0.0/8, not {server}"
        ));
    }
    Ok(changing.first().copied())
}

impl Proxy {
    pub fn start(config: Config) -> io::Result<Proxy> {
        if !config.control.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("control address {} is not loopback", config.control),
            ));
        }
        let connection = connection_trace(&config)?.cloned();
        let (tcp, socket) = bind_same_port(config.listen)?;
        let control = TcpListener::bind(config.control)?;
        let (listen, control_address) = (tcp.local_addr()?, control.local_addr()?);

        let (up_sender, up_queue) = sync_channel(udp::QUEUE_LIMIT);
        let (down_sender, down_queue) = sync_channel(udp::QUEUE_LIMIT);
        let shared = Arc::new(Shared {
            clock: Clock::new(),
            server: config.server,
            socket: TimedSocket::new(socket, None)?,
            up: Route::new(config.up, up_sender),
            down: Route::new(config.down, down_sender),
            connection,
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
        if TimedSocket::NEEDS_PROBES {
            run("probe", Box::new(|s| udp::probe_forever(&s)))?;
        }
        run("tcp", Box::new(move |s| tcp::accept_forever(&s, &tcp)))?;
        run(
            "control",
            Box::new(move |s| control::serve_forever(&s, &control)),
        )?;
        Ok(Proxy {
            listen,
            control: control_address,
            shared,
        })
    }

    /// The same as `POST /start`. Returns when trace time 0 is.
    pub fn begin(&self, lead: Duration) -> io::Result<Instant> {
        let clock = &self.shared.clock;
        match clock.start_in(lead.as_micros() as i64) {
            Ok(start_us) => Ok(clock.instant(start_us)),
            Err(error) => Err(io::Error::other(format!("no start: {error:?}"))),
        }
    }

    /// The same as `GET /packets`. Empty before the start.
    pub fn packets(&self) -> String {
        let start_us = self.shared.clock.start_us();
        start_us.map_or(String::new(), |start_us| self.shared.log.csv(start_us))
    }

    /// The same as `GET /stats`.
    pub fn stats(&self) -> serde_json::Value {
        serde_json::to_value(control::stats(&self.shared)).expect("reports are plain data")
    }
}

/// Mumble uses one port number for TCP and UDP. With port 0 this asks for a free UDP port and tries
/// it for TCP. Windows gives out ports in sequence and reserves rows of a hundred for only one of
/// the two, so it takes many tries to get past them.
fn bind_same_port(address: SocketAddr) -> io::Result<(TcpListener, UdpSocket)> {
    let mut attempts = if address.port() == 0 { 1000 } else { 1 };
    loop {
        let udp = UdpSocket::bind(address)?;
        attempts -= 1;
        match TcpListener::bind(udp.local_addr()?) {
            Ok(tcp) => return Ok((tcp, udp)),
            Err(e) if attempts == 0 => return Err(e),
            Err(_) => {}
        }
    }
}
