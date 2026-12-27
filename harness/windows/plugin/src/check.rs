//! The packet check: which packet of the microphone is in which frame of Mumble?
//!
//! The delay is counted from the packet that came in just before a frame. If Mumble always were a packet
//! behind, every number would be 10 ms wrong, and no time could show it. The sound can. So here each packet
//! gets a part of a known signal at the moment that Mumble takes it from Windows, and each frame is compared
//! with the last few packets. This needs no sound in the room, no server and no loudspeaker.
//!
//! Mumble takes a packet with `IAudioCaptureClient::GetBuffer`. All objects of one class share one table of
//! functions, so we make an object of our own, without starting it, and put our function in that table. It
//! calls the real one and then points Mumble to a buffer of ours. **So the sound of the microphone does not
//! even get into Mumble.** This changes the memory of this one process and nothing else.
//!
//! In this mode the harness never opens the way to the server, and each frame becomes silence afterwards.

use std::ffi::c_void;
use std::mem::{size_of, transmute};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI64, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;

use crate::{ticks, FRAME, MOST};

pub const MAGIC: u64 = u64::from_le_bytes(*b"M1WIN-P1");
/// Packets that a frame is compared with: the last one, and four before it.
const OLDER: usize = 5;
const CHANNELS: usize = 8;

/// Layout, little-endian: this, `capacity` packets, `capacity` frames, `signal_samples` samples of i16.
#[repr(C)]
pub struct Header {
    magic: u64,
    capacity: u64,
    signal_samples: u64,
    /// 0: nothing happened yet. 1: every packet goes through us. More: the step that failed, see
    /// `watch_device`.
    state: AtomicU64,
    packets: AtomicU64,
    frames: AtomicU64,
    /// Packets and frames that we could not use.
    refused: AtomicU64,
    /// Result of the call that failed.
    error: AtomicU64,
}

#[repr(C)]
struct PacketNote {
    /// The time stamp that Windows gives with it, in units of 100 ns.
    stamp: AtomicI64,
    /// When Mumble took it, in ticks of the performance counter.
    taken: AtomicI64,
}

#[repr(C)]
struct FrameNote {
    handled: AtomicI64,
    /// Packets that Mumble had taken by then.
    packets: AtomicU64,
    /// How many packets before the last one its sound came in, and how alike they are, from -1 to 1.
    older: AtomicU32,
    best: AtomicU32,
    /// The highest of the others.
    second: AtomicU32,
    unused: u32,
}

pub struct Check {
    header: *const Header,
    packets: *const PacketNote,
    frames: *const FrameNote,
    signal: *const i16,
    capacity: usize,
    signal_samples: usize,
}

// SAFETY: the harness writes the plain fields and the signal before it starts Mumble, and never after that.
// Everything that changes later is atomic.
unsafe impl Send for Check {}
unsafe impl Sync for Check {}

impl Check {
    /// The size that the header asks for, or nothing if it is not ours.
    ///
    /// # Safety
    /// `start` must point to a header.
    pub unsafe fn bytes(start: *const u8) -> Option<usize> {
        // SAFETY: the caller promises it.
        let header = unsafe { &*start.cast::<Header>() };
        let (capacity, samples) = (header.capacity, header.signal_samples);
        let sizes = 1..=MOST;
        if header.magic != MAGIC || !sizes.contains(&capacity) || !sizes.contains(&samples) {
            return None;
        }
        // A signal that repeats within the packets of one comparison has more than one answer.
        let packets = samples / FRAME as u64;
        if !samples.is_multiple_of(FRAME as u64) || packets < 2 * OLDER as u64 {
            return None;
        }
        let notes = size_of::<PacketNote>() + size_of::<FrameNote>();
        Some(size_of::<Header>() + notes * capacity as usize + 2 * samples as usize)
    }

    /// # Safety
    /// `start` must point to as many bytes as [`Check::bytes`] says, for the lifetime of the result.
    pub unsafe fn at(start: *const u8) -> Option<Self> {
        // SAFETY: all offsets are inside the block that the caller promises.
        unsafe {
            Self::bytes(start)?;
            let header = start.cast::<Header>();
            let capacity = (*header).capacity as usize;
            let packets = start.add(size_of::<Header>()).cast::<PacketNote>();
            let frames = packets.add(capacity).cast::<FrameNote>();
            Some(Self {
                header,
                packets,
                frames,
                signal: frames.add(capacity).cast(),
                capacity,
                signal_samples: (*header).signal_samples as usize,
            })
        }
    }

    fn header(&self) -> &Header {
        // SAFETY: `at` checked it, and it stays mapped.
        unsafe { &*self.header }
    }

    fn refuse(&self) {
        self.header().refused.fetch_add(1, Ordering::Release);
    }

    fn sound(&self, packet: usize) -> &[i16] {
        let first = packet * FRAME % self.signal_samples;
        // SAFETY: the signal is a whole number of packets long.
        unsafe { std::slice::from_raw_parts(self.signal.add(first), FRAME) }
    }

    /// Mumble takes the next packet. `out` is what it gets, for all channels.
    fn packet(&self, out: &mut [f32], channels: usize, stamp: i64, taken: i64) {
        let packet = self.header().packets.load(Ordering::Relaxed) as usize;
        if out.len() != FRAME * channels || packet >= self.capacity {
            out.fill(0.0);
            return self.refuse();
        }
        for (frame, &sample) in out.chunks_exact_mut(channels).zip(self.sound(packet)) {
            frame.fill(f32::from(sample) / 32768.0);
        }
        // SAFETY: below the capacity.
        let note = unsafe { &*self.packets.add(packet) };
        note.stamp.store(stamp, Ordering::Relaxed);
        note.taken.store(taken, Ordering::Relaxed);
        let count = packet as u64 + 1;
        self.header().packets.store(count, Ordering::Release);
    }

    /// Mumble is about to encode this frame. Only numbers about it are kept.
    pub fn frame(&self, pcm: &[i16], handled: i64) {
        let header = self.header();
        let taken = header.packets.load(Ordering::Acquire) as usize;
        let frame = header.frames.load(Ordering::Relaxed) as usize;
        if pcm.len() != FRAME || taken < OLDER || frame >= self.capacity {
            return self.refuse();
        }
        let alike: [f32; OLDER] =
            std::array::from_fn(|older| likeness(pcm, self.sound(taken - 1 - older)));
        let best = (0..OLDER).fold(0, |a, b| if alike[b] > alike[a] { b } else { a });
        let others = (0..OLDER).filter(|&older| older != best);
        let second = others.map(|older| alike[older]).fold(-1.0, f32::max);
        // SAFETY: below the capacity.
        let note = unsafe { &*self.frames.add(frame) };
        note.handled.store(handled, Ordering::Relaxed);
        note.packets.store(taken as u64, Ordering::Relaxed);
        note.older.store(best as u32, Ordering::Relaxed);
        note.best.store(alike[best].to_bits(), Ordering::Relaxed);
        note.second.store(second.to_bits(), Ordering::Relaxed);
        header.frames.store(frame as u64 + 1, Ordering::Release);
    }
}

/// Normalised correlation without any shift. 0 if one of them is silent.
fn likeness(a: &[i16], b: &[i16]) -> f32 {
    let dot = |a: &[i16], b: &[i16]| -> f64 {
        let products = a.iter().zip(b).map(|(&a, &b)| f64::from(a) * f64::from(b));
        products.sum()
    };
    let energy = dot(a, a) * dot(b, b);
    if energy > 0.0 {
        (dot(a, b) / energy.sqrt()) as f32
    } else {
        0.0
    }
}

type GetBuffer = unsafe extern "system" fn(
    this: *mut c_void,
    data: *mut *mut u8,
    frames: *mut u32,
    flags: *mut u32,
    position: *mut u64,
    stamp: *mut u64,
) -> i32;

/// What our function in the table needs.
struct Hook {
    check: &'static Check,
    real: GetBuffer,
    channels: usize,
}

static HOOK: OnceLock<Hook> = OnceLock::new();
/// The stream of Mumble's microphone: the first one that takes a packet.
static STREAM: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// What Mumble gets instead of a packet. Only the thread of `STREAM` touches it.
static mut PACKET: [f32; FRAME * CHANNELS] = [0.0; FRAME * CHANNELS];

const FAILED: i32 = 0x8000_4005_u32 as i32; // E_FAIL: Mumble closes the stream

/// Takes the place of `IAudioCaptureClient::GetBuffer`.
unsafe extern "system" fn get_buffer(
    this: *mut c_void,
    data: *mut *mut u8,
    frames: *mut u32,
    flags: *mut u32,
    position: *mut u64,
    stamp: *mut u64,
) -> i32 {
    let Some(hook) = HOOK.get() else {
        return FAILED;
    };
    let mut own = 0;
    let stamp = if stamp.is_null() { &mut own } else { stamp };
    // SAFETY: the arguments of the caller go to the function that it wanted to call.
    let result = unsafe { (hook.real)(this, data, frames, flags, position, stamp) };
    if result != 0 {
        return result; // an error, or no packet
    }
    let taken = ticks();
    let mine = STREAM.compare_exchange(null_mut(), this, Ordering::AcqRel, Ordering::Acquire);
    // SAFETY: after a success all of these are valid.
    let count = unsafe { *frames } as usize * hook.channels;
    if mine.is_err_and(|stream| stream != this) || count > FRAME * CHANNELS {
        // Nobody else should take packets here. Whatever it is, it does not get the microphone.
        hook.check.refuse();
        // SAFETY: the caller gave a valid place, and must not find the real sound there.
        unsafe { *data = null_mut() };
        return FAILED;
    }
    // SAFETY: only this stream comes here, and a stream has one packet at a time.
    unsafe {
        let packet = std::slice::from_raw_parts_mut((&raw mut PACKET).cast::<f32>(), count);
        hook.check
            .packet(packet, hook.channels, *stamp as i64, taken);
        *data = packet.as_mut_ptr().cast();
    }
    0
}

#[link(name = "kernel32")]
extern "system" {
    fn VirtualProtect(start: *const c_void, bytes: usize, new: u32, old: *mut u32) -> i32;
    fn GetModuleHandleExW(flags: u32, address: *const c_void, module: *mut *mut c_void) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *const c_void, kind: u32) -> i32;
    fn CoCreateInstance(
        class: *const Guid,
        outer: *const c_void,
        context: u32,
        interface: *const Guid,
        object: *mut *mut c_void,
    ) -> i32;
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const ENUMERATOR_CLASS: Guid = Guid(
    0xBCDE0395,
    0xE52F,
    0x467C,
    [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
);
const ENUMERATOR: Guid = Guid(
    0xA95664D2,
    0x9614,
    0x4F35,
    [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
);
const AUDIO_CLIENT: Guid = Guid(
    0x1CB9AD4C,
    0xDBFA,
    0x4C32,
    [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2],
);
const CAPTURE_CLIENT: Guid = Guid(
    0xC8ADBD64,
    0xE71E,
    0x48A0,
    [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17],
);

/// Function number `index` of a COM object.
///
/// # Safety
/// `object` must be a live COM object, and `F` the type of that function.
unsafe fn method<F: Copy>(object: *mut c_void, index: usize) -> F {
    const { assert!(size_of::<F>() == size_of::<usize>()) };
    // SAFETY: a COM object starts with a pointer to its table of functions.
    unsafe { *(*object.cast::<*const usize>()).add(index).cast::<F>() }
}

/// Puts our function in the table of this capture client, and so in that of all others of its class.
///
/// # Safety
/// `client` must be a live `IAudioCaptureClient` for packets of 32-bit float samples.
unsafe fn watch(check: &'static Check, client: *mut c_void, channels: usize) -> Result<(), i32> {
    const GET_BUFFER: usize = 3;
    const READ_AND_WRITE: u32 = 0x04;
    const STAY_LOADED_BY_ADDRESS: u32 = 1 | 4;
    if !(1..=CHANNELS).contains(&channels) {
        return Err(FAILED);
    }
    // SAFETY: the caller promises the object. The table stays, because its library stays loaded. A test has a
    // table outside of any library, and then that call fails without harm.
    unsafe {
        let place = (*client.cast::<*mut usize>()).add(GET_BUFFER);
        let mut library = null_mut();
        GetModuleHandleExW(STAY_LOADED_BY_ADDRESS, place.cast(), &mut library);
        let real = transmute::<usize, GetBuffer>(*place);
        let hook = Hook {
            check,
            real,
            channels,
        };
        HOOK.set(hook).map_err(|_| FAILED)?;
        let (bytes, mut before) = (size_of::<usize>(), 0);
        if VirtualProtect(place.cast(), bytes, READ_AND_WRITE, &mut before) == 0 {
            return Err(FAILED);
        }
        (*place.cast::<AtomicU64>())
            .store(get_buffer as GetBuffer as usize as u64, Ordering::SeqCst);
        VirtualProtect(place.cast(), bytes, before, &mut before);
    }
    Ok(())
}

/// Makes a capture client for the microphone, as Mumble does but without starting it, and watches its class.
/// An error is the step and its result.
///
/// # Safety
/// `device` must end with a zero.
unsafe fn watch_device(check: &'static Check, device: &[u16]) -> Result<(), (u64, i32)> {
    const ALL: u32 = 0x17;
    const SHARED: i32 = 0;
    const WITH_EVENTS: u32 = 0x0004_0000;
    type GetDevice = unsafe extern "system" fn(*mut c_void, *const u16, *mut *mut c_void) -> i32;
    type Activate = unsafe extern "system" fn(
        *mut c_void,
        *const Guid,
        u32,
        *const c_void,
        *mut *mut c_void,
    ) -> i32;
    type GetMixFormat = unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32;
    type Initialize = unsafe extern "system" fn(
        *mut c_void,
        i32,
        u32,
        i64,
        i64,
        *const u16,
        *const c_void,
    ) -> i32;
    type GetService = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32;
    let step = |number: u64, result: i32| match result {
        0.. => Ok(()),
        _ => Err((number, result)),
    };
    let (mut enumerator, mut endpoint, mut audio, mut capture) =
        (null_mut(), null_mut(), null_mut(), null_mut());
    let mut format = null_mut();
    // SAFETY: each object is only used after the call that made it succeeded, and the numbers are those of the
    // functions in mmdeviceapi.h and audioclient.h. They are never released: the process is short, and this
    // stream never starts.
    unsafe {
        // Mumble has done this for its main thread already. Then it fails, and that is fine.
        CoInitializeEx(null(), 0);
        let created =
            CoCreateInstance(&ENUMERATOR_CLASS, null(), ALL, &ENUMERATOR, &mut enumerator);
        step(2, created)?;
        let get_device: GetDevice = method(enumerator, 5);
        step(3, get_device(enumerator, device.as_ptr(), &mut endpoint))?;
        let activate: Activate = method(endpoint, 3);
        step(
            4,
            activate(endpoint, &AUDIO_CLIENT, ALL, null(), &mut audio),
        )?;
        let mix_format: GetMixFormat = method(audio, 8);
        step(5, mix_format(audio, &mut format))?;
        let initialize: Initialize = method(audio, 3);
        step(
            6,
            initialize(audio, SHARED, WITH_EVENTS, 0, 0, format, null()),
        )?;
        let service: GetService = method(audio, 14);
        step(7, service(audio, &CAPTURE_CLIENT, &mut capture))?;
        let channels = usize::from(*format.add(1));
        watch(check, capture, channels).map_err(|error| (8, error))
    }
}

static CHECK: OnceLock<Check> = OnceLock::new();

pub fn active() -> Option<&'static Check> {
    CHECK.get()
}

/// Starts the check with the block that the harness made. `device` is the id of the microphone.
pub fn start(check: Check, device: Option<String>) {
    let check = CHECK.get_or_init(|| check);
    let Some(device) = device else {
        return; // a test calls `m1win_watch`
    };
    let device: Vec<u16> = device.encode_utf16().chain([0]).collect();
    // SAFETY: it ends with a zero.
    let (state, error) = match unsafe { watch_device(check, &device) } {
        Ok(()) => (1, 0),
        Err(failed) => failed,
    };
    let header = check.header();
    let error = u64::from(error as u32);
    header.error.store(error, Ordering::Relaxed);
    header.state.store(state, Ordering::Release);
}

/// For tests without an audio device: watches this object instead of one from Windows.
///
/// # Safety
/// `client` must be a live `IAudioCaptureClient`, or look like one.
#[no_mangle]
pub unsafe extern "C" fn m1win_watch(client: *mut c_void, channels: u16) -> bool {
    let Some(check) = CHECK.get() else {
        return false;
    };
    // SAFETY: the caller promises it.
    let watched = unsafe { watch(check, client, usize::from(channels)) }.is_ok();
    let state = u64::from(watched);
    check.header().state.store(state, Ordering::Release);
    watched
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPACITY: usize = 40;
    const PACKETS: usize = 20;

    /// Noise that is the same each time. Every packet is different.
    fn noise(seed: u32, count: usize) -> Vec<i16> {
        let mut state = seed;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 20) as i16 - 2048
        };
        (0..count).map(|_| next()).collect()
    }

    /// A block as the harness makes it.
    fn block(magic: u64, samples: u64) -> Vec<u64> {
        let notes = (size_of::<PacketNote>() + size_of::<FrameNote>()) * CAPACITY;
        let bytes = size_of::<Header>() + notes + 2 * FRAME * PACKETS;
        let mut block = vec![0u64; bytes.div_ceil(8)];
        block[..3].copy_from_slice(&[magic, CAPACITY as u64, samples]);
        let signal = noise(7, FRAME * PACKETS);
        // SAFETY: it ends where the block ends.
        unsafe {
            let start = block.as_mut_ptr().cast::<u8>();
            let start = start.add(size_of::<Header>() + notes).cast::<i16>();
            start.copy_from_nonoverlapping(signal.as_ptr(), signal.len());
        }
        block
    }

    fn check(block: &[u64]) -> Option<Check> {
        // SAFETY: made by `block`, which outlives the result in every test.
        unsafe { Check::at(block.as_ptr().cast()) }
    }

    fn found(check: &Check, frame: usize) -> (u64, u32, f32, f32) {
        // SAFETY: below the capacity.
        let note = unsafe { &*check.frames.add(frame) };
        let number = |value: &AtomicU32| f32::from_bits(value.load(Ordering::Relaxed));
        (
            note.packets.load(Ordering::Relaxed),
            note.older.load(Ordering::Relaxed),
            number(&note.best),
            number(&note.second),
        )
    }

    #[test]
    fn every_shift_is_found_by_the_sound() {
        let block = block(MAGIC, (FRAME * PACKETS) as u64);
        let check = check(&block).unwrap();
        let mut heard = Vec::new();
        for packet in 0..30 {
            let mut out = [0.0; 2 * FRAME];
            check.packet(&mut out, 2, 1_000 + packet, 2_000 + packet);
            assert_eq!(out[0], out[1]);
            // Weaker, and with some noise.
            let mixed = out.chunks(2).zip(noise(99 + packet as u32, FRAME));
            let mixed = mixed.map(|(sound, noise)| (sound[0] * 9000.0) as i16 + noise / 20);
            heard.push(mixed.collect::<Vec<_>>());
        }
        for older in 0..OLDER {
            let frame = check.header().frames.load(Ordering::Relaxed) as usize;
            check.frame(&heard[29 - older], 5);
            let (packets, seen, best, second) = found(&check, frame);
            assert_eq!((packets, seen), (30, older as u32));
            assert!(best > 0.9 && second < 0.3, "{best} {second}");
        }
        assert_eq!(check.header().refused.load(Ordering::Relaxed), 0);
        // SAFETY: below the capacity.
        let note = unsafe { &*check.packets.add(29) };
        assert_eq!(note.stamp.load(Ordering::Relaxed), 1_029);
        assert_eq!(note.taken.load(Ordering::Relaxed), 2_029);
    }

    #[test]
    fn a_frame_with_something_else_is_like_nothing() {
        let block = block(MAGIC, (FRAME * PACKETS) as u64);
        let check = check(&block).unwrap();
        for _ in 0..OLDER {
            check.packet(&mut [0.0; FRAME], 1, 0, 0);
        }
        for pcm in [noise(3, FRAME), vec![0; FRAME]] {
            check.frame(&pcm, 5);
        }
        assert!(found(&check, 0).2 < 0.3 && found(&check, 1).2 == 0.0);
    }

    #[test]
    fn what_does_not_fit_is_refused() {
        let good = (FRAME * PACKETS) as u64;
        for (magic, samples) in [
            (MAGIC + 1, good),
            (MAGIC, 0),
            (MAGIC, good + 1),
            (MAGIC, 480),
        ] {
            assert!(check(&block(magic, samples)).is_none());
        }
        let block = block(MAGIC, good);
        let check = check(&block).unwrap();
        check.frame(&[1; FRAME], 5); // before there were packets
        let mut short = [1.0; FRAME - 1];
        check.packet(&mut short, 1, 0, 0);
        assert_eq!(short, [0.0; FRAME - 1]);
        for _ in 0..=CAPACITY {
            check.packet(&mut [0.0; FRAME], 1, 0, 0);
        }
        assert_eq!(check.header().refused.load(Ordering::Relaxed), 3);
        let packets = check.header().packets.load(Ordering::Relaxed);
        assert_eq!(packets, CAPACITY as u64);
    }
}
