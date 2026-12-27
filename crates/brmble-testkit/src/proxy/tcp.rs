//! TCP pass-through. Loss, delay and jitter never apply to it: a real network would make TCP late,
//! not lossy, and the control channel is not what the tests compare. It only stands still in a period
//! with `tcp_stalled`, and a connection does not survive another source address.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use socket2::{Domain, SockRef, Socket, Type};

use super::Shared;
use super::udp::source_ip;
use crate::network::Source;

const MAX_CONNECTIONS: u64 = 256;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a connection that stands still looks whether it may go on.
const LOOK_AGAIN: Duration = Duration::from_millis(5);
const BUFFER: usize = 16 * 1024;

#[derive(Default)]
pub(super) struct TcpCounters {
    open: AtomicU64,
    accepted: AtomicU64,
    /// Turned away because too many were open.
    refused: AtomicU64,
    /// The server could not be reached.
    failed: AtomicU64,
    /// Broken because the client had another address.
    moved: AtomicU64,
    bytes_up: AtomicU64,
    bytes_down: AtomicU64,
}

#[derive(Serialize)]
pub(super) struct TcpReport {
    open: u64,
    accepted: u64,
    refused: u64,
    failed: u64,
    moved: u64,
    bytes_up: u64,
    bytes_down: u64,
}

impl TcpCounters {
    pub(super) fn report(&self) -> TcpReport {
        TcpReport {
            open: self.open.load(Relaxed),
            accepted: self.accepted.load(Relaxed),
            refused: self.refused.load(Relaxed),
            failed: self.failed.load(Relaxed),
            moved: self.moved.load(Relaxed),
            bytes_up: self.bytes_up.load(Relaxed),
            bytes_down: self.bytes_down.load(Relaxed),
        }
    }
}

pub(super) fn accept_forever(shared: &Arc<Shared>, listener: &TcpListener) {
    loop {
        let Ok((client, _)) = listener.accept() else {
            thread::sleep(Duration::from_millis(10));
            continue;
        };
        // Only this thread adds connections, so the limit cannot be passed in between.
        if shared.tcp.open.load(Relaxed) >= MAX_CONNECTIONS {
            shared.tcp.refused.fetch_add(1, Relaxed);
            continue;
        }
        shared.tcp.open.fetch_add(1, Relaxed);
        shared.tcp.accepted.fetch_add(1, Relaxed);
        let for_thread = shared.clone();
        let spawned = thread::Builder::new()
            .name("tcp-connection".into())
            .spawn(move || {
                if connect(&for_thread, client).is_err() {
                    for_thread.tcp.failed.fetch_add(1, Relaxed);
                }
                for_thread.tcp.open.fetch_sub(1, Relaxed);
            });
        if spawned.is_err() {
            shared.tcp.failed.fetch_add(1, Relaxed);
            shared.tcp.open.fetch_sub(1, Relaxed);
        }
    }
}

/// Runs until both sides have finished sending. Fails only if the connection never came about.
fn connect(shared: &Shared, client: TcpStream) -> io::Result<()> {
    wait_while_stalled(shared);
    let source = shared.source(shared.clock.now_us());
    let server = connect_from(shared.server, source)?;
    // Voice can travel over TCP, so do not collect small packets.
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    let client = Arc::new(client);
    let connection = Connection {
        shared,
        addresses: source.addresses,
        to_client: Mutex::new(Some(client.clone())),
        server,
    };
    thread::scope(|scope| {
        thread::Builder::new()
            .name("tcp-down".into())
            .spawn_scoped(scope, || connection.pass_down())?;
        connection.pass_up(client);
        Ok(())
    })
}

fn connect_from(server: SocketAddr, source: Source) -> io::Result<TcpStream> {
    if source.addresses == 0 {
        return TcpStream::connect_timeout(&server, CONNECT_TIMEOUT);
    }
    let socket = Socket::new(Domain::for_address(server), Type::STREAM, None)?;
    socket.bind(&SocketAddr::new(source_ip(server, source), 0).into())?;
    socket.connect_timeout(&server.into(), CONNECT_TIMEOUT)?;
    Ok(socket.into())
}

fn wait_while_stalled(shared: &Shared) {
    while shared.tcp_stalled() {
        thread::sleep(LOOK_AGAIN);
    }
}

struct Connection<'a> {
    shared: &'a Shared,
    /// Which address the server knows the client by.
    addresses: u32,
    /// `None` once the connection is broken. Never locked during a write, which can take forever.
    to_client: Mutex<Option<Arc<TcpStream>>>,
    server: TcpStream,
}

impl Connection<'_> {
    fn pass_up(&self, client: Arc<TcpStream>) {
        let mut buffer = [0; BUFFER];
        loop {
            let read = (&*client).read(&mut buffer);
            wait_while_stalled(self.shared);
            if self.moved() {
                return self.reset(client);
            }
            match read {
                Ok(0) => {
                    // This side is done; the other direction may still have something to say.
                    let _ = self.server.shutdown(Shutdown::Write);
                    return;
                }
                Ok(length) if (&self.server).write_all(&buffer[..length]).is_ok() => {
                    self.shared.tcp.bytes_up.fetch_add(length as u64, Relaxed);
                }
                _ => return self.close(&client),
            }
        }
    }

    fn pass_down(&self) {
        let mut buffer = [0; BUFFER];
        loop {
            let read = (&self.server).read(&mut buffer);
            wait_while_stalled(self.shared);
            if self.moved() {
                match read {
                    // It goes to the old address. The server does not know that.
                    Ok(1..) => continue,
                    _ => return,
                }
            }
            let client = self.to_client.lock().unwrap().clone();
            let Some(client) = client else {
                return;
            };
            match read {
                Ok(0) => {
                    let _ = client.shutdown(Shutdown::Write);
                    return;
                }
                Ok(length) if (&*client).write_all(&buffer[..length]).is_ok() => {
                    self.shared.tcp.bytes_down.fetch_add(length as u64, Relaxed);
                }
                // Broken by `reset` during the write. The server must not notice.
                Ok(_) if self.moved() => {}
                _ => return self.close(&client),
            }
        }
    }

    fn moved(&self) -> bool {
        let now = self.shared.clock.now_us();
        self.shared.source(now).addresses > self.addresses
    }

    /// The server gets a segment from an address that it does not know, and answers with a reset.
    /// For itself nothing happened: its side of the old connection stays open.
    fn reset(&self, client: Arc<TcpStream>) {
        self.shared.tcp.moved.fetch_add(1, Relaxed);
        // Now closing it sends a reset. That happens when the last of the two threads lets go.
        let _ = SockRef::from(&*client).set_linger(Some(Duration::ZERO));
        *self.to_client.lock().unwrap() = None;
        if Arc::strong_count(&client) > 1 {
            // The other thread is writing to it.
            let _ = client.shutdown(Shutdown::Both);
        }
    }

    fn close(&self, client: &TcpStream) {
        let _ = client.shutdown(Shutdown::Both);
        let _ = self.server.shutdown(Shutdown::Both);
    }
}
