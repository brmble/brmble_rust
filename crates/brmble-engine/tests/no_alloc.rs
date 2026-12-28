//! After construction, encoding, decoding, capture and playout never allocate.
//!
//! The global allocator counts what Rust does on every platform. Allocations by libopus itself do
//! not pass through it. On Linux this file therefore also replaces `malloc` and its family for the
//! whole program; the C code is the same on every platform.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Duration;

use brmble_engine::capture::{Capture, CaptureConfig, Format, Input, Transmit};
use brmble_engine::codec::copies::Copier;
use brmble_engine::codec::{
    Application, Concealment, Decoder, Encoder, EncoderConfig, FRAME_SAMPLES, MAX_PACKET_BYTES,
    MAX_PACKET_SAMPLES, Packet,
};
use brmble_engine::output::output_queue;
use brmble_engine::playout::{Budget, ConcealConfig, Level, Playout, PlayoutConfig, Received};

mod common;

use common::{DURATIONS, encode, speech};

thread_local! {
    /// Calls to an allocator on this thread. Its type needs no allocation and no destructor.
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    CALLS.with(|calls| calls.set(calls.get() + 1));
}

/// Calls to an allocator during `work`.
fn calls(work: impl FnOnce()) -> usize {
    let before = CALLS.with(Cell::get);
    work();
    CALLS.with(Cell::get) - before
}

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: every call goes to `System` unchanged; the counter does not touch the memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        // SAFETY: `pointer` came from `System.alloc` with this layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

/// The program's own definitions win from those in the C library, also for the C code in it.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod c {
    use std::ffi::c_void;

    unsafe extern "C" {
        fn __libc_malloc(size: usize) -> *mut c_void;
        fn __libc_calloc(number: usize, size: usize) -> *mut c_void;
        fn __libc_realloc(pointer: *mut c_void, size: usize) -> *mut c_void;
        fn __libc_free(pointer: *mut c_void);
    }

    // SAFETY (all four): same name, arguments and behaviour as in the C library, which does the
    // work; the counter does not touch the memory.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
        super::count();
        // SAFETY: any size is allowed.
        unsafe { __libc_malloc(size) }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn calloc(number: usize, size: usize) -> *mut c_void {
        super::count();
        // SAFETY: any size is allowed.
        unsafe { __libc_calloc(number, size) }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn realloc(pointer: *mut c_void, size: usize) -> *mut c_void {
        super::count();
        // SAFETY: the caller passes a pointer from this family, all of which forward to glibc.
        unsafe { __libc_realloc(pointer, size) }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn free(pointer: *mut c_void) {
        super::count();
        // SAFETY: as in `realloc`.
        unsafe { __libc_free(pointer) }
    }
}

#[test]
fn codec_does_not_allocate() {
    // The counters work, for Rust and where possible for libopus.
    assert!(calls(|| drop(std::hint::black_box(Box::new(1)))) >= 2);
    let mut decoder = None;
    let construction = calls(|| decoder = Some(Decoder::new().unwrap()));
    if cfg!(all(target_os = "linux", target_env = "gnu")) {
        assert!(construction > 0, "allocations by libopus are not counted");
    }
    let mut decoder = decoder.unwrap();

    let pcm = speech(1.0);
    let base = EncoderConfig::mumble(40_000);
    let mut encoder = Encoder::new(base).unwrap();
    let configs = [
        EncoderConfig::mumble(16_000),
        base,
        EncoderConfig::mumble(72_000),
        EncoderConfig {
            application: Application::Voip,
            vbr: true,
            complexity: 10,
            fec: true,
            expected_loss: 20,
            ..EncoderConfig::new(64_000)
        },
    ];
    let mut buffer = [0; MAX_PACKET_BYTES];
    let mut out = [0.0; MAX_PACKET_SAMPLES];
    let mut restored = 0;
    let in_use = calls(|| {
        for config in configs {
            for frames in DURATIONS {
                encoder.configure(config).unwrap();
                for (i, frame) in pcm.chunks_exact(frames * FRAME_SAMPLES).enumerate() {
                    let packet = encoder.encode(frame, &mut buffer).unwrap();
                    let packet = Packet::parse(packet).unwrap();
                    // Gaps of five packets, with every way to fill them.
                    let gap = &mut out[..frame.len()];
                    match i % 10 {
                        5 | 6 => decoder.conceal(Concealment::Plain, gap).unwrap(),
                        7 | 8 => decoder.conceal(Concealment::Deep, gap).unwrap(),
                        9 if decoder.fec_samples(&packet) > 0 => {
                            restored += decoder.decode_fec(&packet, &mut out).unwrap();
                        }
                        _ => {
                            decoder.decode(&packet, &mut out).unwrap();
                        }
                    }
                }
                encoder.reset().unwrap();
                decoder.reset().unwrap();
            }
        }
        // Errors do not allocate either.
        assert!(Packet::parse(&[]).is_err());
        assert!(encoder.encode(&pcm[..1], &mut buffer).is_err());
        assert!(decoder.conceal(Concealment::Deep, &mut out[..1]).is_err());
    });
    assert!(restored > 0);
    assert_eq!(in_use, 0);
}

/// The whole way from the microphone to packets, with everything that can happen on it. The thread that does
/// it did nothing before: memory that belongs to a thread would be made here.
#[test]
fn capture_does_not_allocate() {
    // Words with silence between them, long enough for the numbers to start again.
    let mut sound = speech(1.0);
    sound.resize(3 * 48_000, 0.0);
    sound.extend(speech(1.0));
    sound.resize(10 * 48_000, 0.0);
    sound.extend(speech(2.0));

    for (noise_suppression, automatic_volume) in [(false, false), (true, false), (true, true)] {
        let config = CaptureConfig {
            noise_suppression,
            automatic_volume,
            ..CaptureConfig::default()
        };
        let (capture, sound) = (Capture::new(config).unwrap(), sound.clone());
        let work = move || use_capture(capture, &sound);
        std::thread::spawn(work).join().unwrap();
    }
}

fn use_capture(mut capture: Capture, sound: &[f32]) {
    let starts_on = capture.config().noise_suppression;
    let starts_with_volume = capture.config().automatic_volume;
    let (mut packets, mut ends) = (0, 0);
    let in_use = calls(|| {
        for (part, transmit) in [
            Transmit::VoiceActivation,
            Transmit::PushToTalk,
            Transmit::Continuous,
        ]
        .into_iter()
        .enumerate()
        {
            let begin = Duration::from_secs(20 * part as u64);
            capture.set_transmit(transmit, begin, &mut |_| ());
            for (n, block) in sound.chunks(336).enumerate() {
                let now = begin + Duration::from_millis(n as u64 * 7);
                let send = &mut |packet: brmble_engine::capture::Outgoing<'_>| {
                    packets += 1;
                    ends += usize::from(packet.last);
                };
                match n % 200 {
                    20 => capture.press(now),
                    150 => capture.release(now, send),
                    160 => capture.mute(send),
                    170 => capture.unmute(now),
                    // Most of the time as it was, and also changed while something is sent.
                    60 | 180 => capture.set_noise_suppression(!starts_on),
                    70 | 190 => capture.set_noise_suppression(starts_on),
                    65 | 185 => capture.set_automatic_volume(!starts_with_volume),
                    75 | 195 => capture.set_automatic_volume(starts_with_volume),
                    _ => {}
                }
                capture.set_format(Format {
                    bitrate: 30_000 + n as u32 * 40,
                    frames_per_packet: 1 + n as u32 / 300,
                    copies: n % 50 < 25,
                });
                let input = Input {
                    samples: block,
                    time: now,
                    arrived: now + Duration::from_millis(12),
                    lost: [0, 0, 100, 0, 2000, 0, 9000][n % 77 % 7] * u64::from(n % 77 < 7),
                    first: n == 0,
                };
                capture.push(&input, send);
                capture.all_left_but(n as u64 % 5);
            }
        }
    });
    let counters = capture.counters();
    assert!(packets > 500 && ends > 10, "{counters:?}");
    assert!(counters.caught_up > 0 && counters.failed == 0);
    assert_eq!(in_use, 0);
}

/// Noise suppression is switched while the microphone stays open, so the utterance is broken off.
#[test]
fn breaking_off_an_utterance_does_not_allocate() {
    let sound = speech(8.0);
    for transmit in [Transmit::VoiceActivation, Transmit::Continuous] {
        let mut config = CaptureConfig {
            transmit,
            ..CaptureConfig::default()
        };
        config.voice.hold = Duration::from_secs(10);
        let mut capture = Capture::new(config).unwrap();
        let mut ends = 0;
        let in_use = calls(|| {
            for (n, block) in sound.chunks(480).enumerate() {
                if n % 300 == 50 {
                    capture.set_noise_suppression(n % 600 == 50);
                }
                let input = Input {
                    samples: block,
                    time: Duration::from_millis(n as u64 * 10),
                    arrived: Duration::from_millis(n as u64 * 10 + 10),
                    lost: 0,
                    first: n == 0,
                };
                capture.push(&input, &mut |packet| ends += usize::from(packet.last));
            }
        });
        assert_eq!((in_use, ends), (0, 2), "{transmit:?}");
    }
}

/// The whole way from a packet to the device, with everything that can go wrong with packets.
#[test]
fn playout_does_not_allocate() {
    let pcm = speech(3.0);
    let config = EncoderConfig {
        application: Application::Voip,
        fec: true,
        expected_loss: 20,
        ..EncoderConfig::new(32_000)
    };
    let packets = encode(config, &pcm, FRAME_SAMPLES);
    let mut copier = Copier::default();
    let mut room = [0; MAX_PACKET_BYTES];
    let with_copies: Vec<Vec<u8>> = (0..)
        .zip(&packets)
        .map(|(n, opus)| {
            let sent = copier.attach(n, opus, &mut room).unwrap_or(opus).to_vec();
            copier.keep(n, opus);
            sent
        })
        .collect();

    let mut playout = Playout::new(PlayoutConfig {
        talkers: 8,
        conceal: ConcealConfig {
            deep: true,
            ..ConcealConfig::default()
        },
        ..PlayoutConfig::default()
    })
    .unwrap();
    let (mut writer, mut reader) = output_queue(4096);
    let mut out = [0.0; 1024];
    let in_use = calls(|| {
        for (n, both) in packets.iter().zip(&with_copies).enumerate() {
            let n = n as u64;
            let now = Duration::from_millis(n * 10);
            for talker in 0..12u32 {
                // Single losses for the copies, longer gaps, and packets that come far too late.
                let sequence = match n {
                    _ if n % 9 == u64::from(talker) % 9 => continue,
                    100..108 => continue,
                    150..170 => n - 15,
                    200.. => n + 1_000_000,
                    _ => n,
                };
                playout.insert(&Received {
                    talker,
                    sequence,
                    last: n % 40 == 39,
                    opus: if talker % 2 == 0 { both.0 } else { both.1 },
                    arrival: now,
                });
            }
            let garbage = Received {
                talker: 1,
                sequence: u64::MAX - n,
                last: false,
                opus: &[n as u8; 30],
                arrival: now,
            };
            playout.insert(&garbage);
            let volume = n as f32 / 100.0;
            let muted = n.is_multiple_of(7);
            playout.set_level(2, Level { volume, muted }).unwrap();
            playout.set_deafened(n.is_multiple_of(50));
            if n.is_multiple_of(90) {
                playout.remove(3);
            }
            let budget = Budget {
                starts: 2,
                frames: 5,
            };
            playout.fill(&mut writer, 960, now, budget);
            reader.read(&mut out[..1 + (n as usize * 37) % 960]);
        }
        playout.clear();
        playout.render(&mut out, Duration::from_secs(9), Budget::NONE);
    });
    let counters = playout.counters();
    assert!(counters.from_fec > 0 && counters.deep > 0 && counters.plain > 0);
    assert!(counters.late > 0 && counters.strays > 0 && counters.no_room > 0);
    assert!(counters.copies > 0, "{counters:?}");
    assert!(counters.stretched > 0, "{counters:?}");
    assert_eq!(in_use, 0);
}
