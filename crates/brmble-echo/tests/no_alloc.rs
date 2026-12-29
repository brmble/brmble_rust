//! After construction nothing allocates, also not on another thread than the one that made the canceller: in a
//! client the audio thread uses it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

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
    let mut canceller = Canceller::default();
    assert!(CALLS.with(Cell::get) > before, "the counter works");
    let work = move || {
        let before = CALLS.with(Cell::get);
        let mut found = [None; 2];
        let mut seed = 1u32;
        let mut noise = [0.0f32; 48_000];
        for x in &mut noise {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *x = 0.2 * (seed as f32 / u32::MAX as f32 - 0.5);
        }
        for n in 0..1_200 {
            // The delay jumps, so that it has to move the reference.
            let late = if n < 600 { 2_000 } else { 7_000 };
            let sound = |n: usize| {
                noise[n % 48_000]
                    * if (n / 9_600).is_multiple_of(3) {
                        0.1
                    } else {
                        1.0
                    }
            };
            let reference: Frame = std::array::from_fn(|k| sound(48_000 + n * 480 + k));
            let echo: Frame = std::array::from_fn(|k| 0.3 * sound(48_000 + n * 480 + k - late));
            std::hint::black_box(canceller.run(&reference, &echo));
            found[n / 600] = canceller.delay();
        }
        (CALLS.with(Cell::get) - before, found)
    };
    let (calls, found) = std::thread::spawn(work).join().unwrap();
    assert_eq!(calls, 0);
    // Else the parts that only work with an echo were never used.
    assert!(
        found[0].is_some_and(|delay| delay.abs_diff(2_000) < 30),
        "{found:?}"
    );
    assert!(
        found[1].is_some_and(|delay| delay.abs_diff(7_000) < 30),
        "{found:?}"
    );
}
