//! A frame must not take much more memory than its own size, whatever the server puts in it.
//!
//! The danger is a list of empty entries: 2 bytes in the frame can be over 100 in memory. This file
//! has one test, because it measures the memory of the whole process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use brmble_proto::control::{FrameDecoder, MAX_FRAME};

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: every call goes to `System` unchanged; the counters do not touch the memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(live, Relaxed);
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        // SAFETY: `pointer` came from `System.alloc` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

/// Most memory in use while a frame arrives and is decoded, as a multiple of its size.
fn memory_factor(kind: u8, content: &[u8]) -> f64 {
    let length = u32::try_from(content.len()).unwrap().to_be_bytes();
    let before = LIVE.load(Relaxed);
    PEAK.store(before, Relaxed);
    let mut decoder = FrameDecoder::default();
    let header = [&[0, kind][..], &length].concat();
    assert_eq!(decoder.next(&mut header.as_slice()), Ok(None));
    for mut part in content.chunks(16 * 1024) {
        // An error is fine, and so is a message. Only the memory counts.
        if decoder.next(&mut part).is_err() {
            break;
        }
    }
    (PEAK.load(Relaxed) - before) as f64 / content.len() as f64
}

/// The key of a protobuf field: `wire` is 0 for a number and 2 for bytes with a length.
fn key(field: u8, wire: u8) -> Vec<u8> {
    let key = u16::from(field) << 3 | u16::from(wire);
    match key {
        ..0x80 => vec![key as u8],
        _ => vec![key as u8 | 0x80, (key >> 7) as u8],
    }
}

fn repeated(entry: &[u8], size: usize) -> Vec<u8> {
    entry.repeat(size / entry.len())
}

/// One field that fills the whole frame.
fn single(field: u8, size: usize) -> Vec<u8> {
    let mut content = key(field, 2);
    let length = size - content.len() - 4;
    // A length in exactly 4 bytes.
    content.extend((0..4).map(|n| (length >> (7 * n)) as u8 & 0x7f | if n < 3 { 0x80 } else { 0 }));
    content.resize(size, 1);
    content
}

#[test]
fn limits_memory_stays_close_to_the_size_of_the_frame() {
    let size = 100_000;
    let mut worst = (0.0, 0, 0);
    for kind in 0..=30 {
        for field in 1..=31 {
            for content in [
                repeated(&[key(field, 0), vec![1]].concat(), size),
                repeated(&[key(field, 2), vec![0]].concat(), size),
                single(field, size),
            ] {
                let factor = memory_factor(kind, &content);
                worst = if factor > worst.0 {
                    (factor, kind, field)
                } else {
                    worst
                };
            }
        }
    }
    let (factor, kind, field) = worst;
    assert!(
        factor < 4.0,
        "{factor:.0} times for field {field} of type {kind}"
    );

    // The same at the largest size: bans, access tokens and a comment.
    for (kind, content) in [
        (10, repeated(&[key(1, 2), vec![0]].concat(), MAX_FRAME)),
        (9, repeated(&[key(20, 2), vec![0]].concat(), MAX_FRAME)),
        (9, single(14, MAX_FRAME)),
    ] {
        let factor = memory_factor(kind, &content);
        assert!(factor < 4.0, "{factor:.0} times for type {kind}");
    }
}
