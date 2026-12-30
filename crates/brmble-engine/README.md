# brmble-engine

The audio engine without I/O. The crate opens no device or socket, reads no clock and starts no thread.

| Module | Content |
|---|---|
| `codec` | Opus for one talker: mono, 48 kHz, `f32` samples with full scale at ±1 |
| `capture` | From the microphone to packets: frames of 10 ms, when to send, encoder |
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
| `conceal(Concealment::Plain, out)` | Cheap. What Mumble does, and `playout` by default. |
| `conceal(Concealment::Deep, out)` | A neural network. With libopus 1.6.1 it is [often far too loud](#lost-packets), and the first frame is expensive, see [below](#the-first-deep-frame). |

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

### A copy of an older packet

`codec::copies` puts the packet from two places back into the padding of a packet, as an [extension of Opus](https://datatracker.ietf.org/doc/draft-ietf-mlcodec-opus-extension/). `Copier` makes such packets and `Opened` takes them apart:

| Bytes | Meaning |
|---|---|
| First byte of the packet, with code 3 | A number of frames follows |
| `0x41` | One frame, and there is padding |
| Length of the padding | 255 stands for 254 bytes and one more number |
| The frame | As it was |
| `121 << 1 \| 1` | The padding is an extension with number 121 and a length. 120 to 126 are for experiments; libopus uses 124 and 126 |
| Length of the rest | 255 stands for 255 bytes and one more number |
| `B`, `1` | Whose experiment it is, and its version |
| The older packet | As it was |

- **It costs 6 bytes and the copy,** only for packets of 10 ms with one frame.
- **For any other decoder nothing changes.** libopus gives the same samples with and without the copy, and its own reader of extensions finds the same bytes as ours, also in random padding. Both are tests. Whether official Mumble plays such packets well has not been tried yet, so nothing sends them by default.
- **`Opened::of` checks all that comes in.** All lengths must fit in the packet. The copy must be a valid packet of one frame of 10 ms with as many channels as its carrier, and it cannot have a copy itself. Otherwise it is a packet like any other.

### Known edge after a gap

Concealment joins the audio before a gap without an edge, and frames of both kinds can alternate. After a gap in `LowDelay` packets the audio also continues smoothly. After a gap in packets of the speech coder there is a small jump, 2 to 6 times the sharpest edge in a held vowel; leaving the gap silent gives 36 to 54 times. libopus does this itself, after plain and deep concealment and after FEC, also when it is built without deep PLC. The jitter buffer could fade there.

### Left out

- **DRED**, in both directions, and libopus is built without it. Milestone 5 tried it with a later libopus and deep concealment: [no gain on N4 and a small one on N5](../brmble-testkit/compare/README.md#copies-inside-the-present-rate-and-dred), so look again only if there is a reason. Two faults of 1.6.1, repaired after it [read, not tested]:
  - *Encoder, read in the source:* it reads outside an array. `activity_mem` holds 416 bytes (`src/opus_encoder.c:140`). `latents_buffer_fill` grows to 52 (`dnn/dred_encoder.c:110`), so the search for the end of a silence (`dnn/dred_encoder.c:303`) reaches offset 51, where `dred_voice_active` reads the bytes 408 to 423 (`dnn/dred_encoder.c:271-275`). About a second of silence is enough, at any DRED duration.
  - *Decoder, measured:* after one use of DRED, all later plain concealment of speech packets runs the neural network until a reset. 26 µs became 736 µs, and nothing documented prevents that.
- **LACE and NoLACE**, which change speech that was not lost. They start at decoder complexity 6; this module uses 0, and 5 only during deep concealment.

### Required before Android

On ARM with Linux or Android, libopus reads the file `/proc/cpuinfo` on the audio thread: at every change from a low-delay packet to a speech packet, and in `Decoder::reset`. There `silk_reset_decoder` calls `opus_select_arch` (`silk/init_decoder.c:53`), which opens the file (`celt/arm/armcpu.c:106-113`). On x86 it asks the processor.

The feature `no-runtime-feature-detection` of `opusic-sys` removes the file access, but also the NEON code of both coders, on aarch64 as well. It takes away `OPUS_ARM_MAY_HAVE_NEON_INTR`, without which libopus does not include that code (`celt/pitch.h:49`, `celt/mathops.h:43`, `silk/main.h:45`, `silk/SigProc_FIX.h:46`), although `OPUS_ARM_PRESUME_NEON_INTR` stays. Only the neural networks keep NEON (`dnn/vec.h:40`). So the feature is not turned on.

The way out is that feature for ARM only, plus `-DOPUS_ARM_MAY_HAVE_NEON -DOPUS_ARM_MAY_HAVE_NEON_INTR` for the C compiler. libopus then calls the NEON code directly. Nine of its files, compiled for aarch64 with clang, confirm this: with the feature alone the calls to NEON functions are gone, with the two macros they are back, and in both cases nothing calls `opus_select_arch`. A 32-bit target also needs NEON in its Rust target features. The Android milestone must build all of it this way and measure it on a phone.

## capture

```rust
use brmble_engine::capture::*;

let mut capture = Capture::new(CaptureConfig::default())?; // all memory

// Thread of the microphone, after every wake-up, for every block:
capture.push(&Input { samples, time, arrived: now, lost, first }, &mut |packet| {
    session.send_voice(now, packet.sequence, packet.opus, packet.last);
});
```

`arrived` is the moment that the block was read, on the clock of `time`. The other fields of `Input` are those that `CaptureReader` of `brmble-device` gives. Numbers in this section come from recorded speech, see [how they were measured](#how-this-was-measured).

### Delay

A packet is made in the call that brings its last sample. Nothing waits for a clock.

| Part | Ours | Mumble, tuned for low delay |
|---|---|---|
| Frame: the first sample waits for the last one | 10 ms | 10 ms [read] |
| Block of the device that does not end with a frame | 0 with blocks of 10 ms; mean 3, at most 6 ms with 7 ms; mean 1, at most 2 ms with 3 ms [measured] | 0 with blocks of 10 ms [read] |
| Processing | 0, or 10 ms with [noise suppression](#noise-suppression) | **10 ms**, also with noise suppression off [measured] |
| Encoder and the rest, time to compute | 0.04 ms, 99.9% below 0.3 ms [measured, `cargo bench --bench capture`, on a busy PC] | About the same [inferred] |
| Look-ahead of Opus from 64 kb/s | 2.5 ms | 2.5 ms [read] |
| **Sum** | **12.5 ms** | **22.5 ms** |

- **Mumble's 10 ms** come from `speex_preprocess_run`. It runs on every frame, because the gain control is always on, and its windows overlap by a whole frame. Its output was 480 samples late with SpeexDSP 1.2.1 and the settings of Mumble 1.5.939.
- **A microphone should give blocks of 10 ms**, or of a length that divides 10 ms. The shortest period that Windows offers is often no good choice: with 7 ms packets leave unevenly, and the receiver has to cover that. In the simulator it cost 10 ms from mouth to ear in N0 and N1, 3 ms here and 7 ms there, and 4 ms in N2.
- **What always waits is left out.** If the first block is shorter, as after a conversion from 44.1 kHz, every later block would leave a rest behind. That rest goes in the next silence.

### When sound is sent

| | Starts | Ends |
|---|---|---|
| `Continuous` | At once | Only by `mute` |
| `PushToTalk` | 20 ms before the key was pressed [proposal] | At the release. Who still speaks then has until the end of the word, at most 200 ms [proposal]. More than 100 ms of lost sound end that too, and so does the caller when it shows the user as silent |
| `VoiceActivation` | At the first sound of the word, up to 100 ms before it was recognised | 300 ms after the last speech [proposal] |

The values marked as a proposal are for the owner to decide, see questions 7 and 8 in [PLAN.md](../../docs/PLAN.md#open-questions-for-the-owner).

`mute` is for everything that keeps the user from being heard: also deafen, suppression by the server and no connection. It takes effect in the call: one packet that fades out ends the utterance, and nothing that is recorded later leaves. After `unmute(now)` only sound from `now` on is used.

### What may leave

Nothing leaves that the user did not allow, to the sample. `capture/permission.rs` is the only place that decides it. It keeps what the user did with the time of it, on the clock of the microphone, and answers for the moment that a sample was recorded:

- not before `unmute`, and not after `mute`;
- under push-to-talk only from 20 ms before a press until its release, or until the end of the word after it;
- by the rule that held then: what was said with the key up does not leave after a change to voice activation.

Each sample is asked about when it goes from the time line of the recording (`line.rs`) to the sound that waits for the encoder (`tape.rs`). Looking back, catching up, filling long packets, fading over gaps and the automatic volume all come after that, so they have nothing else to work with. A piece that may not leave is silence, and the sound around it fades out and in.

What the user did can reach `Capture` late or in the wrong order, and a clock can be wrong: after sleep, or with another device. So privacy does not depend on the time that comes with it:

- **A restriction counts at once for everything that has not left.** `mute` takes no time at all. `release` and a stricter `set_transmit` hold from their time on, and for all sound that comes in after the call, whatever their time says. If sound of after that time waits already, also in a packet that is half full, it is taken back and the packet fades out. The line remembers the times of at least the last 110 ms. More can wait if the packets become longer in the first tenths of a second of an utterance: up to 150 ms. If a restriction is from before all that is remembered, everything that waits is taken back.
- **A permission counts for sound that comes in after it.** `unmute`, `press` and a looser `set_transmit` never open sound that came in before the call, except the 20 ms that belong to a key press, and those end at the last restriction. A press from before the last release came too late and changes nothing. If two changes of the rule come in the wrong order, the stricter one stays.
- **A block cannot be from after it came.** Some devices say so: a Shure MV6 gives the moment at which a block of 10 ms ended for the moment at which it began. Then up to 10 ms from before `unmute` or a key would count as sound from after it. So `stamps.rs` takes the time back until the last sample is not from after `arrived`, and does the same with the blocks after it. What is left is how long the fastest of the last 100 to 200 blocks was on its way, because nothing shows that: with a time that is 0 to 10 ms too late, nothing from before leaves if that is 0 ms, at most 1 ms if it is 1, and at most 3 if it is 3 [measured, `tests/permission.rs`].
- **Sound does not get younger because it comes late.** A block follows on the one before it, so it ends at most its own length later, and a thousandth more because a clock can be slow. If blocks come late and all at once from a device that has no time for them, that is all that is certain. So every sample has two times: the latest at which it can have been recorded, and what the device says, in the order of arrival. What opens has to agree with the first, and what closes with the second. After one to nine blocks at once, at most 0.06 ms from before `unmute` or a key leaves. When each block simply followed on the end of the one before, that was 20 ms after three and 80 ms after nine [measured, `tests/permission.rs`].
- **Sound that comes in while muted is not kept.** The detector hears it, for the meter and the level of the noise. After that only silence is left of it.

The price is small: a release is known up to one block before the sound of that moment is there. That sound only leaves if somebody was speaking, as part of the 200 ms that the end of a word gets.

`tests/permission.rs` has a model of these rules that knows in which order things came in. It checks random series of blocks, gaps, keys, mutes, rules and formats, with late events and wrong clocks, in two ways. A tone of 15 kHz marks everything that was forbidden when it came in, and may not be found in windows of 1 ms before the encoder or in the decoded packets. And the same series runs twice, with the opposite sign in the forbidden sound only: what the encoder gets has to be equal to the last bit. That finds a single sample, and it is the only one of the two that sees whether something was taken back. Where the detector has a say (voice activation, catching up, the end of a word after the key) the other sign can move a decision by a frame, because its filters remember a bit of what they heard before; those runs are left out. In 400 random series that was 18 of 1,194 comparisons, and none of 1,203 without the detector.

**Every series also runs with [copies](#a-copy-of-an-older-packet).** A copy brings older sound along, so that sound has to be allowed when the copy leaves too, and not only when its packet left. Each copy has to be the packet from two places back in the same utterance, to the last bit, and its sound is compared like that of any packet. After a mute one packet may still leave, and that one may have no copy. A mute, a key that goes up and a stricter rule come at each of the 480 places in a packet, the last two also 23 ms late. In 7,140 comparisons there and 4,505 of random series, with 88,631 copies, none had forbidden sound. [measured] Without the line that forgets the copies when something ends an utterance, the tests for all three fail. With the suppression, sound that had left still changes the last bits of a later copy, because [the filter against rumble rounds](#noise-suppression). The tests allow less than 0.00001 of that, only in packets that went through the filter. That is no upper limit, so now and then a random series fails by it; the text at `TRACE` in that file says how to recognise it. **Sound that never left has no such limit:** if only that is another sound, every packet and every copy is the same to the last bit, whatever is on. `Faults::ducks_for_taken_back` is only found by that. Without the suppression that also holds for the pauses that voice activation did not send, even if something later did leave (`Faults::volume_hears_pauses`).

Every utterance ends with a packet that is marked as the last, has real sound in it and fades out. The encoder starts fresh with the next one. Numbers count frames of 10 ms, on through silence, and start again after 5 s of it, as in Mumble.

### Voice activation

The detector compares five frequency bands with their own quietest moment of the last two seconds. Only the difference counts, so it needs no threshold from the user and works the same with a quiet microphone. A voice has to stand out for 40 ms. That keeps out clicks that are short or not much louder than the room, and not the others. With noise at -60 dBFS no click of a mouse opened the microphone, but a loud one of a key did: 15 of 40 of 32 ms, and all from 45 ms. **On a microphone that is silent between sounds nearly every click of 32 ms or longer opens it,** because there every bit of it stands out: 33 to 40 of 40, of 25 ms 6 to 26, and of 16 ms none (measured, with made clicks that have the sound and the level of the first real ones in the [test kit](../brmble-testkit/README.md)). A gate or a noise filter in front of Brmble makes such silence, and some microphones have one inside.

That is late, so sending starts further back. From then on one packet leaves per 10 ms, with the number that belongs to that moment, so a receiver sees nothing unusual; the sound in them is behind. It catches up by leaving out pitch periods and pieces of noise. The delay is 48 ms at first (median; at most 100 ms). It is below 5 ms after 0.1 s (median) and 0.32 s (p95).

Share of the words that lost more than 20 ms at their start, and noise that was sent, for 24 speakers in 8 kinds of noise. Mumble's rule is `encodeAudioFrame` with a hold time of 200 ms. The user sets its threshold; these are two of the three that were measured. -60 dBFS cut nothing in the quiet room, but opened for noise 7.7 times a minute there.

| Noise (SNR) | Ours: cut starts | opened by noise, per minute | Mumble, -48 dBFS | | Mumble, -36 dBFS | |
|---|---|---|---|---|---|---|
| Quiet room (40 dB) | **1.3%** | 2.0 | 21.7% | 1.9 | 63.5% | 0.0 |
| Fan (20 dB) | **23.0%** | 0.0 | 0% | always open | 65.2% | 0.0 |
| Fan (10 dB) | **57.8%** | 0.0 | 0% | always open | 0% | always open |
| Office (20 dB) | **7.0%** | 14.3 | 0% | always open | 67.0% | 4.3 |
| Living room (20 dB) | **3.5%** | 9.5 | 0.9% | open 89% | 68.7% | 2.3 |
| Kitchen (15 dB) | **5.7%** | 8.6 | 0% | always open | 53.5% | 7.4 |
| Other people talking (20 dB) | 0.9% | open 98% | 0.4% | open 99% | 74.8% | 0.1 |
| Keyboard | **0.4%** | 6.1 | 5.2% | 11.3 | 42.6% | 29.5 |

- **Mumble's defaults** (0.98 and 0.80, by amplitude) never opened for speech at a normal level. Its wizard has to run first. Its other rule, the speech probability of Speex, cut 44% of the starts in the quiet room.
- **A microphone that is 30 dB quieter** changed our numbers little: 4.3% in the quiet room, 13.5% over all noises instead of 12.4%. A fixed threshold has to be set again.
- **Ends** were cut in 0.9% of the cases. The hold time of 300 ms comes from the calibration speakers: a prototype cut 0.5% of the ends with it, and 3.0% with the 200 ms of Mumble.
- **Changing noise** is still sent: 45% of it in an office, 33% in a living room and 40% of a keyboard. [Below](#noise-against-cut-starts) is what a stricter setting costs, and why Mumble's 3% is no better choice.
- **Known limit: a microphone that loses much of its sound can open late or never**, if somebody speaks from the first moment. With 10 to 79% lost in a regular rhythm, and 2 to 20 ms of sound between the gaps, it took more than 1 s in 57 of 456 patterns. In 9 of those it did not open at all in 12 s. After 2 s of quiet these were 2 patterns, both never (measured, one synthetic voice). A frame with a hole seems quieter than it is, so four clear ones in a row become rare (inferred). Keeping frames that are more than half empty out of the level of the noise is no remedy: then 36 patterns never opened. **Such a microphone can also open by itself:** steady white noise of -66 dBFS (RMS), without a voice, opened it in 5 of these patterns, all with 64% lost or more, and in 24 of 456 with gaps of random length, from an average loss of 37% up (measured).
- **What catching up costs** is a lower ViSQOL and nothing that PLCMOS can find. [Below](#what-catching-up-costs) is why it stays.

#### Noise against cut starts

Mumble at -36 dBFS sends 3% of the noise in an office, but cuts 67% of the starts there. So both have to be compared at the same share of cut starts. Every cell is that share, then the part of the noise that was sent, on the evaluation speakers (measured).

| | Quiet room | Fan (20 dB) | Office | Living room | Kitchen | Keyboard |
|---|---|---|---|---|---|---|
| `above_noise` 0 | 1.3%, 2% | 20%, 0% | 4.3%, 61% | 1.7%, 53% | 3.5%, 19% | 0.4%, 57% |
| 3 | 1.3%, 1% | 22%, 0% | 6.1%, 52% | 2.2%, 40% | 4.8%, 15% | 0.4%, 49% |
| **5, the default** | 1.3%, 1% | 23%, 0% | 7.0%, 45% | 3.5%, 33% | 5.7%, 13% | 0.4%, 40% |
| 7 | 1.3%, 0% | 25%, 0% | 9.1%, 28% | 3.9%, 27% | 6.5%, 13% | 0.4%, 33% |
| 9 | 1.7%, 0% | 30%, 0% | 12%, 14% | 7.0%, 23% | 7.8%, 12% | 0.9%, 27% |
| 12 | 4.8%, 0% | 54%, 0% | 24%, 9% | 17%, 7% | 32%, 8% | 3.0%, 21% |
| Mumble, -44 dBFS | 36%, 0% | 0%, 100% | 0.4%, 100% | 10%, 68% | 4.3%, 89% | 7.4%, 68% |
| Mumble, -40 dBFS | 48%, 0% | 1.7%, 89% | 30%, 34% | 36%, 35% | 31%, 42% | 14%, 63% |
| Mumble with noise suppression, -54 dBFS | 11%, 1% | 17%, 11% | 1.7%, 78% | 0.9%, 79% | 8.3%, 25% | 3.5%, 69% |
| Mumble with noise suppression, -48 dBFS | 24%, 0% | 33%, 1% | 11%, 55% | 6.5%, 63% | 22%, 13% | 5.7%, 68% |

- **At equal cut starts ours sends less** in all six, and with a fan at 10 dB. At the 7.0% of the office Mumble sends 65% with its noise suppression and 85% without (on a straight line between its settings), ours 45%.
- **Other people talking** is the exception. Ours sends 98% and so does Mumble. A user of Mumble who speaks loudly can set a threshold above the others; at -40 dBFS that sent 39% and cut 31%. Ours has nothing like it, because it does not compare a voice with that of the user.
- **From 16 on the microphone never opens.**
- **Tried and left out:** a voice has to be within 10 dB of the usual level of the speaker. It halves the noise of the office to 23%, but cuts 4.8% of the starts in the quiet room instead of 1.3%. `above_noise` 7 brings the office to 28% and leaves the quiet room alone. A hold time of only 100 ms until 100 ms of speech were heard, on top of the 10 dB, brings the office to 17% and cuts more ends in a loud fan (7.0% instead of 4.8%).

Taking the noise out of the sound is another matter, and comes with noise suppression.

#### What catching up costs

216 utterances in the quiet room, evaluation speakers, first 2.5 s of each (measured, mean with 95% interval). The difference with the first row is taken per utterance.

| | ViSQOL | PLCMOS | Mean delay | Behind for (median) |
|---|---|---|---|---|
| **As it is** | 3.81 ±0.05 | 3.92 ±0.05 | 3 ms | 0.24 s |
| At most one cut per 40 ms of voice | +0.09 ±0.03 | -0.01 ±0.01 | 5 ms | 0.34 s |
| At most one cut per 100 ms of voice | +0.21 ±0.04 | -0.01 ±0.02 | 9 ms | 0.59 s |
| Only between words | +0.18 ±0.05 | +0.01 ±0.02 | 19 ms | 1.0 s |
| Never, so the delay stays | +0.76 ±0.04 | +0.01 ±0.03 | 64 ms | To the end |
| No look back: the start of the word is missing | +0.74 ±0.04 | -0.01 ±0.02 | 0 ms | 0 |

- **ViSQOL dislikes the changed timing, not the sound.** It compares moment by moment. Against an original whose timing was changed in the same way, all three of catching up, never catching up and no look back get 4.58 to 4.60. The same change of tempo by Rubber Band, a tool for exactly that, gives 3.83 instead of 3.81, so better cuts would hardly help.
- **It does not notice a missing start** (4.55), so it cannot be what decides here.
- **PLCMOS**, which judges how natural speech sounds, finds no difference in any row.

**Only what is quiet everywhere goes as noise.** Catching up takes out any length where there is only noise: less than six times its power in the quietest moments, or 24 dB below the voice. Each millisecond of the piece has to be below that limit. If a sound begins in it, only what comes before goes. [measured, 2026-12-27, ten minutes of clean sentences (VCTK) and 7 minutes with noise (PLC challenge), voice activation]

| | Only the first and last 5 ms looked at | Each millisecond |
|---|---|---|
| The loudest 1 ms that went as noise, above the limit, clean / noisy | 19.2 / 7.4 dB | 1.9 / 2.1 dB |
| Cuts that took more than 3 dB above it | 36 of 345 / 14 of 194 | 0 of 424 / 0 of 211 |
| Mean delay | 1.82 / 0.64 ms | 1.94 / 0.73 ms |

The table with the scores above is from before that.

So catching up stays as it is. The other ways cost delay or the start of the word, and what they win is mostly that ViSQOL sees the same timing. Both scores are predictions by a computer; nobody has listened.

`Capture::meter` has all that a user interface needs: level, noise, how clearly somebody stands out, whether that counts as speech and whether it is sent. It also says what is wrong with the microphone: `Dead` if it gives only zeros, `Weak` if others will hardly hear the voice. The meter goes on while muted.

### Format

The default is **72 kb/s in packets of 10 ms**, always with the low-delay coding of Opus. `AudioFormat::quickest_within` in `brmble-proto` gives the format for the limit of the server; pass it to `set_format`, at any time. It takes effect with the next packet that is encoded, also if that was begun before, and does not click. A packet that already holds more than the new length gets the shortest one that fits. Longer packets make the listener wait 10 ms more once, and the receiver has to bridge that.

| Limit of the server | Ours | ViSQOL, PLCMOS | Mumble's rule | ViSQOL, PLCMOS | Mumble's extra delay |
|---|---|---|---|---|---|
| 558 kb/s, the default | 72 kb/s, 10 ms | 4.56, 3.84 | The same | The same | 0 |
| 72 kb/s | 43 kb/s, 10 ms | 4.52, 3.77 | 43 kb/s, 10 ms, speech coder | 3.87, 3.68 | 4 ms |
| 64 kb/s | 35 kb/s, 10 ms | 4.47, 3.73 | 49 kb/s, 20 ms, speech coder | 3.94, 3.70 | 14 ms |
| 48 kb/s | 33 kb/s, 20 ms | 4.46, 3.66 | 33 kb/s, 20 ms, speech coder | 3.79, 3.64 | 4 ms |
| 32 kb/s | 24 kb/s, 40 ms | 4.38, 3.53 | 24 kb/s, 40 ms, speech coder | 3.71, 3.54 | 4 ms |

[measured: 48 clips of 8 s from 24 speakers, without loss. 95% intervals: ViSQOL ±0.05 for the low-delay coding and ±0.18 for the speech coder, PLCMOS ±0.1]

- **Servers before 1.5** count the whole Mumble packet and not only the Opus data, so at a limit that is used in full, such as 72 kb/s, a packet counts one byte too many after 164 s in a channel and about 1% could be dropped, with official Mumble as well. [inferred from the code of the server]
- **Not more than 72 kb/s:** 96 kb/s scored 4.58 and 3.87, 128 kb/s 4.58 and 3.88. That is hardly better, and every listener has to download it.
- **10 ms as long as 24 kb/s are left.** Packets of 20 ms save 14 kb/s of overhead and cost 10 ms of delay. At a limit of 64 kb/s that bandwidth changes the scores by +0.05 and -0.01, so it is not worth it. At 48 kb/s only 19 kb/s would be left, which scored 4.15 and 3.45, so there packets get longer.
- **`copies`** puts the packet from two places back into each packet of 10 ms, so the audio takes its bitrate twice. The first two packets of an utterance have none. Neither has the last one after a mute, or if a key or a stricter rule takes back sound that was already here: only that packet may leave then, and nothing from before it. A key that goes up in time takes nothing back, so there the last packet has its copy, as after a pause. Going from 72 kb/s to 43 kb/s with copies and back in the middle of a word makes no click and no jump: the sharpest corner near the 84 changes in 20 s of speech and of a held vowel was at most 1.03 times that without a change, and the level stayed within 0.3 dB of that of the two formats. [measured] A change of the bitrate forgets the packets that are kept for copies, because those of a higher one would make a packet too large. `Format::WITH_COPIES` is as large as the usual format, and `Format::against_loss` gives it for that format only.
- **No FEC.** The low-delay coding has none. With 5% of the packets lost and deep concealment, 43 kb/s scored 4.08 and 3.38, and the speech coder, also without FEC, 3.74 and 3.45. Milestone 5 has to find out from which loss on FEC is worth its delay and quality. `Encoder` can do it already; `capture` cannot.

### Noise suppression

`CaptureConfig::noise_suppression` and `set_noise_suppression` switch it. **It is off by default**, and while it is off it costs no time and no delay. It is RNNoise, in the copy that `brmble-noise` has.

- **It is for steady noise, such as that of a fan. It does not take away the clicks of keys and buttons.** What it does to speech, noise and clicks is measured in [the test kit](../brmble-testkit/README.md#noise-suppression-which-one-keeps-the-speech).
- **It costs 10 ms**, because each frame comes out of the window over itself and the next one. The time in every packet takes that into account.
- **Switching waits for the end of the utterance**, because the delay changes. In noise that keeps the microphone open that end may never come. So after 2 s the utterance is broken off, and the next frame begins a new one. A push-to-talk key ends the utterance itself, so with one it waits for the key. Changing it back in time breaks nothing off.
- **That break is short.** The sound fades out in 2.5 ms, and 7.5 ms are silent. With packets of 40 or 60 ms the silence is 7.5 or 17.5 ms, depending on where in a packet it comes. A listener hears nothing of a held vowel for 11 ms if the sound device asks for 128 samples at a time, and for 18 to 19 ms with 480 or 1024. [measured with made sound, by `tests/suppression.rs`; the listener with packets of 10 ms and a network without delay] Switching on loses no sound. Switching off loses the 10 ms that wait in the filter. With packets of 10 ms another 10 ms are then taken out in small steps, as after every start.
- **The new utterance gets no new permission.** It begins with the frame in which the old one was broken off, and each sample is asked about as always. If the user mutes between the two, there is nothing to go on with.
- **The network hears nothing while it is off, and it may need to hear speech before it takes noise for noise.** All numbers here are for made white, pink and fan-like noise from -35 to -60 dBFS, by a program outside this repository. [measured]
  - After 1 or 2 s of speech, noise of -40 and -50 dBFS was at least 20 dB softer, from half a second to 10 s after the speech (30 clips of the 10 calibration speakers of the audio harness).
  - It does not forget that soon: after a second of made speech it was still at least 57 dB softer when nobody had spoken for 3 minutes.
  - If nobody has spoken yet, sound like that of a fan (air and a hum) was at least 41 dB softer after 2 s, but white noise only 1 to 10 dB. In two of ten series that took more than 29 s. Pink noise got softer at once, but in three of ten series it was only 9 to 18 dB for some seconds. So somebody who holds the talk key and says nothing can send a hiss until the first word.
- **If the microphone loses sound, the noise comes back for a moment.** After a hole of 10 ms it stayed at least 17 dB softer. After one of 30 or 80 ms it was only 6 to 12 dB softer in the first 0.1 s (medians, 2 dB at worst), and at least 17 dB again after 0.2 s. With a hole of 30 ms in each quarter of a second hardly anything is left of the suppression: 3 to 13 dB (medians, 2 dB at worst). [measured, 14 of those clips]
- The detector and the meter get the sound as it comes from the microphone, so voice activation decides the same with and without it.

**It takes about 0.05 ms more per block of 10 ms at first sight, and 0.1 ms as a microphone gives them.** The slowest block in a thousand stays far below half of a period, 5 ms:

| Time per block at 72 kb/s, in µs | p50 without | p50 with | p99.9 without | p99.9 with | max with |
|---|---|---|---|---|---|
| All blocks one after the other, `Continuous` | 35 | 85 | 84 | 166 (125 to 216) | 1922 |
| The same, `VoiceActivation` | 34 | 74 | 80 | 254 (244 to 270) | 828 |
| One block each 10 ms, right after the thread slept | 118 | 220 | 248 | 450 | 1236 |

[measured, Ryzen 7 9850X3D, while other programs used 18 to 25% of the processor. The first two rows: `cargo bench -p brmble-engine --bench capture`, median of 14 runs of 30,000 blocks with the lowest and the highest run, and the highest value of all. The last row: 18,000 blocks each, by a program outside this repository. A real microphone thread also competes with its own program, which is not in here.]

**It has two parts, one on each side of the permission.** A suppressor has to know the room before somebody speaks. One that only hears what may leave cuts 94 of 600 starts if the key goes down 20 ms before the sentence. This one cuts 1, the same as if everything may leave. [measured] But a suppressor also mixes sound of 36 ms, so one that hears everything brings sound from before a key press to after it.

| Part | Gets | Gives |
|---|---|---|
| The network | Everything, also what may not leave | How much of each of 22 bands is speech, for each frame. No sound |
| The filter | Only what may leave. The rest is silence | The sound for the packets |

- The filter forgets all sound when an utterance begins, to the last bit.
- Of the 11 frames that look back can still bring, the gains are kept. So the first word is filtered as if the filter had been open all the time.
- If sound is taken back, the frame before it is taken back too, because the filter mixed the two. At a release that comes late, up to 20 ms from before it are lost with it.
- The last window of the filter can ring for up to 10 ms after the key went up. That is made of sound that was allowed: -87 dBFS at most in the test of the test kit. [measured]
- **What forbidden sound still changes:** the network heard it, so it has an influence on how much noise is taken out of what leaves after it. No sound of it leaves, only the gains depend on it. The network remembers, so that influence has no fixed end.
- **What had left before it was forbidden** cannot be called back. If a restriction comes late, the engine takes back all that waits, and the filter forgets everything. Of what had left, the filter against rumble still has a trace in the last bits. It keeps its memory in `f32`, as nnnoiseless does, and what was rounded there stays in it for as long as there is sound: it did not get smaller in 19 s. That is mostly up to 0.00004 with a loud voice, and up to 0.0006 with a loud hum of 30 Hz and once in 20 s of a voice. With that memory in `f64` it was at most 0.0000002 from 0.2 s on. [measured]

`tests/permission.rs` runs all its series with the suppression too. It has a third way there: what may leave is nothing but zeros and what may not is loud, with the border at each of the 480 places in a frame. Then only zeros leave: after quick mutes, when the 100 ms before a key press may leave after all, and when sound is taken back. For the comparison to the bit the network has to hear the same in both runs, so there it gets made sound (`Faults::other_ears`). The filter gets what it always gets.

If that comparison is not equal, it is done again with only the sound that had not left when it was forbidden, and that has to be equal to the last bit. What had left is measured from the packets, and in doubt it had not. The last two frames that the filter had count as left only if the packets show 60 ms after them in the same utterance. That happens if samples are missing there, and then the filter holds nothing of them any more. In 16,000 random series this was needed 19 times with the suppression, and never without it. In 12,000 more, in which more sound waits than the line remembers, it was never needed. [measured] The test fails if it is needed more than once in 50 series, or if the comparison misses sound that the engine keeps on purpose (`Faults::keep_some`, `Faults::keep_all`, `Faults::keep_at_mute`).

The detector hears everything, so other forbidden sound can move a start, an end or a cut, and then two runs cannot simply be compared. So each comparison is also done with what the detector said in the first run (`Capture::give_the_detector`, only with the feature `faults`). Then all is decided the same, and every other sample is a leak. There the forbidden sound has the other sign, and it is also half, twice and ten times as loud. With what the detector hears itself, all has to be equal up to the first packet of another form. If only the sound of a packet is another one, the test has to show that it is the detector: with what it said in that run and the forbidden sound of the other one, every packet has to come out the same. Three deliberate faults were behind the detector and have to be found: `Faults::shouts`, `Faults::ducks` and `Faults::volume_asks_the_detector`.

### Automatic volume

`CaptureConfig::automatic_volume` and `set_automatic_volume` switch it. **It is off by default.** It makes a soft talker as loud as a loud one, to about -18.7 dBFS of active speech. Mumble brings the same voices to about -18.4. The gain is between -20 and +29 dB, and `Capture::gain` gives it.

- **It costs no delay.** It works on the finished packet, right before the encoder. Peaks do not get above -1 dBFS: it has the whole packet in hand, so it turns down before a peak comes.
- **A peak right at the start of a packet comes too early for that,** because the packet before it has left. Then the gain goes straight down to the peak, by at most 20 dB in 1 ms, and what is still too high gets a flat top. It never makes a step, because that is a click. `tests/volume.rs` tries a peak at 40 places, evenly over the packet, for packets of 10, 20 and 60 ms.
- **Just switched on, the first 10 ms may still be above -1 dBFS.** The limit comes down evenly in that time, because at once it would be a step in a sound at full scale.
- **It hears only what leaves.** So no sound that may not leave has any influence on it, however long ago it was, and sound that is taken back never got there. The detector that opens the microphone hears everything and remembers it, so the volume does not ask it anything. It has a second one, which gets the packets.
- **After a mute it goes back to before what may not have left.** It hears a packet when that is made, and after that the packet can still be thrown away: the user mutes while it waits for the network, and a part of it can be from after the mute. The program says with `Capture::all_left_but` how many packets may still wait, and `Capture::mute` forgets all of those. So after a mute the level is mostly one or two packets older. If the program never says it, the volume begins anew after every mute.
  - The release of the talk key does not go back, because nothing is thrown away there: what was made still leaves.
  - An allowed packet that is lost because a queue or the line is full counts as one that was lost on the way.
  - Not of the volume, but near it: the encoder starts fresh with every utterance, so nothing in it goes over a mute. But the closing packet of a mute can still leave, and it is made with the encoder's memory of the packets just before it, also if those are thrown away.
- **It opens and closes nothing.** Voice activation and the meter keep hearing the microphone as it is.
- **The gain is steady while somebody speaks on.** It follows an average of the power of speech that fades with 10 s of speech: what is 10 s old counts for about a third of what is new, what is 30 s old for a twentieth, and nothing ever for exactly zero. The gain goes up by at most 12 dB per second. In a pause it stays where it is, so it does not raise the noise of the room between the words.
- **A change that lasts has a way of its own:** half a second of speech that is 6 dB louder, or one and a half seconds that are 4 dB softer. If the loud part was only a shout, the old level comes back: half a second of speech is enough that is at most 3 dB louder and 8 dB softer than it, for as long as it is remembered. That is 15 s of speech after the change.
- **What does not count as a voice:** steady sounds, sounds shorter than 0.15 s, such as clicks, and frames of which a part is silent, such as those that fade, or have a hole or a part that may not leave. Some microphones give silence between sounds, and there every click stands out. Without that rule twenty clicks of 60 ms, with nobody speaking, brought the gain to 29 dB. [measured]
- **Somebody else in the room is a voice too.** Speech that is more than 16 dB softer than the level of the user has to go on for 6.5 s before it counts, and when the user is back, so is his level. **The exception is a level that is still remembered:** if the user became louder less than 15 s of speech ago, somebody else who is about as loud as the user was before counts after half a second. That is the price in the table below.
- **Switching counts at once.** The gain moves to or from 0 dB by at most 0.6 dB per frame, so there is no click. Another microphone starts at 0 dB.

**It raises the noise of the room as much as the voice.** Who sends in the pauses too, with a held key or `Continuous`, should have the [noise suppression](#noise-suppression) on as well: Mumble has a filter against noise on by default.

| | Ours | Ours with noise suppression | Mumble 1.5.939, tuned |
|---|---|---|---|
| Level after 15 s, voice at -40, -26 and -12 dBFS | -18.7, -18.7, -18.6 | -18.8, -18.8, -18.7 | -18.5, -18.4, -18.1 |
| Difference between those three | 0.1 dB | 0.1 dB | 0.4 dB |
| Movement of the gain with a steady talker | 0.3 dB | 0.3 dB | 8 dB |
| First 3 s at -40 dBFS | -22.4 | -22.3 | -25.8 |
| 12 dB softer from one moment to the next: the gain stays within 1 dB after | 4.7 s | 4.1 s | Never rests. It is there for the first time after 4.3 s |
| 12 dB louder: the gain is within 3 dB for the first time after | 1.2 s | 1.2 s | 1.8 s |
| After a shout of 1 s, 15 dB louder: gain too low by, 1 to 3 s later | 2.4 dB | 2.1 dB | 3.2 dB |
| Somebody else speaks in the pauses, 12, 20 and 26 dB softer: how far below the user that stays | 12, 21, 26 dB | 11, 19, 26 dB | 5, 13, 20 dB, with its filter against noise |
| Clicks that the guard against peaks makes, per minute | 0.01 | - | 1.1 |
| Moments of 5 ms in which it bends the voice by more than a tenth, per minute | 0.5 | - | 0.4 |
| Delay | 0 | 10 ms, of the suppression | 10 ms |

[measured, by a program outside this repository: ten calibration speakers of the audio harness, means; made steady noise 30 dB below the voice; everything sent. Movement: from the 1st to the 99th percentile within speech, after 15 s. Clicks: sound above 9 kHz, louder than -60 dBFS in 5 ms, from voices without anything above 7 kHz; 70 minutes, soft voices, and voices that become 12 or 15 dB louder. Bent: what no gain that moves within 10 ms explains. Mumble is the source of its filter with its settings, not the program itself, and differs from recordings of it by up to 2.2 dB. **So this says how it works, and is no proof that it is as good as Mumble.** That takes recordings of both, which are not made yet.]

**What is not as good:**

- The flat tops are at -1 dBFS, so a count of samples at full scale does not see them.
- With the noise suppression on, two of the ten voices had one more short jump of more than 3 dB, 7 and 14 s after they became 12 dB louder.
- If a cough or a chair is the very first sound, that sets the level. The first 3 s of the voice were then up to 10 dB too loud, as in Mumble. After a loud cough and with a soft voice (-40 dBFS) they were 8 dB too soft, against 2 dB in Mumble. In the middle of a conversation it hardly matters: only a loud cough with a soft voice made the next sentence softer, by 5 dB, against 11 dB in Mumble. [measured, with made coughs and a made chair]

**Real shouts, laughter, coughs and whispering.** How far the voice after it is from where it is without it: the middle, and the worst in brackets.

| | Ours | Mumble |
|---|---|---|
| Shout of 1.3 s, the next sentence | -4.4 dB (-15) | -7.1 to -7.5 dB (-21) |
| Shout of 6 s, the next sentence | -4.9 dB (-17) | -7.6 to -9.1 dB (-16) |
| Laughter, the first 2 s after it | -1.3 dB (-6) | -2.0 to -2.7 dB (-9) |
| Loud cough between sentences, soft voice, the first 2 s after it | -3.4 dB (-14) | -13.8 dB (-22) |
| **Loud cough as the very first sound, soft voice, the first 3 s** | -11.6 dB (-20) | -5.4 dB (-13) |
| **Very loud, then normal: the first 2 s** | -9.6 dB | -4.4 dB |
| **Normal, then soft: the first 2 s** | -6.6 dB | -2.0 dB |
| **Whispering 3 to 6 s after a normal voice** (level) | -37 and -45 dBFS | -23 and -29 dBFS |
| Samples at full scale that it adds | 0 | up to 70 |
| Share of the shout, laughter or cough that is bent by more than a tenth | 0.0 to 0.8% (1.9%) | 0.0 to 0.6% (2.4%), without its filter against noise |

In the bold rows it is worse than Mumble. The whispering is as loud as in Mumble after about 10 s.

[measured on 2026-12-29 by a program outside this repository, with the source of Mumble's filter and its defaults, noise 30 dB below the voice, and ours without noise suppression. Bent: moments of 5 ms with something that no gain explains that moves within 10 ms. Sounds: AVID version 4 (Zenodo 10524873, CC BY 4.0), ten talkers; VocalSound (Zenodo 14722710, CC BY-SA 4.0), 25 times laughter and 29 coughs, 16 kHz; Thorsten-Voice emotional version 02 (OpenSLR 110, CC0), one talker who whispers.]

**It remembers the level from before for 15 s of speech, and that has a price.** The owner chose this on 2026-12-29 instead of 5 s, knowing that it does not pass the rule that was written down before the measurement. That rule asked that nobody else in the room becomes louder sooner than with 5 s (rule B), and that fails in 20 of 25 cases. By the level alone it cannot tell the user who calms down from somebody else who is as loud as the user was before.

| | 5 s of memory | 15 s, as it is now | Mumble |
|---|---|---|---|
| The user was 17 dB louder for 11 s and calms down: his voice is within 3 dB again after | 9.3 s (worst 15.2) | 0.9 s (worst 2.8) | - |
| **The price:** the user became 17 dB louder and stays so, and 8 to 20 s later somebody else speaks as loud as the user was before. That person is 6 dB louder after | 3.5 s, or not within the 8 s that he speaks | 0.6 to 0.9 s | 1.2 to 1.3 s |

- That person then becomes 12 to 22 dB louder, about as loud as the user was. When the user speaks again he is too loud for about 1.4 s, and for up to 9 s in the worst case.
- In the first 5 s of speech after the change it is like that with 5 s of memory too, and in Mumble always.
- Somebody 17 dB softer than the user, who stays as loud as he was, changes nothing: the gain is the same in every frame.

[measured on 2026-12-29 by a program outside this repository, simulated: ten calibration speakers, middle of the ten. All cases are in #107]

**Not measured yet:** the time that it takes on a calm PC. On one in use that was lost in the spread: -2 to 13 µs more per frame in three runs.

**The first Brmble had this wrong** (brmble/brmble#457, "choppy"). It gave each 10 ms its own gain, without looking at the one before. With the same voices that gain jumped by up to 12 dB from one block to the next, and the pauses came 12 dB closer to the voice [measured]. `tests/volume.rs` has that rule as a deliberate fault (`Faults::gain_per_frame`), and it has to be found.

`tests/permission.rs` runs all its series with the volume too. And for three minutes, with a held key and with `Continuous`, shouts, whispers or hiss come while nothing may leave: the packets are the same to the last bit as with silence there. With a volume that hears what the microphone hears (`Faults::volume_hears_all`) that test fails. Another one throws packets away, as at a mute that the thread of the microphone hears of late: whatever was in them, the packets after it are the same to the last bit. It fails if the volume does not go back (`Faults::volume_keeps_unsent`), and if the program says that they left. **Sound that had left may make a later copy louder or softer, by any amount.** The volume learned from it when it was allowed, and a copy is a packet that was sent before, so it tells nobody more than that one did. There was a limit of 1% for this, but none fits: in one random series one frame of speech more or less moved the first step of the gain, and that made 7% [measured]. So now the tests ask three things. What is in the copy without the volume has to be the same to the last bit. With the volume it has to be that with another gain, and nothing else: less than 0.000001 may remain (`Faults::volume_echoes`). And with only the other sound that had not left, the copy has to be the same to the last bit, so its gain too. The second question is also asked of every other packet that differs only by what had left.

### Place for echo cancellation

`capture/processing.rs` is where echo cancellation goes. It is empty, and stays so in phase 1: [ours did not pass](../brmble-testkit/README.md#the-verdict-not-passed). `sonora` 0.3.0 would add about 9 ms, measured as the shift with the best correlation over 20 s of speech, and 51 µs per frame (median). The delay is not exact, because the filter changes the shape of the sound. It should be off unless it is needed.

### How this was measured

The speech is VCTK, with parts of DEMAND as noise and a synthetic keyboard, all mixed by a script outside this repository. Settings were chosen on 10 speakers; every number here is from 24 others, 1,840 words and phrases in 192 tracks. A start counts as cut from 30 dB below the level of the voice. The delay per part comes from `cargo run --release -p brmble-testkit --example sending`.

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
- **A bit more delay after a late packet** comes from playing a pitch period again, if one was late in the last half second. That may add up to 7 ms more than is needed (`BEYOND`), [see below](#how-much-a-repeat-may-add).
- **A shorter delay** is followed when the old packets leave the window. Up to 15 ms goes by playing 0.4% faster, which also corrects clocks that drift. More than that goes by taking out whole pitch periods, in silence if possible.
- **Small differences are left alone** on a device that takes less than 10 ms at a time (`DelayConfig::for_rounds`, set by the client). How long a packet waits moves in steps of a round there, and following every step changed the speed over and over for nothing. Playback goes on at its own speed while it has less than 1 ms too little delay or less than 2 ms too much, and beyond that all of it is corrected. A correction that runs does not turn round for less than that either. So up to 2 ms too much delay can stay for good, and up to 1 ms of the margin can be gone for good. With rounds of 10 ms or more nothing is left alone.
- **A stall** is not followed. Its packets come too late and are dropped, and playback goes on where it would have been.
- **A hold-up of our own playback** of less than 100 ms leaves nothing out: everybody is heard later by that time, and then the delay goes back. The caller measures the hold-up, because its rounds come later than the sound that it took, and tells it with `Playout::shift_rounds`. The network has no part in that number. So the way back begins at once and not when the old packets leave the window. For the first 300 ms it takes out silence only, and one piece right after the other. After that it takes pitch periods from speech too, with the usual pause of 30 ms between them.
- **The start of speech** is never cut off, however late it comes.
- **Numbers from the network** can wrap, repeat, or start again. One that does not fit is ignored until a second one agrees with it. A number that was used before for other contents does not fit either: official Mumble counts from 0 again when its sound input restarts. A copy of a packet always has the same contents.
- **Silence that took no numbers** is no lateness. Brmble before this one does not count the pauses of voice activation. If speech begins more than 20 ms later than its number says, the numbers start again there. For one case that is not enough, see [below](#known-limit-silence-without-numbers-in-a-hold-up).

| State | Until |
|---|---|
| Silent | A packet comes |
| Playing | The packet that is marked as the last, 120 ms without any packet, a jump in the numbers, or `remove` |
| Fading out, 5 ms | The end of the audio that is ready |

#### After a short hold-up

If the thread that plays is held up for less than 100 ms, no speech is left out, and the delay goes back afterwards. [measured, in the simulation of `brmble-client` with a virtual clock, 2026-12-27] The usual wait of a packet is 11 ms. The table shows the wait after the last hold-up, for each 250 ms, on average over 40 places in a minute of speech: clean sentences (VCTK), and speech with noise (PLC challenge).

| Hold-ups | Before | Clean | Noisy | Out of silence, clean / noisy |
|---|---|---|---|---|
| 33 ms | 44, for more than 2 s | 28, 17, 11 | 35, 20, 11 | 68 / 54% |
| 80 ms | 91, for more than 2 s | 62, 39, 18, 12, 11 | 76, 49, 21, 12, 11 | 65 / 52% |
| 5 of 40 ms, 100 ms apart | 192, for more than 2 s | 78, 40, 15, 11 | 103, 59, 27, 14, 12, 11 | 72 / 49% |
| 30, 60, 90, 45 and 75 ms, 100 ms apart | 284, for 1.75 s | 144, 86, 37, 18, 14, 12, 11 | 175, 125, 74, 39, 19, 13, 11 | 73 / 52% |
| 5 of 60 ms, 20 ms apart | 305, for 1.75 s | 226, 163, 107, 54, 22, 16, 13, 11 | 258, 199, 156, 104, 63, 30, 18, 13 | 75 / 54% |
| 5 of 90 ms, 100 ms apart | 433, for 1.5 s | 255, 181, 100, 46, 29, 20, 12, 11 | 297, 243, 182, 126, 77, 51, 31, 21 | 75 / 54% |

- **Up to about 200 ms together** the wait is within 3 ms of the usual one in the fourth quarter of a second. 300 ms and more take up to 2 s, and 450 ms in noise a bit longer. To leave out speech would be faster, and worse.
- **What goes as silence is silence.** The loudest millisecond of all that went was -48.6 dBFS in clean and -49.2 dBFS in noisy speech, in 7,100 cuts of 73 s together. At the same places in the recordings it was -41.5 and -38.8 dBFS above 80 Hz: there the codec had made it softer already.
- **The rest is pitch periods** out of speech, joined where they look alike.
- **The queue of the loudspeaker** is not in these numbers. `brmble-device` makes it longer when sound was missing, and shorter again one step a minute.

#### Known limit: silence without numbers in a hold-up

If nobody asked for sound for 100 ms or more, and in that time one piece of speech ended and the next one began, then the start of the next one is lost if its sender takes no numbers for silence. Its numbers say that it was due earlier, so it looks as if it was over.

| Pause between the two | Lost, at most | Guessed, at most |
|---|---|---|
| 30 to 200 ms (`DelayConfig::max`), hold-ups of 100 to 600 ms | 30 ms | 0 |
| 400 ms, in a hold-up of 600 ms | 435 ms | 340 ms |

Measured with packets of 10 ms on a steady network. Up to 200 ms the new distance is found from the first packets, in 30 ms. After a longer pause it lies beyond the longest delay, so about the whole pause is lost. `speech_that_begins_while_nobody_asks_goes_on_where_it_is_by_then` holds these numbers.

- **Who:** Brmble before this one with voice activation. It counts what it encodes, and that is nothing in silence (`EncodePipeline.cs:202`, `AudioManager.cs:948-972`). Read in the source.
- **Who not:** official Mumble 1.5.939 counts each frame before it asks whether there is speech (`AudioInput.cpp:864`), and `capture` counts in the same way. Both start again at 0 after 5 s of silence. Other clients were not looked at.
- **Also with a copy of a packet:** if an old packet comes a second time just after such a speaker began again, it starts a new numbering. The new packet is taken away, and the old one is played twice. That needs a doubled packet and a client that does not number silence. Read in the source, not measured.
- **Why it stays:** when packets came does not tell a silence from a network that was late. An attempt to use it moved the numbers of senders that do count, see `nothing_that_comes_while_nobody_asks_moves_the_numbers`.

A talker keeps the place for 60 s of silence. If all places are taken, the one who has been silent longest makes room; if everybody is talking, the new packets are refused and counted.

All delays are in one type, `DelayConfig`.

### How much a repeat may add

After a late packet there is too little delay, and a pitch period of 2 to 12 ms is played again. It could be the longest one, whatever was needed. Now it adds at most 7 ms more than that. The packet times of recorded and simulated calls were replayed with devices of several lengths, each at 8 phases. [Replayed]

| Calls | Round of the device | Repeated sound | Late packets: before, now | With 5 ms and not 7 |
|---|---|---|---|---|
| 30, recorded on a quiet PC | 10 ms | the same | 63, 63 | 63 |
| | 7 ms | 29% less | 87, 87 | 87 |
| | 2.67 ms | 29% less | 147, 147 | 147 |
| | 1 ms | 24% less | 204, 204 | 204 |
| 12, recorded on a very busy PC, and 24 simulated | 10 ms | 1% less | 1678, 1679 | 1682 |
| | 7 ms | 16% less | 1879, 1878 | 1765 |
| | 2.67 ms | 16% less | 2070, 2080 | 1921 |
| | 1 ms | 15% less | 1987, 2015 | 1874 |

- **Delay, concealed sound and samples at another speed stay the same** to within about 1%.
- **With rounds of 10 ms it does next to nothing,** because a whole round is missing there.
- **5 ms was the first choice,** with 39 to 45% less repeated sound below 10 ms. But when somebody begins and his first packets come early, it made 80 packets late in 72 calls and not 74, and one of those calls went over the limit of an existing test. It also cost 12 to 28% more samples at another speed. From 7 ms on it is 74 again.
- **With no room at all** most voices have no period that fits, playback can only slow down by 0.4%, and 13 to 19% more packets are late than before.

### Lost packets

In this order: the copy in the next packet, if that packet is there and has one; deep concealment, if `ConcealConfig::deep` is on and the budget allows; plain concealment. Between 60 and 120 ms the concealment fades out. A packet that comes while its concealment still plays takes over from there.

A copy of a packet that came in a [later one](#a-copy-of-an-older-packet) takes the place of that packet if it did not come. It counts in `packets` and in `copies`, or in `late`. It has no say in anything else: a copy never replaces what came by itself, only gets a free place, and says nothing about how long the network takes, also not if it comes too late itself. If the packet itself comes later, it counts as any other for the delay and the loss, what it carries is used, and it takes the place of its copy if that was not played yet. If it was, and the packet is not the same, the talker started to count again, as always. It never crosses the end of an utterance that playback knows of.

**Playback waits 20 ms longer for copies while they are worth it:** the talker sends copies, and more than 3% of what they say gets lost, until it is less than 1% (over about 2 s). Every talker has a wait of their own, so nobody else is delayed by it. After 10 s of silence it starts anew.

With `wait_for_fec`, playback waits one packet longer while packets are being lost, so that the copy is there in time. It is off until milestone 5 turns on FEC in our encoder. Mumble never sends copies.

**Plain concealment is the default since 2026-12-28, because the network of libopus 1.6.1 is too loud.** It starts a gap with leftovers of the gap before. If somebody goes quiet in a gap, it often talks on loudly. Frames of 10 ms that are more than 6 dB above what was said, per minute of speech:

| | N3-5 | N3-10 | N4 | N5 | N6 |
|---|---|---|---|---|---|
| Deep, the default before | 15.0 | 25.8 | 26.3 | 23.7 | 66.5 |
| Plain, the default now | 10.6 | 15.7 | 11.4 | 14.3 | 17.3 |
| Mumble's way: plain, and no fade | 10.6 | 15.7 | 14.3 | 14.3 | 25.5 |

[measured with `brmble-testkit/examples/loud.rs`, ten calibration speakers, 72 kb/s]

- **The price:** PLCMOS is up to 0.07 lower than with the network, on N6, and ViSQOL up to 0.12. Both stay above tuned Mumble on every trace. The rules were fixed before, and they are with the [outcome](../brmble-testkit/compare/README.md#outcome-of-the-repair).
- **It can also be too soft.** In one of ten places of our test speech, a gap of 30 ms came out 13 dB below what was said, where the network had it right. In two others both kinds were 10 to 29 dB too soft. [measured] Mumble has the same, because its concealment is the same call to libopus. The playout adds or loses nothing: `a_gap_is_filled_with_all_that_plain_concealment_gives` compares bit for bit with a decoder beside it.
- **A round is cheaper:** 0.2 ms at the median for ten talkers who lose the same packets, and it was 1.3 ms.
- **Two tests guard it,** through the whole playout and with the talker going quiet in a gap. `what_fills_a_gap_is_no_louder_than_with_the_concealment_of_mumble` counts for whatever is the default. `deep_concealment_is_still_too_loud` fails when a repaired libopus comes, and then the network deserves a new trial: [issue 84](https://github.com/brmble/brmble_rust/issues/84).
- **Count again before every update of libopus,** also with the network off. In a version after 1.6.1 the way of Mumble had 1.6 to 2.2 times as many loud frames [measured, commit 02ba31e].

### The budget for deep concealment

Only for `ConcealConfig::deep`, which is off. The client then gives no budget, and does not measure the costs at the start.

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
- **Deep concealment itself gains little:** +0.08 [0.06, 0.12] PLCMOS over plain on N3-10, +0.03 [0.02, 0.05] on N3-5, and -0.03 [-0.05, -0.01] on N4, where gaps last up to half a second. [measured] It is off since 2026-12-28, see [above](#lost-packets).

### Output

The playout adds the talkers with their volume in `f32`, which has unlimited headroom. `limiter.rs` is the last step and the only place that limits the sum. Official Mumble cuts it off there.

**The limiter adds no delay and leaves one talker alone.** A usual limiter looks ahead for the peak. This one knows how loud each talker was of late, and they cannot get louder together than the sum of their peaks. As long as that is within full scale, every sample stays the same to the bit. Otherwise it leaves room for the peaks that a mix with this power is likely to have, and presses the rare higher ones together. At a fixed main volume the gain comes back by at most 20 dB per second, but for the last 0.009 dB, which it does at once. When the main volume goes down it can rise as fast as that falls, so the sound gets no louder. For the limiter the blocks in which the device asks for sound make no difference.

[measured: `cargo run --release -p brmble-testkit --example limiter`, 20 mixes of 10 s for each number, calibration speakers, every talker at -3 dBFS peak, 72 kb/s, no loss]

| Talkers | Loudest sum | Mixes with clipping, by the detector of the harness: limiter, cut off | Lowest gain, needed for the loudest sum | Error against the sum without a limit, worst mix: limiter, cut off |
|---|---|---|---|---|
| 2 | 0.89 | 0, 0 | 0 dB, 0 dB | none, none |
| 4 | 1.20 | 0, 3 | -2.3 dB, -1.6 dB | -39.5 dB, -45.6 dB |
| 8 | 1.72 | 0, 18 (113 events) | -4.9 dB, -4.7 dB | -34.5 dB, -35.0 dB |

- **It does not hold a conversation down.** The gain is below -1 dB for at most 2.1% of the samples in a mix with four talkers. The limit for that was 5%, fixed beforehand. With eight talkers who all talk all the time it is at most 11.3%, and 3.9% on average. The table below has every mix.
- **Two measures were fixed beforehand and are not met. They were withdrawn by the owner on 2026-12-28**, because they say little about what is heard. The numbers stay here:
  - *A smaller error than cutting off, in every mix with four and eight talkers.* It is smaller in none of the 40, although each 20 ms first gets the gain that fits best. That error counts every changed sample. Voices have their peaks together so seldom that cutting off changes only 0 to 209 samples in 10 s, and a gain that moves changes thousands a little. What the limiter takes away is the flat tops, which is what the gate counts.
  - *No larger step of the gain from one sample to the next.* The largest is 1.2 dB for both, but in 20 of the 40 mixes that of the limiter is larger. On a rising peak a step of the gain is no step in the sound. Steps next to a sample below 0.01 are not counted.
- Whether anybody hears the limiter or the cutting off is not measured.
- The settings were chosen in a model on this same speech and on eight held vowels, so other speech can come out a little worse. That nothing is cut off does not depend on them.
- **With talkers at -12 dBFS peak it does nothing**, also with eight.
- **A volume above 100% can make one talker louder than full scale.** There is nothing to know before the first such peak, so that one gets a flat top. The gain then stays down for the next ones.
- An echo canceller needs the sound after this step as its reference.
- **Open: talkers who are always equally loud**, as after an automatic gain that never rests. Two of them at -12 dBFS RMS each, with their peaks rounded off, are turned down by up to 4.8 dB, and by more than 1 dB for 17.7% of the samples on average and 34.2% at most. Nothing is cut off; without the limiter 19 of these 20 mixes have clipping. This was measured with speech that was levelled for it, not with the automatic gain of Mumble. It has to be looked at before the final comparison. [Our own](#automatic-volume) brings everybody to about -18.7 dBFS, some 6 dB softer than in that measurement.

Samples with a gain below -1 dB in each of the 20 mixes, in percent [measured, the same run]:

| Talkers | Mix 1 to 20 |
|---|---|
| 2 | 0 in all |
| 4 | 0, 0, 0.17, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2.13, 0, 0.15, 0, 0, 0, 0, 0 |
| 8 | 8.08, 4.89, 1.67, 5.13, 1.16, 4.23, 5.15, 0.26, 1.54, 5.10, 0, 6.26, 11.34, 0, 1.78, 2.43, 6.54, 5.17, 4.41, 2.15 |
| 2, always equally loud | 19.22, 15.14, 23.85, 9.30, 4.57, 16.74, 22.35, 20.82, 9.01, 26.31, 8.17, 16.46, 29.19, 28.46, 27.64, 11.29, 0, 34.21, 10.79, 20.49 |

**The limiter costs about 10 µs per round of ten talkers.** With 2 starts per round, the rounds with a gap have a p99.9 of 1.7 to 2.1 ms with it and 1.4 to 2.2 ms without, where the limit is 5 ms. [measured: the benchmark `playout`, three times each in turns, on a GitHub machine with 4 processors of an AMD EPYC 9V45 and Linux, at normal priority]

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
| `src/codec/copies.rs` | Copies of every size, the same samples as without them, the same bytes as libopus finds, other extensions, and random and damaged packets |
| `src/limiter.rs` | One talker to the bit, nothing cut off whatever is said, the same result for blocks of 1 to 480 samples, a steady gain for eight steady voices |
| `tests/loss.rs` | FEC against concealment, edges, choice per frame, fading out |
| `tests/packets.rs` | Broken, unusual and stereo packets |
| `tests/playout.rs` | Order, copies, wrapped and absurd numbers, ends of speech, places for talkers, volume, the budget, the output queue; and random series of packets and calls, which must never panic, grow or give invalid samples |
| `tests/capture.rs` | Any size of block, first and last sound of a word, numbers, key, mute, lost sound, changes of format; and random series of events, after which no rule may be broken |
| `tests/permission.rs` | Nothing leaves that was not allowed, with and without noise suppression, and with the automatic volume, see [above](#what-may-leave) |
| `tests/suppression.rs` | The same bits as RNNoise when everything may leave, the time in each packet, switching |
| `tests/volume.rs` | The automatic volume: equally loud, steady, no peaks, changes, shouts, somebody further away, switching, and that it opens nothing |
| `tests/no_alloc.rs` | No allocation after construction. Only the Linux build also counts allocations inside libopus. |
