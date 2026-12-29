# Audio stack: Mumble reference, Rust choices, architecture

Research date: 2026-12-26. Companion document: [03-automated-audio-testing.md](03-automated-audio-testing.md).

How claims are marked:

- **[read]** read in the named source file or page.
- **[ran]** executed on this machine (Windows 11, or a Linux container under WSL2).
- **[inferred]** reasoning from the above, not measured.
- **[memory]** general knowledge, not re-checked. Verify before relying on it.

## Summary

- Default official Mumble measured **about 116 ms mouth-to-ear** on a perfect network in our container rig. With a few settings changed (output delay 5 to 1, packets 20 to 10 ms, noise suppression off) it measured **a median of 52-67 ms**, moving in 10 ms steps between runs. [ran] Beating the default is easy. The bar is the tuned client.
- Mumble uses no Opus FEC, no DRED, no deep PLC, no time stretching and no explicit drift compensation. That is where quality under loss and jitter can be won.
- Forward error correction only helps when **both** ends are Brmble. Against an official Mumble peer we can only improve our own receive side.
- Extra protection costs quality on a clean link at a fixed bitrate. It must be switched on by observed loss.
- Deep PLC takes about 0.6 ms (median elapsed time, at most 2.1 ms on a fully loaded PC) for the first lost frame of a burst, per talker, on a fast PC. [ran] It adds up when several talkers lose the same packet, so it must not run unguarded in the device callback.
- Every recommended component except WASAPI built for Android. The pure Rust ones also type-check for iOS. [ran]

---

## Part A. How official Mumble does audio

### A.1 Version

The latest stable release is **v1.5.939** (2026-10-02 commit, released 2026-10-11). 1.6 is still alpha (`v1.6.0-alpha2`, 2026-10-25). [read: GitHub releases]

All `file:line` references are to tag `v1.5.939`, commit `dfbac8d3d9c967003e74b4ffc5610f7d45e8f666`, under `src/mumble/` unless stated. Base URL: <https://github.com/mumble-voip/mumble/tree/v1.5.939/src/mumble>. A diff against v1.6.870 showed no change in the WASAPI backend and no change in the jitter/PLC logic. I did not review its changes to `AudioInput.cpp` and `AudioOutput.cpp`. [read]

The container rig runs **1.5.857**. Between 1.5.857 and 1.5.939, `AudioInput`, `AudioOutput` and `WASAPI` are identical. `AudioOutputSpeech.cpp` differs in one way that matters: with its stereo decoder, 1.5.857 asks for twice the length per concealed frame (`iFrameSize` instead of `iFrameSizePerChannel`, line 401). [read] Clean-link numbers therefore carry over to 1.5.939; **numbers under packet loss may not**. The effect has not been measured.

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
| Noise suppression | Off, Speex, RNNoise or both. Speex is the default, at -30 dB minus the gain of the AGC at that moment. RNNoise is ReNameNoise, which has the network of RNNoise v0.1 [measured: the same 87,503 numbers] | `Settings.h:263-264`, `AudioInput.cpp:898-925` |
| AGC | Speex AGC **always on**, target 30000, maximum gain 20·log10(30000/1000) = 29.5 dB, rounded down to **29 dB** [read]. Its windows overlap by a frame, so all sound comes out **10 ms later**, also with noise suppression off [ran, SpeexDSP 1.2.1] | `AudioInput.cpp:752-765`, `Settings.h:257` |
| Dereverb | Speex dereverb control always set. It does nothing: SpeexDSP has no code left that uses it | `AudioInput.cpp:755`, `preprocess.c` of SpeexDSP 738e179 |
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
| Tuned: output delay 1, 10 ms packets, NS off, 40 kb/s, 8 runs | 56.5 ms in five runs, 66.5 in two, 63.0 in one | 56-67, one run up to 101 | [ran] See 03, section 3.3 |
| Same at 72 kb/s, 3 runs | 52.5, 52.5, 62.5 ms | 52-63 | [ran] Opus low-delay mode |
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

With echo cancellation on, the resynchroniser can add up to about 20 ms more. [inferred] The Linux and Windows backends use the same (delay + 1) × 10 ms formula, but its share has not been measured on Windows. Default Mumble with echo cancellation off measured 144.7 ms there, about 15 ms above this estimate (corrected, D.5).

### A.4 Where Mumble can be beaten

| Weakness | Improvement | Evidence |
|---|---|---|
| 60 ms render buffer | One engine period of 7 or 10 ms, or two of 3 ms | [ran] 60 ms gap between default and tuned |
| Plain PLC only | Not with libopus 1.6.1: its deep PLC scores a little higher, but is far too loud much more often. Brmble has plain PLC too since 2026-12-28 | [ran] PLCMOS +0.13 [0.08, 0.19] at bursts up to 120 ms; not shown for longer bursts. Loud frames: [engine README](../../crates/brmble-engine/README.md#lost-packets) |
| No FEC | In-band FEC between Brmble clients | [ran] PLCMOS +0.27 at bursts up to 120 ms, +0.29 at 120-320 ms, with plain PLC |
| Jitter steps of 10 ms by insertion or skipping | Time stretching | [inferred] |
| Default noise suppression | Less destructive, or off | [ran] ViSQOL 3.89 to 4.19 with it off. One clean speaker only, so an indication |
| No drift compensation | Controlled resampling or time stretching | [read]; effect not measured |
| Hard clip when several people talk | Look-ahead-free limiter | [read] |
| Resampler quality 3, 16-bit processing | Better resampler, float throughout | [read]; audibility not shown |
| Memory allocation and locks in the render callback | Lock-free, allocation-free callback | [read] Mumble's own TODO in `prepareSampleBuffer` |

Not a weakness: on a clean link Mumble's codec quality is simply libopus. We can match it, not beat it, at equal bitrate.

### A.5 Trial: loss strategies on real traces [ran]

libopus 1.6.1 from Rust, 40 clips per group, packet loss traces from Teams calls, paired per clip. The `Mumble-like` row uses Mumble's codec settings with plain PLC. It is **not** Mumble's own code and has no jitter. Differences are against that row, with 95% bootstrap intervals.

| Strategy (decoder complexity) | kb/s | PLCMOS diff, burst ≤120 ms (mean loss 11%) | PLCMOS diff, burst 120-320 ms (mean loss 28%) | ViSQOL diff, clean link |
|---|---|---|---|---|
| Mumble-like | 40 | 0 (3.49) | 0 (2.94) | 0 (4.25) |
| Deep PLC (5) | 40 | +0.13 [0.08, 0.19] | +0.03 [-0.03, 0.10] | 0, identical |
| Deep PLC + speech enhancement (10) | 40 | +0.19 [0.14, 0.24] | +0.07 [0.00, 0.14] | -0.03 ± 0.05 |
| FEC, plain PLC (0) | 40 | +0.27 [0.11, 0.43] | +0.29 [0.16, 0.42] | **-0.05 ± 0.04** |
| FEC + deep PLC (5) | 40 | +0.28 [0.12, 0.46] | +0.24 [0.11, 0.38] | **-0.05 ± 0.04** |
| FEC + deep PLC + speech enhancement (10) | 40 | +0.43 [0.26, 0.61] | +0.36 [0.22, 0.51] | **-0.11 ± 0.09** |
| DRED (10) | 40 | +0.24 [0.14, 0.35] | +0.12 [0.03, 0.21] | **-0.30 ± 0.08** |
| DRED (10) | 64 | +0.31 [0.21, 0.43] | +0.19 [0.10, 0.28] | -0.14 ± 0.06 |
| DRED, 80 ms look-ahead (10) | 64 | +0.42 [0.27, 0.57] | +0.65 [0.49, 0.82] | same as above |
| Mumble-like, low-delay mode as Mumble uses at 64 kb/s | 64 | -0.12 [-0.20, -0.04] | -0.42 [-0.55, -0.29] | **+0.25 ± 0.08** |
| Not Mumble: AUDIO mode, plain PLC | 64 | -0.07 [-0.14, 0.00] | -0.41 [-0.54, -0.29] | **+0.25 ± 0.07** |

**The number in brackets matters.** Complexity 5 switches on deep PLC alone. From 6 the decoder adds LACE and from 7 NoLACE, which enhance *all* speech, also without loss (`opus_decoder.c:443-450`). [read] The rows at 10 are therefore a combination, and the two enhancers need 20 ms packets, so at 10 ms packets the rows at 0 and 5 are the ones to expect.

What this suggests:

1. Deep PLC alone gives a small gain at short bursts, costs no bits and works with every sender, but its time cost comes in peaks (see below). On top of FEC it added nothing measurable here. Use it when there is no FEC data, with plain PLC as fallback, and let milestone 3 decide whether it is worth its cost. **Decided on 2026-12-28: no, not with libopus 1.6.1.** After somebody goes quiet it often talks on loudly, which these scores hardly hear. See the [engine README](../../crates/brmble-engine/README.md#lost-packets).
2. FEC gives most of the gain at normal buffer depth. DRED only pays off when the buffer is already deep.
3. On a clean link, spend bits on quality, not on protection. At 64 kb/s long bursts sound worse, in Mumble's low-delay mode and in AUDIO mode alike, so "more bitrate" is not a fix for loss.
4. ViSQOL can score deep PLC and speech enhancement lower because the waveform changes. Do not judge those by ViSQOL alone.

Limits: English, 16 kHz material, one encoder complexity, one seed, 80 clips (20 for the clean link), DRED only at complexity 10, and **20 ms packets**. The plan uses 10 ms packets, so the FEC and DRED gains are not shown for that configuration. Repeat the trial at 10 ms before milestone 5.

**Elapsed time per 10 ms frame** [ran, `cargo bench -p brmble-engine --bench codec`]. This is wall-clock time, so it includes moments when Windows gave the core to something else; pure CPU time was not measured. Ryzen 7 9850X3D, libopus 1.6.1, 40 kb/s with the speech coder, 10 s of recorded speech, bursts of 40 ms, one run while other work kept all processors at 100%:

| Frame | Median | p99 | Maximum |
|---|---|---|---|
| Normal decode | 16 µs | 32 µs | 0.4 ms |
| Plain PLC | 14 µs | 26 µs | 0.1 ms |
| First concealed frame of a burst, deep PLC | **0.57 ms** | 1.2 ms | **2.1 ms** |
| Next concealed frames, deep PLC | 71 µs | 0.2 ms | 0.6 ms |

A lost packet on our own downlink can hit all talkers at once: with four talkers that is about 2.3 ms in one go, with ten about 5.7 ms, and slower PCs need more. [inferred]

**Correction.** This section first gave 2.7-3.4 ms for the first concealed frame, 3.8 ms at most, from `spikes/audio-research/decbench`. That libopus was most likely not optimised. With the Visual Studio generator, the `cmake` crate drops `/O2` from a plain release build. [read, in the compiler log of `brmble-engine`; inferred for the spike, whose log is gone] The new benchmark took 4.1 ms without `/O2`. [ran] A profile override in the root `Cargo.toml` now keeps libopus optimised. The table is from a libopus with DRED. Without DRED, and with other work on about half of the processors, the first concealed frame took 0.51 ms, 1.4 ms at most. [ran] The README of `brmble-engine` has more numbers.

---

## Part B. Recommended Rust stack

Versions and dates were read from crates.io and GitHub on 2026-12-26. "Builds" columns are from my own container build, see B.3.

### B.1 Choices

| Component | Choice | Why | Runner-up |
|---|---|---|---|
| Windows audio | **`wasapi` 0.28.0** (MIT, 2026-11-28) | Exposes `IAudioClient3` periods, event mode, loopback and stream properties, and gives raw COM access. I built it and queried this PC | `windows` 0.101.0 directly. `cpal` 0.18.2 has no `IAudioClient3` in its source |
| Real-time priority | MMCSS "Pro Audio" through `windows` | Same class as Mumble | `audio_thread_priority` 0.38.0 (MPL-2.0) |
| Opus | **`opusic-sys` 0.7.9** (BSD-3-Clause, bundles libopus 1.6.1), feature `osce`, behind our own small safe wrapper | Current libopus, MSVC build in seconds. [ran] | `opus` 0.4.0, a safe wrapper on the same sys crate |
| Jitter buffer | **Our own**, modelled on the Speex algorithm that Mumble uses, in float, behind our own trait | Works in 10 ms steps, allocation-free, and can hand the next packet to FEC and DRED | `neteq` 1.0.4 as comparison in milestone 3, see below |
| Clock drift | Variable-ratio resampling per talker, steered by the average buffer level. Built together with the jitter buffer in milestone 3 | Small, continuous corrections without skips | Time stretching; skipping or inserting 10 ms in quiet passages, as Mumble does |
| Resampler | **`rubato` 5.1.1** (MIT/Apache-2.0) | Active, pure Rust, no allocation while processing [memory] | `soxr` 0.6.0: LGPL and last updated in January 2024 |
| AEC, NS, AGC | **`sonora` 0.3.0** (BSD-3-Clause), pure Rust port of WebRTC audio processing. All off by default in phase 1 except a limiter | AEC3 and AGC2 without a C++ toolchain | `webrtc-audio-processing` 2.1.0 (C++ binding, Windows build not tested); `nnnoiseless` 0.5.2 for noise only |
| OCB2 | Own implementation on **`aes` 0.9.4**, ported from `CryptStateOCB2.cpp` including the XEX* countermeasure and late-packet window | No maintained OCB2 crate found; `ocb3` is a different mode. Mumble's `src/tests/TestCrypt` gives test vectors | None worth using. `mumble-protocol` 0.4.1 dates from January 2021 |
| Protobuf | **`prost` 0.14.6** with Mumble's own `.proto` files | Standard | `protobuf` crate |
| TLS | **`rustls` 0.23.49** + `tokio-rustls` 0.26.6, `ring` provider, custom certificate pinning | Mumble servers are often self-signed. rustls 0.23.48 marked the `ring` provider as deprecated, because it has no post-quantum key exchange [read] | The provider `aws-lc-rs`, which has one; `native-tls` |
| UDP | Plain socket on a dedicated thread; qWAVE for marking on Windows | One small packet per 10-20 ms needs nothing special | `quinn-udp` 0.6.3 |
| Real-time queues | **`rtrb` 0.4.1**, single producer, single consumer | Small, wait-free, active | `ringbuf` 0.6.1 |
| Allocation guard in tests | `assert_no_alloc` 1.1.2, or our own counting allocator | Old but tiny | |

These are proposals, not owner decisions. Each sits behind our own trait, and the harness decides whether it stays. `opusic-sys` and `sonora` have few maintainers.

**Why `neteq` is not the first candidate** [read in the 1.0.4 source]

- Its target delay moves in steps of 20 ms, with 20 ms as the minimum (`underrun_optimizer.rs`, `BUCKET_SIZE_MS`), and starts at 80 ms (`delay_manager.rs`, `START_DELAY_MS`).
- It speeds up only above the target plus the recent peak delay plus 20 ms (`decision_logic.rs`, `expected_packet_available`). On a clean link that suggests a level of about 20-40 ms. [inferred, not measured]
- It works in 16-bit, allocates while producing audio (`expand.rs`, `merge.rs`, `normal.rs`), and calls itself an early preview.
- Its concealment hook receives no future packets (`audio_decoder.rs`, `generate_plc`), so DRED would need a fork.

In its favour: real time stretching, and 408 unit tests that pass here. [ran] The allocations matter less once playout is off the device callback (D.3). Milestone 3 measures both buffers on the same traces; the data decides.

### B.2 Opus features against official Mumble clients

| Feature | Brmble to Mumble | Mumble to Brmble | Brmble to Brmble |
|---|---|---|---|
| Deep PLC (decoder only) | No effect | **Works** | Works |
| In-band FEC | Decodes normally, FEC data ignored (`decode_fec = 0`) | Mumble never sends it | **Works** |
| DRED | Plays normally: -0.04 PLCMOS in my trial, bits wasted | Mumble never sends it | Works with matching versions |
| 10 ms packets | Works, multiples of 10 ms are accepted | User setting | Works, at 25.6 kb/s of counted overhead (01, section 3.4) |
| Packets of 2.5 or 5 ms | **Dropped** by Mumble's frame-size check | Not sent | Avoid |

- DRED travels in Opus padding, which older decoders skip. The 1.5 and 1.6 formats are incompatible with each other but cause no noise. Sources: [Opus 1.5](https://opus-codec.org/demo/opus-1.5), [Opus 1.6](https://opus-codec.org/demo/opus-1.6).
- DRED is left out: milestone 5 tried it at 10 ms packets, with a later libopus and deep concealment, and it [gave no gain on N4 and a small one on N5](../../crates/brmble-testkit/compare/README.md#copies-inside-the-present-rate-and-dred). The encoder of libopus 1.6.1 can also read outside its history (see `crates/brmble-engine/README.md`). It is also still an Internet-Draft, [draft-07, in working group last call](https://datatracker.ietf.org/doc/draft-ietf-mlcodec-opus-dred/). The format may still change, so negotiate a version between Brmble clients.
- **FEC and the lowest look-ahead exclude each other.** In-band FEC does not exist in CELT-only mode (`opus_encoder.c`, `decide_fec`), and only that mode, used by RESTRICTED_LOWDELAY, has the 2.5 ms look-ahead. With FEC the look-ahead is 6.5 ms. [read]
- **FEC needs the next packet.** With a buffer target of 10 ms the next packet has often not arrived when its FEC data is needed. Adapting to loss therefore means FEC on *and* a deeper buffer, and costs delay. [inferred]
- Deep PLC needs decoder complexity 5 or higher; 6 adds LACE and 7 NoLACE, which need 20 ms frames (`dnn/osce.c`).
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
capture.push_echo_reference(&samples, device_time); // optional
```

With real devices, WASAPI supplies the calls. In simulation, a loop with a virtual clock supplies them. Capture and playback devices have separate clocks, so every device block carries the device's own timestamp; drift correction and echo cancellation both need it. The same code runs in both, so an hour of audio can be simulated much faster than real time and gives the same result every time.

### D.2 Crates and the platform boundary

Start with five crates. Split further only when a real need appears.

| Crate | Content | Portable |
|---|---|---|
| `brmble-proto` | Protobuf, UDP framing behind a trait (legacy first), OCB2, session state machine. No I/O | Yes |
| `brmble-engine` | Modules `codec`, `dsp`, `jitter`, `capture`, `playout`, `mixer`, counters. No I/O, clock or threads | Yes |
| `brmble-device` | `AudioDevice` trait, events, virtual device; module `wasapi` under `cfg(windows)` | Trait yes, backends per platform |
| `brmble-client` | Sockets, TLS, threads, reconnect; joins engine, protocol and device. Public API for any UI, without UI types | Yes, with small per-platform parts |
| `brmble-testkit` | Simulator, UDP proxy, headless peer, analysis driver, Linux device for the rig | Development only |

Later, when needed: Android and Apple device backends, and `brmble-ffi`.

`AudioDevice` must offer from the start: actual sample rate and period, a device timestamp per block, an optional **echo reference** (Mumble uses WASAPI loopback, `WASAPI.cpp:551`), events for loss and route change, and options for stream category, raw mode and ducking.

Rules: no `windows` dependency outside the `wasapi` module and marked parts of `brmble-client`. CI runs `cargo check` on the portable crates for Android from day one. No mobile feature work in phase 1.

### D.3 Threads on Windows

| Thread | Priority | Work | Never |
|---|---|---|---|
| Capture | MMCSS Pro Audio | Read WASAPI, push to ring | Allocate, lock, log |
| Encode | MMCSS Pro Audio | Resample, process, encode, hand to network | Block on the network |
| Network | High | Session, encrypt and decrypt, UDP send | Wait for the UI |
| UDP | High | UDP receive, timestamp on arrival | Anything else |
| **Playout** | MMCSS Pro Audio | Jitter buffer, decode, concealment, mix, limit; fills a small ring | Allocate, lock, log |
| Render | MMCSS Pro Audio | Copy from the ring to WASAPI, count underruns | Anything else |
| Control | Normal (tokio) | Name lookup, TLS | |

Mumble decodes in the render callback. We do not, because of the concealment peaks in A.5: five talkers that lose the same packet already exceed a 2.7 ms device period. [inferred] A separate playout thread first cost one device period of extra buffering. It no longer does: it renders right after the device has taken a round, and the render thread puts that sound in the buffer of the device within the same round. [ran, `crates/brmble-device`]

Concealment also has a **time budget** per round. Talkers that do not fit get plain PLC for that frame. The budget is counted in talkers per round and set from a measurement at start-up, not from a clock inside the engine, so the simulator stays repeatable.

The alternative is decoding in the callback with plain PLC only. Milestone 3 measures both, including the worst case: 10 talkers losing the same packet.

### D.4 Life of a stream

A pause in speech is not packet loss. The jitter buffer needs explicit states, or it conceals after every sentence.

| Event | What Mumble does [read] | What our buffer must do |
|---|---|---|
| Start of speech | Frame counter jumps, because it runs on through silence | Start a new talk spurt, build up to the target, fade in |
| Packet missing inside a spurt | Plain PLC, 10 ms at a time | FEC if available, else concealment within the budget |
| Terminator bit | Sender marks the last frame | Play out, fade, go idle. No concealment |
| Terminator lost | Stream ends after more than 10 misses | Fade out during concealment, idle after about 100 ms |
| Silence over 5 s | Counter returns to 0 (`AudioInput.cpp:1003-1004`) | Accept a jump backwards as a new spurt, not as late packets |
| Speech resumes within 5 s | Counter continues | Same as start of speech, keep decoder and delay estimate |
| Packet duration changes | Allowed, multiples of 10 ms | Count in time, not in packets |

As sender we behave exactly like Mumble here, so official clients understand us.

**Limits, so state never piles up** [proposal]:

- State belongs to a session id and is created by the first valid voice packet from a user the server has announced. Packets with an unknown session id are dropped.
- At most 64 talkers keep state (decoder, resampler, jitter buffer), allocated in advance. When all are taken, the talker who has been silent longest gives up its place. If all 64 are talking, a new one is not played and is counted.
- State is released after 60 s of silence, at `UserRemove` after a short fade, and for everyone when the session ends or is replaced. The delay estimate is then learned again.
- *Test in the simulator:* 1,000 users join, speak briefly and leave. Memory stays level, and a talker who returns is heard from the first word.

### D.5 Latency budget

Targets, unless a line says that it was measured.

**7 ms is the normal case for USB.** A USB playback device and a USB microphone on this PC both offer 336-480 frames in shared mode, so 7 ms at the shortest. [ran, asked from `IAudioClient3`, 2026-12-26] The category of the stream, raw mode and other programs make no difference, and the other formats that were tried are refused. Both use Microsoft's own driver for USB audio, `usbaudio2`, so other USB devices with that driver should be the same. [inferred] An earlier reading gave 128-480 frames, 2.7 ms, for a playback device of this PC. [ran] The inbox HD Audio driver can do that (below). The 3 ms that `GetDevicePeriod` gives for the USB devices is for exclusive mode. Many devices may only offer 10 ms. [memory]

| Stage | Safe mode (10 ms periods) | Low-latency mode (7 ms, USB) |
|---|---|---|
| Capture period | 10 | 7 |
| Packet | 10 | 10 |
| Opus look-ahead (2.5 only at a high bitrate without FEC) | 6.5 | 6.5 |
| Processing and hand-over | 1 | 1 |
| Jitter buffer, clean network, own buffer | 10-20 | 10-15 |
| Ring between playout and render | 0 | 0 |
| Render, one period, or 5 ms with a timer | 5-10 | 5-7 |
| Engine and driver, until the position that the driver reports | 10-11 | 7 |
| Converter, only for a device that is not at 48 kHz | 0-1 | 0-1 |
| **Total without network** | **about 53-70** | **about 47-55** |

- **Measured in this table:** both periods of 7 ms, the render buffer, and the engine and driver, on the USB devices above. The other numbers are inferred, among them all of safe mode.
- **Playback has 12.1 ms from written until heard after a normal start** (4 starts, medians 12.11-12.17). With a round in a ring it was 20.9 ms from the same state of Windows, so leaving that out and calling the playout thread later saves 8.8 ms. A stream that starts while the engine still works with 480 frames, as it does when no program asks for less, was heard 8.0 ms later for as long as it ran: 20.2 ms (5 starts), and 21.9-36.0 ms with the ring. So a stream that plays nothing now goes first and changes the period. That makes the start 26 ms longer: 81-92 ms instead of 59-67. [ran, `audio_check`, 2026-12-26; the table is in the README of `crates/brmble-device`]
- **It holds on a busy PC.** 20 minutes with the processors at 99% on average: 12.1 ms and one incident, 21 ms of silence, after ten minutes. [ran, 2026-12-27] Very likely a test program with many threads at the priority of an audio thread caused it. [inferred] The delay was 20.9 ms after that. It now takes one step per incident, and goes back after a quiet minute. [simulated, not yet run on a device]

- With `neteq` at 20-40 ms the low-latency total would be about 55-85 ms.
- Devices that do not run at 48 kHz add resampler delay on top.
- Microsoft says that Windows' own engine adds about 1.3 ms on playback and about 0 ms on capture. On the USB playback device the engine and driver together held 7 ms, or 15 ms if the stream started before the period had changed. [ran] The inbox HD Audio driver supports 128-480 frames. ([Microsoft](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/low-latency-audio))
- **The gain over tuned Mumble comes from the render buffer.** Mumble keeps it full, 22 ms on the playback device of the Windows baseline [ran, PR #6], where we keep 7 ms or less. Whether the whole chain is faster has to be measured from end to end. Tuned Mumble measured 52-67 ms on Linux.
- **Official Mumble 1.5.939 on Windows** [ran, `harness/windows`, 2026-12-26]. One PC, one session, USB microphone and USB playback device, shared mode, 10 ms engine period, server on the same PC. **Delay only.** Medians over runs:

  | Settings | Runs | Median | Range | Median as first reported |
  |---|---|---|---|---|
  | Tuned, 40 kb/s | 20 | 84.9 ms | 81.7-91.2 | 74.9 ms |
  | Tuned, 72 kb/s | 20 | 80.6 ms | 77.7-87.1 | 70.6 ms |
  | Tuned with noise suppression | 14 | 86.9 ms | 82.7-90.9 | 76.9 ms |
  | Default, echo cancellation off | 15 | 144.7 ms | 140.6-149.7 | 134.7 ms |

  - From the first sample of the microphone packet to the time stamp of the loopback recording, plus 10.0 ms for Mumble's own processing, measured apart on its library. The delay inside the devices is not in it.
  - **Corrected by 10.0 ms on 2026-12-27.** The stamp of a microphone packet belongs to its end on this microphone, and not to its first sample as Microsoft documents. [ran, see the README of `crates/brmble-device`; that it was so during this series is inferred]
  - **A constant error of one packet more, 10 ms slower, is possible** until the check with the sound itself has run. The data make it unlikely. Faster is not possible: the next packet did not exist yet.
  - The ranges come mostly from the phase between the clocks of the two devices, which moves slowly. In neighbouring runs 72 kb/s was 4.0 ms faster (24 pairs, 3.0-5.0), which is what Opus' low-delay mode saves.
- Safe mode may match tuned Mumble now that the ring adds nothing. [inferred] The render buffer starts small, grows by one step per incident and gets smaller again after a quiet minute. [simulated]
- 10 ms packets cost more header bandwidth and switch off LACE and NoLACE. Use 20 ms when loss or the server limit calls for it.

### D.6 Mobile constraints to design for now

| Constraint | Consequence for the engine today |
|---|---|
| **Callback size varies.** AAudio passes `numFrames` per callback and burst size depends on the hardware. On iOS, an output-only graph goes from 1024 to 4096 frames when the screen locks ([Apple QA1606](https://developer.apple.com/library/archive/qa/qa1606/_index.html)) | `push` and `pull` accept any length. The 10 ms framing is internal. Simulator tests use random sizes from 1 to 4096 |
| **Sample rate is a request, not a promise.** iOS preferences must be set before activation and checked afterwards ([Apple](https://developer.apple.com/library/archive/documentation/Audio/Conceptual/AudioSessionProgrammingGuide/OptimizingForDeviceHardware/OptimizingForDeviceHardware.html)). Bluetooth may be 16 or 24 kHz [memory] | The device reports its actual rate; the engine resamples; rate may change while running |
| **Interruptions and route changes.** AAudio streams disconnect when headphones are unplugged and must be closed from another thread. iOS sends [interruption](https://developer.apple.com/documentation/avfaudio/handling-audio-interruptions) and [route change](https://developer.apple.com/documentation/avfaudio/responding-to-audio-route-changes) notifications | Device trait has events: `Interrupted`, `Resumed`, `RouteChanged`, `Lost`. Engine state survives a device restart. Windows needs this too, for default device changes |
| **Background audio.** Android needs a foreground service of type `microphone`, which cannot be started from the background ([Android](https://developer.android.com/develop/background-work/services/fgs/service-types)). iOS needs a background audio or VoIP mode [memory] | Engine lifetime is separate from any UI. Listen-only and transmitting are separate device modes |
| **Network switch, Wi-Fi to mobile.** Address changes, TCP breaks, UDP stalls | The session can reconnect without resetting playout. Test this on Windows as "change network" |
| **Battery** | No polling and no 1 ms wake-ups. Packet duration, buffer mode, complexity and deep PLC are run-time settings, not constants |

The Mumble server matches an unknown UDP address to a user by trying keys, but only for users connected from **the same IP address** (`murmur/Server.cpp`, "Unknown peer"). [read] It does so only once per session, so a new port or a new IP address, as in a switch from Wi-Fi to mobile, ends UDP for that session. Voice continues through TCP as long as that connection lives, and a reconnect brings UDP back. The rules are in 01, section 3.4, items 6 and 7.

### D.7 UI on mobile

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

Recommendation: **leave this open** until mobile starts, then compare GPUI's state at that time with native UI over UniFFI. The owner prefers Rust, and has not chosen. Nothing in phase 1 depends on it, as long as `brmble-client` has no UI types in its API.

### D.8 Milestones

See [PLAN.md](../PLAN.md). It is the only place where milestones and pass criteria are kept.

---

## Not verified

- Quality and dropouts of official Mumble **on Windows**, and its delay on other devices, in other sessions and in exclusive mode.
- Concealment cost on slower PCs and with several talkers at once.
- FEC and DRED gains with 10 ms packets.
- The delay that `neteq` really holds on a clean link.
- `neteq` against real C++ NetEQ: the claim is the author's. I only ran its unit tests.
- Real-time behaviour of `sonora` and the quality of its echo canceller.
- Any behaviour on a physical phone.
- C++ build of `webrtc-audio-processing` on MSVC.
