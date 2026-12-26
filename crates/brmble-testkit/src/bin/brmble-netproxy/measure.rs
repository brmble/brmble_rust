//! Measures the delay that the proxy itself adds, because it is part of every latency measured
//! through it.
//!
//! Sends packets straight to a receiver and through the proxy in turn, from the same socket and
//! with the same clock. The difference is the proxy. Both directions are measured at once.

use std::error::Error;
use std::net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use brmble_testkit::network::Network;
use brmble_testkit::profiles;
use brmble_testkit::proxy::{Config, Proxy};
use brmble_testkit::trace::Period;
use serde_json::{Value, json};
use std::io::{Read, Write};

/// About the size of a voice packet at 72 kb/s and 10 ms.
const PACKET: usize = 100;
/// A packet every 5 ms, so each path gets one every 10 ms, like a client with 10 ms packets.
const INTERVAL: Duration = Duration::from_millis(5);
/// Packets that are sent before counting, so that all threads have run at least once.
const WARM_UP: u64 = 100;

/// With `load_threads`, as many threads keep the CPU busy meanwhile. Limit the process to a few CPUs
/// to load only those, or everything else on the machine suffers too.
pub fn run(delay_ms: u64, seconds: u64, load_threads: u64) -> Result<(), Box<dyn Error>> {
    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let (server_address, client_address) = (server.local_addr()?, client.local_addr()?);

    // N0, or the same with a constant delay.
    let mut trace = profiles::generate("N0", 1, 3_600_000).ok_or("N0 is missing")?;
    if delay_ms > 0 {
        trace.periods.push(Period {
            duration_ms: trace.duration_ms,
            delay_ms: delay_ms as f64,
            ..Period::default()
        });
    }
    let network = Network::new(&trace, 0)?;
    let proxy = Proxy::start(Config {
        up: Some(network.clone()),
        down: Some(network),
        ..Config::local(server_address)
    })?;

    // The first packet makes the proxy open a socket for this client; its address is where the
    // server must send to.
    server.set_read_timeout(Some(Duration::from_secs(5)))?;
    client.send_to(&[0], proxy.listen)?;
    let (_, proxy_address) = server.recv_from(&mut [0; 1])?;
    let mut control = TcpStream::connect(proxy.control)?;
    control.write_all(b"POST /start HTTP/1.1\r\n\r\n")?;
    control.read_to_end(&mut Vec::new())?;

    for _ in 0..load_threads {
        thread::spawn(|| {
            loop {
                std::hint::spin_loop();
            }
        });
    }
    let count = WARM_UP + seconds * 1000 / INTERVAL.as_millis() as u64;
    let began = Instant::now();
    let planned_us = delay_ms as f64 * 1000.0;
    let up = Path {
        name: "up",
        from: &client,
        to: &server,
        direct: server_address,
        through_proxy: proxy.listen,
    };
    let down = Path {
        name: "down",
        from: &server,
        to: &client,
        direct: client_address,
        through_proxy: proxy_address,
    };
    let results: Vec<_> = thread::scope(|scope| {
        let measure = |path: Path<'_>| path.measure(began, count, planned_us);
        let threads = [
            scope.spawn(move || measure(up)),
            scope.spawn(move || measure(down)),
        ];
        threads.into_iter().map(|t| t.join()).collect()
    });
    for result in results {
        let result = result.map_err(|_| "a measuring thread stopped")??;
        println!("{}", serde_json::to_string(&result)?);
    }
    let stats = proxy.stats();
    println!(
        "{}",
        json!({ "receive_lag": stats["receive_lag"], "problems": stats["problems"] })
    );
    Ok(())
}

struct Path<'a> {
    name: &'static str,
    from: &'a UdpSocket,
    to: &'a UdpSocket,
    direct: SocketAddr,
    through_proxy: SocketAddr,
}

impl Path<'_> {
    fn measure(&self, began: Instant, count: u64, planned_us: f64) -> Result<Value, String> {
        let (sender, arrivals) = channel();
        thread::scope(|scope| -> Result<(), String> {
            scope.spawn(|| self.receive(began, sender));
            for n in 0..count {
                let wait = (INTERVAL * n as u32).saturating_sub(began.elapsed());
                // Even a sleep of nothing gives the CPU away on Windows.
                if !wait.is_zero() {
                    thread::sleep(wait);
                }
                let target = if n % 2 == 0 {
                    self.direct
                } else {
                    self.through_proxy
                };
                let mut packet = [0; PACKET];
                packet[..8].copy_from_slice(&n.to_le_bytes());
                let now_ns = began.elapsed().as_nanos() as u64;
                packet[8..16].copy_from_slice(&now_ns.to_le_bytes());
                self.from
                    .send_to(&packet, target)
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })?;
        let (mut direct, mut proxied) = (Vec::new(), Vec::new());
        for (n, delay_us) in arrivals.iter().filter(|(n, _)| *n >= WARM_UP) {
            if n % 2 == 0 {
                direct.push(delay_us);
            } else {
                proxied.push(delay_us - planned_us);
            }
        }
        let sent = (count - WARM_UP) / 2;
        let direct_median = Spread::of(&mut direct).ok_or("nothing arrived directly")?;
        let proxied = Spread::of(&mut proxied).ok_or("nothing arrived through the proxy")?;
        Ok(json!({
            "direction": self.name,
            "planned_delay_ms": planned_us / 1000.0,
            "packets_per_path": sent,
            "arrived_through_proxy": proxied.count,
            "direct_us": direct_median.json(0.0),
            "through_proxy_us": proxied.json(0.0),
            "added_us": proxied.json(direct_median.median),
        }))
    }

    /// Ends when nothing has arrived for a second.
    fn receive(&self, began: Instant, arrivals: Sender<(u64, f64)>) {
        let _ = self.to.set_read_timeout(Some(Duration::from_secs(1)));
        let mut packet = [0; PACKET];
        while let Ok((length, _)) = self.to.recv_from(&mut packet) {
            let now_ns = began.elapsed().as_nanos() as u64;
            if length == PACKET {
                let number = |at: usize| {
                    let mut bytes = [0; 8];
                    bytes.copy_from_slice(&packet[at..at + 8]);
                    u64::from_le_bytes(bytes)
                };
                let delay_us = (now_ns - number(8)) as f64 / 1000.0;
                let _ = arrivals.send((number(0), delay_us));
            }
        }
    }
}

struct Spread {
    count: usize,
    median: f64,
    p99: f64,
    max: f64,
}

impl Spread {
    fn of(values: &mut [f64]) -> Option<Spread> {
        values.sort_by(f64::total_cmp);
        let at = |share: f64| values[((values.len() - 1) as f64 * share).round() as usize];
        Some(Spread {
            count: values.len(),
            max: *values.last()?,
            median: at(0.5),
            p99: at(0.99),
        })
    }

    /// Whole microseconds, relative to `zero`.
    fn json(&self, zero: f64) -> Value {
        let round = |value: f64| (value - zero).round();
        json!({
            "median": round(self.median),
            "p99": round(self.p99),
            "max": round(self.max),
        })
    }
}
