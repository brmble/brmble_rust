//! Mumble plugin that replaces the microphone sound by a known test signal and logs when.
//!
//! It uses only Mumble's official plugin interface (`plugins/MumblePlugin.h`, API 1.0). Mumble calls
//! `mumble_onAudioInput` for every frame of 10 ms, after its own processing and right before the encoder.
//! Without both environment variables, or for any other audio format, it changes nothing.
//!
//! - `M1WIN_SIGNAL`: file with mono 16-bit samples at 48 kHz; frame `n` gets the samples from `480 * n`.
//! - `M1WIN_LOG`: file that gets one 64-bit performance counter value per frame.

use std::ffi::c_void;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

const FRAME: usize = 480;
const RATE: u32 = 48_000;
const MOST_FRAMES: usize = 100 * 60 * 10;

static SIGNAL: OnceLock<Vec<i16>> = OnceLock::new();
static TIMES: [AtomicI64; MOST_FRAMES] = [const { AtomicI64::new(0) }; MOST_FRAMES];
static COUNT: AtomicUsize = AtomicUsize::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static WRITER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

#[link(name = "kernel32")]
extern "system" {
    fn QueryPerformanceCounter(count: *mut i64) -> i32;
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

fn prepare() -> Option<()> {
    let bytes = std::fs::read(std::env::var_os("M1WIN_SIGNAL")?).ok()?;
    let mut log = std::fs::File::create(std::env::var_os("M1WIN_LOG")?).ok()?;
    let samples: Vec<i16> = bytes
        .as_chunks()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect();
    if samples.is_empty() || !samples.len().is_multiple_of(FRAME) {
        return None;
    }
    // The audio thread only stores numbers; this thread writes them.
    let writer = std::thread::spawn(move || {
        let mut written = 0;
        loop {
            let last = STOP.load(Ordering::Acquire);
            let count = COUNT.load(Ordering::Acquire);
            for time in &TIMES[written..count] {
                if log
                    .write_all(&time.load(Ordering::Relaxed).to_le_bytes())
                    .is_err()
                {
                    return;
                }
            }
            written = count;
            if last {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    *WRITER.lock().ok()? = Some(writer);
    SIGNAL.set(samples).ok()
}

#[no_mangle]
pub extern "C" fn mumble_init(_id: u32) -> i32 {
    match prepare() {
        Some(()) => 0,
        None => -1,
    }
}

#[no_mangle]
pub extern "C" fn mumble_shutdown() {
    STOP.store(true, Ordering::Release);
    if let Some(writer) = WRITER.lock().ok().and_then(|mut writer| writer.take()) {
        let _ = writer.join();
    }
}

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
    let mut now = 0;
    // SAFETY: `now` is a valid place for the result.
    unsafe { QueryPerformanceCounter(&mut now) };
    let frame = COUNT.load(Ordering::Relaxed);
    let Some(signal) = SIGNAL.get() else {
        return false;
    };
    if pcm.is_null()
        || samples as usize * channels as usize != FRAME
        || rate != RATE
        || frame >= MOST_FRAMES
    {
        return false;
    }
    let first = frame * FRAME % signal.len();
    // SAFETY: Mumble owns `pcm` with FRAME samples, checked above; the signal is a multiple of FRAME long.
    unsafe { std::ptr::copy_nonoverlapping(signal[first..].as_ptr(), pcm, FRAME) };
    TIMES[frame].store(now, Ordering::Relaxed);
    COUNT.store(frame + 1, Ordering::Release);
    true
}
