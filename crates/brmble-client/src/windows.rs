//! What only Windows has. This is the only file of the crate with platform code.

use std::ffi::c_void;
use std::net::UdpSocket;
use std::os::windows::io::AsRawSocket;
use std::ptr;

use windows_sys::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
use windows_sys::Win32::NetworkManagement::QoS::{
    QOS_NON_ADAPTIVE_FLOW, QOS_TRAFFIC_TYPE, QOS_VERSION, QOSTrafficTypeVoice,
};
use windows_sys::Win32::Networking::WinSock::{SOCKADDR, SOCKET};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows_sys::core::{BOOL, s, w};

/// Lets the current thread go before normal ones. If Windows refuses, it stays normal.
pub fn raise_thread_priority() {
    // SAFETY: both calls take no memory, and the pseudo handle is always valid.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
}

type CreateHandle = unsafe extern "system" fn(*const QOS_VERSION, *mut HANDLE) -> BOOL;
type AddSocketToFlow = unsafe extern "system" fn(
    HANDLE,
    SOCKET,
    *const SOCKADDR,
    QOS_TRAFFIC_TYPE,
    u32,
    *mut u32,
) -> BOOL;
type CloseHandle = unsafe extern "system" fn(HANDLE) -> BOOL;

/// Marks what a socket sends as voice, with Windows' quality of service (qWAVE), like Mumble does
/// (`ServerHandler.cpp`). Routers and Wi-Fi may then let it go first.
///
/// The library is loaded here, because Windows Server does not always have it.
pub struct VoiceFlow {
    library: HMODULE,
    close: CloseHandle,
    handle: HANDLE,
}

impl VoiceFlow {
    /// `None` if Windows cannot do it. The socket then works without marking.
    pub fn new(socket: &UdpSocket) -> Option<Self> {
        // SAFETY: the name is a valid string, and only the system folder is searched.
        let library = unsafe {
            LoadLibraryExW(
                w!("qwave.dll"),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if library.is_null() {
            return None;
        }
        let flow = Self::open(library, socket);
        if flow.is_none() {
            // SAFETY: loaded above, and nothing of it is in use.
            unsafe { FreeLibrary(library) };
        }
        flow
    }

    fn open(library: HMODULE, socket: &UdpSocket) -> Option<Self> {
        // SAFETY: the names are valid strings, and the types are those of qos2.h.
        let (create, add, close) = unsafe {
            (
                std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateHandle>(
                    GetProcAddress(library, s!("QOSCreateHandle"))?,
                ),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, AddSocketToFlow>(
                    GetProcAddress(library, s!("QOSAddSocketToFlow"))?,
                ),
                std::mem::transmute::<unsafe extern "system" fn() -> isize, CloseHandle>(
                    GetProcAddress(library, s!("QOSCloseHandle"))?,
                ),
            )
        };

        let version = QOS_VERSION {
            MajorVersion: 1,
            MinorVersion: 0,
        };
        let mut handle: HANDLE = ptr::null_mut::<c_void>();
        // SAFETY: both pointers are valid during the call.
        if unsafe { create(&version, &mut handle) } == 0 {
            return None;
        }
        let mut flow = 0;
        // SAFETY: the handle and the socket are open. A connected socket needs no address.
        let added = unsafe {
            add(
                handle,
                socket.as_raw_socket() as SOCKET,
                ptr::null(),
                QOSTrafficTypeVoice,
                QOS_NON_ADAPTIVE_FLOW,
                &mut flow,
            )
        };
        if added == 0 {
            // SAFETY: opened above and not used after this.
            unsafe { close(handle) };
            return None;
        }
        Some(Self {
            library,
            close,
            handle,
        })
    }
}

impl Drop for VoiceFlow {
    fn drop(&mut self) {
        // SAFETY: both were opened in `new` and are closed once. Closing the handle ends the flow.
        unsafe {
            (self.close)(self.handle);
            FreeLibrary(self.library);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Says what this machine does. Windows Server may refuse, so there is nothing to require.
    #[test]
    fn marking_does_not_disturb_the_socket() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect(receiver.local_addr().unwrap()).unwrap();
        let flow = VoiceFlow::new(&socket);
        println!("voice flow on loopback: {}", flow.is_some());
        socket.send(b"voice").unwrap();
        let mut buffer = [0; 16];
        assert_eq!(receiver.recv(&mut buffer).unwrap(), 5);
        drop(flow);
        socket.send(b"voice").unwrap();
    }
}
