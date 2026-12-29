//! Plays a short click for every line on the standard input, as soon as PulseAudio can. Only for the test rig:
//! `harness/mute/README.md` says what for.
//!
//! ```text
//! pulse-clicks SINK SOURCE
//! ```
//!
//! It also listens to `SOURCE`, which has the channels `front-left` and `aux0`. It writes `start` at the
//! first sound in the first one, and `heard` for every click that comes back in the second. So whoever
//! asked for a click knows the most that it can be late.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let [sink, source] = arguments.as_slice() else {
        eprintln!("usage: pulse-clicks SINK SOURCE");
        return ExitCode::FAILURE;
    };
    match linux::run(sink, source) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("pulse-clicks: {problem}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("pulse-clicks: only for Linux");
    ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::{CStr, CString, c_void};
    use std::io::{Write as _, stdin, stdout};
    use std::ptr::{null, null_mut};
    use std::slice;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::thread;

    use libpulse_sys::*;

    const RATE: u32 = 48_000;
    /// Half a millisecond, as long as the shortest block that PulseAudio makes.
    const BLOCK: u32 = RATE / 2000;
    const CLICK: [i16; 2 * BLOCK as usize] = [16_384; 2 * BLOCK as usize];
    /// Nothing else is in the channel of the clicks.
    const LOUD: u16 = 3277;

    /// The main loop, for the thread that reads the standard input.
    struct Bell(*mut pa_mainloop);

    // SAFETY: that thread only calls `pa_mainloop_wakeup`, which is made for that. The main loop is never
    // freed.
    unsafe impl Send for Bell {}

    impl Bell {
        fn ring(&self) {
            // SAFETY: the main loop is never freed.
            unsafe { pa_mainloop_wakeup(self.0) };
        }
    }

    #[derive(Default)]
    struct Asked {
        clicks: AtomicU64,
        over: AtomicBool,
    }

    fn why(context: *mut pa_context) -> String {
        // SAFETY: the context is never freed, and libpulse gives a text for every number.
        let text = unsafe { CStr::from_ptr(pa_strerror(pa_context_errno(context))) };
        text.to_string_lossy().into_owned()
    }

    pub fn run(sink: &str, source: &str) -> Result<(), String> {
        let text = |name: &str| CString::new(name).map_err(|_| "a name with a zero byte");
        let (sink, source) = (text(sink)?, text(source)?);
        // SAFETY: plain calls. Everything that they give stays until the program ends.
        let (mainloop, context) = unsafe {
            let mainloop = pa_mainloop_new();
            let api = pa_mainloop_get_api(mainloop);
            (mainloop, pa_context_new(api, c"clicks".as_ptr()))
        };
        let turn = || {
            // SAFETY: the main loop is never freed, and only this thread turns it.
            match unsafe { pa_mainloop_iterate(mainloop, 1, null_mut()) } {
                0.. => Ok(()),
                _ => Err(why(context)),
            }
        };
        // SAFETY: a null pointer stands for the usual server.
        unsafe { pa_context_connect(context, null(), PA_CONTEXT_NOAUTOSPAWN, null()) };
        // SAFETY: the context is never freed.
        while unsafe { pa_context_get_state(context) } != PA_CONTEXT_READY {
            // SAFETY: as above.
            if unsafe { pa_context_get_state(context) } == PA_CONTEXT_FAILED {
                return Err(why(context));
            }
            turn()?;
        }

        let play = stream(context, &[PA_CHANNEL_POSITION_MONO])?;
        // Without a `prebuf` it runs on without any sound, so a click never waits for a start.
        let wish = attributes(4 * BLOCK * 2, BLOCK * 2, 0, u32::MAX);
        // SAFETY: the name and the wish live during the call.
        unsafe {
            let flags = PA_STREAM_ADJUST_LATENCY;
            pa_stream_connect_playback(play, sink.as_ptr(), &wish, flags, null(), null_mut());
        }
        let hear = stream(
            context,
            &[PA_CHANNEL_POSITION_FRONT_LEFT, PA_CHANNEL_POSITION_AUX0],
        )?;
        let wish = attributes(u32::MAX, u32::MAX, u32::MAX, BLOCK * 4);
        // SAFETY: as above.
        unsafe {
            let flags = PA_STREAM_ADJUST_LATENCY | PA_STREAM_NO_REMIX_CHANNELS;
            pa_stream_connect_record(hear, source.as_ptr(), &wish, flags);
        }
        for stream in [play, hear] {
            // SAFETY: the stream is never freed.
            while unsafe { pa_stream_get_state(stream) } != PA_STREAM_READY {
                // SAFETY: as above.
                if unsafe { pa_stream_get_state(stream) } == PA_STREAM_FAILED {
                    return Err(why(context));
                }
                turn()?;
            }
        }

        let asked = Arc::new(Asked::default());
        let (theirs, bell) = (asked.clone(), Bell(mainloop));
        thread::spawn(move || {
            // The whole bell, and not only the pointer in it.
            let bell = bell;
            for _ in stdin().lines().map_while(Result::ok) {
                theirs.clicks.fetch_add(1, Ordering::Release);
                bell.ring();
            }
            theirs.over.store(true, Ordering::Release);
            bell.ring();
        });
        say("ready");
        let (mut played, mut started) = (0, false);
        // One after the other, with silence between them. The time that a click waits is a part of what
        // it can be late.
        let (mut waits, mut loud) = (false, false);
        while !asked.over.load(Ordering::Acquire) {
            turn()?;
            read(hear, |[speech, click]| {
                if speech != 0 && !started {
                    started = true;
                    say("start");
                }
                loud = click.unsigned_abs() > LOUD;
                if loud && waits {
                    waits = false;
                    say("heard");
                }
            });
            if !waits && !loud && played < asked.clicks.load(Ordering::Acquire) {
                (played, waits) = (played + 1, true);
                // SAFETY: libpulse copies the click. It comes at once: at the place that the server
                // reads next.
                let failed = unsafe {
                    let place = PA_SEEK_RELATIVE_ON_READ;
                    pa_stream_write(
                        play,
                        CLICK.as_ptr().cast(),
                        size_of_val(&CLICK),
                        None,
                        0,
                        place,
                    )
                };
                if failed != 0 {
                    return Err(why(context));
                }
            }
        }
        Ok(())
    }

    fn say(what: &str) {
        let mut out = stdout().lock();
        // Whoever does not read this any more does not need it.
        let _ = writeln!(out, "{what}").and_then(|()| out.flush());
    }

    fn attributes(tlength: u32, minreq: u32, prebuf: u32, fragsize: u32) -> pa_buffer_attr {
        pa_buffer_attr {
            maxlength: u32::MAX,
            tlength,
            prebuf,
            minreq,
            fragsize,
        }
    }

    fn stream(
        context: *mut pa_context,
        channels: &[pa_channel_position_t],
    ) -> Result<*mut pa_stream, String> {
        let count = channels.len() as u8;
        let format = pa_sample_spec {
            format: PA_SAMPLE_S16LE,
            rate: RATE,
            channels: count,
        };
        let mut map = pa_channel_map {
            channels: count,
            map: [PA_CHANNEL_POSITION_INVALID; PA_CHANNELS_MAX as usize],
        };
        map.map[..channels.len()].copy_from_slice(channels);
        // SAFETY: the description lives during the call.
        let stream = unsafe { pa_stream_new(context, c"clicks".as_ptr(), &format, &map) };
        (!stream.is_null())
            .then_some(stream)
            .ok_or_else(|| why(context))
    }

    /// Gives every frame that came in.
    fn read(stream: *mut pa_stream, mut each: impl FnMut([i16; 2])) {
        // SAFETY: the stream is never freed. The sound stays until `pa_stream_drop`, and it is made of
        // whole frames.
        unsafe {
            while pa_stream_readable_size(stream) as isize > 0 {
                let (mut data, mut bytes): (*const c_void, usize) = (null(), 0);
                if pa_stream_peek(stream, &mut data, &mut bytes) < 0 || bytes == 0 {
                    return;
                }
                if !data.is_null() {
                    for frame in slice::from_raw_parts(data.cast::<[i16; 2]>(), bytes / 4) {
                        each(*frame);
                    }
                }
                pa_stream_drop(stream);
            }
        }
    }
}
