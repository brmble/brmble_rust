//! After construction nothing allocates, also not on a thread that never did this before: a state is made by
//! one thread and used by the audio thread.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use brmble_noise::{Ears, Mouth};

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
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        CALLS.with(|calls| calls.set(calls.get() + 1));
        System.dealloc(pointer, layout)
    }
}

#[test]
fn nothing_allocates_on_another_thread_either() {
    let before = CALLS.with(Cell::get);
    let (mut ears, mut mouth) = (Ears::new(), Mouth::new());
    assert!(CALLS.with(Cell::get) > before, "the counter works");
    let work = move || {
        let before = CALLS.with(Cell::get);
        let mut sum = 0.0;
        for n in 0..200 {
            let sound = std::array::from_fn(|k| ((n * 480 + k) as f32 * 0.02).sin() * 0.1);
            let gains = ears.hear(&sound);
            sum += mouth.speak(&sound, &gains)[7];
            if n % 50 == 0 {
                mouth.forget();
            }
        }
        std::hint::black_box(sum);
        CALLS.with(Cell::get) - before
    };
    let calls = std::thread::spawn(work).join().unwrap();
    assert_eq!(calls, 0);
}
