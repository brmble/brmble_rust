//! After construction nothing allocates, also not on another thread than the one that made the canceller: in a
//! client the audio thread uses it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use brmble_echo::config::EchoCanceller3Config;
use brmble_echo::{Canceller, Frame};

thread_local! {
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: every call goes to `System` unchanged; the counter does not touch the memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        CALLS.with(|calls| calls.set(calls.get() + 1));
        // SAFETY: as for this call.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        CALLS.with(|calls| calls.set(calls.get() + 1));
        // SAFETY: as for this call.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[test]
fn nothing_allocates_on_another_thread_either() {
    let before = CALLS.with(Cell::get);
    let mut canceller = Canceller::new(&EchoCanceller3Config::default());
    assert!(CALLS.with(Cell::get) > before, "the counter works");
    let work = move || {
        let before = CALLS.with(Cell::get);
        let mut sum = 0.0;
        // Twelve seconds: past its first settings, and past the moment at which it adds up what it did.
        for n in 0..1_200 {
            // A delay that jumps, so that it has to start again.
            let late = if n < 600 { 2_000 } else { 5_000 };
            let tone = |n: usize| {
                let n = n as f32;
                0.1 * (n * 0.02).sin() + 0.1 * (n * n * 1e-6).sin()
            };
            let reference: Frame = std::array::from_fn(|k| tone(n * 480 + k));
            let sound: Frame =
                std::array::from_fn(|k| 0.3 * tone((n * 480 + k).saturating_sub(late)));
            sum += canceller.run(&reference, &sound)[7];
        }
        std::hint::black_box(sum);
        CALLS.with(Cell::get) - before
    };
    let calls = std::thread::spawn(work).join().unwrap();
    assert_eq!(calls, 0);
}
