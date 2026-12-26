//! A stand-in for the router between a client and its server.
//!
//! It passes TCP and UDP on, and can do what routers do: give the client another UDP port, break
//! connections, or block UDP. It adds no delay and no loss; that is the work of the network proxy.

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use tokio::io::{AsyncWriteExt, copy};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

use crate::fake_server::bind_both;

/// What passed through or happened. Numbers count the TCP connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Passed {
    TcpOpened(usize),
    /// The client closed its side, or [`Relay::cut`] did. The server may still be busy with its own.
    TcpClosed(usize),
    /// A datagram of this many bytes from a client.
    Datagram(usize),
}

struct State {
    refuses: bool,
    udp_blocked: bool,
    connections: Vec<JoinHandle<()>>,
    opened: usize,
    /// The socket towards the server for each address of a client.
    ports: HashMap<SocketAddr, (Arc<UdpSocket>, JoinHandle<()>)>,
    passed: Vec<(Instant, Passed)>,
}

struct Shared {
    server: SocketAddr,
    udp: UdpSocket,
    state: Mutex<State>,
}

/// Runs until it is dropped.
pub struct Relay {
    address: SocketAddr,
    shared: Arc<Shared>,
    runtime: Option<Runtime>,
}

impl Relay {
    /// Starts on a free port of localhost, for TCP and UDP.
    pub fn start(server: SocketAddr) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("relay")
            .enable_all()
            .build()?;
        let (tcp, udp) = runtime.block_on(bind_both())?;
        let address = tcp.local_addr()?;
        let shared = Arc::new(Shared {
            server,
            udp,
            state: Mutex::new(State {
                refuses: false,
                udp_blocked: false,
                connections: Vec::new(),
                opened: 0,
                ports: HashMap::new(),
                passed: Vec::new(),
            }),
        });
        runtime.spawn(accept(tcp, shared.clone()));
        runtime.spawn(pass_datagrams(shared.clone()));
        Ok(Self {
            address,
            shared,
            runtime: Some(runtime),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// The server sees all clients at new UDP ports from now on. The old ports are closed.
    pub fn change_udp_ports(&self) {
        for (_, (_, answers)) in self.shared.lock().ports.drain() {
            answers.abort();
        }
    }

    /// Drops all datagrams in both directions.
    pub fn block_udp(&self, blocked: bool) {
        self.shared.lock().udp_blocked = blocked;
    }

    /// Breaks all TCP connections.
    pub fn cut(&self) {
        for connection in self.shared.lock().connections.drain(..) {
            connection.abort();
        }
    }

    /// Closes new TCP connections at once.
    pub fn refuse(&self, refuses: bool) {
        self.shared.lock().refuses = refuses;
    }

    pub fn passed(&self) -> Vec<(Instant, Passed)> {
        self.shared.lock().passed.clone()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("no test thread panicked in here")
    }
}

impl State {
    fn note(&mut self, passed: Passed) {
        self.passed.push((Instant::now(), passed));
    }
}

/// Notes the end of a connection when it is dropped, so also when its task is aborted.
struct Connection {
    shared: Arc<Shared>,
    number: usize,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.lock().note(Passed::TcpClosed(self.number));
    }
}

async fn accept(tcp: TcpListener, shared: Arc<Shared>) {
    while let Ok((client, _)) = tcp.accept().await {
        // The end of the connection before can be noticed at the same moment. It goes first.
        tokio::task::yield_now().await;
        let mut state = shared.lock();
        if state.refuses {
            continue;
        }
        state.opened += 1;
        let number = state.opened;
        state.note(Passed::TcpOpened(number));
        let connection = Connection {
            shared: shared.clone(),
            number,
        };
        let task = tokio::spawn(pass_tcp(client, connection));
        state.connections.push(task);
    }
}

async fn pass_tcp(mut client: TcpStream, connection: Connection) {
    let Ok(mut server) = TcpStream::connect(connection.shared.server).await else {
        return;
    };
    let _ = client.set_nodelay(true);
    let _ = server.set_nodelay(true);
    let (mut from_client, mut to_client) = client.split();
    let (mut from_server, mut to_server) = server.split();
    let up = async {
        let _ = copy(&mut from_client, &mut to_server).await;
        drop(connection);
        let _ = to_server.shutdown().await;
    };
    let down = async {
        let _ = copy(&mut from_server, &mut to_client).await;
        let _ = to_client.shutdown().await;
    };
    tokio::join!(up, down);
}

async fn pass_datagrams(shared: Arc<Shared>) {
    let mut buffer = [0; 2048];
    loop {
        // On Windows an error can be the answer to a datagram for a client that is gone.
        let Ok((length, client)) = shared.udp.recv_from(&mut buffer).await else {
            continue;
        };
        shared.lock().note(Passed::Datagram(length));
        if shared.lock().udp_blocked {
            continue;
        }
        let port = shared
            .lock()
            .ports
            .get(&client)
            .map(|(port, _)| port.clone());
        let port = match port {
            Some(port) => port,
            None => match open_port(&shared, client).await {
                Ok(port) => port,
                Err(_) => continue,
            },
        };
        let _ = port.send(&buffer[..length]).await;
    }
}

async fn open_port(shared: &Arc<Shared>, client: SocketAddr) -> io::Result<Arc<UdpSocket>> {
    let port = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    port.connect(shared.server).await?;
    let port = Arc::new(port);
    let answers = tokio::spawn({
        let (shared, port) = (shared.clone(), port.clone());
        async move {
            let mut buffer = [0; 2048];
            loop {
                let Ok(length) = port.recv(&mut buffer).await else {
                    continue;
                };
                if !shared.lock().udp_blocked {
                    let _ = shared.udp.send_to(&buffer[..length], client).await;
                }
            }
        }
    });
    let mut state = shared.lock();
    state.ports.insert(client, (port.clone(), answers));
    Ok(port)
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::net;
    use std::thread;
    use std::time::Duration;

    use super::*;

    /// A server that is slow to close its side must not hide that the client is gone.
    #[test]
    fn the_end_of_a_client_is_noted_before_the_server_is_done() {
        let server = net::TcpListener::bind("127.0.0.1:0").unwrap();
        let relay = Relay::start(server.local_addr().unwrap()).unwrap();
        for number in 1..=20 {
            let client = net::TcpStream::connect(relay.address()).unwrap();
            let (mut connection, _) = server.accept().unwrap();
            drop(client);
            assert_eq!(connection.read(&mut [0; 1]).unwrap(), 0, "the end arrived");
            let closed = || {
                let passed = relay.passed();
                passed.last().unwrap().1 == Passed::TcpClosed(number)
            };
            for _ in 0..200 {
                if closed() {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert!(closed(), "{:?}", relay.passed());
        }
    }
}
