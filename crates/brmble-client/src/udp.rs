//! The UDP socket of one connection, with its own thread for what arrives.

use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::{self, Thread};
use std::time::Duration;

use brmble_proto::{MAX_UDP_PACKET, Time};

use crate::Clock;

/// Datagrams that may wait for the network thread. More are dropped, as the system would do.
const QUEUE: usize = 1024;
/// How long the thread of a closed socket may live on.
const STOP_CHECK: Duration = Duration::from_millis(500);

/// A datagram and when it arrived.
pub(crate) type Datagram = (Time, Vec<u8>);

pub(crate) struct UdpLink {
    socket: Arc<UdpSocket>,
    received: Receiver<Datagram>,
    stopped: Arc<AtomicBool>,
}

impl UdpLink {
    /// Opens a new socket from the address that TCP uses: the server looks for the sender of an
    /// unknown datagram among the users with the same IP address.
    ///
    /// The socket is connected, so the system drops datagrams from anybody but the server.
    pub fn open(
        local: IpAddr,
        server: SocketAddr,
        clock: Clock,
        network: Thread,
    ) -> io::Result<Self> {
        let socket = Arc::new(UdpSocket::bind(SocketAddr::new(local, 0))?);
        socket.connect(server)?;
        socket.set_read_timeout(Some(STOP_CHECK))?;
        let (sender, received) = sync_channel(QUEUE);
        let stopped = Arc::new(AtomicBool::new(false));
        let receiver = {
            let (socket, stopped) = (socket.clone(), stopped.clone());
            move || receive(&socket, &stopped, clock, &sender, &network)
        };
        thread::Builder::new()
            .name("brmble-udp".into())
            .spawn(receiver)?;
        Ok(Self {
            socket,
            received,
            stopped,
        })
    }

    /// Sends one datagram. An error means that it is lost, which the session notices by itself.
    pub fn send(&self, datagram: &[u8]) {
        let _ = self.socket.send(datagram);
    }

    pub fn try_recv(&self) -> Option<Datagram> {
        self.received.try_recv().ok()
    }
}

impl Drop for UdpLink {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
    }
}

fn receive(
    socket: &UdpSocket,
    stopped: &AtomicBool,
    clock: Clock,
    sender: &SyncSender<Datagram>,
    network: &Thread,
) {
    #[cfg(windows)]
    crate::windows::raise_thread_priority();
    // Here and not on the network thread, because the first use can take a while.
    #[cfg(windows)]
    let _marked = crate::windows::VoiceFlow::new(socket);

    // Room for datagrams that are too long, so that the session can count them.
    let mut buffer = [0; 2 * MAX_UDP_PACKET];
    while !stopped.load(Ordering::Relaxed) {
        match socket.recv(&mut buffer) {
            Ok(length) => {
                let arrival = clock.now();
                if sender
                    .try_send((arrival, buffer[..length].to_vec()))
                    .is_ok()
                {
                    network.unpark();
                }
            }
            Err(error) => match error.kind() {
                ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted => {}
                // The answer to something we sent: nobody listens there at the moment.
                ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused => {}
                // Windows reports a datagram that is too long for the buffer this way. The pause is
                // for errors that stay, such as a network that is gone.
                _ => thread::sleep(Duration::from_millis(1)),
            },
        }
    }
}
