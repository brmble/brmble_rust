# Plan

Status: proposal, revised after review on 2026-12-26. This is the only place for milestones, decisions and pass criteria. Background and sources are in [research](research/).

## Goal of phase 1

A Windows client that connects to the existing Mumble server and sends and receives voice at a quality and latency at least equal to the official Mumble client tuned for low latency. This is proven by automated measurements, not by human listeners.

**One known point in which phase 1 is behind official Mumble: it has no echo cancellation.** With a headset that makes no difference. With loudspeakers others can hear themselves, and official Mumble can reduce that. So for a user with loudspeakers nobody may say that phase 1 is at least equal.

## Decided by the owner

| Topic | Decision |
|---|---|
| Scope | Audio first |
| Quality bar | Official Mumble **tuned for low latency**, not its default settings (2026-12-26) |
| Server | Stays as it is: stock Mumble server for voice |
| Proof | Automated and objective, without human listeners |
| Platform | Windows first. Android and iPhone later, so the core must not depend on Windows or on a UI framework (2026-12-26) |
| UI | Native Rust, most likely GPUI |
| Design | Letterbox (mockup 3) is the base for the first version. Console (mockup 4) stays open |
| Logo | The existing Brmble logo, unchanged |
| Latency tolerance | On Windows, at most 5 ms slower than tuned Mumble, with 95% confidence, on a good network and with Wi-Fi jitter. Under burst loss at most 15 ms, and only if speech is then clearly better, because recovering a lost packet means waiting for the next one. Faster stays the target (2026-12-26) |
| Echo cancellation | One round for a canceller of our own, held against Mumble by a rule from before. If it does not pass, phase 1 goes without echo cancellation. It [did not pass](../crates/brmble-testkit/README.md#the-verdict-not-passed) (2026-12-29) |
| Clipping | Only our own detector decides. ViSQOL and PLCMOS do not have to drop for clipping and are reported as information. The pass criterion stays: 0 clipped samples added (2026-12-26, confirmed after the injector was corrected: it had cut 0.1% of the samples, against 2.1% in the first trial, and at the right strength ViSQOL does drop, by at least 0.47 behind the codecs and 0.34 in recordings of Mumble) |
| Licence | Apache-2.0 for this repository (2026-12-26) |
| Limits of the harness | Three changes. (A) For a bad resampler with default Mumble, ViSQOL is only reported. (B) The limits for speech that is too quiet or too dull get 0.5 dB of room. (C) About 5.5% of the speech is not judged by `mismatch`, because our own test signal disturbs it. Agreed on 2026-12-27 with "Alles Ja" ("yes to all") to the advice. The owner saw a summary of the three points, without the numbers behind them, such as the 0.5 dB, or the drop of 0.075 where 0.1 is demanded ([03, section 8.4](research/03-automated-audio-testing.md)) |
| Delay limits of the harness | Highest delay 72.4 ms for tuned Mumble (was 71.4) and 111.9 ms for default Mumble (was 131.4): the lowest half of 30 new recordings + 15 ms. The talkers of one mix may still differ by 10.1 ms, but the known delay of each recording is taken off before the mix. Agreed on 2026-12-27 ([03, section 8.4](research/03-automated-audio-testing.md), question E) |
| Final proof of the harness | First a rehearsal on the 24 evaluation speakers with frozen limits, then the proof with 512 pieces of speech instead of 128. The demand stays the same. For that the test set got 20 more sentences of each of the same 64 speakers, by a rule that was committed before the draw ([03, section 8.4](research/03-automated-audio-testing.md)). Agreed on 2026-12-27, the size once more after it turned out that it needs more speech |
| Limits of the harness, frozen | All of `harness/config/limits.json`: every limit, the rules for refusing a recording, and the counted false alarms. Agreed on 2026-12-27, on two conditions: the count is in the file, and the change was reviewed ([03, section 8.4](research/03-automated-audio-testing.md)) |
| Limits for a mismatch | 0.85 for the low band and 0.33 for the middle band. He first chose 0.84 and 0.55, having been told that they give about one false alarm per hour. The count gave up to 2.4, so that choice did not count any more. Agreed on 2026-12-27, before the new count was opened ([03, section 8.4](research/03-automated-audio-testing.md)) |
| Brmble beside Opus alone | The harness may also compare Brmble with Opus alone, without a change to the limit of the detector. Agreed on 2026-12-27 with "ja dat mag" ("yes, that is allowed") ([03, section 8.4](research/03-automated-audio-testing.md), question D) |
| The measuring tool and its proof | Two situations decide: Mumble tuned for low latency, and the way in which Brmble sends. Everything else is measured and published, and decides nothing. The tool allows for the volume control of Mumble and for the moments when it moves its buffer. "Too soft" is judged beside the same speech as well. A skip of 10 ms counts with a click or a jump. The 24 speakers of the rehearsal help to set the limits, and can never be proof again. He was told that this makes passing easier, that the chance to pass was computed as 78 to 95% for the proof and 42 to 78% for a rehearsal before it, with the low numbers as the safer guess, and that a failed rehearsal uses up the last ten new voices. Agreed on 2026-12-28. The same day he saw the new limits beside the old ones and agreed to exactly those numbers. They replace the ones that were frozen on 2026-12-27 ([03, section 8.4, G](research/03-automated-audio-testing.md)) |
| The repair for swapped packets, and new rehearsals | Three answers on 2026-12-29. (1) An exception: a second detector for swapped packets, for the way Brmble sends only, although it gives more false events than the rule allowed that was written before it. It gets one count of false alarms, and is dropped if that is over. It cannot make Brmble pass or fail. (2) New voices from SLR83, 30 speakers with 4 pieces each, where it was 10 with 12: a change of the form after a failure. (3) At most three rehearsals under strict rules, with a stop after two that did not pass. He was told that the chance of a passed rehearsal this way is about one in two, and at worst much lower ([03, section 8.4, H](research/03-automated-audio-testing.md)) |
| The check of the new voices, after it had failed | A departure from what was agreed before, made after the outcome was seen. The first check of SLR83 failed on soft hum and on the level of 3 of 72 pieces in recordings of Mumble, and stays a failure. Now the level of one untouched recording of Mumble is only published, and the median of all has to be within the same range. Hum counts only when it is louder than -77.6 dBFS too, the one new number. One new check, with the five speakers that were not used. If that fails, this collection is dropped, and there is no third repair. He was told what the median does not see, and that the chance to pass is between 0.19 and 0.88. Agreed on 2026-12-30. **The outcome on the same day: the new check failed on one clipped event in one of 60 pieces, so this collection is dropped** ([03, section 8.4, H](research/03-automated-audio-testing.md)) |
| The level of Brmble | Over all texts together at most 1 dB softer or louder than it should be. That it has no volume control yet is no fault, and is reported. Agreed on 2026-12-28. The 1 dB was set when it was known that Brmble passes it, so it guards against a loss that comes later ([03, section 8.4, G](research/03-automated-audio-testing.md)) |
| Installing packages | `apt-get` inside Docker for test images, and `sudo apt-get install libpulse-dev` in the job on GitHub. Nothing else with `sudo` or `apt` (2026-12-27) |
| Windows test PC | The owner's Windows PC may be used for testing, including the official Mumble client and the virtual audio devices already on it (2026-12-26) |
| Platform code outside its crates | One exception: the client of the line test, `crates/brmble-line`, may keep Windows awake while it measures. That is one marked file with one call, and it is off again as soon as the measurement ends, stops or fails. The rest of that crate stays free of platform code (2026-12-28) |
| Talk key | It works while another program is in front, through Raw Input: Brmble sees every key press and keeps nothing. No default key. A hold ends after 30 seconds of continuous silence, without a limit on the total time. A short local sound tells the user that Brmble closed the microphone by itself. The wheel button and the side buttons of a mouse can be the talk key too, only for who chooses one: Brmble then gets every movement and click of the mouse instead of the keys. **The buttons are built and reviewed, but not tried with a real mouse yet.** Whether a game hides the button is not known, and a moving mouse costs more work than our own proposed limits ([05](research/05-talk-key.md), 2026-12-27 and 2026-12-28) |
| Memory of the automatic volume | It remembers the level from before for 15 s of speech instead of 5. Agreed on 2026-12-29, knowing that it fails one rule that was written before: somebody else in the room, as loud as the user was before, becomes louder after 0.6 to 0.9 s instead of 3.5 s or never. In Mumble that takes 1.3 s. The volume stays off by default ([numbers](../crates/brmble-engine/README.md#automatic-volume)) |

Everything below is a proposal, including the choice of crates and the exact settings of tuned Mumble. Those are the files in `harness/rig/settings/`, and they are frozen in milestone 1.

## Open questions for the owner

| # | Question | Recommendation | Blocks |
|---|---|---|---|
| 1 | Production server: `bandwidth` value | Answered: it is not set, so the default of 558 kb/s counts (looked up on 2026-12-27; the default is in `src/murmur/Meta.cpp` at v1.5.939). The client still reads the limit from `ServerSync`, and we test with the default limit and with a low one (72 kb/s) | Nothing |
| 2 | May old and new client use one account at the same time? | No. The server removes the older session. The new client imports the account and leaves the old files unchanged | Import in milestone 2 |
| 3 | A thin test app before the audio work is finished? | Yes, after milestone 4. It finds problems with real microphones and Bluetooth that automated tests cannot. It does not replace any gate | Milestone 4b |
| 4 | Is Brmble strictly non-commercial? | Avoid non-commercial models and datasets, so the answer does not matter | Nothing, if followed |
| 5 | Noise suppression and automatic gain on by default? | Off until milestone 6 has measured them | Milestone 6 |
| 6 | Mobile UI: Rust everywhere, or native per platform? | Decide when mobile starts | Milestone 10 |
| 7 | How long to go on sending after the last speech, with voice activation? | 300 ms; Mumble has 200 ms. It cut 0.5% of the ends of words instead of 3.0%, and costs 100 ms more noise per utterance ([measured](../crates/brmble-engine/README.md#voice-activation)) | Nothing, it is the default now |
| 8 | Push-to-talk: send a bit more than while the key is down? | Yes: 20 ms before it, and after it until the end of the word if somebody still speaks, at most 200 ms. Mumble sends nothing more by default. Without it, who lets go early loses the end of the word; with it, the last 200 ms after the key can be heard | Nothing, it is the default now |
| 9 | Speech of the old Brmble client with voice activation, while our playback is held up for 100 ms or more: its pauses take no numbers, so the start of the next sentence can get lost. A copy of an old packet just after such a pause takes a new one away, and is heard twice. Repair it? | Weigh it again when both clients are used next to each other. The known cure breaks other cases, see [Known limit](../crates/brmble-engine/README.md#known-limit-silence-without-numbers-in-a-hold-up). Mumble and this client number their pauses | Nothing |

## What we know

- Default Mumble measured 116.5-116.7 ms. Tuned Mumble measured 52-67 ms and moves in 10 ms steps between runs, for a reason we do not know yet. The fastest variant is the one at 72 kb/s. All of this was on Linux with one speaker.
- **On Windows, tuned Mumble measured 84.9 ms, and 80.6 ms at 72 kb/s. Default Mumble measured 144.7 ms** (measured on one PC in one session, 2026-12-26, delay only). These are 10.0 ms more than first reported, because the time stamp of the microphone belongs to the end of a packet. The packet check of 2026-12-27 on the real client showed that they are not one packet too low. The measuring points differ from those on Linux, so the two sets do not compare directly.
- **Brmble's delay was 36.1 ms next to 83.8 ms for tuned Mumble and 78.8 ms for tuned Mumble at 72 kb/s** (measured on 2026-12-27, one session, 22 pairs of neighbouring runs). Brmble minus Mumble is -47.9 ms (95%: -51.1 to -45.3) and -42.7 ms (-47.1 to -41.1); the limit is +5. This holds for a calm PC with one microphone and one loudspeaker, and a server on the same PC, so without network jitter or loss. It says nothing about quality. See [the results](../harness/windows/README.md#results-of-brmble-next-to-mumble-2026-12-27).
- **In each of those 22 runs Brmble lost sound**: 2 to 5 packets came too late, and 60 to 90 ms was played before the loudspeaker was open (measured, but without the time at which it happened). It was at the start of the call, because Brmble connects before its loudspeaker is open and then catches up in one go (inferred; reproduced with an imagined loudspeaker). The product is not repaired yet; that work has begun. In a short session with a client that waits for its loudspeaker, Brmble lost nothing, and no loss was found for either Mumble (measured, one run of each, in 20% of the time, so at most 0.85% of the packets with 95% confidence).
- The delay on Windows also depends on the phase between the clocks of the microphone and the playback device. It moved by about 6 ms in one series. Numbers from different sessions therefore cannot decide about 5 ms; only neighbouring runs can ([03, section 7.1](research/03-automated-audio-testing.md)).
- Our own budget, an estimate for Windows, is about 45-60 ms in low-latency mode. Matching tuned Mumble is possible, but the margin is small.
- The whole path took 46.1 ms from microphone to loudspeaker in the simulation, median of one hour: a microphone with 10 ms and a loudspeaker with 7 ms at a time, and a network of 11 ms. No sound was missing (measured in PR #19, with imagined devices).
- With one real microphone and one real loudspeaker, an hour of the whole program had no dropout, and what the program can time added up to 34.7 ms (measured, 2026-12-27). That is not the delay from mouth to ear, and no comparison with Mumble: see [what it is and is not](../crates/brmble-device/README.md#an-hour-with-the-whole-program).
- With ten talkers who lose the same packets, the playout thread took at most 1.7 ms for one period, deep PLC included (measured in PR #19 on a busy PC). It has 5 ms.
- Hiding lost packets with deep PLC takes about 0.6 ms per talker at the start of a burst, and took up to 2.1 ms on a fast PC under full load (measured in PR #7). Several talkers can lose packets at the same moment, so the times add up. It cannot run unguarded in the device callback. It is off since 2026-12-28, because with libopus 1.6.1 it is often far too loud after somebody goes quiet: see the [engine README](../crates/brmble-engine/README.md#lost-packets).
- A session can be linked to a UDP address only once. After a new port or IP address voice must go through TCP until the client reconnects.
- The server silently drops voice above its bandwidth limit, and small packets count heavily towards it.
- On the production server, UDP for voice is open to the outside and the Ice port (6502) is not. Stated by the owner on 2026-12-26, not checked by us.
- The production server is a container that updates itself to the latest version (owner, 2026-12-26). On that day `mumblevoip/mumble-server:latest` was 1.5.939. Measurements use the pinned server 1.5.939, so an update never moves the baseline.
- Perceptual scores missed extra delay, clock drift and single gaps in our fault trial. Direct signal measurements found them, so both are needed.
- The current client splices out lost packets, never uses FEC on receive, does not shrink its buffer after a stall, and clips at its default volume. These become regression tests.

## Principles

1. **The audio engine has no clock, threads or I/O.** The same code runs with real devices and in a simulator with a virtual clock.
2. **The device callback only copies.** Jitter buffer, decoding and concealment run on a separate playout thread, with a time budget and plain PLC as fallback.
3. **The test system must prove itself.** It has to detect every injected fault, and its false alarms are known, before its results count.
4. **Thresholds are frozen after the baseline.** Changing one is a decision for the owner, never for the person or agent whose change fails. A bad result is never a reason to repeat a run, and repeats after a harness failure are limited.
5. **Copied code keeps its own licence notice**, such as BSD-3 for Mumble and MIT for MumbleSharp. The first code commit adds a file with third-party notices and a licence check in CI (`cargo-deny`).
6. **Only the device layer knows the platform.** CI checks that the portable crates compile for Android. The one exception is under "Decided by the owner".
7. **The UI is testable from the start.** See "UI testing".

## Structure

Six crates: `brmble-proto`, `brmble-engine`, `brmble-device`, `brmble-client`, `brmble-testkit`, and `brmble-cli`, a program without UI for tests. Contents are in [02, section D.2](research/02-audio-stack.md). `brmble_client::call` joins the network, the engine and the devices, so a UI needs only that crate. The UI becomes a separate crate later.

`brmble-chat` is the chat of a Brmble server without I/O: what to ask, what the answers mean, and what is not read yet. It needs nothing of the others. `brmble_client::chat` gives it a connection, on a thread of its own that shares nothing with voice. `brmble-cli` and the window use that. On a server without it, the window has only what comes in as Mumble text.

`brmble-line` stands apart: a client and a small server that measure which packets a real line loses. Nothing depends on it ([README](../crates/brmble-line/README.md)).

`brmble-update` is for a new version of Brmble itself: it finds one, and checks that it is ours. It knows nothing of sound, calls or the UI.

## Milestones

| # | Deliverable | Done when | Needs |
|---|---|---|---|
| 0 | **First test harness**: analysis, fault injection, pinned Mumble rig, UDP proxy with time-based traces, repeated-run report ([03, section 8.3](research/03-automated-audio-testing.md)) | Every applicable fault is detected offline and in rig recordings; false alarms are counted | Nothing |
| 2 | **Protocol**: TLS, legacy UDP announced as 1.4.x, encryption, Opus, bandwidth limit; headless client | Mumble's crypto vectors pass; every item of the connection checklist ([01, section 3.4](research/01-existing-brmble.md)) has a test, including the refusals: other certificate, `Reject`, oversized and broken packets, mute kept after a reconnect, a changed UDP port; voice works both ways with the official client; a PFX and passwords from the old client are read without changing them; a scheduled compatibility check runs against `mumblevoip/mumble-server:latest` (below) | Nothing |
| 1 | **Mumble baseline**: all frozen variants in the rig, at least 20 runs each with random start. That includes `tuned-72k`, the fastest so far, and `tuned-ns-on`: milestone 0 records only `tuned` and `default`; **tuned Mumble on Windows** | Spread and sample size known per profile; thresholds frozen by the owner | 0 |
| 3 | **Engine on a virtual clock**: own jitter buffer with drift correction, stream states and limits, concealment, simulator | The gates for milestone 3 pass ([03, section 7.4](research/03-automated-audio-testing.md)); own buffer and `neteq` compared on the same traces; 10 talkers losing the same packet stay within the time budget | 0, 2 (codec part) |
| 4 | **Windows audio devices**, including device changes | One hour without dropouts on the real device path; latency gates pass on a good network and with Wi-Fi jitter | 1 for the comparison, 3 to pass |
| 4b | *Proposal:* **thin test app**: connect, channel list, mute, device picker | Usable by the team; opt-in technical statistics, no audio | 3, 4 |
| 5 | **Loss and loud mixes**: FEC and DRED on observed loss, limiter; protobuf UDP with version 1.5 | Better than Mumble under burst loss, no worse on a clean link; FEC trial repeated with 10 ms packets first | 3, 4 |
| 6 | **Noise suppression, automatic gain** | The rows of [03, section 7.5](research/03-automated-audio-testing.md) that phase 1 asks for pass: clean speech, noise, level. Echo cancellation comes later, and with it the rows for echo and double talk | 5 |
| 7 | **Final comparison** with the official client on Windows | All blocking gates pass; phase 1 accepted | 1-6 |
| 8 | **First app**: Letterbox UI with connect, channels and voice controls | UI flows pass with `gpui-driver`; muting is confirmed by the audio harness | 7 to release |
| 9 | Chat, direct messages, screen share and the other existing features | Planned separately | 8 |
| 10 | Android and iPhone | Planned separately. Build libopus for ARM without its runtime CPU detection first: that reads a file on the audio thread (see `crates/brmble-engine/README.md`) | 7 |

**State of milestone 0** (2026-12-29): the harness is built, and tested on calibration speech and 60 recordings of Mumble. It is **not proven yet**: the proof on 64 unused speakers has not been run. The limits are frozen ([03, section 8.4](research/03-automated-audio-testing.md)). The rehearsal on 24 other speakers was **not good enough**: two of 170 gates failed, because untouched recordings fall outside some ranges, and because five swapped packets are not always found. The owner then agreed to another form of the proof, and to new limits. Those are frozen. The second rehearsal, with the last ten speakers, was **not passed** by one miss: five swapped packets are still not always found. On 2026-12-29 the owner chose no proof now, and to repair that detector first ([README](../harness/README.md#second-rehearsal-on-the-last-ten-speakers)). He then agreed to the repair and to at most three more rehearsals with other voices ([03, section 8.4, H](research/03-automated-audio-testing.md)). A comparison with tuned Mumble was made meanwhile with the instrument that is **not proven** ([outcome](../harness/README.md#brmble-of-2026-12-29-with-the-frozen-instrument)).

**In parallel:** 0 with 2, and 3 with 4. UI work can start after milestone 2, because the UI only uses the public API of `brmble-client`.

**Compatibility check** (milestone 2): on a schedule, connect to `mumblevoip/mumble-server:latest`, send voice both ways and reconnect, so that we notice a new server version before users do. A failure warns; it does not change the baseline.

**State of milestone 1, the part on Windows** (2026-12-27): tuned Mumble is measured in two sessions that agree within 1.3 ms, with the packet check done. It is slower than our budget of 45-60 ms, so the budget does not have to become smaller. Still open: the owner has to freeze the thresholds, and the spread between days is not known, because both sessions were on one PC within one day.

**State of milestone 4** (2026-12-27): the comparison without a real network, with the server on the same PC, passes in one session. Not done, so the milestone is open:

- The same comparison with Wi-Fi jitter. Both clients probably get slower there, and by how much is unknown.
- The loss at the start of a call: repair it in the product, and show on the real loudspeaker that it is gone. In the client of the harness it was gone in one run.
- Sound that is lost during a call, for all three clients: none was found in one run of each on a calm PC. That looked at 20% of the time only, so it does not replace the gate for dropouts.
- A busy PC, and another microphone and loudspeaker.

**Echo cancellation is not in phase 1** (2026-12-29). Our own canceller was held once against that of Mumble in calculated rooms, by a rule from before, and did **not pass**: two of nine rows failed, the echo in the first 2 s and the time after a jump of the delay ([outcome](../crates/brmble-testkit/README.md#the-verdict-not-passed)). The owner had chosen before that phase 1 then goes without. For a user with a headset that changes nothing. With loudspeakers others can hear themselves, and official Mumble can reduce that. A new round, later, needs new rooms for the verdict and a new decision of the owner. The crate `brmble-echo` stays, and nothing uses it.

**An idea for milestone 6, not planned:** when the microphone loses sound, give the network of the noise suppression something better than silence, because now the noise comes back for a moment ([numbers](../crates/brmble-engine/README.md#noise-suppression)).

**Another idea for milestone 6, not planned:** make the first moment after the press of a talk key softer, because the click of that key falls in it ([the first real ones](../crates/brmble-testkit/README.md)). Not now: how long that moment has to be depends on the delay of each microphone, somebody who speaks at once would lose the start of a word, and all we have is one person with 14 or 15 presses. If it comes, then as a choice of the user ("start sending so many ms after the press"), off by default, and after recordings of more people.

**And one for voice activation, not planned:** on a microphone that is silent between sounds, let the detector wait for eight frames instead of four. Then clicks of up to 60 ms do not open it, but every start leaves 40 ms later and about 5 of 100 more lose something. Only if somebody with voice activation and such a microphone complains, because a lost start of a word is worse than a click.

**Three places where the automatic volume is worse than Mumble, with an idea for each, not planned** ([numbers](../crates/brmble-engine/README.md#automatic-volume)):

- *A loud cough as the very first sound, before a soft voice.* Let the first level be a guess until there are 3 s of speech, so that softer speech replaces it after half a second instead of 1.5. The risk: the soft end of a first sentence then counts too soon.
- *The first 2 s after somebody really becomes softer.* Go half of the way after half a second of softer speech, and the rest after 1.5 s. The risk: the gain moves at every soft end of a sentence.
- *Whispering after a normal voice.* It counts as somebody further away, because only the level is compared. A whisper has no pitch and a voice in the room has, so 1.5 s of speech without any pitch could count at once. The risk: hiss that passes as speech.

**DRED in milestone 5 is decided:** tried on 2026-12-28 with libopus 02ba31e, no. On N4 it gave no gain over what we send now, and on N5 a small one, with deep concealment on our side. Look again only if there is a reason ([numbers](../crates/brmble-testkit/compare/README.md#copies-inside-the-present-rate-and-dred)).

**Copies of packets inside 72 kb/s:** the first way (E34) failed, and X34, with the repaired concealment and a switch, passed a second exam with new speech and losses on 2026-12-28, in the simulator only. The client has the switch (`brmble talk --copies loss`), and it is off without that option. **Above 8 kHz it did not pass** on 2026-12-29, also in the simulator: 7 of 36 averages are above their margin, all in the detail from 8 to 12 kHz. So these copies stay off, and that comparison is not repeated. Whether somebody hears it is not known, and a real Mumble client and real lines were not looked at (numbers, and what they do not say: [the exam](../crates/brmble-testkit/compare/README.md#outcome-of-the-second-exam), [above 8 kHz](../crates/brmble-testkit/compare/README.md#outcome-above-8-khz)).

**Every session on the Windows PC needs the owner's agreement first**; an earlier one never counts for the next. The steps are in [`harness/windows/README.md`](../harness/windows/README.md#one-session).

## Pass criteria

Proposed, frozen in milestone 1. The full list, the statistics, **which profiles block** and which gates apply per milestone are in [03, section 7](research/03-automated-audio-testing.md).

| Measure | Pass, compared with tuned Mumble |
|---|---|
| Latency on Windows, good network and Wi-Fi jitter | At most 5 ms slower at the upper end of the 95% interval |
| Latency on Windows, burst loss | The same with 15 ms, only together with the gain below |
| Latency in the container | Reported, not decisive |
| ViSQOL and PLCMOS per blocking profile, equal bandwidth | Not worse by more than 0.10 (95% interval) |
| Gaps, discontinuities and delay jumps per blocking profile | At most 0.5 per minute more, or 10% if that is more (95% interval) |
| Level of the voice, over all texts | At most 1 dB softer or louder than what should come out (95% interval). When Mumble talks that is Mumble to Mumble with the same speech, and when Brmble talks it is the microphone through Opus alone. The texts that differ most are shown beside it. Agreed on 2026-12-28 |
| PLCMOS with burst loss, Brmble to Brmble | Mean at least 0.15 better, and the 95% interval above zero |
| Word error rate (reported, not blocking) | At most 1 percentage point higher |
| Dropouts in one hour on a good network | Our own counters 0; the detector within its frozen allowance |
| Clock drift of ±200 ppm for one hour | Delay stays within ±10 ms, no dropouts |

## UI testing

- GPUI 0.3.0 with [`gpui-driver`](https://github.com/maui1911/gpui-driver/tree/gpui-0.3), behind a feature that is off in release builds:

  ```toml
  driver = ["dep:gpui-driver", "gpui_platform/test-support"]
  ```

- Interactive elements get stable ids.
- Test builds call `cx.set_reduce_motion(true)`. Otherwise `wait-idle` keeps waiting while a speaking indicator moves.
- The server allows one control message per second after a burst of five, so tests must not toggle mute rapidly without combining the changes.

## Security

The rules and their negative tests are in [01, sections 3.4 and 3.5](research/01-existing-brmble.md).

- Store the private key and saved passwords encrypted with Windows DPAPI, with no plain-text fallback. The old client stores the key unencrypted.
- Pin the server certificate on first use, and later also the certificate of the Brmble API. Another certificate stops the connection until the user approves it.
- Never reconnect automatically after a `Reject`, a kick, a ban or a login elsewhere. The only exceptions are "server full" and "authenticator unavailable", with a limit.
- Mute, deafen and transmit mode survive a reconnect. The microphone stays closed until they are restored.
- Check the size and form of everything the server sends before using it.
- Keep port 6502 (Ice, server control) closed to the outside.

## Main risks

| Risk | Response |
|---|---|
| Tuned Mumble on Windows is faster than our budget allows | It is not, on this PC: 78.8-83.8 ms in the second session, against a budget of 45-60 ms and 36.1 ms measured for Brmble. Repeat it on another PC |
| Low latency needs small Windows buffers, which can cause dropouts on weak drivers | Start small and grow the buffer after an underrun |
| The production server updates itself, so it can change without a release from us | The scheduled compatibility check; the client ignores unknown messages and fields |
| Concealment is too slow on older PCs | Time budget with plain PLC as fallback; test with limited CPU |
| Our own jitter buffer is worse than a mature one | Compare with `neteq` and with Mumble on the same traces |
| The tests fail a good engine, or pass a bad one | Blocking and reporting gates kept apart, sample size from real spread, counts beside averages |
| Quality metrics look only below 8 kHz and are validated mainly on English | Separate 48 kHz check; later Dutch speech with word error rate |
| Real microphones, room echo and Bluetooth are outside the automated tests | Thin test app, small physical setup before a release |
