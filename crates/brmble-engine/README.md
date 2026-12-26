# brmble-engine

The audio engine without I/O. The crate opens no device or socket, reads no clock and starts no thread.

| Module | Content |
|---|---|
| `codec` | Opus for one talker: mono, 48 kHz, `f32` samples with full scale at ±1 |
| `playout` | From received packets to one stream of samples: jitter buffer per talker, concealment, mixer |
| `output` | The queue between the playout thread and the device callback |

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

## playout

```rust
use brmble_engine::{output::output_queue, playout::*};

let mut playout = Playout::new(PlayoutConfig::default())?; // all memory, about 0.35 MB per talker
let (mut writer, mut reader) = output_queue(4800);

// Playout thread, once per period of the device:
playout.insert(&Received { talker, sequence, last, opus, arrival }); // every packet that came
playout.fill(&mut writer, period, now, budget);

// Device callback, any block size:
reader.read(&mut samples);
```

### Who does what

```text
network thread ──packets──► playout thread ──samples──► device callback
                bounded      insert, fill    bounded     OutputReader::read
                queue        decode, conceal queue       copies, nothing else
```

- **The callback** copies samples. What is missing becomes silence and is counted (`OutputWriter::missed`).
- **The playout thread** wakes after each callback, takes all packets that came and calls `fill`, which brings the queue back to `period`. That is the time it has for its work. It is also delay, about 5 ms with a fast device; how much of it deep concealment may use is [the budget](#the-budget-for-deep-concealment).
- **The packet queue** is not in this crate. `brmble-client` has one of 512 packets, whose fields are those of `Received`.
- After `Playout::new` nothing allocates, locks, logs or waits. `tests/no_alloc.rs` proves the first, on Linux also for libopus.

### One talker

Two scales of time meet in `playout/stream.rs`. The *position* of a sample comes from the packet number, the *clock* counts the samples that were played, and playback keeps an offset between them. All that the jitter buffer does is choose that offset.

- **Target delay** (`playout/delay.rs`). For every packet of the last seconds the buffer knows with which offset it would have been in time. It takes the offset with the best balance: one percent of late packets counts as much as `loss_cost` of delay. Lost packets do not count, because waiting would not bring them back.
- **A longer delay** is followed as soon as nothing came in time for 30 ms. Playback goes back to the late packets, over the concealment that took their place.
- **A shorter delay** is followed when the old packets leave the window. Up to 15 ms goes by playing 0.4% faster, which also corrects clocks that drift. More than that goes by taking out whole pitch periods, in silence if possible.
- **A stall** is not followed. Its packets come too late and are dropped, and playback goes on where it would have been.
- **The start of speech** is never cut off, however late it comes.
- **Numbers from the network** can wrap, repeat, or start again. One that does not fit is ignored until a second one agrees with it. A number that was used before for other contents does not fit either: official Mumble counts from 0 again when its sound input restarts. A copy of a packet always has the same contents.

| State | Until |
|---|---|
| Silent | A packet comes |
| Playing | The packet that is marked as the last, 120 ms without any packet, a jump in the numbers, or `remove` |
| Fading out, 5 ms | The end of the audio that is ready |

A talker keeps the place for 60 s of silence. If all places are taken, the one who has been silent longest makes room; if everybody is talking, the new packets are refused and counted.

All delays are in one type, `DelayConfig`.

### Lost packets

In this order: the copy in the next packet, if that packet is there and has one; deep concealment, if the budget allows; plain concealment. Between 60 and 120 ms the concealment fades out. A packet that comes while its concealment still plays takes over from there.

With `wait_for_fec`, playback waits one packet longer while packets are being lost, so that the copy is there in time. It is off until milestone 5 turns on FEC in our encoder. Mumble never sends copies.

### The budget for deep concealment

The first deep frame of a gap is expensive, and one lost packet can hit everybody at once. `render` and `fill` therefore take a `Budget`: how many talkers may begin, and how many deep frames there may be in total. The others get plain concealment for that round and begin in the next one, the loudest first. Whoever already uses it goes on, which is cheap. Every deep frame is paid for, also a second one of the same talker in one round, and a new gap after a packet that came just in time counts as a start.

**Use 2 starts per round for up to 10 talkers.** `Budget::fit` calculates it for other cases from the time there is and three measured costs; measure those at the start of the client. These gave 2 starts and 12 frames for 10 talkers in 5 ms: 70 µs per talker, 1400 µs for a start, 150 µs for a frame after it.

Time of one round for 10 talkers who all lose the same 4 packets, in µs, only the rounds with that gap:

| Starts per round | p50 | p99 | p99.9 | max | Share of deep concealment |
|---|---|---|---|---|---|
| 0 | 200 | 254 | 288 | 429 | 0% |
| 1 | 777 | 1018 | 1048 | 1108 | 25% |
| 2 | 1268 | 1686 | 1791 | 2017 | 50% |
| 3 | 1588 | 2192 | 2300 | 2498 | 70% |
| no limit | 740 | 5434 | 5657 | 6418 | 100% |

[measured with `cargo bench -p brmble-engine --bench playout`, 30,000 rounds each, Ryzen 7 9850X3D with 8 threads that only keep it busy next to the other work, process at high priority as an audio thread would be. A second run without those threads gave at most 6% less for the p99.9.]

The gate is a p99.9 below 5 ms, half of a period of 10 ms. Without a limit it fails. Two starts leave a factor of 2 for slower machines: an earlier run on a busier PC gave 2048 µs. **At normal priority it is not safe on this busy PC:** with 2 starts the p99.9 was 3.7 ms in one run and 15 ms in the next, and even without deep concealment one round took 10 ms. So the playout thread needs the priority of an audio thread.

- **Waiting a round costs nearly nothing.** If deep concealment always began one frame late, PLCMOS changed by -0.01 [-0.03, 0.00] on N3-5 and +0.01 [0.00, 0.03] on N4. [measured, 196 clips each]
- **So concealing ahead on a copy of the decoder is not built.** It would cost a first deep frame for every packet of every talker, about 5% of a core each [inferred], to save at most that 0.01. With 10 talkers in the same gap the last ones wait 4 rounds, so a short gap is over by then; they lose at most the gain in the next point.
- **Deep concealment itself gains little:** +0.08 [0.06, 0.12] PLCMOS over plain on N3-10, +0.03 [0.02, 0.05] on N3-5, and -0.03 [-0.05, -0.01] on N4, where gaps last up to half a second. [measured] It is on, because short gaps are the common case. Switching it off, with `ConcealConfig::deep` or `Budget::NONE`, is a real option for slow machines and phones.

### Output

`mixer.rs` adds the talkers with their volume in `f32`, which has unlimited headroom. `finish` is the last step and the only place that limits the sum, now by cutting it off as Mumble does. **The limiter of milestone 5 goes there.**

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

`playout` therefore lets only some talkers start in one round, see [the budget](#the-budget-for-deep-concealment). Concealing before it is needed, on a copy of the decoder, would also work: libopus allows copying its state (192 kB, 5 to 8 µs), and the result was identical to the sample. It is not built, for the reasons given there.

## Tests

| File | Content |
|---|---|
| `tests/codec.rs` | Round trip at every packet duration and 14 bitrates from 8 to 510 kb/s, delay, changes of settings, reset, equal output on any thread, wrong use |
| `tests/mumble.rs` | Packets equal to those of libopus, called as Mumble 1.5.939 calls it, at every packet duration and every step of Mumble's slider (8 to 192 kb/s). It uses the libopus of this workspace, so a Mumble release with another version can still differ. |
| `tests/loss.rs` | FEC against concealment, edges, choice per frame, fading out |
| `tests/packets.rs` | Broken, unusual and stereo packets |
| `tests/playout.rs` | Order, copies, wrapped and absurd numbers, ends of speech, places for talkers, volume, the budget, the output queue; and random series of packets and calls, which must never panic, grow or give invalid samples |
| `tests/no_alloc.rs` | No allocation after construction. Only the Linux build also counts allocations inside libopus. |
