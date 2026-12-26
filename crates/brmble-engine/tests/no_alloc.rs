//! After construction, encoding and decoding never allocate.
//!
//! The global allocator counts what Rust does on every platform. Allocations by libopus itself do
//! not pass through it. On Linux this file therefore also replaces `malloc` and its family for the
//! whole program; the C code is the same on every platform.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use brmble_engine::codec::{
    Application, Concealment, Decoder, Encoder, EncoderConfig, FRAME_SAMPLES, MAX_PACKET_BYTES,
    MAX_PACKET_SAMPLES, Packet,
};

mod common;

use common::{DURATIONS, speech};

thread_local! {
    /// Calls to an allocator on this thread. Its type needs no allocation and no destructor.
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    CALLS.with(|calls| calls.set(calls.get() + 1));
}

/// Calls to an allocator during `work`.
fn calls(work: impl FnOnce()) -> usize {
    let before = CALLS.with(Cell::get);
    work();
    CALLS.with(Cell::get) - before
}

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: every call goes to `System` unchanged; the counter does not touch the memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        // SAFETY: `pointer` came from `System.alloc` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

/// The program's own definitions win from those in the C library, also for the C code in it.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod c {
    use std::ffi::c_void;

    unsafe extern "C" {
        fn __libc_malloc(size: usize) -> *mut c_void;
        fn __libc_calloc(number: usize, size: usize) -> *mut c_void;
        fn __libc_realloc(pointer: *mut c_void, size: usize) -> *mut c_void;
        fn __libc_free(pointer: *mut c_void);
    }

    // SAFETY (all four): same name, arguments and behaviour as in the C library, which does the
    // work; the counter does not touch the memory.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
        super::count();
        // SAFETY: any size is allowed.
        unsafe { __libc_malloc(size) }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn calloc(number: usize, size: usize) -> *mut c_void {
        super::count();
        // SAFETY: any size is allowed.
        unsafe { __libc_calloc(number, size) }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn realloc(pointer: *mut c_void, size: usize) -> *mut c_void {
        super::count();
        // SAFETY: the caller passes a pointer from this family, all of which forward to glibc.
        unsafe { __libc_realloc(pointer, size) }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn free(pointer: *mut c_void) {
        super::count();
        // SAFETY: as in `realloc`.
        unsafe { __libc_free(pointer) }
    }
}

#[test]
fn codec_does_not_allocate() {
    // The counters work, for Rust and where possible for libopus.
    assert!(calls(|| drop(std::hint::black_box(Box::new(1)))) >= 2);
    let mut decoder = None;
    let construction = calls(|| decoder = Some(Decoder::new().unwrap()));
    if cfg!(all(target_os = "linux", target_env = "gnu")) {
        assert!(construction > 0, "allocations by libopus are not counted");
    }
    let mut decoder = decoder.unwrap();

    let pcm = speech(1.0);
    let base = EncoderConfig::mumble(40_000);
    let mut encoder = Encoder::new(base).unwrap();
    let configs = [
        EncoderConfig::mumble(16_000),
        base,
        EncoderConfig::mumble(72_000),
        EncoderConfig {
            application: Application::Voip,
            vbr: true,
            complexity: 10,
            fec: true,
            expected_loss: 20,
            dred_frames: 100,
            ..EncoderConfig::new(64_000)
        },
    ];
    let mut buffer = [0; MAX_PACKET_BYTES];
    let mut out = [0.0; MAX_PACKET_SAMPLES];
    let mut restored = 0;
    let in_use = calls(|| {
        for config in configs {
            for frames in DURATIONS {
                encoder.configure(config).unwrap();
                for (i, frame) in pcm.chunks_exact(frames * FRAME_SAMPLES).enumerate() {
                    let packet = encoder.encode(frame, &mut buffer).unwrap();
                    let packet = Packet::parse(packet).unwrap();
                    // Gaps of five packets, with every way to fill them.
                    let gap = &mut out[..frame.len()];
                    match i % 10 {
                        5 | 6 => decoder.conceal(Concealment::Plain, gap).unwrap(),
                        7 | 8 => decoder.conceal(Concealment::Deep, gap).unwrap(),
                        9 if decoder.fec_samples(&packet) > 0 => {
                            restored += decoder.decode_fec(&packet, &mut out).unwrap();
                        }
                        _ => {
                            decoder.decode(&packet, &mut out).unwrap();
                        }
                    }
                }
                encoder.reset().unwrap();
                decoder.reset().unwrap();
            }
        }
        // Errors do not allocate either.
        assert!(Packet::parse(&[]).is_err());
        assert!(encoder.encode(&pcm[..1], &mut buffer).is_err());
        assert!(decoder.conceal(Concealment::Deep, &mut out[..1]).is_err());
    });
    assert!(restored > 0);
    assert_eq!(in_use, 0);
}
