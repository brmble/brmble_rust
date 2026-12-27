//! What only Windows has. This file and the folder next to it are the only ones of the crate with
//! platform code.

use std::ffi::c_void;
use std::io;
use std::net::UdpSocket;
use std::os::windows::io::AsRawSocket;
use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, FreeLibrary, HANDLE, HMODULE, LocalFree,
};
use windows_sys::Win32::NetworkManagement::QoS::{
    QOS_NON_ADAPTIVE_FLOW, QOS_TRAFFIC_TYPE, QOS_VERSION, QOSTrafficTypeVoice,
};
use windows_sys::Win32::Networking::WinSock::{SOCKADDR, SOCKET};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    GetErrorMode, SEM_NOGPFAULTERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::ErrorReporting::{WER_FAULT_REPORTING_FLAG_NOHEAP, WerSetFlags};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    TerminateProcess,
};
use windows_sys::core::{BOOL, s, w};
use zeroize::{Zeroize, Zeroizing};

use crate::storage::Protector;

pub mod input;
pub mod keys;

/// Lets the current thread go before normal ones. If Windows refuses, it stays normal.
pub fn raise_thread_priority() {
    // SAFETY: both calls take no memory, and the pseudo handle is always valid.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
}

/// See [`crate::process::end_now`]. `ExitProcess` would run the code of every library first, which can
/// wait for a thread that is gone.
pub fn end_process(code: u32) {
    // SAFETY: the pseudo handle is always valid.
    unsafe { TerminateProcess(GetCurrentProcess(), code) };
}

/// See [`crate::process::avoid_crash_reports`].
pub fn avoid_crash_reports() {
    // SAFETY: these take no memory.
    unsafe {
        // "The system does not invoke Windows Error Reporting." That also counts for `__fastfail`,
        // which is how Rust aborts (tried on Windows 11, 26300).
        SetErrorMode(GetErrorMode() | SEM_NOGPFAULTERRORBOX);
        // If a report is made all the same, then without the heap.
        WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP);
    }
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

/// Whether a file could not be used because another program does. Windows gives the first error also
/// when the user has no right to the file.
pub fn is_in_use(error: &io::Error) -> bool {
    let code = error.raw_os_error().map(i32::cast_unsigned);
    matches!(code, Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION))
}

/// Encryption with DPAPI, for the current user on this computer. The existing client uses it too.
#[derive(Debug, Clone, Copy, Default)]
pub struct Dpapi;

impl Protector for Dpapi {
    fn protect(&self, plain: &[u8], purpose: &[u8]) -> Result<Vec<u8>, String> {
        let encrypted = dpapi(plain, purpose, |input, entropy, output| {
            // SAFETY: the pointers are valid, see `dpapi`. The others may be null.
            unsafe {
                CryptProtectData(
                    input,
                    ptr::null(),
                    entropy,
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    output,
                )
            }
        })?;
        Ok(encrypted.to_vec())
    }

    fn unprotect(&self, encrypted: &[u8], purpose: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        dpapi(encrypted, purpose, |input, entropy, output| {
            // SAFETY: the pointers are valid, see `dpapi`. The others may be null.
            unsafe {
                CryptUnprotectData(
                    input,
                    ptr::null_mut(),
                    entropy,
                    ptr::null(),
                    ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    output,
                )
            }
        })
    }
}

/// Calls one of the two functions with valid blobs, and copies what it returns.
fn dpapi(
    input: &[u8],
    entropy: &[u8],
    call: impl FnOnce(
        *const CRYPT_INTEGER_BLOB,
        *const CRYPT_INTEGER_BLOB,
        *mut CRYPT_INTEGER_BLOB,
    ) -> BOOL,
) -> Result<Zeroizing<Vec<u8>>, String> {
    // Windows only reads through these pointers, although the type says otherwise.
    let blob = |bytes: &[u8]| {
        let length = u32::try_from(bytes.len()).map_err(|_| "too large".to_owned())?;
        Ok::<_, String>(CRYPT_INTEGER_BLOB {
            cbData: length,
            pbData: bytes.as_ptr().cast_mut(),
        })
    };
    let (input, entropy) = (blob(input)?, blob(entropy)?);
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    if call(&input, &entropy, &mut output) == 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    if output.pbData.is_null() {
        return Ok(Zeroizing::default());
    }
    // SAFETY: on success Windows gives us this many bytes, until `LocalFree`.
    let bytes = unsafe { std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize) };
    let copy = Zeroizing::new(bytes.to_vec());
    bytes.zeroize();
    // SAFETY: Windows allocated it for us, and `bytes` is not used any more.
    unsafe { LocalFree(output.pbData.cast()) };
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::ErrorReporting::WerGetFlags;

    use super::*;

    #[test]
    fn a_crash_makes_no_report() {
        avoid_crash_reports();
        // SAFETY: takes no memory.
        assert_ne!(unsafe { GetErrorMode() } & SEM_NOGPFAULTERRORBOX, 0);
        let mut flags = 0;
        // SAFETY: the pseudo handle is always valid, and the pointer is during the call.
        let result = unsafe { WerGetFlags(GetCurrentProcess(), &mut flags) };
        assert_eq!((result, flags), (0, WER_FAULT_REPORTING_FLAG_NOHEAP));
    }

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
