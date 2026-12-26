//! The jitter buffer of Speex, through its own C code.

use std::ffi::{c_char, c_int, c_void};
use std::ptr::{NonNull, null_mut};

/// `JitterBufferPacket`. Timestamps and spans have the unit that the user chooses.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawPacket {
    data: *mut c_char,
    len: u32,
    timestamp: u32,
    span: u32,
    sequence: u16,
    user_data: u32,
}

const EMPTY: RawPacket = RawPacket {
    data: null_mut(),
    len: 0,
    timestamp: 0,
    span: 0,
    sequence: 0,
    user_data: 0,
};

const OK: c_int = 0;
const INSERTION: c_int = 2;
const SET_MARGIN: c_int = 0;
const GET_AVAILABLE_COUNT: c_int = 3;
const SET_DESTROY_CALLBACK: c_int = 4;

unsafe extern "C" {
    fn jitter_buffer_init(step_size: c_int) -> *mut c_void;
    fn jitter_buffer_destroy(jitter: *mut c_void);
    fn jitter_buffer_put(jitter: *mut c_void, packet: *const RawPacket);
    fn jitter_buffer_get(
        jitter: *mut c_void,
        packet: *mut RawPacket,
        desired_span: i32,
        start_offset: *mut i32,
    ) -> c_int;
    fn jitter_buffer_get_pointer_timestamp(jitter: *mut c_void) -> c_int;
    fn jitter_buffer_tick(jitter: *mut c_void);
    fn jitter_buffer_ctl(jitter: *mut c_void, request: c_int, value: *mut c_void) -> c_int;
    fn jitter_buffer_update_delay(
        jitter: *mut c_void,
        packet: *mut RawPacket,
        start_offset: *mut i32,
    ) -> c_int;
}

/// What the buffer has for the next moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// The packet that was put in with this number.
    Packet {
        number: usize,
        timestamp: u32,
        span: u32,
    },
    /// Nothing for this moment.
    Missing { timestamp: u32 },
    /// Something has to be inserted, because the delay grows.
    Insertion,
}

/// Holds numbers of packets instead of the packets themselves, as Mumble does.
pub struct JitterBuffer(NonNull<c_void>);

/// Speex calls this for every packet that it throws away. There is nothing to free.
extern "C" fn forget(_data: *mut c_void) {}

impl JitterBuffer {
    pub fn new(step: i32, mut margin: i32) -> JitterBuffer {
        // SAFETY: Has no conditions. The result is null only if there is no memory.
        let raw = unsafe { jitter_buffer_init(step) };
        let raw = NonNull::new(raw).expect("memory for the buffer");
        // SAFETY: The buffer is valid, and this request reads an `int`.
        unsafe { jitter_buffer_ctl(raw.as_ptr(), SET_MARGIN, (&raw mut margin).cast()) };
        let forget: extern "C" fn(*mut c_void) = forget;
        // SAFETY: The buffer is valid, and this request takes a function `void (*)(void *)`.
        unsafe { jitter_buffer_ctl(raw.as_ptr(), SET_DESTROY_CALLBACK, forget as *mut c_void) };
        JitterBuffer(raw)
    }

    pub fn put(&mut self, number: usize, timestamp: u32, span: u32) {
        let packet = RawPacket {
            // A number and never a real pointer. One higher, because 0 means that a place is free.
            data: std::ptr::without_provenance_mut(number + 1),
            timestamp,
            span,
            ..EMPTY
        };
        // SAFETY: The buffer is valid. With a destroy callback it copies `data` and never reads it.
        unsafe { jitter_buffer_put(self.0.as_ptr(), &packet) };
    }

    pub fn get(&mut self, span: i32) -> Next {
        let mut packet = EMPTY;
        let mut offset = 0;
        // SAFETY: The buffer and both places for the results are valid.
        let result = unsafe { jitter_buffer_get(self.0.as_ptr(), &mut packet, span, &mut offset) };
        match result {
            OK => Next::Packet {
                number: packet.data.addr() - 1,
                timestamp: packet.timestamp,
                span: packet.span,
            },
            INSERTION => Next::Insertion,
            _ => Next::Missing {
                timestamp: packet.timestamp,
            },
        }
    }

    /// Timestamp of what comes next, or 0 before the first packet.
    pub fn pointer_timestamp(&self) -> i32 {
        // SAFETY: The buffer is valid, and this only reads from it.
        unsafe { jitter_buffer_get_pointer_timestamp(self.0.as_ptr()) }
    }

    /// Packets that wait.
    pub fn available(&self) -> i32 {
        let mut count: c_int = 0;
        let value = (&raw mut count).cast();
        // SAFETY: The buffer is valid, and this request writes an `int`.
        unsafe { jitter_buffer_ctl(self.0.as_ptr(), GET_AVAILABLE_COUNT, value) };
        count
    }

    /// Now is a good moment to change the delay.
    pub fn update_delay(&mut self) {
        // SAFETY: The buffer is valid. Speex does not use the other two.
        unsafe { jitter_buffer_update_delay(self.0.as_ptr(), null_mut(), null_mut()) };
    }

    pub fn tick(&mut self) {
        // SAFETY: The buffer is valid.
        unsafe { jitter_buffer_tick(self.0.as_ptr()) };
    }
}

impl Drop for JitterBuffer {
    fn drop(&mut self) {
        // SAFETY: The buffer is valid and not used after this.
        unsafe { jitter_buffer_destroy(self.0.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_come_out_in_order_and_gaps_are_reported() {
        let mut buffer = JitterBuffer::new(960, 960);
        for number in [1, 0, 3] {
            buffer.put(number, 9600 + number as u32 * 960, 960);
        }
        assert_eq!(buffer.available(), 3);
        assert_eq!(buffer.pointer_timestamp(), 0);
        let packet = |number: usize| Next::Packet {
            number,
            timestamp: 9600 + number as u32 * 960,
            span: 960,
        };
        assert_eq!(buffer.get(960), packet(0));
        buffer.tick();
        assert_eq!(buffer.get(960), packet(1));
        buffer.tick();
        assert_eq!(buffer.get(960), Next::Missing { timestamp: 11520 });
        buffer.tick();
        assert_eq!(buffer.get(960), packet(3));
        assert_eq!(buffer.pointer_timestamp(), 9600 + 4 * 960);
    }
}
