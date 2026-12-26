# brmble-engine

The audio engine without I/O. The crate opens no device or socket, reads no clock and starts no thread.

| Module | Content |
|---|---|
| `codec` | Opus for one talker: mono, 48 kHz, `f32` samples with full scale at ±1 |

## codec

```rust
use brmble_engine::codec::*;

// Sending: 480, 960, 1920 or 2880 samples in, one packet out.
let mut encoder = Encoder::new(EncoderConfig::mumble(40_000))?;
let mut buffer = [0; MAX_PACKET_BYTES];
let packet: &[u8] = encoder.encode(&samples, &mut buffer)?;

// Receiving: one decoder per talker.
let mut decoder = Decoder::new()?;
let mut out = [0.0; MAX_PACKET_SAMPLES];
let packet = Packet::parse(received)?; // the only check of untrusted bytes
let n = decoder.decode(&packet, &mut out)?;
```

For a lost packet the caller chooses per frame, in the order of the audio:

| Call | When |
|---|---|
| `decode_fec(&next, out)` | The next packet is there and `fec_samples(&next)` is not 0. Then `decode(&next, ..)` as usual. |
| `conceal(Concealment::Plain, out)` | Cheap. What Mumble does. |
| `conceal(Concealment::Deep, out)` | Better in short gaps, but the first frame is expensive, see [below](#the-first-deep-frame). |

- **Threads:** `new` allocates. After that no call allocates, locks or logs, so audio threads may make them. ARM with Linux or Android is an exception for now, see [below](#required-before-android). Encoder and decoder can move between threads.
- **Talk spurts:** Mumble resets its encoder at the start of each one. Call `Encoder::reset` there.
- **Delay:** encoder and decoder together delay the audio by `Encoder::look_ahead`: 6.5 ms, or 2.5 ms with `Application::LowDelay`.
- **Broken packets:** `Packet::parse` refuses what has a wrong structure or lasts no multiple of 10 ms. Any other content gives audio within ±4. libopus stops the program if one of its internal checks fails; that did not happen in a trial with 100,000 series of up to 39 packets, most of them random or damaged.

### Settings

`EncoderConfig::mumble(bitrate)` gives the same bytes as official Mumble. `EncoderConfig::new(bitrate)` is the same without rounding the input to 16 bits. Change fields from there, and pass the result to `configure` at any time:

| Setting | During speech |
|---|---|
| Bitrate, VBR, complexity, FEC, expected loss, packet duration | No click |
| `application` | Clicks, because the delay changes and libopus demands a reset. Do it in a silence. |

Mumble does not change the application when the server lowers the bitrate. Neither does `configure`, unless the caller changes that field.

### Limits of FEC

- It needs `fec`, an `expected_loss` above 0 and the speech coder. `LowDelay`, which Mumble uses from 64 kb/s, never has it.
- It restores one Opus frame. Packets of 40 and 60 ms mostly consist of 20 ms frames, so only their last 20 ms come back. Conceal the part before it.
- The copy costs bandwidth. At 24 kb/s with 10 ms packets, libopus drops to 6 kHz of audio, where deep concealment also does not work. From 32 kb/s on, 8 kHz or more remains.

### Known edge after a gap

Concealment joins the audio before a gap without an edge, and frames of both kinds can alternate. After a gap in `LowDelay` packets the audio also continues smoothly. After a gap in packets of the speech coder there is a small jump, 2 to 6 times the sharpest edge in a held vowel; leaving the gap silent gives 36 to 54 times. libopus does this itself, after plain and deep concealment and after FEC, also when it is built without deep PLC. The jitter buffer could fade there.

### Left out

- **DRED**, in both directions, and libopus is built without it. Milestone 5 can bring it back once libopus is fixed. Both faults are in 1.6.1:
  - *Encoder, read in the source:* it reads outside an array. `activity_mem` holds 416 bytes (`src/opus_encoder.c:140`). `latents_buffer_fill` grows to 52 (`dnn/dred_encoder.c:110`), so the search for the end of a silence (`dnn/dred_encoder.c:303`) reaches offset 51, where `dred_voice_active` reads the bytes 408 to 423 (`dnn/dred_encoder.c:271-275`). About a second of silence is enough, at any DRED duration.
  - *Decoder, measured:* after one use of DRED, all later plain concealment of speech packets runs the neural network until a reset. 26 µs became 736 µs, and nothing documented prevents that.
- **LACE and NoLACE**, which change speech that was not lost. They start at decoder complexity 6; this module uses 0, and 5 only during deep concealment.

### Required before Android

On ARM with Linux or Android, libopus reads the file `/proc/cpuinfo` on the audio thread: at every change from a low-delay packet to a speech packet, and in `Decoder::reset`. There `silk_reset_decoder` calls `opus_select_arch` (`silk/init_decoder.c:53`), which opens the file (`celt/arm/armcpu.c:106-113`). On x86 it asks the processor.

The feature `no-runtime-feature-detection` of `opusic-sys` removes the file access, but also the NEON code of both coders, on aarch64 as well. It takes away `OPUS_ARM_MAY_HAVE_NEON_INTR`, without which libopus does not include that code (`celt/pitch.h:49`, `celt/mathops.h:43`, `silk/main.h:45`, `silk/SigProc_FIX.h:46`), although `OPUS_ARM_PRESUME_NEON_INTR` stays. Only the neural networks keep NEON (`dnn/vec.h:40`). So the feature is not turned on.

The way out is that feature for ARM only, plus `-DOPUS_ARM_MAY_HAVE_NEON -DOPUS_ARM_MAY_HAVE_NEON_INTR` for the C compiler. libopus then calls the NEON code directly. Nine of its files, compiled for aarch64 with clang, confirm this: with the feature alone the calls to NEON functions are gone, with the two macros they are back, and in both cases nothing calls `opus_select_arch`. A 32-bit target also needs NEON in its Rust target features. The Android milestone must build all of it this way and measure it on a phone.

## Cost

Elapsed time per packet in µs, measured on the 16-thread development PC while other work used about half of its processors. The input was 10 s of recorded speech.

| Call | 10 ms: median | p99 | max | 20 ms: median | p99 | max |
|---|---|---|---|---|---|---|
| **Speech coder, 40 kb/s** | | | | | | |
| Encode | 93 | 167 | 824 | 167 | 290 | 342 |
| Decode | 14 | 22 | 179 | 42 | 56 | 208 |
| Plain PLC | 13 | 17 | 53 | 23 | 32 | 183 |
| Deep PLC, first frame | 512 | 682 | 1426 | 591 | 706 | 930 |
| Deep PLC, following | 65 | 106 | 143 | 130 | 156 | 189 |
| FEC decode | 12 | 16 | 41 | 27 | 43 | 58 |
| **Low delay, 72 kb/s** | | | | | | |
| Encode | 31 | 51 | 117 | 61 | 73 | 205 |
| Decode | 10 | 17 | 100 | 20 | 30 | 157 |
| Plain PLC | 6 | 16 | 29 | 10 | 20 | 31 |
| Deep PLC, first frame | 400 | 569 | 739 | 543 | 737 | 994 |
| Deep PLC, following | 62 | 87 | 142 | 121 | 187 | 643 |

With all processors busy with other work, the medians were at most 1.4 times as high, and the first deep frame took at most 2.1 ms.

Repeat it with `cargo bench -p brmble-engine --bench codec [-- speech.s16]`.

**libopus must be optimised.** On Windows, the crate `opusic-sys` builds it without optimisation in a plain release build. The profile override in the root `Cargo.toml` prevents that. Without it, the first deep frame takes 3 to 4 ms and each following one about 650 µs.

### The first deep frame

Its cost cannot be spread or avoided through the documented interface of libopus 1.6.1.

- **Read in the source:** decoding a good packet only stores its samples (`lpcnet_plc_update`). The first concealment then analyses the stored audio: up to 15 frames of 10 ms after speech packets, 4 or 5 after low-delay packets. No request exists to do this earlier. `PLC_SKIP_UPDATES` in `lpcnet_plc.c` looks like a switch for it, but nothing uses it.
- **Measured:** with the speech coder the frame costs 0.2 ms after a single good packet, and 0.5 to 0.7 ms after 14 or more. With low delay it costs 0.3 to 0.45 ms in every case. Filling the first lost frame with plain concealment does not help: the first deep frame after it costs the same.

What milestone 3 can do:

- Use FEC when the next packet is there.
- Let only some talkers start deep concealment in one round, and give the others plain concealment until the next. Switching is free of edges.
- Conceal before it is needed, on a copy of the decoder outside the audio thread. libopus allows copying its state (192 kB, 5 to 8 µs), and the result was identical to the sample. The full price is then paid for every prediction, also when the packet still arrives. The module does not offer this yet.

## Tests

| File | Content |
|---|---|
| `tests/codec.rs` | Round trip at every packet duration and 14 bitrates from 8 to 510 kb/s, delay, changes of settings, reset, equal output on any thread, wrong use |
| `tests/mumble.rs` | Packets equal to those of libopus, called as Mumble 1.5.939 calls it, at every packet duration and every step of Mumble's slider (8 to 192 kb/s). It uses the libopus of this workspace, so a Mumble release with another version can still differ. |
| `tests/loss.rs` | FEC against concealment, edges, choice per frame, fading out |
| `tests/packets.rs` | Broken, unusual and stereo packets |
| `tests/no_alloc.rs` | No allocation after construction. Only the Linux build also counts allocations inside libopus. |
