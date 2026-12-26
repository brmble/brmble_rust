# Audio stack: Mumble reference, Rust choices, architecture

Research date: 2026-12-26. Companion document: [03-automated-audio-testing.md](03-automated-audio-testing.md).

How claims are marked:

- **[read]** read in the named source file or page.
- **[ran]** executed on this machine (Windows 11, or a Linux container under WSL2).
- **[inferred]** reasoning from the above, not measured.
- **[memory]** general knowledge, not re-checked. Verify before relying on it.

## Summary

- Default official Mumble measured **about 116 ms mouth-to-ear** on a perfect network in our container rig. With two settings changed (output delay 5 to 1, packets 20 to 10 ms, noise suppression off) it measured **about 56 ms**. [ran] Beating the default is easy. The honest target is the tuned client.
- Mumble uses no Opus FEC, no DRED, no deep PLC, no time stretching and no explicit drift compensation. That is where quality under loss and jitter can be won.
- Forward error correction only helps when **both** ends are Brmble. Against an official Mumble peer we can only improve our own receive side.
- Extra protection costs quality on a clean link at a fixed bitrate. It must be switched on by observed loss.
- Every recommended component except WASAPI built for Android. The pure Rust ones also type-check for iOS. [ran]

---

## Part A. How official Mumble does audio

### A.1 Version

The latest stable release is **v1.5.939** (2026-10-02 commit, released 2026-10-11). 1.6 is still alpha (`v1.6.0-alpha2`, 2026-10-25). [read: GitHub releases]

All `file:line` references are to tag `v1.5.939`, commit `dfbac8d3d9c967003e74b4ffc5610f7d45e8f666`, under `src/mumble/` unless stated. Base URL: <https://github.com/mumble-voip/mumble/tree/v1.5.939/src/mumble>. A diff against v1.6.870 showed no change in the WASAPI backend and no change in the jitter/PLC logic. I did not review its changes to `AudioInput.cpp` and `AudioOutput.cpp`. [read]

### A.2 Numbers and behaviour

| Topic | Value | Source |
|---|---|---|
| Internal rate, frame | 48 kHz, 10 ms frames (480 samples), mono capture, 16-bit integer processing | `AudioInput.h` (`iFrameSize`), `AudioInput.cpp` |
| Packet duration | `iFramesPerPacket = 2`, so 20 ms | `Settings.h:275` |
| Bitrate | `iQuality = 40000` | `Settings.h:256` |
| Opus application | RESTRICTED_LOWDELAY at 64 kb/s and above when low delay is allowed (default on); AUDIO from 32 kb/s; VOIP below. The default is therefore AUDIO | `AudioInput.cpp:227-235`, `Settings.h:262` |
| VBR | Off (CBR) | `AudioInput.cpp:238` |
| FEC, DTX, DRED, complexity, expected loss | Never set: a search of `mumble/` and `murmur/` finds none of these controls | grep |
| Encoder reset | At the start of each talk spurt | `AudioInput.cpp` (`bResetEncoder`) |
| Transmit mode | Voice activation, amplitude, thresholds 0.80/0.98, hold 20 frames (200 ms) | `Settings.h:219,260,273-274` |
| Noise suppression | Speex by default, -30 dB; RNN optional | `Settings.h:263-264` |
| AGC | Speex AGC **always on**, target 30000, maximum gain 20·log10(30000/1000) = 29.5 dB | `AudioInput.cpp:752-765`, `Settings.h:257` |
| Dereverb | Speex dereverb control always set | `AudioInput.cpp:755` |
| Echo cancellation | Speex, mixed channel, default on where the backend supports it. Tail is 480 × (10 + 2) = 120 ms. The microphone goes through a resynchroniser with nominal lag 2 frames | `Settings.h:336`, `AudioInput.cpp:773`, `AudioInput.h` |
| Resampler | Speex, quality 3, capture and playback | `AudioInput.cpp:507`, `AudioOutputSpeech.cpp:121` |
| Jitter buffer | Speex, step 10 ms, margin `iJitterBufferSize = 1` (10 ms) | `AudioOutputSpeech.cpp:133-135`, `Settings.h:261` |
| Decode | `decode_fec = 0`; missing packets call plain Opus PLC, 10 ms at a time | `AudioOutputSpeech.cpp:347,402` |
| End of speech | More than 10 consecutive misses ends the stream with a 10 ms sine fade | `AudioOutputSpeech.cpp:332-333` |
| Start of speech | Waits for the recent average packet count, up to 20 frames, then a 10 ms fade in | `AudioOutputSpeech.cpp:260-267` |
| Mixing | Float sum, then a **hard clip** to ±1. No limiter | `AudioOutput.cpp:780` |
| WASAPI capture | Shared, event driven, default buffer. `IAudioClient3` is not used | `WASAPI.cpp:499` |
| WASAPI render | Shared, event driven, buffer = (`iOutputDelay` + 1) × 10 ms = **60 ms**, refilled to full on every event. At `iOutputDelay = 1` it passes 0 and Windows picks the size | `WASAPI.cpp:906-907,1019,1095`, `Settings.h:285` |
| Exclusive mode | Optional, off by default, period at least 10 ms | `WASAPI.cpp:460,477,935,968` |
| Thread priority | MMCSS "Pro Audio" on both audio threads | `WASAPI.cpp:433,915` |
| QoS | qWAVE voice traffic type on Windows | `ServerHandler.cpp:894` |
| UDP format | Protobuf (`MumbleUDP.proto`) from protocol 1.5, legacy before that | `src/MumbleUDP.proto` |
| Maximum UDP packet | 1024 bytes | `src/MumbleProtocol.h:68` |
| Crypto | OCB2-AES128 with 4 bytes overhead. A packet up to 29 behind is accepted as late. A bit is flipped in vulnerable plaintext to block the XEX* attack | `src/crypto/CryptStateOCB2.cpp:162-204,295-330` |
| TCP fallback | If good packets are 0 in either direction, at the earliest 20 s after connecting, voice is tunnelled through TCP. Back to UDP when both exceed 3 | `ServerHandler.cpp:659-676` |
| Server bandwidth default | 558000 b/s | `src/murmur/Meta.cpp:90` |

**Speex jitter buffer.** It keeps the 40 latest arrival timings in three sub-windows and minimises delay plus a late-packet cost, in 10 ms steps. Growing means inserting PLC; shrinking means skipping audio. Mumble only lets it adapt when the signal is quiet, or when a packet is missing. [read: [speexdsp `jitter.c`](https://github.com/xiph/speexdsp/blob/master/libspeexdsp/jitter.c), `AudioOutputSpeech.cpp:389-393`]

### A.3 Latency

Measured, two unmodified Debian clients (1.5.857) and one server in one container, echo cancellation off. Method in document 03.

| Condition | Median | Range | Note |
|---|---|---|---|
| Defaults, 3 runs | 116.5, 116.5, 116.7 ms | 96-133 | [ran] |
| Noise suppression off | 116.5 ms | 106-119 | [ran] |
| Output delay 1, 10 ms packets, NS off | 56.5 ms | 56-67 | [ran] |
| 20 ms path, 5% random loss | 136.5 ms | 136-141 | [ran] Path delay added, nothing more |
| 60 ms path, normal jitter σ = 10 ms per hop | 206.5 ms | 197-211 | [ran] About 30 ms extra buffering |

Estimated budget for default Mumble on Windows, no network, 10 ms engine period. [inferred]

| Stage | ms |
|---|---|
| Capture period and driver | 10-15 |
| Packetisation | 20 |
| Opus look-ahead | 6.5 (measured in our codec test) |
| Jitter buffer | 10-20 |
| Render buffer | 60 |
| Engine and driver | 2-10 |
| **Total** | **about 110-130** |

With echo cancellation on, the resynchroniser can add up to about 20 ms more. [inferred] The Linux and Windows backends use the same (delay + 1) × 10 ms formula, but the Windows total has **not** been measured.

### A.4 Where Mumble can be beaten

| Weakness | Improvement | Evidence |
|---|---|---|
| 60 ms render buffer | Two periods, at a small engine period | [ran] 60 ms gap between default and tuned |
| Plain PLC only | Deep PLC on every receive stream, also from Mumble senders | [ran] PLCMOS +0.19 [0.14, 0.24] |
| No FEC | In-band FEC between Brmble clients | [ran] PLCMOS +0.43 at bursts up to 120 ms, +0.36 at 120-320 ms |
| Jitter steps of 10 ms by insertion or skipping | Time stretching | [inferred] |
| Default noise suppression | Less destructive, or off | [ran] ViSQOL 3.89 to 4.19 with it off. One clean speaker only, so an indication |
| No drift compensation | Controlled resampling or time stretching | [read]; effect not measured |
| Hard clip when several people talk | Look-ahead-free limiter | [read] |
| Resampler quality 3, 16-bit processing | Better resampler, float throughout | [read]; audibility not shown |
| Memory allocation and locks in the render callback | Lock-free, allocation-free callback | [read] Mumble's own TODO in `prepareSampleBuffer` |

Not a weakness: on a clean link Mumble's codec quality is simply libopus. We can match it, not beat it, at equal bitrate.

### A.5 Trial: loss strategies on real traces [ran]

libopus 1.6.1 from Rust, 40 clips per group, packet loss traces from Teams calls, paired per clip. The `Mumble-like` row uses Mumble's codec settings with plain PLC. It is **not** Mumble's own code and has no jitter. Differences are against that row, with 95% bootstrap intervals.

| Strategy | kb/s | PLCMOS diff, burst ≤120 ms (mean loss 11%) | PLCMOS diff, burst 120-320 ms (mean loss 28%) | ViSQOL diff, clean link |
|---|---|---|---|---|
| Mumble-like | 40 | 0 (3.49) | 0 (2.94) | 0 (4.25) |
| Deep PLC | 40 | +0.19 [0.14, 0.24] | +0.07 [0.00, 0.14] | -0.03 ± 0.05 |
| FEC + deep PLC | 40 | +0.43 [0.26, 0.61] | +0.36 [0.22, 0.51] | **-0.11 ± 0.09** |
| DRED | 40 | +0.24 [0.14, 0.35] | +0.12 [0.03, 0.21] | **-0.30 ± 0.08** |
| DRED | 64 | +0.31 [0.21, 0.43] | +0.19 [0.10, 0.28] | -0.14 ± 0.06 |
| DRED, 80 ms look-ahead | 64 | +0.42 [0.27, 0.58] | +0.65 [0.49, 0.82] | same as above |
| Mumble-like | 64 | -0.07 [-0.14, 0.00] | -0.42 [-0.56, -0.29] | **+0.25 ± 0.07** |

What this suggests:

1. Deep PLC is close to free. Turn it on always.
2. FEC gives most of the gain at normal buffer depth. DRED only pays off when the buffer is already deep.
3. On a clean link, spend bits on quality, not on protection. At 64 kb/s the encoder switches mode and long bursts sound worse, so "more bitrate" is not a fix for loss.
4. ViSQOL can score deep PLC and speech enhancement lower because the waveform changes. Do not judge those by ViSQOL alone.

Limits: English, 16 kHz material, one encoder complexity, one seed, 80 clips.

---

## Part B. Recommended Rust stack

Versions and dates were read from crates.io and GitHub on 2026-12-26. "Builds" columns are from my own container build, see B.3.

### B.1 Choices

| Component | Choice | Why | Runner-up |
|---|---|---|---|
| Windows audio | **`wasapi` 0.28.0** (MIT, 2026-11-28) | Exposes `IAudioClient3` periods, event mode, loopback and stream properties, and gives raw COM access. I built it and queried this PC | `windows` 0.101.0 directly. `cpal` 0.18.2 has no `IAudioClient3` in its source |
| Real-time priority | MMCSS "Pro Audio" through `windows` | Same class as Mumble | `audio_thread_priority` 0.38.0 (MPL-2.0) |
| Opus | **`opusic-sys` 0.7.9** (BSD-3-Clause, bundles libopus 1.6.1), features `dred`, `osce`, behind our own small safe wrapper | Current libopus, DRED bindings present, MSVC build in seconds. [ran] | `opus` 0.4.0, a safe wrapper on the same sys crate |
| Jitter buffer, PLC glue, time stretching | **`neteq` 1.0.4**, `default-features = false`, behind our own trait | Its README describes a line-by-line WebRTC NetEQ port, compared with the C++ tick by tick in CI. Its 408 unit tests pass here. [ran] | Our own buffer, if the harness shows NetEQ costs too much delay |
| Clock drift | NetEQ's time stretching first; measure; then an adaptive resampler if needed | NetEQ measures arrival in playout ticks, so drift is part of its model. [read: [NetEQ docs](https://webrtc.googlesource.com/src/+/refs/heads/main/modules/audio_coding/neteq/g3doc/index.md)] | `rubato` with a variable ratio |
| Resampler | **`rubato` 5.1.1** (MIT/Apache-2.0) | Active, pure Rust, no allocation while processing [memory] | `soxr` 0.6.0: LGPL and last updated in January 2024 |
| AEC, NS, AGC | **`sonora` 0.3.0** (BSD-3-Clause), pure Rust port of WebRTC audio processing. All off by default in phase 1 except a limiter | AEC3 and AGC2 without a C++ toolchain | `webrtc-audio-processing` 2.1.0 (C++ binding, Windows build not tested); `nnnoiseless` 0.5.2 for noise only |
| OCB2 | Own implementation on **`aes` 0.9.4**, ported from `CryptStateOCB2.cpp` including the XEX* countermeasure and late-packet window | No maintained OCB2 crate found; `ocb3` is a different mode. Mumble's `src/tests/TestCrypt` gives test vectors | None worth using. `mumble-protocol` 0.4.1 dates from January 2021 |
| Protobuf | **`prost` 0.14.6** with Mumble's own `.proto` files | Standard | `protobuf` crate |
| TLS | **`rustls` 0.23.49** + `tokio-rustls` 0.26.6, `ring` provider, custom certificate pinning | Mumble servers are often self-signed | `native-tls` |
| UDP | Plain socket on a dedicated thread; qWAVE for marking on Windows | One small packet per 10-20 ms needs nothing special | `quinn-udp` 0.6.3 |
| Real-time queues | **`rtrb` 0.4.1**, single producer, single consumer | Small, wait-free, active | `ringbuf` 0.6.1 |
| Allocation guard in tests | `assert_no_alloc` 1.1.2, or our own counting allocator | Old but tiny | |

Risks in this list: `neteq` calls itself an early preview. `opusic-sys` and `sonora` have few maintainers. All three sit behind our own traits, and the harness decides whether they stay.

NetEQ has not yet been compared with Mumble's jitter buffer. That comparison is the first gate in milestone 3.

### B.2 Opus features against official Mumble clients

| Feature | Brmble to Mumble | Mumble to Brmble | Brmble to Brmble |
|---|---|---|---|
| Deep PLC (decoder only) | No effect | **Works** | Works |
| In-band FEC | Decodes normally, FEC data ignored (`decode_fec = 0`) | Mumble never sends it | **Works** |
| DRED | Plays normally: -0.04 PLCMOS in my trial, bits wasted | Mumble never sends it | Works with matching versions |
| 10 ms packets | Works, multiples of 10 ms are accepted | User setting | Works |
| Packets of 2.5 or 5 ms | **Dropped** by Mumble's frame-size check | Not sent | Avoid |

- DRED travels in Opus padding, which older decoders skip. The 1.5 and 1.6 formats are incompatible with each other but cause no noise. Sources: [Opus 1.5](https://opus-codec.org/demo/opus-1.5), [Opus 1.6](https://opus-codec.org/demo/opus-1.6).
- DRED is still an Internet-Draft, [draft-07, in working group last call](https://datatracker.ietf.org/doc/draft-ietf-mlcodec-opus-dred/). The format may still change, so negotiate a version between Brmble clients.
- Deep PLC needs decoder complexity 5 or higher. LACE and NoLACE need 20 ms frames. (Opus 1.5 page.)
- In a mixed channel, one packet goes to everybody. FEC should follow the loss that Brmble receivers report; that needs a side channel. Without one, use a fixed modest setting or the client's own UDP statistics.

### B.3 Android and iOS [ran]

I built one small library per crate in a Linux container (Rust 1.100.1, NDK r27c, API 26): a full build for `aarch64-linux-android`, `cargo check` for `aarch64-apple-ios`. This proves that it compiles, **not** that it runs or sounds right on a phone. The iOS C builds need Xcode on a Mac.

| Component | Android | iOS | Action for mobile |
|---|---|---|---|
| `opusic-sys` with DRED, OSCE | Builds | Not testable without Xcode | Has Android support in `build.rs`; iOS expected to work [inferred] |
| `neteq`, `rubato`, `rtrb`, `sonora`, `nnnoiseless`, `aes`, `prost` | Build | Check passes | None |
| `rustls`, `tokio-rustls` with `ring` | Build | Not testable without Xcode (C code) | Expected to work [inferred] |
| `cpal` 0.18.2 | Builds | Check passes | Useful for a first mobile prototype |
| `uniffi` 0.33.0 | Builds | Check passes | None |
| **`wasapi`** | **Fails, as expected** | **Fails, as expected** | Isolate in a Windows crate |
| MMCSS, qWAVE | Not available | Not available | Same: Windows crate only |

Device layer per platform:

- **Android:** AAudio. Google recommends Oboe on top of it ([guide](https://developer.android.com/ndk/guides/audio/aaudio/aaudio)). The Rust `oboe` crate (0.6.1) has been untouched since March 2024, so call AAudio through `ndk` or write a thin binding to current Oboe. Decide when mobile starts.
- **iOS:** AVAudioSession plus the Voice-Processing I/O unit, through `objc2-avf-audio` and `objc2-audio-toolbox` (0.3.2).
- **Echo cancellation:** on phones prefer the platform's own processing. The engine must accept "already processed" input and skip its own AEC, NS and AGC.

---

## Part D. Proposed architecture

### D.1 Principle: an engine without clock, threads or I/O

The engine never reads the time, sleeps, opens a socket or knows a device. Everything arrives as an argument:

```rust
capture.push(&samples, capture_time, &mut |packet| { /* send */ });
playout.on_packet(&bytes, arrival_time);
playout.pull(&mut output, playout_time);   // any length
engine.tick(now);                          // pings, bandwidth, statistics
```

With real devices, WASAPI supplies the calls. In simulation, a loop with a virtual clock supplies them. The same code runs in both, so an hour of audio can be simulated much faster than real time and gives the same result every time.

### D.2 Crates and the platform boundary

| Crate | Content | Portable |
|---|---|---|
| `brmble-codec` | Opus wrapper: encoder, decoder, FEC, DRED, deep PLC | Yes |
| `brmble-dsp` | Resampling, limiter, level meter, optional AEC/NS/AGC | Yes |
| `brmble-jitter` | `JitterBuffer` trait, NetEQ adapter, a Speex-like model for comparison | Yes |
| `brmble-engine` | Capture and playout pipelines, mixer, counters. No I/O | Yes |
| `brmble-proto` | Protobuf, UDP framing (both formats), OCB2, session state machine. No I/O | Yes |
| `brmble-net` | Sockets, TLS, reconnect and network change | Yes, with small per-platform parts |
| `brmble-client` | Joins engine, network and device; public API for any UI | Yes |
| `brmble-device` | The `AudioDevice` trait, events and a virtual device | Yes |
| `brmble-device-wasapi` | WASAPI, MMCSS | **Windows** |
| `brmble-device-android` | AAudio or Oboe | **Android**, later |
| `brmble-device-apple` | AVAudioSession, Voice-Processing I/O | **iOS**, later |
| `brmble-device-linux` | PulseAudio through `cpal`, for the Mumble comparison rig | Development only |
| `brmble-ffi` | UniFFI surface | Mobile, later |
| `brmble-testkit` | Simulator, UDP proxy, headless peer, analysis driver | Development only |

Rules: no `windows` dependency outside `brmble-device-wasapi` and marked parts of `brmble-net`. CI runs `cargo check` on the portable crates for Android from day one; it takes minutes and prevents drift. No mobile feature work in phase 1.

### D.3 Threads on Windows

| Thread | Priority | Work | Never |
|---|---|---|---|
| Capture | MMCSS Pro Audio | Read WASAPI, push to ring | Allocate, lock, log |
| Encode | MMCSS Pro Audio | Resample, process, encode, hand to network | Block on the network |
| Network | High | UDP receive and send, decrypt, timestamp on arrival | Wait for the UI |
| Render | MMCSS Pro Audio | Take packets from rings, jitter buffer, decode, mix, limit | Allocate, lock, log |
| Control | Normal (tokio) | TLS, state, statistics | |

Decoding stays in the render thread, as in Mumble, because it avoids an extra buffer. In my trial, encoding plus decoding with deep PLC took about 6% of one core for one stream, encoder included. Worst-case time per callback with many speakers is unknown and must be measured in milestone 3.

### D.4 Latency budget

Targets, not measurements. This PC reports an engine period of 128-480 frames for playback and 336-480 for the microphone. [ran] The smallest is 2.7 ms and 7 ms.

| Stage | Safe mode (10 ms periods) | Low-latency mode |
|---|---|---|
| Capture period | 10 | 7 |
| Packet | 10 | 10 |
| Opus look-ahead | 6.5 | 2.5-6.5 |
| Processing and hand-over | 1 | 1 |
| Jitter buffer, clean network | 10-20 | 10-15 |
| Render, two periods | 20 | 5-10 |
| Engine, driver, converter | 2-5 | 2-5 |
| **Total without network** | **about 60-73** | **about 38-55** |

- Windows' own engine adds about 1.3 ms on playback and about 0 ms on capture. The inbox HD Audio driver supports 128-480 frames. ([Microsoft](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/low-latency-audio))
- Safe mode does not beat *tuned* Mumble. Low-latency mode, or an adaptive render buffer that starts small and grows after underruns, is needed for that.
- 10 ms packets cost more header bandwidth and switch off LACE and NoLACE. Offer 20 ms when loss or bandwidth calls for it.

### D.5 Mobile constraints to design for now

| Constraint | Consequence for the engine today |
|---|---|
| **Callback size varies.** AAudio passes `numFrames` per callback and burst size depends on the hardware. On iOS, an output-only graph goes from 1024 to 4096 frames when the screen locks ([Apple QA1606](https://developer.apple.com/library/archive/qa/qa1606/_index.html)) | `push` and `pull` accept any length. The 10 ms framing is internal. Simulator tests use random sizes from 1 to 4096 |
| **Sample rate is a request, not a promise.** iOS preferences must be set before activation and checked afterwards ([Apple](https://developer.apple.com/library/archive/documentation/Audio/Conceptual/AudioSessionProgrammingGuide/OptimizingForDeviceHardware/OptimizingForDeviceHardware.html)). Bluetooth may be 16 or 24 kHz [memory] | The device reports its actual rate; the engine resamples; rate may change while running |
| **Interruptions and route changes.** AAudio streams disconnect when headphones are unplugged and must be closed from another thread. iOS sends [interruption](https://developer.apple.com/documentation/avfaudio/handling-audio-interruptions) and [route change](https://developer.apple.com/documentation/avfaudio/responding-to-audio-route-changes) notifications | Device trait has events: `Interrupted`, `Resumed`, `RouteChanged`, `Lost`. Engine state survives a device restart. Windows needs this too, for default device changes |
| **Background audio.** Android needs a foreground service of type `microphone`, which cannot be started from the background ([Android](https://developer.android.com/develop/background-work/services/fgs/service-types)). iOS needs a background audio or VoIP mode [memory] | Engine lifetime is separate from any UI. Listen-only and transmitting are separate device modes |
| **Network switch, Wi-Fi to mobile.** Address changes, TCP breaks, UDP stalls | Session can rebind its UDP socket and reconnect without resetting playout. Test this on Windows as "change network" |
| **Battery** | No polling and no 1 ms wake-ups. Packet duration, buffer mode, complexity and deep PLC are run-time settings, not constants |

The Mumble server matches a UDP address to a user by trying the user's keys, so moving to a new address should work without a new login. [inferred, test it]

### D.6 UI on mobile

**GPUI status**

- The official README says: macOS, Windows, Linux, FreeBSD and web, and "iOS support is experimental". A `gpui_platform_ios` crate exists; there is no Android crate. [read: [zed-industries/gpui](https://github.com/zed-industries/gpui), 2026-12-26]
- The older iOS pull request to Zed was closed without merging. [read: [#43655](https://github.com/zed-industries/zed/pull/43655)]
- The community project [`gpui-mobile`](https://github.com/itsbalamurali/gpui-mobile) (about 650 stars, active, Apache-2.0 available) targets iOS and Android on GPUI 0.3.0. I did not run it.

Conclusion: GPUI is fine for desktop. Do not plan a phone app on it yet.

**Realistic options**

| Option | For | Against |
|---|---|---|
| **Native UI (SwiftUI, Compose) over UniFFI** | Permissions, background services, call screens and accessibility are native anyway. UniFFI 0.33.0 is active (2026-11-25) | Two more UIs, not "pure Rust" |
| Slint 1.19.1 | Rust UI, documented [Android](https://docs.slint.dev/latest/docs/slint/guide/platforms/android) and [iOS](https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/ios/) support | GPL, royalty-free or commercial licence; different UI code from GPUI |
| Dioxus 0.7 | One code base | Mobile renders in a web view; native renderer still experimental according to secondary sources |
| GPUI on mobile | Shares desktop UI | Experimental on iOS, community-only on Android |

Recommendation: native UI over UniFFI as the planning assumption, and re-check GPUI when mobile starts. Nothing in phase 1 depends on this, as long as `brmble-client` has no UI types in its API.

### D.7 Milestones for phase 1

Each step ends with a harness report.

| # | Deliverable | Done when |
|---|---|---|
| 0 | **Test harness**: analysis tool, signals, corpus, fault injection | All injected faults are detected (document 03, section 8) |
| 1 | **Mumble baseline**: official client 1.5.939 in the container rig, default and tuned, all profiles | Results repeat within the agreed spread; thresholds frozen |
| 2 | Protocol, crypto, codec; headless peer connects to a real server | Mumble's crypto vectors pass; audio flows both ways with the official client |
| 3 | Engine with virtual clock; NetEQ compared with a Speex-like model; deep PLC | Offline layer passes; jitter buffer choice made on data |
| 4 | WASAPI device layer | Device layer passes; one-hour run without glitches |
| 5 | FEC and DRED adaptation, drift, limiter | Better than Mumble under loss, no worse on a clean link |
| 6 | Noise suppression, AEC, AGC | Not worse than Mumble's defaults |
| 7 | Windows A/B against the official Windows client | Final acceptance |

---

## Not verified

- Latency and quality of official Mumble **on Windows**.
- `neteq` against real C++ NetEQ: the claim is the author's. I only ran its unit tests.
- Real-time behaviour of `sonora` and the quality of its echo canceller.
- Any behaviour on a physical phone.
- C++ build of `webrtc-audio-processing` on MSVC.
