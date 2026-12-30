//! How much the other end of a TCP connection says that we may send before it answers. With a small number little of a
//! large answer is on its way at once, so the voice on the same line does not wait behind it.

use std::io;

use tokio::net::TcpStream;

#[cfg(windows)]
type Raw = std::os::windows::io::RawSocket;
#[cfg(not(windows))]
type Raw = std::os::fd::RawFd;

/// A connection that somebody else owns.
#[derive(Debug, Clone, Copy)]
pub struct Line(Raw);

impl Line {
    pub fn of(stream: &TcpStream) -> Self {
        #[cfg(windows)]
        return Self(std::os::windows::io::AsRawSocket::as_raw_socket(stream));
        #[cfg(not(windows))]
        Self(std::os::fd::AsRawFd::as_raw_fd(stream))
    }

    /// In bytes, as the other end said it last. An error if the connection is gone.
    #[cfg(windows)]
    pub fn window(self) -> io::Result<u32> {
        use std::ptr::{from_ref, null_mut};

        use windows_sys::Win32::Networking::WinSock::{SIO_TCP_INFO, TCP_INFO_v0, WSAIoctl};

        let (version, mut length) = (0_u32, 0_u32);
        let mut info = TCP_INFO_v0::default();
        // SAFETY: both places have the sizes that are said, and live until the end of the call.
        let result = unsafe {
            WSAIoctl(
                self.0 as _,
                SIO_TCP_INFO,
                from_ref(&version).cast(),
                size_of_val(&version) as u32,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
                &mut length,
                null_mut(),
                None,
            )
        };
        if result != 0 || (length as usize) < size_of_val(&info) {
            return Err(io::Error::last_os_error());
        }
        Ok(info.SndWnd)
    }

    /// In bytes, as the other end said it last. An error if the connection is gone.
    #[cfg(target_os = "linux")]
    pub fn window(self) -> io::Result<u32> {
        use nix::libc::{IPPROTO_TCP, TCP_INFO, getsockopt, socklen_t};

        /// Of `tcpi_snd_wnd` in `linux/tcp.h`, since Linux 5.4. The struct of `libc` ends before it.
        const PLACE: usize = 228;
        let mut info = [0_u8; PLACE + 4];
        let mut length = info.len() as socklen_t;
        // SAFETY: `info` has the size that is said, and lives until the end of the call.
        let result = unsafe {
            getsockopt(
                self.0,
                IPPROTO_TCP,
                TCP_INFO,
                info.as_mut_ptr().cast(),
                &mut length,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        if (length as usize) < info.len() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let window = info[PLACE..].try_into().expect("four bytes");
        Ok(u32::from_ne_bytes(window))
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    pub fn window(self) -> io::Result<u32> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
