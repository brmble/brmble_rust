//! A UDP socket that knows when a packet arrived, not only when a thread got round to it.
//!
//! The moment of arrival decides which slot of the trace a packet meets. A receiving thread that
//! wakes up late would move packets to another slot without anyone noticing.
//!
//! - **Linux:** the kernel stamps every packet (`SO_TIMESTAMPNS`), and that time is used. The lag
//!   of the thread no longer matters for the decision, and is still measured per packet.
//! - **Elsewhere:** the time after receiving is used. Small probe packets with the time inside go
//!   into the same socket every few milliseconds, so they wait for the same thread. How late they
//!   are read is the lag.
//!
//! This is the only file of this crate that differs per platform.

use std::io;
use std::net::{SocketAddr, UdpSocket};

use super::clock::Clock;
use super::stats::Lag;

pub(super) struct Arrival {
    pub(super) length: usize,
    pub(super) from: SocketAddr,
    pub(super) at_us: i64,
}

pub(super) use platform::TimedSocket;

#[cfg(target_os = "linux")]
mod platform {
    use std::io::IoSliceMut;
    use std::os::fd::AsRawFd;

    use nix::cmsg_space;
    use nix::sys::socket::{
        ControlMessageOwned, MsgFlags, SockaddrStorage, recvmsg, setsockopt, sockopt,
    };
    use nix::sys::time::TimeSpec;

    use super::*;

    pub(in crate::proxy) struct TimedSocket {
        socket: UdpSocket,
        peer: Option<SocketAddr>,
    }

    impl TimedSocket {
        pub(in crate::proxy) const METHOD: &str = "kernel";
        pub(in crate::proxy) const NEEDS_PROBES: bool = false;

        /// With a `peer`, only packets from that address arrive.
        pub(in crate::proxy) fn new(
            socket: UdpSocket,
            peer: Option<SocketAddr>,
        ) -> io::Result<TimedSocket> {
            // Stamping begins a moment after the first socket on the machine asks for it. Until
            // then a packet gets the time of reading. The socket for the clients asks when the
            // proxy starts, at least 20 ms before the trace can.
            setsockopt(&socket, sockopt::ReceiveTimestampns, &true)?;
            // A connected socket hears when nobody listens at the other end. For the socket that
            // all clients share, that takes an option.
            match (peer, socket.local_addr()?) {
                (Some(peer), _) => socket.connect(peer)?,
                (None, SocketAddr::V4(_)) => setsockopt(&socket, sockopt::Ipv4RecvErr, &true)?,
                (None, SocketAddr::V6(_)) => setsockopt(&socket, sockopt::Ipv6RecvErr, &true)?,
            }
            Ok(TimedSocket { socket, peer })
        }

        pub(in crate::proxy) fn send(&self, data: &[u8], to: SocketAddr) -> io::Result<usize> {
            match self.peer {
                Some(_) => self.socket.send(data),
                None => self.socket.send_to(data, to),
            }
        }

        pub(in crate::proxy) fn receive(
            &self,
            buffer: &mut [u8],
            clock: &Clock,
            lag: &Lag,
        ) -> io::Result<Arrival> {
            let mut control = cmsg_space!(TimeSpec);
            let mut parts = [IoSliceMut::new(buffer)];
            let message = recvmsg::<SockaddrStorage>(
                self.socket.as_raw_fd(),
                &mut parts,
                Some(&mut control),
                MsgFlags::empty(),
            )?;
            let from = message.address.as_ref().and_then(address);
            let from = from.or(self.peer).ok_or(io::ErrorKind::InvalidData)?;
            let stamp = message.cmsgs()?.find_map(|part| match part {
                ControlMessageOwned::ScmTimestampns(time) => {
                    Some(time.tv_sec() * 1_000_000_000 + time.tv_nsec())
                }
                _ => None,
            });
            // The stamp is wall-clock time, which can be adjusted at any moment. So compare the
            // clocks again for every packet.
            let began_unix_ns = clock.wall_clock().began_unix_ns;
            let now_us = clock.now_us();
            let at_us = stamp.map_or(now_us, |ns| ((ns - began_unix_ns) / 1000).min(now_us));
            if stamp.is_some() && clock.trace_time_us(at_us) >= 0 {
                lag.add(now_us - at_us);
            }
            Ok(Arrival {
                length: message.bytes,
                from,
                at_us,
            })
        }

        pub(in crate::proxy) fn probe(&self, _clock: &Clock) {}

        /// Removes the details that the kernel keeps for every error, because they take up space
        /// meant for packets.
        pub(in crate::proxy) fn clear_errors(&self) {
            let mut nothing = [];
            let flags = MsgFlags::MSG_ERRQUEUE | MsgFlags::MSG_DONTWAIT;
            while recvmsg::<()>(self.socket.as_raw_fd(), &mut nothing, None, flags).is_ok() {}
        }
    }

    fn address(address: &SockaddrStorage) -> Option<SocketAddr> {
        let v4 = address
            .as_sockaddr_in()
            .map(|a| SocketAddr::V4((*a).into()));
        v4.or_else(|| {
            address
                .as_sockaddr_in6()
                .map(|a| SocketAddr::V6((*a).into()))
        })
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use super::*;

    pub(in crate::proxy) struct TimedSocket {
        socket: UdpSocket,
        peer: Option<SocketAddr>,
        prober: UdpSocket,
        prober_address: SocketAddr,
        /// Where the prober reaches `socket`.
        target: SocketAddr,
    }

    impl TimedSocket {
        pub(in crate::proxy) const METHOD: &str = "probes";
        pub(in crate::proxy) const NEEDS_PROBES: bool = true;

        /// With a `peer`, only packets from that address arrive. The socket is not connected to
        /// it, because then the probes would not arrive either.
        pub(in crate::proxy) fn new(
            socket: UdpSocket,
            peer: Option<SocketAddr>,
        ) -> io::Result<TimedSocket> {
            let mut target = socket.local_addr()?;
            if target.ip().is_unspecified() {
                target.set_ip(match target {
                    SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
                    SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
                });
            }
            let prober = UdpSocket::bind((target.ip(), 0))?;
            Ok(TimedSocket {
                socket,
                peer,
                prober_address: prober.local_addr()?,
                prober,
                target,
            })
        }

        pub(in crate::proxy) fn send(&self, data: &[u8], to: SocketAddr) -> io::Result<usize> {
            self.socket.send_to(data, self.peer.unwrap_or(to))
        }

        pub(in crate::proxy) fn receive(
            &self,
            buffer: &mut [u8],
            clock: &Clock,
            lag: &Lag,
        ) -> io::Result<Arrival> {
            loop {
                let (length, from) = self.socket.recv_from(buffer)?;
                let at_us = clock.now_us();
                if from == self.prober_address {
                    if let Some(sent) = buffer[..length].first_chunk() {
                        let sent_us = i64::from_le_bytes(*sent);
                        if clock.trace_time_us(sent_us) >= 0 {
                            lag.add(at_us - sent_us);
                        }
                    }
                } else if self.peer.is_none_or(|peer| peer == from) {
                    return Ok(Arrival {
                        length,
                        from,
                        at_us,
                    });
                }
            }
        }

        /// Sends a probe. One that fails is missing from the number of samples.
        pub(in crate::proxy) fn probe(&self, clock: &Clock) {
            let _ = self
                .prober
                .send_to(&clock.now_us().to_le_bytes(), self.target);
        }

        pub(in crate::proxy) fn clear_errors(&self) {}
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;
    use std::thread;
    use std::time::Duration;

    use super::*;

    fn local() -> UdpSocket {
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap()
    }

    fn running_clock() -> Clock {
        let clock = Clock::new();
        clock.start_in(20_000).unwrap();
        thread::sleep(Duration::from_millis(25));
        clock
    }

    #[test]
    fn a_receiver_that_wakes_up_late_does_not_go_unnoticed() {
        let (clock, lag, sender, socket) = (running_clock(), Lag::default(), local(), local());
        let address = socket.local_addr().unwrap();
        let socket = TimedSocket::new(socket, None).unwrap();
        // Linux begins stamping a moment after the first socket asks for it.
        thread::sleep(Duration::from_millis(50));
        let sent_us = clock.now_us();
        socket.probe(&clock);
        sender.send_to(b"voice", address).unwrap();
        thread::sleep(Duration::from_millis(50));

        let arrival = socket.receive(&mut [0; 100], &clock, &lag).unwrap();
        assert_eq!(
            (arrival.length, arrival.from),
            (5, sender.local_addr().unwrap())
        );
        let measured = lag.report();
        assert_eq!(measured.samples, 1);
        assert!(measured.max_ms > 49.0, "{measured:?}");
        if !TimedSocket::NEEDS_PROBES {
            // The packet belongs to the moment it was sent, not to 50 ms later.
            assert!(
                arrival.at_us - sent_us < 25_000,
                "{} us",
                arrival.at_us - sent_us
            );
        }
    }

    #[test]
    fn only_the_peer_gets_through() {
        let (clock, lag, socket) = (running_clock(), Lag::default(), local());
        let (server, stranger) = (local(), local());
        let address = socket.local_addr().unwrap();
        let socket = TimedSocket::new(socket, Some(server.local_addr().unwrap())).unwrap();
        stranger.send_to(b"no", address).unwrap();
        server.send_to(b"yes", address).unwrap();
        let mut buffer = [0; 100];
        let arrival = socket.receive(&mut buffer, &clock, &lag).unwrap();
        assert_eq!(&buffer[..arrival.length], b"yes");
        socket
            .send(b"back", stranger.local_addr().unwrap())
            .unwrap();
        assert_eq!(server.recv_from(&mut buffer).unwrap().0, 4);
    }
}
