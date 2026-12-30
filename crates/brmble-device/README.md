# brmble-device

Microphone and loudspeaker for the engine: one interface, a backend for each platform, and an imagined computer for
tests. Part of milestone 4 in [docs/PLAN.md](../../docs/PLAN.md).

**Status: the Windows backend has run on one PC, with one USB playback device and one USB microphone.** Everything above
the backend is tested on the imagined computer. Numbers below are marked *read* (documentation or source), *inferred* (follows from the design) or
*measured*.

| Platform | Backend |
|---|---|
| Windows 10 and later | `Wasapi`: shared mode, driven by events, shortest period |
| Linux, only for the test rig | `Pulse`: PulseAudio, behind the feature `pulse`, which is off. See [below](#pulseaudio-for-the-test-rig) |
| Android, iOS, Linux, macOS | Not yet. There `system()` has no devices, which is a normal state |
| Tests, CI and sound from files | `fake::Fake`: a virtual clock, or the real one for programs with threads of their own (`follow_real_time`) |

## The interface

```
                 your code                                     this crate
 engine thread   CaptureReader::read(|piece| ...)        <── ring ──  audio thread <── microphone
 engine thread   PlaybackWriter::fill(|out| ...)          ── ring ──> audio thread ──> loudspeaker
 anywhere        Stream::{select, status, stats, close}  ──> Driver, a thread that opens and repairs
```

- The engine side is always mono `f32` at 48 kHz. Channels, sample format and rate of the device stay in here.
- `capture()` and `playback()` return a `Driver` and the half for the engine. `Driver::spawn` gives the driver its
  thread. `Driver::step` is the same without a thread or a clock, for simulations.
- All times are on the clock of the backend, `Backend::now()`. Give the same clock to the engine. `Backend::stamp()`
  turns a time into the clock that other programs read (the performance counter on Windows).
- `wait()` sleeps until the audio thread has passed something on. A thread that also waits for the network can poll
  `is_awake()` instead.

With the engine that is as follows. `brmble_client::call` is the complete version, with orders of the user, mute and
the clocks:

```rust
reader.read(|block| {
    let input = Input { samples: block.samples, time: block.time, lost: block.lost, first: block.first };
    capture.push(&input, &mut |packet| send(packet));
});
writer.fill(|out| playout.render(out, now, budget));
```

`fill` calls the closure once per round with everything that is missing, because `Playout` has a time budget per round.
The ring is part of `PlaybackWriter`, so `output_queue` and `Playout::fill` of the engine are not needed.

### Measuring the delay

The interface can be measured at the same points as official Mumble in `harness/windows`:

- `Captured::time` is when the first sample was recorded, [from the time stamp of the device](#the-time-stamp-of-a-microphone).
  It does not depend on when a thread woke up. `Backend::stamp()` makes it comparable with a loopback recording by
  another program.
- `Captured::samples` can be written. A test puts its signal there, right before the encoder, so no sound in the room
  is needed.
- `PlaybackWriter::heard_at()` says when the next written sample will be heard.

### The time stamp of a microphone

**On the one microphone that we measured, the stamp of a packet belongs to its end, not to its first sample.** Microsoft
documents the other: [`IAudioCaptureClient::GetBuffer`](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-getbuffer)
gives "a time stamp for the first audio frame in the data packet" (*read*). Whoever believes that is one packet wrong.

*Measured* on 2026-12-26 and 27, one USB microphone, shared mode, only numbers and no sound:

| Period | Packets | From the stamp until the packet arrived: least | Median | Most |
|---|---|---|---|---|
| 10 ms | 1,805, in 5 streams | 0.15 ms | 0.34 ms | 0.70 ms |
| 7 ms | 5,715, in 1 stream | 0.04 ms | 0.26 ms | 0.74 ms |

If the stamp was that of the first sample, all 7,520 packets would hold sound from after their arrival. The distance is
about the same for both periods, so the stamp moves with the end of a packet (*inferred*). It is regular: 98% of the
steps between two stamps of 10 ms were within 0.05 ms of that.

Another driver may do what is documented. So `CaptureIn::push` takes no fixed packet off, but uses what is certain: no
sample was recorded after its packet arrived.

- A stamp that is younger than a packet cannot be that of the first sample, apart from an inaccuracy of 1 ms. From then
  on, for as long as the device is open, one packet is taken off every stamp.
- A stamp that is a whole packet old can be either, because the audio thread can be late. **Until it is known, no sound
  goes to the engine.** A guess would be a leak: with an audio thread that was 8 ms late right after opening, 6 ms from
  before an unmute seemed to be from after it (a test shows it).
- It is known at the first packet that is taken in time. The microphone above did that with all 7,520, so there the
  opening takes no longer. A device that follows the documentation is known after five times in which even the newest
  packet was old, at most 100 ms of sound. If the thread takes several packets at once, only the last one counts.
- For the engine the device just opens a little later. It gets no silence instead, because a voice detector would learn
  that as the noise of the room, and no gap is reported: there was nothing before it.
- No time is ever so late that the last sample would come from after the arrival. A device without stamps gets that
  latest possible time. A stamp from the future counts as none.
- *What is left*: a driver that gives every packet a whole packet too late, with a stamp of the end, looks like one that
  follows the documentation. The times are then one packet too late, until one packet is in time. And one stamp of the
  first sample that is more than 1 ms too late makes the later times one packet too early. Neither was seen.

*Unknown* is how long the sound was in the microphone and on the USB bus before Windows had it. That comes on top.

## Where the delay is

The normal case for a USB device is a period of 7 ms, see [below](#choices-for-windows). Some devices offer 3 ms, some
only 10 ms. All *inferred* from the design unless marked.

| Part | USB, 7 ms | 10 ms only | 3 ms | Tuned Mumble 1.5.939 |
|---|---|---|---|---|
| Microphone: a period has to be complete | 7 ms, and 0.3 ms until we have it (*measured*) | 10 ms | 3 ms | 10 ms (*read*) |
| Capture ring | 0, the thread runs at once | 0 | 0 | 0 |
| Converter, only if the device is not at 48 kHz | 0.7 ms at 44.1 and 96 kHz (*measured* on the filter alone) | same | same | Speex, not compared |
| Playback ring | 0, it only passes the sound on | 0 | 0 | 0, it decodes in the audio thread (*read*) |
| Buffer of the device | one period: 7 ms (*measured*), 5 ms with the timer | 10 ms, 5 ms with the timer | two periods: 6 ms | full buffer, 1056 frames = 22 ms (*measured* in PR #6) |
| Windows engine and driver | 7 ms, or 15 ms if the stream started before the period had changed (*measured*) | 10 or 11 ms | 3 or 4 ms | that of a period of 10 ms |

**From written until heard** is `PlaybackWriter::heard_at()` minus the present time. It is the sum of the last three
rows: what waits in the ring, what waits in the buffer of the device, and what `IAudioClock` says that Windows and the
driver still hold. It ends at the position that the driver reports. What the device does after that is **not** in it:
the USB transfer, the filter of its converter and the amplifier. The median of each run on the USB device, with an
engine that is busy for 1 ms each round (*measured*, 2026-12-26, runs of 8 to 62 s, most of them in random order):

| Version | Start with the engine at 480 frames: a normal start | Start at 336: right after another stream |
|---|---|---|
| With a round of 7 ms in the ring, before | 35.94, 35.95 and 35.95 ms, each with 7 ms of silence at the start. Earlier 21.95 and 21.83 ms without | 20.90, 20.92 and 20.93 ms |
| Straight into the buffer of the device, and the later call | 20.20, 20.18, 20.18, 20.16 and 20.13 ms | 12.09, 12.16, 12.14 and 12.13 ms |
| The same, after a stream that plays nothing: **now** | 12.17, 12.12, 12.12 and 12.11 ms | 12.16 and 12.12 ms |

Both after a start at 336, sound straight into the buffer and the later call save 8.8 ms.

**After an empty buffer it counts the silent round too.** The device plays silence until its next round, and only then
takes the new sound. Before, that round was missing, so the first delivery at a start or after a hole could seem to be
heard before it was made. Now an empty buffer gives no time below zero any more. That is not the same as right:

- **Open: on Windows the first two deliveries after an empty buffer can still be told too early**, by what Windows and the
  driver hold themselves, so up to about 7 ms with rounds of 7 ms. They are never told before the present, and from the
  fourth on all are right. If the audio thread itself was late, the first one can also be told too late, by almost a
  round. This is from the imagined computer, with a position as Windows gives it (*measured* there, with a change that was
  not kept). A run on a real device has to confirm it.
- **What that does to an average:** at most 14 ms for each hole, spread over all deliveries. With rounds of 7 ms it takes at
  least about 61 holes in every minute to move the average by 0.1 ms (*computed*). In a short piece of sound with many
  holes it does count.
- Without a position it is an estimate, see [PulseAudio](#pulseaudio-for-the-test-rig).

**The state at the start would cost 8 ms.** When no program asks for less, the engine of Windows works with 480 frames,
so that is a normal start. A stream that asks for 336 changes it, and about 10 s after its end the engine goes back. A
stream that starts before the change is heard 8.0 ms later for as long as it runs (*measured*, 5 of 5 starts, and none
of 4 at 336). That is not in our buffers: every call gave one whole round to an empty buffer. By its position Windows
holds more. Whether the sound is really heard later or the position is wrong can only be told by a measurement of the
sound itself.

So [a stream that plays nothing goes first](#choices-for-windows), and the real one starts when the period has changed.
A normal start then has the delay of a second one: 12.1 ms instead of 20.2 (*measured*, 4 of 4 starts, with a game and
a voice client running). From the moment that the caller asks until the stream runs takes 81 to 92 ms instead of 59 to
67, and 21 to 26 ms at 336. In those runs the silent stream was on the audio thread. It has a thread of its own since
then: 12.0 to 12.2 ms from a normal start, and no missing frames (*measured* with b8b4c3e, runs of 6 s).

- *Inferred*: in the runs with 35.9 ms Windows took one round more during the change. The ring had only one, so 7 ms of
  silence came in between, and both stayed as delay: 20.9 + 8 + 7 = 35.9. Without the ring there was no shortage.
- *Not explained*: four earlier starts from 480 did not have the extra round: two of the version with the ring and two
  recordings (the state of one follows from the order). During the later runs a game and a voice client were running.

**Twenty minutes on a computer that was busy all the time** (*measured*, 2026-12-27, USB device, silence, 171,413 rounds
of 7 ms, an engine that works 1 ms per round and 2.1 ms in one of twenty). The processors were busy for 99.0% on
average, by other programs. The version was the one before [the way back](#when-a-computer-is-too-slow).

- The delay was 12.10 ms for the first ten minutes (median).
- Then there was **one incident**: 3 holes of one round each within 40 ms, 21 ms of silence in all. The cause was *very
  likely* a test program that ran many threads with the priority of an audio thread at that moment. The test below shows
  that they can do this, not that they did.
- That version took two steps for it, and the delay was 20.86 ms for the rest of the run.

#### An hour with the whole program

`brmble check` with one user who has the microphone and another who has the loudspeaker (*measured*, 2026-12-27, 02:53
to 03:53, commit d5ad3ea, Shure MV6 with 10 ms and a D10 with 7 ms at a time, the processors busy for 20 to 33%).

- All 359,995 packets were heard in time. No dropout on either device, nothing concealed, no late packet, no UDP packet
  lost. The slowest round of the loudspeaker took 0.5 ms of its 7.
- The parts that the program can time add up to 34.7 ms on average:

| Part | Mean | p99 | Most |
|---|---|---|---|
| A packet has to be complete | 10 ms | | |
| Until it is encoded. Of that, 0.17 ms from the stamp until we have the block | 0.21 ms | 0.36 ms | 1.05 ms |
| To the network | 0.03 ms | 0.07 ms | 0.87 ms |
| Waiting for the others, in the playout | 9.89 ms | 11.25 ms | 24.03 ms |
| Until it is heard, as Windows tells it | 12.10 ms | 12.50 ms | 13.93 ms |
| Look-ahead of the codec | 2.5 ms | | |

*The sum was a little too low.* "Until it is encoded" was below zero for 2,271 packets, by 0.80 ms at most, because
one late stamp moved all later sound until the clocks had made up for it. The time of a packet is that of its own block
now. To encode one took 0.04 ms (median, *measured* in a loop) to 0.14 ms (mean, *measured* in the program on a busy
computer), so the average was too low by 0.1 ms at most (*inferred*). One packet could be off by about 0.9 ms.

*What it is not*: the loudspeaker played silence, so nobody listened and nothing was recorded from it. The server was on
the same computer, and the way through it (0.3 to 0.8 ms there and back) is not in the sum. Neither is what the
microphone, the loudspeaker and the USB bus need themselves: the loudspeaker says 0.0 ms for that, and nothing here can
check it. It was one computer and one pair of devices, and official Mumble did not run next to it.

#### Threads of other programs

**Threads with the priority of an audio thread hold up each other, busy normal ones do not.** *Measured* without a
device: a timer of 7 ms in place of the round, 1,000 rounds each, on a PC with 16 processors:

| Busy threads next to it | Sound ready at the latest after | Rounds that took more than 7 ms |
|---|---|---|
| 24 with normal priority | 1.6 ms | 0 |
| 8 with the priority of an audio thread | 3.5 ms | 0 |
| 14 | 189 ms | 220 |
| 24 | 201 ms | 255 |

So only the few threads that need it may have that priority, and no test. That is why the backend gives it, with
`Backend::raise_priority`: the imagined computer never does.

**Both threads share one deadline.** The device takes a round, the audio thread calls the playout thread, that one
renders, and the audio thread puts the sound in the buffer of the device. In runs of 60 s it took 1.3 ms at most on the
quiet PC and 1.4 ms under load, from the call until the device had the buffer. Of that, 1 ms was the engine
(*measured*). `Stats::slowest` tells it, and `Stats::tight` how often more than half of the time was gone. A shortage
only comes if it takes a whole period. Less than a whole period in the buffer is not possible, because the device takes
a whole one. A part of a period more would be delay without any use.

**A long period leaves time over.** So on a device with 7 or 10 ms the playout thread is not called at once, but when
5 ms are left. Until then it can still use the packets that arrive. This needs a precise timer, which wakes a thread
0.5 ms too late, or 1.1 ms at most (*measured*, also under load, without sound). Without that timer, before Windows 10
version 1803, the thread is called at once.

**The phase between the two devices.** The delay of official Mumble moved by up to 10 ms between runs with the phase
between the clocks of the two devices (*measured* in PR #6). A packet waits for the next round of the loudspeaker, so
here that is at most one period plus one of the microphone. The test
`the_phase_between_two_devices_matters_little` checks it on the imagined computer.

### When another program wants shorter rounds

All programs share a device, and it works with the shortest period that any of them wants. In the middle of a call that
can become shorter, and long again.

- **Windows does that**: "if one application requests the usage of small buffers [...] all applications that use the
  same endpoint and mode will automatically switch to that small buffer size", and "when the low latency application
  exits, the audio engine will switch to 10-ms buffers again"
  ([*read*](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/low-latency-audio)). With us to the
  shortest that is still wanted, so our own 7 ms (*inferred*).
- **Windows does not say so.** We found no event for it, and
  [`GetCurrentSharedModeEnginePeriod`](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient3-getcurrentsharedmodeengineperiod)
  only gives "instantaneous values" that may be invalid right after the call (*read*). The driver asks every few
  seconds, for `Event::Period`.
- **PulseAudio can be asked**, see [below](#pulseaudio-for-the-test-rig).

**On Windows a whole period of ours stays ready, also when the rounds are shorter.** The next round can be a long one
again, and then a hole would be heard. That costs delay for as long as the other program runs, because the playout
thread is not called later for short rounds:

| Our period | Rounds of the other program | Ready now | Enough for those rounds | What less would win |
|---|---|---|---|---|
| 7 ms | 3 ms | 7 ms | 6 ms | 1 ms |
| 7 ms | 2.67 ms | 7 ms | 5.33 ms | 1.7 ms |
| 10 ms | 3 ms | 10 ms | 6 ms | 4 ms |
| 10 ms | 2.67 ms | 10 ms | 5.33 ms | 4.7 ms |

The price would be a hole of up to 4.7 ms each time that the other program ends. For 1 or 2 ms that is not worth it, and
for a device that has only 10 ms it is a choice that nobody has made yet.

**A device that says how long its rounds are gets what those need**, by the rule above: `PlaybackOut::set_rounds`.

- *Shorter*: less is kept ready. Nothing is thrown away, and nobody hears it: the playout thread is asked for nothing
  until the rest was played. What comes in waits in the engine then, and that brings its delay down as always.
- *Longer*: the playout thread is called at once for all that is missing. But the first long round came before the
  device could say it, and it finds too little. So there is one hole, of 5 ms with rounds of 10 ms, or up to 7 ms if the
  playout thread was just at work. It is counted, but nobody was late, so it is no reason for a step.

With PulseAudio 16.1, no sound card and another program that asks for 1 ms (*measured*, the test
`how_much_the_device_takes_is_told_and_followed`): 5 ms ready instead of 10, and `heard_at` 4.5 ms later than the call,
against 4.8 ms with rounds of 10 ms. Each time that the other program ended there was one hole of 5 ms. If it ended
within 60 ms after the server had told the short rounds, that was one hole of 5 to 6 ms (*measured*, 4 changes).

**What it does to a call**, from a simulation with the engine (`crates/brmble-client/tests/rounds.rs`): a minute of
speech, packets up to 2 ms late, a loudspeaker with a latency of 1 ms and a clock that is 60 ppm slow. *Measured* there,
not on a real device.

| The backend says | The device takes | From made until heard | From the packet until heard: 5%, median, 95% | The engine changes its speed, times in a minute |
|---|---|---|---|---|
| 10 ms | 10 ms | 5.75 ms | 12.1, 13.7, 15.3 ms | 0 |
| 10 ms | 0.5 to 1 ms | 10.85 ms | 15.3, 15.5, 15.7 ms | 41 |
| **1 ms** | 0.5 to 1 ms | 5.85 ms | 10.3, 10.5, 10.7 ms | 50 |
| 1 ms | 1 ms | 5.85 ms | 10.0, 10.4, 10.9 ms | 6 |
| 7 ms | 7 ms | 5.75 ms | 16.9, 17.3, 17.7 ms | 7 |
| 7 ms | 3 ms | 7.85 ms | 15.0, 15.4, 15.8 ms | 6 |
| 7 ms | 2.67 ms | 7.85 ms | 15.0, 15.2, 15.5 ms | 10 |
| 10 ms | 3 ms | 10.85 ms | 18.0, 18.4, 18.8 ms | 6 |
| 10 ms | 2.67 ms | 10.85 ms | 17.9, 18.2, 18.5 ms | 10 |

With rounds of 10 ms a packet waits for the next one between 0 and 10 ms, and here the clocks move through a third of
that in the minute. So those delays depend on the start.

- **Open: with irregular rounds the engine changes its speed about 50 times a minute.** It measures the network at the
  moments that it is called, and there those are not regular. The speed is 0.4% off at most, and the delay moves by 0.4
  ms. Whether anybody can hear it is *not measured*.
- **Calling the playout thread for groups of rounds does not help.** With at least 1 ms at a time there were 52 changes
  and 0.7 ms more delay, with 2.5 ms 44 changes and 3 ms more. A group of irregular rounds is irregular too.

### When a computer is too slow

The delay grows by one step for each incident, and only there. Everything within 250 ms is one incident, and a longer
silence too: a computer that stops for a moment often leaves two or three holes.

1. The first step is that the playout thread is called at once again, if it was called later. That costs 2 ms with a
   period of 7 ms, and 5 ms with 10.
2. Every other step is one period more. What does not fit in the buffer of the device waits in the ring, up to 20 ms.
   That limit was *chosen and not measured*. With a period of 7 ms the steps together prevent holes from hold-ups of up
   to 27 ms (*simulation*).
3. If the audio thread itself was too late in three incidents within 10 s, the driver opens the device with twice the
   period, up to the default.

**Then it goes back**, one step at a time (`src/caution.rs`):

- **After a quiet minute.** Quiet means that no round would have gone wrong with that step less. The buffer tells that:
  if there was always a period left, a period less would have been enough. A device that always has more than one
  ready needs more than exactly one left, because there an empty buffer is no normal end of a round. A USB device with
  rounds of 2 ms took nothing in 1% of them and 4 ms soon after, and each time that a period less was tried, there was
  silence within 7 s (*measured*, in a call of 15 minutes). It keeps that period now, 2 ms. What lies in the ring only
  counts if it was there because the buffer was full. If it came later, the device could not have it for its round.
  For the first step it
  is the time: both threads were done within 5 ms. So a computer that stays too busy keeps what it needs, and no hole is
  made to find out.
- **Later each time.** If the shortage comes back after a step down, the next wait is twice as long: 1, 2, 4, ... up to
  32 minutes. After 32 minutes at the lowest delay without any trouble it starts at 1 again. So at worst, with an
  incident right after every step down, there are 6 in the first hour and then 2 per hour. In four simulated hours with
  an incident at any fixed distance there were never more than 9.
- **Nothing is left out here, and it does not wait for silence.** The device plays all that is ready, and the engine is
  asked for one period less, once. So at that moment nothing changes for the ear, whatever is playing. What comes in
  waits one period longer in the engine, and that brings its delay down as it always does: at once where the speech is
  quiet, or else 0.4% faster. In a simulation the delay from the microphone to the ear went from 22.6 to 15.6 ms within
  4 s that way, and from 30.6 to 20.6 ms with a period of 10 ms. Nothing was concealed. The device layer could only cut
  or wait for silence itself, without knowing what is speech.

Step 3 stays until the device is opened again. Going back would mean to open it anew, and that is heard.

After the incident of the long run above this would be one step, 2 ms, for one minute (*inferred*). It has only run on
the imagined computer: *not measured* on a real device.

**Tried and not taken: no step after a single long hold-up** (2026-12-27, *simulation*, no real device). If the playout
thread stands still for 33 ms, one step would not have prevented the hole. It gets one all the same, and for the next
minute the delay is 2 ms higher, or 5 ms with a period of 10. In four other rules such a hole gets no step the first
time. If another one is close enough, both get theirs. A hole that steps do prevent gets all of them at once.

How to choose was fixed before the numbers of the last three were there:

1. Hold-ups of 25 and 30 ms that come back every 45 s to 10 minutes, exactly or at random, in calls of one hour and of
   four, with periods of 7 and 10 ms: in none of these 112 rows more than 1.25 times the holes or the silence of now.
2. No delay stays after a single long hold-up.
3. Not more holes than now in a recorded night and in the older scenes, apart from chance.
4. If several pass, the lowest delay. If none passes, the rule stays as it is.

| Another long one counts as close | Why it is out |
|---|---|
| Within 1 minute | 25 ms every 2 minutes is heard every time, for hours |
| Within 5 minutes | 34 of the 112 rows are over the limit |
| Within 10 minutes | 17 of the 112 rows are over the limit |
| For as long as the step would have stayed now, so longer each time | 1 of the 112 rows is over the limit, with 57.5 ms of silence per hour against 42.5. **With a period of 3 ms, short hold-ups that come back have more holes in 7 of 8 scenes**, up to 0.8 per hour, and that is not chance |

Holes per hour, and in the first two rows the delay in ms one second later. It is 11.4 ms before that:

| The playout thread stands still | Period | Now | 1 minute | 5 minutes | 10 minutes | As long as the step |
|---|---|---|---|---|---|---|
| Once, 33 ms | 7 ms | 13.5 ms | 11.4 ms | 11.4 ms | 11.4 ms | 11.4 ms |
| Once, 33 ms | 10 ms | 16.5 ms | 11.4 ms | 11.4 ms | 11.4 ms | 11.4 ms |
| 25 ms about every 2 minutes, for 1 hour | 7 ms | 7.0 | 30.3 | 7.8 | 7.8 | 7.0 |
| 25 ms every 5 minutes, for 4 hours | 7 ms | 2.3 | not run | 12.0 | 2.8 | 2.3 |
| 25 ms every 10 minutes, for 4 hours | 7 ms | 2.3 | not run | 6.0 | 6.0 | 2.3 |
| 10 ms about every 30 s, for 1 hour | 3 ms | 3.8 | 4.5 | 4.5 | 4.5 | 4.5 |
| 10 ms about every 2 minutes, for 1 hour | 3 ms | 5.3 | 9.8 | 6.5 | 6.3 | 5.8 |

- **There was little to win.** In the 128 rows with 20 minutes too, the last rule had a mean delay of 30.8 ms, and now it
  is 30.9. Only after a single long hold-up it was clearly lower.
- **Why a rule needs to remember for long:** what comes back less often than that is the first one every time.
- These are the numbers of the search, with seeds 0 to 3 for the calls of one hour and seed 0 for those of four. A last
  table with other seeds and more calls was planned. It was not run, because the period of 3 ms had already decided.
- Whoever tries this again: `what_needs_several_steps_is_learned_too` and
  `a_long_hold_up_that_comes_back_is_heard_less_in_the_end` show what the rule does now.

Each fault is counted in `Stats`: `underruns` if the playout thread was too late, `late` if it was the audio thread,
also when that was because its timer ended late, or if PulseAudio passed our sound on too late. `Stats::missed` and `Stats::starved` are the frames of silence that go
with it.

**The shortest silence that is counted.** The device takes a whole round, or what is there. So if its buffer is empty
after less than a round, the rest was silence, to the frame, and very short ones add up. The steps of 1 ms in the
position do not matter for that. The position is needed for the rest:

| Situation | Shortest silence that is counted |
|---|---|
| Normal, with a period of 7 or 10 ms | 1 frame |
| The audio thread was so late that it saw several rounds as one | half a round, and usually whole rounds are missing then |
| Another program made the rounds shorter, and longer again while sound was missing | 0.35 ms |

A hole that arises inside Windows, after our buffer, is not counted. Windows gives no notice of it, and the position alone
proves nothing: it can fall 8 ms behind without any silence in our buffers, see [above](#where-the-delay-is).

What remains: in the last row less than 0.35 ms is not seen, and a step of the USB driver within 3 rounds of it can
count as 1 ms of silence. If the rounds get shorter at the very moment that sound is missing, too much is counted, but
never nothing. On the imagined computer the count was right to within the error of the time stamps in 9,000 cases. That
Windows takes a whole round or what is there is *inferred*. It fits all rounds that were recorded, also the 3 holes of
the long run: each was exactly one round.

**What the lower delay costs.** Less sound waits, so a stall of the audio thread is noticed a little earlier. On the
imagined computer, with wake-ups that are normally up to 0.4 ms late, these parts of the stalls caused silence, with a
round in the ring and without:

| Length of the stall | Period 3 ms | Period 7 ms | Period 10 ms |
|---|---|---|---|
| 0-4 ms | 0%, 0% | 0%, 0% | 0%, 0% |
| 4-6 ms | 5%, 9% | 0%, 0% | 0%, 0% |
| 6-8 ms | 100%, 100% | 56%, 59% | 0%, 0% |
| 8-12 ms | 100%, 100% | 100%, 100% | 52%, 56% |
| 12-28 ms | 100%, 100% | 100%, 100% | 100%, 100% |

The timer has a price on a computer that wakes every thread late. If each wake-up is up to 2 ms late or more, three of
them can use the 5 ms that were left on a device with 10 ms. Then one round is missing, and the timer is not used until
the way back. A late timer cannot be seen while it is not used, so there only the longer wait helps.

A new stream or another device starts at the lowest delay again.

## Rules of the audio threads

- After the start they do not allocate, free, lock, log or wait, except for the event of the device. The engine side
  keeps the same rules. `tests/audio_thread.rs` counts every use of the allocator, also while devices are replaced.
- Every opened device gets new rings, so no old sound is heard after a break. The driver makes and frees them.
- The render thread copies samples and changes their format. Nothing else.
- A full or empty ring is never an error. It is counted, and `Captured::lost` tells the engine how much is missing.

## When devices change

| What happens | What the stream does |
|---|---|
| The device disappears | Silence, and `Event::Stopped` with `WaitForDevice`. It starts again when the device is back |
| ... and another one becomes the default | **Still silence.** The caller decides with `Stream::select`, or beforehand with `WhenLost::Follow` |
| The user makes another device the default, and the old one is still there | After 1 s it says `Event::Moving` and moves |
| A device that the caller chose (`Selection::Fixed`) | Never moves to another one |
| Another program makes the period shorter, or ends | The sound goes on, and `Event::Period` says it |
| Another format, driver restart | Opens again after 50 ms, with the new format |
| Another program takes the device for itself | Tries again after 50 ms, then twice as long each time, up to 5 s |
| Audio service restarted | Same, and it registers for reports again |
| Sleep | If the device does nothing for 1 s after waking up, it is opened again |
| Opening hangs in the system | After 10 s it says `Stalled` and tries again. What hung can never start later |
| The stream is closed, or another device chosen, while one opens | The device does not start, or stops at once |
| No device at all | A look every 5 s and at every report. The first default device is used |

Known limits:

- **The microphone of a Bluetooth headset.** Opening it switches the whole headset to the quality of a telephone, for
  every program, until it is closed (*read*). Music and games sound bad during that time. This crate does not prevent
  it: `DeviceInfo::connection` says how a device is connected, and **the app has to deal with it**. It can suggest
  another microphone, keep the microphone closed until it is needed, and say what will happen. "The default device"
  can be such a headset too. A `Call` of `brmble-client` does this for its caller: it never opens one before the user
  agreed, and none of which the system does not tell the connection at that moment (`Connection::Unread`). A headset
  with its own USB receiver counts as USB, also if the receiver uses Bluetooth.
- On many laptops headphones and speakers are **one** device for Windows. Pulling the plug changes nothing that a
  program sees here, so the sound goes to the speakers. Mumble has the same.
- A USB headset in another port can get another id. To Windows it is a new device, so the stream waits for a choice.
- While there is no device, nobody asks the engine for sound. After an outage it has to skip what is too old.

## Clock drift

Every device has its own clock. `clock()` of both halves gives how far it is off from the clock of the computer, in
ppm with an error, from the time stamps of the last 16 minutes. `ClockRate::relative_to` gives the drift between two
devices. The device layer does not correct drift.

**It takes minutes to know.** On both USB devices the position ran along a straight line to about 0.01 ms, with the
same slope of -16.6 ppm, and one of them made a step of 1 ms after 29 s (*measured*). So that slope belongs to the USB
clock of the computer, and the clock of the device only shows in the steps (*inferred*). A short measurement cannot
know when the next step comes, so the error is never smaller than 1 ms over the time that was measured:

| After | 10 s | 20 s | 1 minute | 2 minutes | 10 minutes | 16 minutes |
|---|---|---|---|---|---|---|
| Error, ppm | 143 | 59 | 18 | 9 | 1.7 | 1.0 |

There is no result in the first 8 s. The first 3 s do not count, because the position can still move then.

**Nothing waits for this number.** The jitter buffer of the engine learns the drift between a sender and the
loudspeaker from the arrival of the packets, and does not use `ClockRate` (*read*). It is
meant for echo cancellation, later. That should begin at 0 ppm and adapt by itself, count samples rather than trust
single time stamps, which can be 1 ms off, and use this number only once its error is small enough.

## Choices for Windows

**The crate `windows`, not `wasapi`.** We need `windows` anyway for the thread priority, events and the clock. The
crate `wasapi` 0.28 fixes an older version of it, logs in its audio path and copies through one more buffer (*read*). It
would save about ten calls. The price is more `unsafe` code of our own, all in `src/wasapi/`.

**Shared mode with `IAudioClient3`.** Other programs keep their sound. The period is the shortest that the device
offers. If that fails, the default way of Windows Vista and later is used. The stream takes the format of the device, so
Windows does not convert.

**A stream that plays nothing goes first**, if the device works with a longer period than we want. It asks for the same
period and gets one round of silence. When Windows reports the short period and the position of that stream moves, the
real stream is opened. This happens at every opening of a loudspeaker, so also after a change of device or format. If
another program holds a period that is short enough, there is nothing to wait for. The code is in `src/prepare.rs` and
`src/wasapi/silence.rs`. The microphone does not do this: whether it has the same effect was not looked at.

The start waits 90 ms at most for this, also when Windows hangs while it opens the silent stream. Then it goes on as it
would without. The time that Windows needs for the real stream comes on top, as always. The silent stream has a thread
of its own, which ends it when the real one is ready, or after 1 s. So the short period does not stay for all programs
when the real stream hangs. Only if Windows hangs in the silent stream itself, nobody can end that.

Every start with a short period changes the period for all programs on that device, with or without the silent stream.
Microsoft documents that change and the way back (*read*), but not whether other programs can be heard to stop for a
moment. That is not known.

**USB devices get no shorter than 7 ms.** Both USB devices offer 336 to 480 frames at 48 kHz (*measured*: asked from
`IAudioClient3`). The category, raw mode and other programs make no difference, and the other formats that were tried
are refused. Both use the driver of Windows itself for USB audio, `usbaudio2`. The 3 ms that `GetDevicePeriod` reports
for them is for exclusive mode (*read*).

The shortest period that any program asks for counts for every program on that device (*read*). So the period can get
shorter than what we asked for at any moment, and longer again. `StreamInfo::period` is what Windows really uses. It is
read at every opening, every 5 s and after every dropout, and `Event::Period` reports a change. The buffers stay filled
for `StreamInfo::longest`, which is what we asked for. A shorter period then causes no fault when it ends, but also
saves no delay.

Exclusive mode could save the buffer of the Windows engine, but silences every other
program. It would be one more function next to `Fresh::start_short` in `src/wasapi/stream.rs`, and a choice in
`StreamConfig`.

**Other programs are not turned down.** By default Windows can lower other sound during a call, which is annoying
in a game.

- Loudspeaker: category *GameChat*, documented as "similar to Communications except that GameChat will not attenuate
  other streams". `duck_others` selects *Communications*.
- Newer versions of Windows are also told so directly, with `IAudioClientDuckingControl`.
- Devices are opened by their own id and not as "the default for calls". Mumble avoids the same effect that way.
- We ask Windows not to turn *us* down when another program starts a call.

**Effects of Windows and drivers are left alone.** The microphone uses the category *Other*, like Mumble, so it gets
what the user has set. *Communications* would switch on the echo and noise reduction of the driver, on top of ours.
`Processing::Raw` asks for no effects at all. It is not the default, because Microsoft warns that a raw microphone can
have an unexpected level or format (*read*). Which one sounds best has to be tried on real devices.

## Other platforms

The interface leaves room for what phones need (*read*, not built):

- AAudio and iOS call with changing numbers of frames, up to 4096. `PlaybackOut::write` and `CaptureIn::push` take
  any number, and the ring follows the largest of the last rounds.
- AAudio may not be closed or opened again from its own callback. Only the driver thread does that.
- iOS and Android can interrupt for a phone call: `Failure::Interrupted`.
- The rate can change with a Bluetooth headset. Each `Event::Started` has a new `StreamInfo`.
- On phones `Processing::Voice` selects the echo cancellation of the system.

## PulseAudio for the test rig

The rig compares Brmble with official Mumble in a container. For the delay both have to go through the same PulseAudio
there (rule 5 in [document 03](../../docs/research/03-automated-audio-testing.md)), because an imagined device is faster
than a real one. `Pulse` is for that and nothing else. It is no Linux support: `system()` does not know it, `brmble` does
not contain it, and only the example `brmble-pulse` of `brmble-cli` uses it.

- **It always asks for 10 ms**, which is what official Mumble takes from its microphone (*measured* in the rig: a buffer
  of 10000 µs). All devices of the rig end in one, and PulseAudio runs that at the shortest period that anybody wants. With
  less, Brmble would change the timing of Mumble in a call between the two. So 10 ms is the most that the device takes at
  a time, and it takes less as long as another program wants that.
- **The buffer** holds 12 ms and the device has another 10 (*measured* in the tests: what PulseAudio 16.1 answers). As with
  every backend, only one period of it is used at first.
- **It asks how much the device really takes at a time.** What PulseAudio says about our stream is only what we asked
  for, also if the device takes 0.5 ms because another program wants that (*read* in the source of 16.1). And a virtual
  device that passes everything on, as in the rig, only knows its own streams. So this asks about the device behind it:
  at the opening, and when a round has another length than the last answer. For a shorter one it asks once in 100 ms at
  most. For a longer one it asks at once, because each of those has a hole until the answer is here. Short rounds are
  told together until there is 1 ms, so the shortest that it says is 1 ms. The latency comes from the same answer. What
  happens then is [above](#when-another-program-wants-shorter-rounds). A microphone keeps saying 10 ms: its sound comes
  in smaller pieces, and nothing waits for more.
- **Known: a change between 0.5 and 1 ms is not noticed.** Both give rounds of 1 ms here, so it does not ask again, and
  `heard_at` keeps the latency of before. That is 0.5 ms wrong until the rounds get another length. In the rig every
  recording checks what the device takes.
- **Official Mumble makes the rounds short** if its output delay is 1 or less: it asks for no latency at all, and
  PulseAudio makes that 0.5 ms (*read* in Mumble 1.5.735 and PulseAudio 16.1).
- **No position and no time stamps.** PulseAudio only estimates them. So a hole is found by what the device took, by the
  notice of the server (next point), and by the clock. The clock alone proves nothing. From half of the present period on
  an audio thread that is late looks like silence too: 5 ms with rounds of 10 ms, but only 24 frames with the shortest.
  And when the rounds get short, the device begins to take its sound at another moment. That was 6 to 24 frames later in
  326 changes (*measured*, PulseAudio 16.1), and it stays like that. So three things have to be true before the clock
  counts:
  - Our buffer was really empty. As long as there is sound, there is no hole.
  - The device is still behind 3 rounds later. Silence stays, and a late thread is in time again. The round counts in
    which our thread was the least late.
  - What the device had taken last can have run out. A thread that is late in the last long round is still judged by that
    round when the short ones have begun.

  Before that, a hole was counted now and then right after the rounds got short, with 9 ms of sound still ready and our
  thread in time, and always if the thread was 0.7 ms late then. The buffer was a step longer for a minute because of it.
  On an imagined PulseAudio with one late round of up to 16 ms, 1,514 of 3,900 without any silence were counted, and now
  none. The 3,780 with a hole were counted once each, before and now (*measured*). What remains: if our thread comes
  less than half a short round before the end of the sound, and the device takes its sound more than half a short round
  later from then on, the clock can not tell that from a hole. That was 86 of 5,308 such cases without silence, and
  before it was 2,622 of 5,338 (*measured*, the same imagined PulseAudio). And with an empty buffer
  after each round, as with rounds of 10 ms, a thread that is more than 5 ms late for four rounds in a row still counts
  as silence.
- **The server says when it ran dry.** With rounds of 1 ms a part of our sound is always on its way to the server. If that
  comes too late the device is silent, but our own view of the buffer never is empty. Such a hole was not counted, and
  what it cost was taken for drift of the clock. In a test that holds up everything that we send for 9 ms, 50 of 50 holes
  of 4.5 to 5.5 ms were missed (*measured*, PulseAudio 16.1). Now the notice of the server counts. It says that there was
  a hole and not how long it was, so the length comes from the clock, from the round in which our thread was the least
  late. That takes 4 rounds. In the same test 75 of 75 holes were counted, and the silence of every five of them was right
  to within 9 samples (*measured*). Holes that begin at most 3 rounds after the last one count as one, with the silence
  of all of them. Such a hole counts as `late`, and like every other one it makes the buffer a step longer for a while.
- **Who makes the holes in the test rig is mostly not known.** In 30 calls in the rig, three at a time on a quiet PC,
  Brmble counted 43 holes in the loudspeaker, 87 ms together, in 27 of the calls. Beside each call a small program read
  every 5 ms how long each thread had been ready and got no processor (*measured*). In the 25 ms before a hole, 1 ms or
  more of that was found for:

  | Who had to wait | Holes | Together |
  |---|---|---|
  | Our audio thread or our playout thread | 3 | 5.2 ms |
  | PulseAudio | 2 | 2.6 ms |
  | Both | 2 | 7.0 ms |
  | None of them, but that small program was itself more than 2 ms late | 6 | 34.3 ms |
  | Nobody | 30 | 38.0 ms |

  At moments without a hole, one of the first four was found in 0.4% of the cases. For the last 30 no cause can be named.
  Around the 43 holes the longest time between two rounds of the audio thread was 4.3 ms (median), and it should be 1 ms.
  So it was woken late, and Linux saw nobody waiting. That is what it looks like if the virtual machine in which Docker
  runs gets no processor (*inferred*). In 8 of the 30, our playout thread also answered the audio thread more than 1 ms
  late, so a part of ours is not excluded. Nothing was changed because of this.
- **After an empty buffer `heard_at` is an estimate**, because nobody knows when the device looks into it again.
  *Measured* by comparing the first delivery at a start or after a hole with the ten after it, 160 for each row:

  | The device takes | Before: below zero | Before: too early, median | Now: below zero | Now: too early, median |
  |---|---|---|---|---|
  | 0.5 ms | 58 | 0.68 to 0.78 ms | 1 | 0.19 to 0.25 ms |
  | 5.4 ms | 1 | -0.17 to -0.08 ms | 0 | -0.14 to -0.08 ms |

  The medians leave out a start with the playout thread ready before the device, which was right already. In a longer run
  with the present code, 36 of 318 with rounds of 5.4 ms were a whole round too early. All of those came between 0.8 ms
  before the moment at which we expect the device and 0.04 ms after it, so they had just missed it. Of all 640 in that
  run 3 were still below zero, by 0.3 ms at most, and each of them was about a round too early as well. Six more were 1.7
  to 21 ms off without a second hole that explains it. Those were *not looked into*.
- **Load a virtual device with `norewinds=1`.** Otherwise two things happen (*measured*). When sound starts after a
  silence, a recording of the device misses up to 10 ms of it. PulseAudio puts the sound in the place of silence that it
  made already, and the recorder has had that silence (*inferred*). And a device that was not in use does nothing for up to
  2 s, so the backend opens it once more.
- **New devices are not noticed at once**, only when the driver looks, every few seconds.
- **libpulse allocates** on the audio thread. It does that for Mumble too.

It needs `libpulse-dev` to build. The tests start a server of their own:

```
docker build -f crates/brmble-device/tests/pulse.Dockerfile -t brmble-pulse-test .
docker run --rm brmble-pulse-test
```

They need a computer with time to spare. When it is three quarters busy, a thread is late every few seconds (*measured*),
and then they try again. In the rig Brmble probably suffers from that before Mumble does, because it keeps less sound in
store (*inferred*). So record there on a quiet computer.

## Checking a real device

`examples/audio_check.rs` never picks a device by itself. Do it in three steps:

```
# 1. List the devices. Opens nothing.
cargo run --release -p brmble-device --example audio_check
# 2. Name the devices, by a part of the name that only they have. Shows which ones it means. Opens nothing.
cargo run --release -p brmble-device --example audio_check -- --playback "Speakers (USB" --capture "Line In"
# 3. The same with --open, once these are the right ones.
cargo run --release -p brmble-device --example audio_check -- --playback "Speakers (USB" --capture "Line In" --open
```

With `--open` it plays zeros and throws the recording away. It reports period, buffer, delay, drift and dropouts.
`--tone` plays a soft tone that can be heard.

It refuses a device that is connected with Bluetooth, or in a way that it does not know, unless `--allow-bluetooth` is
given. See the known limits above for the reason.

Tests and CI never open a real device. The tests of the Windows backend list the devices, which opens none, and try a
device id that does not exist.
