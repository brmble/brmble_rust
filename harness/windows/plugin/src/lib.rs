//! Mumble plugin that replaces the microphone sound by a known test signal and notes when.
//!
//! It uses only Mumble's official plugin interface (`plugins/MumblePlugin.h`, API 1.0). Mumble calls
//! `mumble_onAudioInput` for every frame of 10 ms, after its own processing and right before the encoder.
//!
//! **It fails closed.** Every frame first becomes silence. The test signal only follows when everything is
//! right, and otherwise the frame counts as refused. The plugin also loads without a harness: if it did not,
//! Mumble would send the real sound.
//!
//! The harness creates a block of shared memory and passes its name in `M1WIN_SHARED`. Nothing is written to
//! disk. Layout, little-endian: [`Header`], `capacity` times (i64, performance counter), `capacity` levels
//! (f32, mean square of the frame before it was replaced), `signal_samples` samples (i16, mono, 48 kHz).
//!
//! With `M1WIN_CHECK` instead it does the packet check, see [`check`].
//!
//! In every client it is also the last step before the loudspeaker: no sample goes beyond `M1WIN_LOUDEST`, where
//! full scale is 1. Without that variable the client plays nothing at all.

mod check;

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;

pub const FRAME: usize = 480;
pub const RATE: u32 = 48_000;
const MAGIC: u64 = u64::from_le_bytes(*b"M1WIN-02");
const MOST: u64 = 1 << 28; // of anything in the header; keeps the sizes below far from overflow

#[repr(C)]
struct Header {
    magic: u64,
    capacity: u64,
    signal_samples: u64,
    ready: AtomicU64,
    count: AtomicU64,
    refused: AtomicU64,
    /// Those of `refused` that the client itself lost before we could have them.
    lost: AtomicU64,
    reserved: u64,
}

/// The shared memory of the harness. It stays mapped until the process ends.
pub struct Link {
    header: *const Header,
    times: *const AtomicI64,
    levels: *const AtomicU32,
    signal: *const i16,
    capacity: usize,
    signal_samples: usize,
}

// SAFETY: the harness writes the plain fields and the signal before it starts Mumble, and never after that.
// Everything that changes later is atomic.
unsafe impl Send for Link {}
unsafe impl Sync for Link {}

static LINK: OnceLock<Link> = OnceLock::new();

/// The link that the harness made for this process, or nothing. It says that we are ready.
pub fn connect() -> Option<&'static Link> {
    let start = shared("M1WIN_SHARED", Link::asks)?;
    // SAFETY: `shared` mapped as much as its header asks for, until the process ends.
    let link = unsafe { Link::at(start) }?;
    let link = LINK.get_or_init(|| link);
    link.header().ready.store(1, Ordering::Release);
    Some(link)
}

impl Link {
    /// A link without a harness, for a test. Its memory is never freed.
    pub fn alone(signal: &[i16], capacity: u64) -> Option<&'static Self> {
        let bytes = Self::bytes(capacity, signal.len() as u64);
        let block = vec![0u64; bytes.div_ceil(8)].leak();
        block[..3].copy_from_slice(&[MAGIC, capacity, signal.len() as u64]);
        let start = block.as_mut_ptr().cast::<u8>();
        // SAFETY: the block is as large as the layout asks for, and leaked.
        unsafe {
            let samples = start.add(size_of::<Header>() + 12 * capacity as usize);
            samples
                .cast::<i16>()
                .copy_from_nonoverlapping(signal.as_ptr(), signal.len());
            Self::at(start).map(|link| &*Box::leak(Box::new(link)))
        }
    }

    /// Frames that became the signal, and frames that could only become silence.
    pub fn counts(&self) -> (u64, u64) {
        let header = self.header();
        (
            header.count.load(Ordering::Acquire),
            header.refused.load(Ordering::Acquire),
        )
    }

    /// The client lost sound of the microphone, so what follows has no known place.
    pub fn lose(&self) {
        self.header().lost.fetch_add(1, Ordering::Release);
        self.header().refused.fetch_add(1, Ordering::Release);
    }

    fn bytes(capacity: u64, signal_samples: u64) -> usize {
        size_of::<Header>() + 12 * capacity as usize + 2 * signal_samples as usize
    }

    /// The size that the header asks for, or nothing if that is absurd.
    ///
    /// # Safety
    /// `start` must point to a header.
    unsafe fn asks(start: *const u8) -> Option<usize> {
        // SAFETY: the caller promises it.
        let header = unsafe { &*start.cast::<Header>() };
        let (capacity, samples) = (header.capacity, header.signal_samples);
        (capacity <= MOST && samples <= MOST).then(|| Self::bytes(capacity, samples))
    }

    /// # Safety
    /// `start` must point to the layout above, valid for `bytes` of the header's sizes, for the lifetime of
    /// the result.
    unsafe fn at(start: *const u8) -> Option<Self> {
        let header = start.cast::<Header>();
        // SAFETY: the caller promises a valid header.
        let (magic, capacity, signal_samples) = unsafe {
            (
                (*header).magic,
                (*header).capacity,
                (*header).signal_samples,
            )
        };
        let whole = signal_samples.is_multiple_of(FRAME as u64);
        if magic != MAGIC || capacity == 0 || signal_samples == 0 || !whole {
            return None;
        }
        let capacity = capacity as usize;
        // SAFETY: all offsets are inside the block that the caller promises.
        unsafe {
            let times = start.add(size_of::<Header>());
            Some(Self {
                header,
                times: times.cast(),
                levels: times.add(8 * capacity).cast(),
                signal: times.add(12 * capacity).cast(),
                capacity,
                signal_samples: signal_samples as usize,
            })
        }
    }

    fn header(&self) -> &Header {
        // SAFETY: `at` checked it, and it stays mapped.
        unsafe { &*self.header }
    }
}

/// Replace the whole frame, whatever happens. Only a complete success puts the test signal in it.
pub fn replace(link: Option<&Link>, pcm: &mut [i16], channels: u16, rate: u32, now: i64) {
    let sum: i64 = pcm.iter().map(|&sample| i64::from(sample).pow(2)).sum();
    let level = sum as f32 / pcm.len().max(1) as f32;
    pcm.fill(0);
    let Some(link) = link else { return };
    let header = link.header();
    let frame = header.count.load(Ordering::Relaxed) as usize;
    if pcm.len() != FRAME || channels == 0 || rate != RATE || frame >= link.capacity {
        header.refused.fetch_add(1, Ordering::Release);
        return;
    }
    let first = frame * FRAME % link.signal_samples;
    // SAFETY: `frame` is below the capacity, and the signal is a multiple of FRAME long.
    unsafe {
        (*link.times.add(frame)).store(now, Ordering::Relaxed);
        (*link.levels.add(frame)).store(level.to_bits(), Ordering::Relaxed);
        std::ptr::copy_nonoverlapping(link.signal.add(first), pcm.as_mut_ptr(), FRAME);
    }
    header.count.store(frame as u64 + 1, Ordering::Release);
}

/// Keeps every sample within `loudest`. Says if anything had to change.
fn limit(sound: &mut [f32], loudest: f32) -> bool {
    let mut changed = false;
    for sample in sound {
        // Not `clamp`: it lets through what is no number.
        let fits = sample.abs() <= loudest;
        if !fits {
            *sample = if sample.is_nan() {
                0.0
            } else {
                loudest.copysign(*sample)
            };
            changed = true;
        }
    }
    changed
}

/// What `M1WIN_LOUDEST` says, or silence.
fn loudest() -> f32 {
    static LOUDEST: OnceLock<f32> = OnceLock::new();
    *LOUDEST.get_or_init(|| {
        let text = std::env::var("M1WIN_LOUDEST").unwrap_or_default();
        let loudest = text.parse().unwrap_or(0.0);
        if (0.0..=1.0).contains(&loudest) {
            loudest
        } else {
            0.0
        }
    })
}

#[link(name = "kernel32")]
extern "system" {
    fn QueryPerformanceCounter(count: *mut i64) -> i32;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn MapViewOfFile(
        mapping: *mut c_void,
        access: u32,
        high: u32,
        low: u32,
        bytes: usize,
    ) -> *mut c_void;
}

/// Now, on the performance counter.
pub fn ticks() -> i64 {
    let mut now = 0;
    // SAFETY: `now` is a valid place for the result.
    unsafe { QueryPerformanceCounter(&mut now) };
    now
}

/// The shared memory whose name is in this variable, mapped for as long as the process runs. `asks` gets a
/// pointer to its header, and says how large it has to be.
fn shared(variable: &str, asks: unsafe fn(*const u8) -> Option<usize>) -> Option<*const u8> {
    const READ_AND_WRITE: u32 = 0x0002 | 0x0004;
    let name = std::env::var(variable).ok()?;
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the name ends with a zero. The header is read only after a mapping of its size succeeded, and
    // Windows refuses to map more than the block holds, so the sizes in the header cannot lead outside it.
    unsafe {
        let mapping = OpenFileMappingW(READ_AND_WRITE, 0, name.as_ptr());
        if mapping.is_null() {
            return None;
        }
        let small = MapViewOfFile(mapping, READ_AND_WRITE, 0, 0, size_of::<Header>());
        if small.is_null() {
            return None;
        }
        let bytes = asks(small.cast_const().cast())?;
        let whole = MapViewOfFile(mapping, READ_AND_WRITE, 0, 0, bytes);
        (!whole.is_null()).then(|| whole.cast_const().cast())
    }
}

#[repr(C)]
pub struct Text {
    data: *const u8,
    size: usize,
    needs_releasing: bool,
}

#[repr(C)]
pub struct Version {
    major: i32,
    minor: i32,
    patch: i32,
}

/// Always succeeds. A plugin that fails here is not used, and then the real sound would go out.
#[no_mangle]
pub extern "C" fn mumble_init(_id: u32) -> i32 {
    loudest(); // not for the first time on the audio thread
    if let Some(start) = shared("M1WIN_CHECK", check::Check::bytes) {
        // SAFETY: `shared` mapped as much as its header asks for, until the process ends.
        if let Some(check) = unsafe { check::Check::at(start) } {
            check::start(check, std::env::var("M1WIN_DEVICE").ok());
        }
    } else {
        connect();
    }
    0
}

#[no_mangle]
pub extern "C" fn mumble_shutdown() {}

#[no_mangle]
pub extern "C" fn mumble_getName() -> Text {
    const NAME: &str = "m1win test signal";
    Text {
        data: NAME.as_ptr(),
        size: NAME.len(),
        needs_releasing: false,
    }
}

#[no_mangle]
pub extern "C" fn mumble_getAPIVersion() -> Version {
    Version {
        major: 1,
        minor: 0,
        patch: 0,
    }
}

#[no_mangle]
pub extern "C" fn mumble_registerAPIFunctions(_api: *mut c_void) {}

#[no_mangle]
pub extern "C" fn mumble_releaseResource(_pointer: *const c_void) {}

/// # Safety
/// Mumble passes `samples * channels` valid samples.
///
/// The sound is always mono. For a microphone with two channels Mumble 1.5 still says "240 samples, 2
/// channels" about its 480 mono samples (AudioInput.cpp:1094), so only the product is reliable.
#[no_mangle]
pub unsafe extern "C" fn mumble_onAudioInput(
    pcm: *mut i16,
    samples: u32,
    channels: u16,
    rate: u32,
    _speech: bool,
) -> bool {
    let now = ticks();
    if pcm.is_null() {
        return false;
    }
    let length = samples as usize * usize::from(channels);
    // SAFETY: Mumble owns this many samples and waits for us.
    let pcm = unsafe { std::slice::from_raw_parts_mut(pcm, length) };
    if let Some(check) = check::active() {
        check.frame(pcm, now);
    }
    // In a check there is no link, so this makes it silent.
    replace(LINK.get(), pcm, channels, rate, now);
    true
}

/// # Safety
/// Mumble passes `samples * channels` valid samples: the complete mix, right before it goes to the device.
#[no_mangle]
pub unsafe extern "C" fn mumble_onAudioOutputAboutToPlay(
    pcm: *mut f32,
    samples: u32,
    channels: u16,
    _rate: u32,
) -> bool {
    if pcm.is_null() {
        return false;
    }
    let length = samples as usize * usize::from(channels);
    // SAFETY: Mumble owns this many samples and waits for us.
    let sound = unsafe { std::slice::from_raw_parts_mut(pcm, length) };
    // Without a change Mumble goes on exactly as it does without us.
    limit(sound, loudest())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPACITY: u64 = 3;
    const SIGNAL: u64 = 2 * FRAME as u64;

    /// A block as the harness makes it, with the signal 1, 2, 3, ...
    fn block(magic: u64, signal_samples: u64) -> Vec<u64> {
        let mut block = vec![0u64; Link::bytes(CAPACITY, SIGNAL).div_ceil(8)];
        block[..3].copy_from_slice(&[magic, CAPACITY, signal_samples]);
        // SAFETY: inside the block, see `Link::at`.
        unsafe {
            let start = block.as_mut_ptr().cast::<u8>();
            let signal = start.add(size_of::<Header>() + 12 * CAPACITY as usize);
            for index in 0..SIGNAL as usize {
                signal.cast::<i16>().add(index).write(index as i16 + 1);
            }
        }
        block
    }

    fn link(block: &[u64]) -> Option<Link> {
        // SAFETY: made by `block`, which outlives the link in every test.
        unsafe { Link::at(block.as_ptr().cast()) }
    }

    fn numbers(link: &Link) -> (u64, u64) {
        let header = link.header();
        (
            header.count.load(Ordering::Relaxed),
            header.refused.load(Ordering::Relaxed),
        )
    }

    #[test]
    fn every_frame_becomes_the_next_part_of_the_signal() {
        let block = block(MAGIC, SIGNAL);
        let link = link(&block).unwrap();
        for (frame, first) in [(0, 1), (1, 481), (2, 1)] {
            let mut pcm = [100; FRAME];
            replace(Some(&link), &mut pcm, 2, RATE, 7000 + frame);
            assert_eq!((pcm[0], pcm[479]), (first, first + 479));
        }
        assert_eq!(numbers(&link), (3, 0));
        // SAFETY: both are below the capacity.
        let (time, level) = unsafe {
            (
                (*link.times.add(2)).load(Ordering::Relaxed),
                (*link.levels).load(Ordering::Relaxed),
            )
        };
        assert_eq!((time, f32::from_bits(level)), (7002, 10_000.0));
    }

    #[test]
    fn a_frame_that_cannot_be_replaced_becomes_silence() {
        let block = block(MAGIC, SIGNAL);
        let link = link(&block).unwrap();
        for (length, channels, rate) in [
            (480, 1, 44_100),
            (476, 7, RATE),
            (960, 2, RATE),
            (480, 0, RATE),
        ] {
            let mut pcm = vec![100; length];
            replace(Some(&link), &mut pcm, channels, rate, 1);
            assert!(pcm.iter().all(|&sample| sample == 0));
        }
        assert_eq!(numbers(&link), (0, 4));
        for _ in 0..CAPACITY {
            replace(Some(&link), &mut [100; FRAME], 1, RATE, 1);
        }
        let mut pcm = [100; FRAME];
        replace(Some(&link), &mut pcm, 1, RATE, 1); // the list of times is full
        assert_eq!(pcm, [0; FRAME]);
        assert_eq!(numbers(&link), (3, 5));
    }

    #[test]
    fn without_a_harness_there_is_only_silence() {
        let mut pcm = [100; FRAME];
        replace(None, &mut pcm, 1, RATE, 1);
        assert_eq!(pcm, [0; FRAME]);
        assert_eq!(mumble_init(1), 0); // a refusal would make Mumble send the real sound
        let mut pcm = [100; FRAME];
        // SAFETY: a frame of the size that is passed.
        assert!(unsafe { mumble_onAudioInput(pcm.as_mut_ptr(), 240, 2, RATE, true) });
        assert_eq!(pcm, [0; FRAME]);
    }

    #[test]
    fn what_the_client_lost_is_not_our_fault() {
        let block = block(MAGIC, SIGNAL);
        let link = link(&block).unwrap();
        replace(Some(&link), &mut [], 1, RATE, 1);
        link.lose();
        assert_eq!(numbers(&link), (0, 2));
        assert_eq!(link.header().lost.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn nothing_goes_beyond_the_limit() {
        let mut quiet = [0.2, -0.3, 0.0];
        assert!(!limit(&mut quiet, 0.3));
        assert_eq!(quiet, [0.2, -0.3, 0.0]);
        let mut loud = [0.31, -40.0, f32::NAN, f32::INFINITY, 0.1];
        assert!(limit(&mut loud, 0.3));
        assert_eq!(loud, [0.3, -0.3, 0.0, 0.3, 0.1]);
    }

    #[test]
    fn without_a_limit_a_client_plays_nothing() {
        let mut sound = [0.5, -0.5];
        // SAFETY: two samples, as passed.
        assert!(unsafe { mumble_onAudioOutputAboutToPlay(sound.as_mut_ptr(), 1, 2, RATE) });
        assert_eq!(sound, [0.0; 2]);
    }

    #[test]
    fn a_block_that_is_not_ours_is_refused() {
        assert!(link(&block(MAGIC + 1, SIGNAL)).is_none());
        assert!(link(&block(MAGIC, SIGNAL - 1)).is_none());
        assert!(link(&block(MAGIC, 0)).is_none());
    }
}
