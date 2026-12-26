//! TCP pass-through. It is never impaired: a real network would make TCP late, not lossy, and the
//! control channel is not what the tests compare.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::thread;
use std::time::Duration;

use serde::Serialize;

use super::Shared;

const MAX_CONNECTIONS: u64 = 256;

#[derive(Default)]
pub(super) struct TcpCounters {
    open: AtomicU64,
    accepted: AtomicU64,
    /// Turned away because too many were open.
    refused: AtomicU64,
    /// The server could not be reached.
    failed: AtomicU64,
    bytes_up: AtomicU64,
    bytes_down: AtomicU64,
}

#[derive(Serialize)]
pub(super) struct TcpReport {
    open: u64,
    accepted: u64,
    refused: u64,
    failed: u64,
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
                if connect(&for_thread, &client).is_err() {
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
fn connect(shared: &Shared, client: &TcpStream) -> std::io::Result<()> {
    let server = TcpStream::connect_timeout(&shared.server, Duration::from_secs(5))?;
    // Voice can travel over TCP, so do not collect small packets.
    client.set_nodelay(true)?;
    server.set_nodelay(true)?;
    thread::scope(|scope| {
        let server = &server;
        thread::Builder::new()
            .name("tcp-down".into())
            .spawn_scoped(scope, move || {
                copy(server, client, &shared.tcp.bytes_down);
            })?;
        copy(client, server, &shared.tcp.bytes_up);
        Ok(())
    })
}

fn copy(mut from: &TcpStream, mut to: &TcpStream, bytes: &AtomicU64) {
    let mut buffer = [0; 16 * 1024];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => {
                // This side is done; the other direction may still have something to say.
                let _ = to.shutdown(Shutdown::Write);
                return;
            }
            Ok(length) if to.write_all(&buffer[..length]).is_ok() => {
                bytes.fetch_add(length as u64, Relaxed);
            }
            _ => {
                let _ = from.shutdown(Shutdown::Both);
                let _ = to.shutdown(Shutdown::Both);
                return;
            }
        }
    }
}
