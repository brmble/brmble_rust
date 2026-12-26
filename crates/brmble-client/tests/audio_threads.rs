//! Sending and receiving voice allocates nothing, so it can run on an audio thread.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::thread;
use std::time::Duration;

use brmble_client::Route;
use brmble_testkit::fake_server::FakeServer;
use common::*;

thread_local! {
    static CALLS: Cell<u64> = const { Cell::new(0) };
}

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: every call goes to `System` unchanged; the counter does not touch the memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        CALLS.set(CALLS.get() + 1);
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        CALLS.set(CALLS.get() + 1);
        // SAFETY: `pointer` came from `System.alloc` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[test]
fn voice_does_not_allocate() {
    let fake = FakeServer::start("").unwrap();
    let server = Server {
        address: fake.address(),
        password: String::new(),
    };
    let mut users = ["anna", "ben"].map(|name| TestUser::online(&server, name));
    warm_up(&mut users, Route::Udp);
    let [anna, ben] = &mut users;
    let mut sender = anna.take_sender();

    let before = CALLS.get();
    let mut heard = 0;
    for sequence in 0..200 {
        sender.send(sequence, &[0x78; 120], false).unwrap();
        thread::sleep(Duration::from_millis(2));
        while let Some(packet) = ben.receiver.recv() {
            assert_eq!(packet.opus(), [0x78; 120]);
            heard += u32::from(packet.route == Route::Udp);
        }
    }
    let calls = CALLS.get() - before;
    assert_eq!(calls, 0, "calls to the allocator");
    assert!(
        heard > 150,
        "only {heard} packets came over UDP, so this proves nothing"
    );

    // The counter does count.
    drop(Box::new(1));
    assert_eq!(CALLS.get() - before, 2);
}
