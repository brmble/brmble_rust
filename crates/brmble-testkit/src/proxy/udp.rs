//! UDP forwarding: receive, ask the network for a decision, send now or later.
//!
//! One thread receives from all clients and one per client receives from the server. A packet
//! without delay is sent by the thread that received it. The others go to one release thread per
//! direction.

use std::cmp::Reverse;
use std::collections::hash_map::Entry;
use std::collections::{BinaryHeap, HashMap};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use super::socket::{Arrival, TimedSocket};
use super::stats::{Counters, Fate, Lag, Record};
use super::{Direction, Shared};
use crate::network::{Decision, Network, Phase, Source};

/// Packets that may wait in one direction. More are dropped and counted.
pub(super) const QUEUE_LIMIT: usize = 16_384;
/// Different client addresses in one run. More are refused and counted.
const MAX_CLIENTS: usize = 256;
/// Mumble never sends more than 1024 bytes. Larger packets are dropped and counted.
const MAX_DATAGRAM: usize = 2048;
/// While packets wait, a new one that must leave earlier is noticed within this time.
const LONGEST_SLEEP_US: i64 = 1000;
const PROBE_EVERY: Duration = Duration::from_millis(5);
/// With more clients than this, they take turns, so that probing never becomes the load itself.
const PROBED_CLIENTS: usize = 16;

pub(super) struct Client {
    pub(super) id: u32,
    pub(super) address: SocketAddr,
    /// How the server saw this client, the last one being in use. The forwarding threads lock this
    /// only to add one.
    links: Mutex<Vec<Arc<Link>>>,
    pub(super) up: Counters,
    pub(super) down: Counters,
}

/// A socket towards the server. Each client has its own, so the server sees it on its own port.
///
/// After a change of the source the old socket stays open and its packets get lost, as with a real
/// router: the server hears nothing about it, and nobody else gets the port.
struct Link {
    source: Source,
    /// Where the server sees it, if this machine has a route to the server.
    address: Option<SocketAddr>,
    socket: TimedSocket,
}

impl Client {
    /// Addresses that the server saw, oldest first.
    pub(super) fn sources(&self) -> Vec<Option<SocketAddr>> {
        let links = self.links.lock().unwrap();
        links.iter().map(|link| link.address).collect()
    }

    fn newest_link(&self) -> Option<Arc<Link>> {
        self.links.lock().unwrap().last().cloned()
    }

    fn counters(&self, direction: Direction) -> &Counters {
        match direction {
            Direction::Up => &self.up,
            Direction::Down => &self.down,
        }
    }
}

pub(super) struct Route {
    pub(super) network: Option<Network>,
    queue: SyncSender<Waiting>,
    waiting: AtomicUsize,
    /// Waiting packets that later ones may not overtake.
    waiting_in_order: AtomicUsize,
    arrivals: AtomicU64,
    pub(super) lag: Lag,
}

impl Route {
    pub(super) fn new(network: Option<Network>, queue: SyncSender<Waiting>) -> Route {
        Route {
            network,
            queue,
            waiting: AtomicUsize::new(0),
            waiting_in_order: AtomicUsize::new(0),
            arrivals: AtomicU64::new(0),
            lag: Lag::default(),
        }
    }

    fn decide(&self, time_us: i64) -> Decision {
        match &self.network {
            Some(network) => network.decide(time_us),
            None => Decision {
                phase: if time_us < 0 {
                    Phase::Before
                } else {
                    Phase::Running
                },
                lost: false,
                delay_us: 0,
                reordered: false,
                duplicated: false,
            },
        }
    }
}

pub(super) struct Waiting {
    release_us: i64,
    /// Keeps packets with the same release time in order of arrival.
    arrival: u64,
    in_order: bool,
    received_us: i64,
    decision: Decision,
    client: Arc<Client>,
    link: Arc<Link>,
    data: Box<[u8]>,
}

impl Waiting {
    fn key(&self) -> (i64, u64) {
        (self.release_us, self.arrival)
    }
}

impl PartialEq for Waiting {
    fn eq(&self, other: &Waiting) -> bool {
        self.key() == other.key()
    }
}
impl Eq for Waiting {}
impl PartialOrd for Waiting {
    fn partial_cmp(&self, other: &Waiting) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Waiting {
    fn cmp(&self, other: &Waiting) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

pub(super) fn receive_from_clients(shared: &Arc<Shared>) {
    let mut clients: HashMap<SocketAddr, (Arc<Client>, Arc<Link>)> = HashMap::new();
    // Large enough for any datagram, so none is cut off or gives an error on Windows.
    let mut buffer = vec![0; 65_536];
    loop {
        let received = shared
            .socket
            .receive(&mut buffer, &shared.clock, &shared.up.lag);
        let Arrival {
            length,
            from,
            at_us,
        } = match received {
            Ok(received) => received,
            Err(e) => {
                after_receive_error(shared, Peer::Clients, &e);
                continue;
            }
        };
        let source = shared.source(at_us);
        let known = clients.len();
        let client = match clients.entry(from) {
            Entry::Occupied(client) => client.into_mut(),
            Entry::Vacant(place) => match add_client(shared, from, known, source) {
                Ok(client) => place.insert(client),
                Err(_) => {
                    shared.totals.refused_packets.fetch_add(1, Relaxed);
                    continue;
                }
            },
        };
        let (client, link) = client;
        if link.source < source {
            match open_link(shared, client, source) {
                Ok(new) => *link = new,
                // Without it the packet would leave from the old address.
                Err(_) => {
                    shared.totals.receive_errors.fetch_add(1, Relaxed);
                    continue;
                }
            }
        }
        forward(
            shared,
            Direction::Up,
            client,
            link,
            &buffer[..length],
            at_us,
        );
    }
}

fn add_client(
    shared: &Arc<Shared>,
    address: SocketAddr,
    known: usize,
    source: Source,
) -> io::Result<(Arc<Client>, Arc<Link>)> {
    if known >= MAX_CLIENTS {
        return Err(ErrorKind::QuotaExceeded.into());
    }
    let client = Arc::new(Client {
        id: known as u32 + 1,
        address,
        links: Mutex::default(),
        up: Counters::default(),
        down: Counters::default(),
    });
    let link = open_link(shared, &client, source)?;
    shared.clients.lock().unwrap().push(client.clone());
    Ok((client, link))
}

fn open_link(shared: &Arc<Shared>, client: &Arc<Client>, source: Source) -> io::Result<Arc<Link>> {
    let socket = UdpSocket::bind((source_ip(shared.server, source), 0))?;
    let mut address = Some(socket.local_addr()?);
    if address.is_some_and(|address| address.ip().is_unspecified()) {
        let port = socket.local_addr()?.port();
        address = route_ip(shared.server).map(|ip| SocketAddr::new(ip, port));
    }
    let link = Arc::new(Link {
        source,
        address,
        socket: TimedSocket::new(socket, Some(shared.server))?,
    });
    let (for_thread, their_client, their_link) = (shared.clone(), client.clone(), link.clone());
    thread::Builder::new()
        .name(format!("server-to-{}", client.id))
        .spawn(move || receive_from_server(&for_thread, &their_client, &their_link))?;
    client.links.lock().unwrap().push(link.clone());
    Ok(link)
}

/// The address from which the server hears the clients. On loopback, every new one is the next.
pub(super) fn source_ip(server: SocketAddr, source: Source) -> IpAddr {
    match server.ip() {
        IpAddr::V4(ip) if ip.is_loopback() => {
            Ipv4Addr::from(u32::from(ip) + source.addresses).into()
        }
        ip if ip.is_loopback() => ip,
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    }
}

/// The address of this machine on the way to the server. Connecting a UDP socket sends nothing.
fn route_ip(server: SocketAddr) -> Option<IpAddr> {
    let socket = UdpSocket::bind((source_ip(server, Source::default()), 0)).ok()?;
    socket.connect(server).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

fn receive_from_server(shared: &Arc<Shared>, client: &Arc<Client>, link: &Arc<Link>) {
    let mut buffer = vec![0; 65_536];
    loop {
        let received = link
            .socket
            .receive(&mut buffer, &shared.clock, &shared.down.lag);
        match received {
            Ok(Arrival { length, at_us, .. }) => {
                let data = &buffer[..length];
                forward(shared, Direction::Down, client, link, data, at_us);
            }
            Err(e) => after_receive_error(shared, Peer::Server(link), &e),
        }
    }
}

/// Keeps measuring how fast the receiving threads are, see [`TimedSocket`].
pub(super) fn probe_forever(shared: &Shared) {
    let mut next = 0;
    loop {
        shared.socket.probe(&shared.clock);
        // A copy, so that a new client does not have to wait for this thread.
        let clients = shared.clients.lock().unwrap().clone();
        for _ in 0..clients.len().min(PROBED_CLIENTS) {
            next = (next + 1) % clients.len();
            if let Some(link) = clients[next].newest_link() {
                link.socket.probe(&shared.clock);
            }
        }
        thread::sleep(PROBE_EVERY);
    }
}

/// Whoever is at the other end of a socket of the proxy.
#[derive(Clone, Copy)]
enum Peer<'a> {
    Clients,
    Server(&'a Link),
}

/// An earlier packet that nobody listened for comes back as an error on a later receive or send.
/// That happens when a client or the server stops. It is no reason to stop forwarding, but the
/// packets are gone and the trace is not to blame, so it is counted. Returns false for other errors.
fn is_gone(shared: &Shared, peer: Peer, error: &io::Error) -> bool {
    if !matches!(
        error.kind(),
        ErrorKind::ConnectionReset
            | ErrorKind::ConnectionRefused
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
    ) {
        return false;
    }
    let (socket, count) = match peer {
        Peer::Clients => (&shared.socket, &shared.totals.client_gone),
        Peer::Server(link) => (&link.socket, &shared.totals.server_gone),
    };
    socket.clear_errors();
    if shared.clock.trace_time_us(shared.clock.now_us()) >= 0 {
        count.fetch_add(1, Relaxed);
    }
    true
}

fn after_receive_error(shared: &Shared, peer: Peer, error: &io::Error) {
    if !is_gone(shared, peer, error) && error.kind() != ErrorKind::Interrupted {
        shared.totals.receive_errors.fetch_add(1, Relaxed);
        // This may repeat at once, so slow down.
        thread::sleep(Duration::from_millis(10));
    }
}

fn forward(
    shared: &Shared,
    direction: Direction,
    client: &Arc<Client>,
    link: &Arc<Link>,
    data: &[u8],
    received_us: i64,
) {
    let route = shared.route(direction);
    let time_us = shared.clock.trace_time_us(received_us);
    let mut decision = route.decide(time_us);
    // The server still sends to where the client was before.
    decision.lost |= direction == Direction::Down && link.source < shared.source(received_us);
    client.counters(direction).arrived(decision.phase, time_us);
    let finish = |fate| {
        finish(
            shared,
            direction,
            client,
            &decision,
            data.len(),
            received_us,
            fate,
        );
    };
    if data.len() > MAX_DATAGRAM {
        return finish(Fate::Dropped);
    }
    if decision.lost {
        return finish(Fate::Lost);
    }

    let in_order = !decision.reordered && route.network.as_ref().is_none_or(Network::keeps_order);
    let would_overtake = in_order && route.waiting_in_order.load(SeqCst) > 0;
    if decision.delay_us == 0 && !would_overtake {
        return finish(send(shared, direction, client, link, &decision, data));
    }

    if route.waiting.fetch_add(1, SeqCst) >= QUEUE_LIMIT {
        route.waiting.fetch_sub(1, SeqCst);
        return finish(Fate::Dropped);
    }
    if in_order {
        route.waiting_in_order.fetch_add(1, SeqCst);
    }
    // The channel has room for QUEUE_LIMIT packets, so this neither blocks nor fails.
    let _ = route.queue.try_send(Waiting {
        release_us: received_us + decision.delay_us,
        arrival: route.arrivals.fetch_add(1, Relaxed),
        in_order,
        received_us,
        decision,
        client: client.clone(),
        link: link.clone(),
        data: data.into(),
    });
}

/// Sends waiting packets when their time has come.
pub(super) fn release_forever(shared: &Shared, direction: Direction, queue: Receiver<Waiting>) {
    let route = shared.route(direction);
    let mut waiting = BinaryHeap::new();
    loop {
        if waiting.is_empty() {
            match queue.recv() {
                Ok(packet) => waiting.push(Reverse(packet)),
                Err(_) => return,
            }
        }
        waiting.extend(queue.try_iter().map(Reverse));
        let next_us = waiting.peek().map_or(0, |packet| packet.0.release_us);
        let early_us = next_us - shared.clock.now_us();
        if early_us > 0 {
            // Rust uses a high-resolution timer for this on Windows. Waiting on the channel with
            // a timeout would wake up with steps of up to 15.6 ms there.
            thread::sleep(Duration::from_micros(early_us.min(LONGEST_SLEEP_US) as u64));
            continue;
        }
        let Some(Reverse(packet)) = waiting.pop() else {
            continue;
        };
        let (client, link, decision) = (&packet.client, &packet.link, &packet.decision);
        let fate = send(shared, direction, client, link, decision, &packet.data);
        if packet.in_order {
            route.waiting_in_order.fetch_sub(1, SeqCst);
        }
        route.waiting.fetch_sub(1, SeqCst);
        let size = packet.data.len();
        finish(
            shared,
            direction,
            client,
            decision,
            size,
            packet.received_us,
            fate,
        );
    }
}

fn send(
    shared: &Shared,
    direction: Direction,
    client: &Client,
    link: &Link,
    decision: &Decision,
    data: &[u8],
) -> Fate {
    let wanted = 1 + u8::from(decision.duplicated);
    let copies = send_copies(wanted, || {
        let (peer, result) = match direction {
            Direction::Up => (Peer::Server(link), link.socket.send(data, shared.server)),
            Direction::Down => (Peer::Clients, shared.socket.send(data, client.address)),
        };
        result.inspect_err(|e| {
            is_gone(shared, peer, e);
        })
    });
    if copies == 0 {
        return Fate::Dropped;
    }
    Fate::Sent {
        at_us: shared.clock.now_us(),
        copies,
        missing: wanted - copies,
    }
}

/// Returns how many copies were sent. Tries each one twice, because the first try can fail with an
/// error that belongs to an earlier packet.
fn send_copies(wanted: u8, mut once: impl FnMut() -> io::Result<usize>) -> u8 {
    let mut sent = 0;
    for _ in 0..wanted {
        sent += u8::from(once().is_ok() || once().is_ok());
    }
    sent
}

/// Records what became of a packet. Every packet ends here once.
fn finish(
    shared: &Shared,
    direction: Direction,
    client: &Client,
    decision: &Decision,
    bytes: usize,
    received_us: i64,
    fate: Fate,
) {
    let record = Record {
        received_us,
        delay_us: decision.delay_us,
        client: client.id,
        bytes: bytes as u32,
        direction,
        reordered: decision.reordered,
        fate,
    };
    // The log first: a packet that is counted is then also in the log.
    shared.log.add(record);
    client.counters(direction).finished(decision.phase, &record);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_that_cannot_be_sent_is_not_counted_as_sent() {
        let sent = |results: &[bool]| {
            let mut results = results.iter();
            let copies = send_copies(2, || match results.next() {
                Some(true) => Ok(1),
                _ => Err(ErrorKind::ConnectionRefused.into()),
            });
            (copies, results.len())
        };
        assert_eq!(sent(&[true, true]), (2, 0));
        assert_eq!(sent(&[false, true, true]), (2, 0));
        assert_eq!(sent(&[true, false, false]), (1, 0));
        assert_eq!(sent(&[false, false, true]), (1, 0));
        assert_eq!(sent(&[false, false, false, false]), (0, 0));
    }
}
