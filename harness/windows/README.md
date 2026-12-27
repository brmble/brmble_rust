# Official Mumble on Windows, unattended

Measures two official Mumble 1.5.939 clients on one Windows PC. Nobody has to speak or listen. Part of milestone 1
in [docs/PLAN.md](../../docs/PLAN.md). There are three routes:

| Route | Measures | Needs | Status, 2026-12-27 |
|---|---|---|---|
| `m1win.measure`, virtual cable | Delay, dropouts, level, quality | Two playback devices enabled by the owner | Prepared, not measured |
| `m1win.injected`, plugin | **Delay only** | Any microphone and playback device, and our plugin | Measured, see below |
| `m1win.side`, [Brmble next to Mumble](#brmble-next-to-mumble) | Which of the two is faster, and if sound is lost | The same, and our own client | Measured, see below |

## Results of Brmble next to Mumble, 2026-12-27

**On this PC the voice of Brmble arrived 47.9 ms sooner than that of tuned Mumble, and 42.7 ms sooner than that of tuned
Mumble at 72 kb/s.** It may be at most 5 ms later, so in this session it is good enough against both. In every run Brmble
did lose a little sound, most likely at the start of the call. A short session found no loss once the client waited for
its loudspeaker, in one run. See below.

| Client | Runs | Without a delay | Median | sd | Min - max | Bursts that were clear |
|---|---|---|---|---|---|---|
| `tuned`, 40 kb/s | 10 | 0 | 83.8 ms | 2.8 | 79.3 - 87.3 | 94 of 94 |
| `tuned-72k` | 12 | 0 | 78.8 ms | 3.0 | 75.3 - 84.3 | 116 of 116 |
| `brmble`, 72 kb/s | 22 | 0 | 36.1 ms | 0.3 | 35.7 - 36.4 | 210 of 210 |

| Brmble minus | Median | 95% interval | Pairs | Limit |
|---|---|---|---|---|
| `tuned` | -47.9 ms | -51.1 to -45.3 | 10 | At most +5.0 |
| `tuned-72k` | -42.7 ms | -47.1 to -41.1 | 12 | At most +5.0 |

All of this is *measured*, in one session of 29 minutes at night, 04:44 to 05:13. No run failed or was repeated. The
loopback was the same before and after, and no setting of the PC changed.

**What the 36.1 ms is, and what it is not**

- It holds for a calm PC (15 to 23% busy), with this USB microphone and this USB loudspeaker. The server ran on the same
  PC, so there was no real network: no distance, no jitter and no loss. Wi-Fi and a busy PC were not measured.
- It runs from the first sample that the microphone gives to Windows until the time that Windows gives for the sound at
  the loudspeaker. The time inside both devices and on the USB bus comes on top, for every client.
- This loudspeaker lets Brmble use a period of 7 ms, where Mumble has 10 ms. Another loudspeaker may not.
- What Brmble times itself adds up to 35.0 ms: 10 for the packet, 2.5 for the look-ahead of the encoder, 0.3 until it is
  sent, 10.1 in its jitter buffer and 12.1 for the loudspeaker (medians of 22 runs, *measured*, except the first two,
  which are fixed). The other 1.1 ms would be the server and the way there and back (*inferred*).
- It says nothing about how the voice sounds.

**Brmble lost sound in every run**

- *Measured*: in each of the 22 runs 2 to 5 packets came too late, and Brmble made up 20 to 70 ms of sound instead. Another
  60 to 90 ms was played while its loudspeaker was not open yet. That is what Brmble counted over the whole run, without
  the time at which it happened.
- *Inferred*: it happened at the start of the call, before the 20 s that count. Brmble connected first and opened its
  loudspeaker after that. Once the loudspeaker was there, it caught up in one go, for packets that had not come yet. With
  the same programs and an imagined loudspeaker that opens after 80 ms the same losses came, all within 0.2 s of the
  first packet (*measured*). The number hardly changed from run to run and did not depend on how long the clients ran before
  the recording, which fits a cause at the start.
- Mumble opens its loudspeaker before it connects (`main.cpp:731`, read), so it should not have this (*inferred*).
- **For Mumble this session cannot tell if sound was lost.** Mumble does not count it, and the numbers that we kept do not
  show it. That is why the measure of [lost sound](#is-sound-lost) and the short session came.
- The product is not repaired yet; that work has begun. In the short session only our client of the harness waited for its
  loudspeaker before it connected.

**The short session: is sound lost during a call?**

**No loss was found, but this is one run of each client.** It ran on the same day from 06:48 to 06:51, with the microphone
open for 118 s and the PC 17 to 18% busy.

| Client | Runs | Packets looked at | Lost | At most, with 95% confidence | Jumps | Least alike (limit 0.5) | Delay |
|---|---|---|---|---|---|---|---|
| `tuned`, 40 kb/s | 1 | 351 | 0 | 0.85% | 0 | 0.698 | 87.3 ms |
| `tuned-72k` | 1 | 390 | 0 | 0.77% | 0 | 0.937 | 77.6 ms |
| `brmble` | 1 | 390 | 0 | 0.77% | 0 | 0.926 | 35.7 ms |

- *Measured*: Brmble counted 0 late packets, 0 concealed samples and 0 samples without a loudspeaker, in the whole run and
  not only in the 20 s. In the first session it lost sound in 22 of 22 runs. So on this real loudspeaker the loss was gone
  once the client waited for it. That fits the cause above, but it is one run, and the time of the losses in the first
  session stays *inferred*.
- This looked at 3.5 to 3.9 s of sound per client. A client that loses 0.77% of its packets loses 46 per minute, so this
  is no proof that nothing is lost, and it does not replace the gate for dropouts.
- The packets at 40 kb/s stayed well above the limit on real devices too: the lowest of 351 was 0.698. In the simulation
  the lowest of 23,010 was 0.57.
- The delays lie within those of the first session. One run of each says nothing new about the difference.
- Two runs of Brmble were planned. One run of `tuned` was repeated, because the time stamps of our own recording of the
  microphone were just over the fixed limit of 1.0 ms. After that the second run of Brmble did not fit in the 150 s.
- It says nothing about Wi-Fi, a busy PC, or another microphone or loudspeaker.

**Were the 10.0 ms that we add to Mumble right?** Yes, both of them.

- *The processing of Mumble.* The packet check ran on the real Windows client with the real microphone: the sound in a frame
  is exactly 1 packet old, in all of 818 frames (right packet 1.000 alike, next best 0.085). In all of them the harness had
  picked the packet that Mumble really had (*measured*). So no delay of Mumble is one packet too low.
- *The time stamp of the microphone.* When Mumble took a packet, its stamp was 0.16 ms old (median). A stamp of the first
  sample would be at least 10 ms old, so it belongs to the end of the packet (*measured* in this session, *inferred* for the
  first series).
- The first series agrees. With the same correction for the loopback it had 82.5 ms for `tuned` and 78.2 ms for
  `tuned-72k`, and this session 83.8 and 78.8 ms. That supports the correction but does not prove it by itself, because
  the phase of the clocks moves these numbers by several ms.

## Results of the plugin route, 2026-12-26

| Variant | Runs | Without output | Median | sd | Min - max | p95 of the runs | Loopback offset |
|---|---|---|---|---|---|---|---|
| `tuned` | 20 | 0 | 74.9 ms | 3.2 | 71.7 - 81.2 | 80.7 | +2.4 ms |
| `tuned-72k` | 20 | 0 | 70.6 ms | 3.0 | 67.7 - 77.1 | 76.7 | +2.4 ms |
| `tuned-ns-on` | 14 | 0 | 76.9 ms | 3.3 | 72.7 - 80.9 | 80.8 | +2.4 ms |
| `default` | 15 | 0 | 134.7 ms | 3.2 | 130.6 - 139.7 | 139.7 | +2.4 ms |

Every number is the measured delay (packet of the microphone to loopback) **plus 10.0 ms** of Mumble's own
processing, which was measured separately. So it is a sum of two measurements, not one end-to-end measurement.

**Correction of 2026-12-27: all delays in this table are 10.0 ms too short.** The table shows them as they were reported.

| Variant | Median as reported | Corrected |
|---|---|---|
| `tuned` | 74.9 ms | **84.9 ms** |
| `tuned-72k` | 70.6 ms | **80.6 ms** |
| `tuned-ns-on` | 76.9 ms | **86.9 ms** |
| `default` | 134.7 ms | **144.7 ms** |

- *Why.* The delay was counted from the time stamp of the microphone packet, as if that belonged to its first sample.
  Microsoft documents it so. But on this microphone it belongs to the end of the packet, and a packet is 10 ms
  ([measured](../../crates/brmble-device/README.md#the-time-stamp-of-a-microphone)). That was measured half a day later
  with the same microphone, driver and period, so for this series it is *inferred*.
- *What stays.* Differences between variants, the spread and the time within a run: every run had the same error.
  A comparison with another client counts, if both are measured from the same stamp.
- *Why the calibration did not show it.* The relay and the harness read the same stamp, so they agreed.
- *Now* the harness finds out from the stamps which sample they belong to (`FirstSample` in `timeline.py`), and new
  results need no correction. The route with a virtual cable does not do this yet. Look at the stamps of that cable
  before you use a number from there.
- *Unknown* is the time inside the microphone and on the USB bus. It comes on top, for every client.

Read the rest of this section with that in mind.

- **No constant error of one packet more.** In this series the harness matched packets and frames by time only, so Mumble
  could always have been one packet behind. The packet check of 2026-12-27 excluded that, see above.
- One PC, one afternoon, one microphone (USB) and one playback device (USB), shared mode, engine period 10 ms, own
  server on the same PC. 9 or 10 bursts per run, all clear. The PC was 17-26% busy.
- **The runs are not independent.** The delay depends on the phase between the clocks of the two devices, and that
  phase carries over from run to run. The relay without Mumble also moved: 22.2 ms before
  this series and 16.5 ms after it. This is an explanation that fits the numbers, not something we tested. Do not
  read the sd as the spread between sessions, and do not compare a later session with these numbers.
- Neighbouring runs hardly differ in phase, so compare variants there: `tuned` is 4.0 ms slower than `tuned-72k` (24
  pairs, 3.0 to 5.0).
- Within a run the delay stays the same, except in 3 of 69 runs, where it jumped by about 10 ms, one packet.
- Known errors, not corrected: the loopback time stamps are 2.4 ms later than the clock of the playback device (2.37
  before and 2.33 after the series), and time stamps that Windows shifts can move a run by about 0.6 ms.
- The series stopped after 69 of 80 planned runs because time was up. One attempt was invalid: its time stamps were
  over the fixed limit of 1 ms. An earlier series ended without a valid run, because the PC was more than 80% busy.

### Did sound of the real microphone leave the client?

The first version of the plugin left a frame alone when it could not replace it, and the talker sent all the time.
What the logs say about 2026-12-26:

| Starts of the talker | Real sound sent to our local server? |
|---|---|
| Trial at 17:45:25 | **Yes**, for at least 3 s. The plugin replaced no frame, and the talker was logged in |
| Three starts at 17:44, same plugin, stopped because of an unexpected window | Cannot be determined: nobody noted if the talker had logged in |
| Trial at 17:45:53, and four runs rejected because the PC was busy | Cannot be determined. The plugin worked, but the numbers do not show that it replaced every frame |
| 71 valid runs, and one rejected for its time stamps | Not during the 20 s of recording: a missed frame would have shown. Before and after it: no sign of it, no proof either |

The server ran in a container on this PC and keeps no sound. It was removed after each session, and the harness made
no recording in the two trials. The listener did play what it got on the playback device. The microphone was nearly
silent when we measured it that afternoon: mostly below -160 dBFS, at most -85 dBFS in the loudest 0.1 s. What could
be heard in the 3 s is unknown.

Since then two independent rules prevent it, see "The microphone stays inside".

## The plugin route

```
real microphone --> talker [ own processing | our plugin | encoder ] --> local server --> listener --> [sink]
       |                                          |                                                      |
       +--> packet times (no sound)               +--> frame times            recorded by loopback <------+
```

This route is for a PC where the harness cannot play into a recording device.

- The plugin in `plugin/` uses only Mumble's official plugin interface. The released client is not changed. The
  plugin replaces every frame of the microphone by quiet noise bursts (0.4 s every 2 s, -70 dBFS on average, single
  samples up to -56 dBFS), right before the encoder, and logs the time.
- Mumble takes every waiting packet of the microphone at each event of the audio engine, and makes one frame of it
  (`WASAPI.cpp:614-668`, `AudioInput.cpp:568`). So each frame belongs to exactly one packet, and the time stamp
  of that packet says when the sound would have been recorded: its first sample, or its end. The harness finds out which.
- The reported delay runs from the first sample of that packet to the time stamp of the loopback recording.
- Mumble's own processing comes before the plugin, so its delay is **not** in that number. It is measured on
  `speexdsp.dll` of the released client, with Mumble's settings: 10.0 ms, with and without noise suppression.
  **Add it to the reported delay.**
- **The packet check.** Just before it replaces a frame, the plugin notes how loud the frame was. The harness notes the
  same for every packet. Both go up and down together at exactly one shift. That shows which packet is in which
  frame, and measures the 10 ms of processing inside Mumble. If the first run does not show it, the session stops.
  The microphone must hear something for this, so it may not be muted. Only the shift is stored.
- `calibrate` proves the route without Mumble. A relay does what the plugin does, but knows which packet it really
  had. Limits, fixed before the first measurement: no frame with a wrong packet, a known step of 37 ms measured
  within 0.5 ms, and a loopback that is steady within 1 ms. Added after it: the loopback may be at most 5 ms off.

What this route does not tell:

- Quality, dropouts and level: the encoder gets noise bursts, not speech.
- The delay inside the microphone and the playback device themselves, before and after the audio engine.
- What the sound processing does to real speech.

Rules, because it uses the devices of the owner:

- It needs the agreement of the owner (`--owner-agreed`) and only starts when nobody touched the PC for 10 minutes
  and no other program uses audio, except a mixer named in `away.py`.
- It stops at once at keyboard or mouse input, a new audio session, or a changed default or list of devices.
- **Assume that everything played on `injected_sink` can be heard.** The bursts are very quiet, not silent. No sample
  goes beyond -50 dBFS: the plugin and the harness have that as a hard limit.
- No sound of the microphone is kept. See the next section for what is done to keep it from being sent.
- The time limits are absolute, so they also count while the PC sleeps.
- `--quiet-file` names a file that exists while we measure, so that other agents can wait with builds. One that
  exists already belongs to somebody else, and stays.
- What opens a device runs under a second guard, see [below](#the-microphone-closes-whatever-hangs).

```bash
cd plugin && cargo build --release      # then copy m1win_plugin.dll to <plugin-root>/plugins/, see local.example.toml
uv run python -m m1win.injected check                       # silent, opens no audio device
uv run python -m m1win.injected calibrate --owner-agreed    # about 1 minute
uv run python -m m1win.injected run --owner-agreed --runs 20 --minutes 50
```

A playback device must have loopback time stamps that agree with its own clock. The virtual input of a software
mixer was 146 ms off in our test and is useless as `injected_sink`; a USB converter was 2.4 ms off.

### The microphone stays inside

1. **The plugin fails closed.** Every frame first becomes silence. The test signal follows only if everything is right.
   The plugin also loads when its setup is broken, because without it Mumble would send the real sound.
2. **No connection without proof.** A gate holds back the TCP connection of the talker until the harness has seen the
   plugin replace 50 frames and refuse none. Mumble sends frames through the plugin before it is connected too.
3. **Cut off at the first problem.** If the plugin refuses a frame, or gets no frame for 0.1 s, the gate closes and the
   client is ended. If Mumble restarted its audio in the middle of a run, it could send up to about 0.1 s of real sound
   before that happens. We have not seen a restart.

The plugin and the harness share memory. No level, time or sound goes to disk.

`rehearsal/privacy.py` tests this with the real client under Wine and a null microphone that hears loud, known noise.
Result on 2026-12-26, and the same again on 2026-12-27 with the plugin that also limits the loudspeaker, as the highest
correlation of what the listener played:

| Case | With the microphone | With the test signal |
|---|---|---|
| No plugin, gate opened by force (control) | **0.48**: the test can see a leak | 0.03 |
| Plugin works | 0.02 | 0.79 |
| Plugin without its shared memory, gate opened by force | Digital silence | Digital silence |
| No plugin, the harness decides | The talker never logged in | - |

The first packet check, by loudness, cannot be tested this way, because packet times under Wine are unusable. The
new one can, see [below](#the-packet-check-without-a-sound-in-the-room).

### Side effects of running Mumble

- Mumble asks Windows for raw keyboard and mouse input, also with all shortcuts off (`GlobalShortcut_win.cpp`). It
  only looks for its own shortcuts, and we set none.
- On connecting, Mumble can add a shortcut to the recent items of Windows (`TaskList.cpp`), without the password.
  The harness removes only new shortcuts that name our own test users, and counts what else changed. A jump list
  entry can stay behind.

## Brmble next to Mumble

`python -m m1win.side` compares the voice path of Brmble with two tuned Mumbles. All clients get the same signal,
server, devices and recorder, so what they share cancels out. The results are
[above](#results-of-brmble-next-to-mumble-2026-12-27).

| Opponent | Bitrate | Why |
|---|---|---|
| `tuned` | 40 kb/s | The reference of the plan |
| `tuned-72k` | 72 kb/s, as Brmble | The hardest and the fairest one. It was 4.0 ms faster than `tuned` in the first series, because its encoder looks less far ahead |

`brmble/` holds our client of the harness. It is the released voice path (`Call` in `brmble-client`) with one part
in front of the microphone: the real packets decide when, and the test signal is what. The sound of the microphone is
thrown away before it can reach the client, with the code of the plugin itself. The same gate, proof and cut-off
apply as for Mumble. This costs one more wake-up of a thread, so Brmble is measured a little too slow, not too fast.

### The packet check without a sound in the room

The harness knows by time which packet came in just before a frame. If Mumble always were one packet behind, every
number would be 10 ms too low. The first check compared loudness, and so needed a sound in the room.

The new check gives Mumble the sound itself. Inside our own Mumble process, the plugin puts a function in front of
`IAudioCaptureClient::GetBuffer`. Mumble takes a packet at its usual moment, and gets a second of known noise instead of
the microphone. Right before the encoder the plugin looks which packet is in the frame. `packetcheck.py` judges that:

- The answer counts only if at least 98% of the frames are clear, and all of those agree. On the `speexdsp.dll` of the
  client, with the settings of tuned Mumble, the right packet is 1.000 alike and any other at most 0.22 (*measured*,
  without devices). The limits are 0.8 and a lead of 0.4, fixed before the first run with a real microphone.
- One packet is expected, for Mumble's own processing. If it is two, all delays of Mumble so far are 10 ms too low.
- It also checks whether the harness picks the same packet as Mumble really had, by the time stamps of Windows.
- No server, no loudspeaker, no connection: the gate stays shut. The real sound does not even get into Mumble.
- Without an answer the comparison still goes on. Its result is then on the safe side for the gate: Mumble may be
  slower than it says, not faster.

`rehearsal/packets.py` tries it on the real `mumble.exe` under Wine, with a null microphone that hears loud noise. Result
on 2026-12-27, about 820 frames each (*measured*, but in Wine, so it does not replace the check on Windows):

| Variant | Sound in a frame | Clear frames | Right packet | Next best |
|---|---|---|---|---|
| `tuned` | 1 packet old | 100% | 1.000 | 0.09 |
| `tuned-ns-on` | 1 packet old | 98.1% | 0.95 | 0.10 |
| `default` | 1 packet old | 100% | 0.95 | 0.10 |
| `tuned`, with a microphone that does not exist | No answer, as it should be | - | - | - |

So the harness counted from the right packet there, and Mumble holds the sound back by its own processing only. On the
real Windows client the answer was the same: 1 packet old, 100% clear, right packet 1.000, next best 0.085.

### One session

`python -m m1win.side plan` prints it with the order of the runs.

| Step | Microphone | Playback device | Why |
|---|---|---|---|
| 1. Loopback, at an engine period of 10 ms and at the shortest | 0 | 0.4 min | Brmble makes the period shorter, and each delay needs the correction of its own period |
| 2. Packet check | 0.3 min | 0 | See above. One for both Mumbles, because they differ only in the bitrate |
| 3. About 20 pairs of neighbouring runs, 10 against each Mumble | about 23 min | about 22 min | The comparison |
| 4. Loopback again | 0 | 0.4 min | The session is refused if it moved by more than 0.5 ms |

About 35 minutes in total, plus the 10 untouched minutes before the start. The times are *inferred* from the first
series.

- **The microphone is never open for longer than 25 minutes.** A file counts it, and no run starts if it might not fit
  (90 s). `--pairs` may ask for more than fits: the time ends the series, never a result.
- **Nothing is changed**: no volume, format, default device or setting of Voicemeeter. All of them are compared before
  and after. The shorter period ends by itself, about 10 s after the last stream that asked for it. A run of Mumble
  waits for that, so it never gets a better engine than it has by itself.
- **The order** is one random order for both opponents. Every four pairs hold both of them, each once with Brmble first
  and once with Mumble first.
- It says nothing about quality, and the numbers hold for one PC in one session.

### How the result is judged

Written on 2026-12-27, before the first run.

- **The number** is Brmble minus Mumble for each pair, so above 0 means that Brmble is slower. 10 ms of processing is
  added to Mumble, or what the packet check finds, because the plugin comes after that. Brmble gets the signal before
  everything it does, so nothing is added there.
- **The limit** is the one of [the plan](../../docs/PLAN.md): Brmble is at most 5 ms slower, with 95% confidence. So the
  upper end of the 95% interval of the median is at most +5.0 ms. This has to hold against **both** opponents, each with
  its own pairs. `tuned` is the reference of the plan. `tuned-72k` has the bitrate of Brmble and is the faster one.
- **The interval** comes from the order of the differences alone (the sign test), so it needs no assumption about their
  distribution. With 10 pairs it runs from the second lowest to the second highest. In other words: with 10 pairs
  **at most one may be more than 5 ms slower**. With 6, 7 or 8 pairs none may be, and below 6 there is no verdict.
- **A run without a delay counts as infinitely slow** for its client. So two failed runs of Brmble in 10 pairs are a
  result that is not good enough, however fast the others are. If both clients of a pair fail, it says nothing about
  which is faster, and the report shows it.
- *Not proven* is not the same as slower. It means that this session cannot show it.

What 10 pairs can prove (*calculated*, for independent pairs):

- If Brmble really is 5 ms slower, it passes by luck in 1.1% of the sessions.
- In the first series the difference between two neighbouring runs had an sd of 0.54 ms (24 pairs of `tuned` and
  `tuned-72k`, *measured*). If that stays so, a Brmble that is 4 ms slower passes in 96% of the sessions, and the interval
  is about 1 ms wide. That is *not* known for Brmble: its period differs from the one of Mumble.
- If half of its runs were 10 ms later than the others, as tuned Mumble did in the Linux rig, it only passes when also
  those later runs are at most 5 ms slower than Mumble.
- A difference below about 1 ms cannot be told from none.

### Whose fault is it?

**Everything a client does counts as its result, by the same rule for all of them.** A crash, a dialog, no connection,
voice over TCP, too few packets, lost sound of the microphone, a loudspeaker that stops: none of these is repeated.
Repeating them would hide exactly what differs between two clients. `outcome.py` holds the rule.

Only the PC, the server and the measurement itself are a reason to repeat a run, and something has to show it:

| Cause | What shows it |
|---|---|
| Other programs take more than half of the PC | The load without that of our own clients |
| The server | It does not answer, is not ours, or loses more than 2 of 100 packets on this PC |
| The microphone | It paused or lost packets in our separate recording of its times too, so only during the 20 s that count |
| The measurement | Time stamps that do not fit a clock, or a plugin that cannot replace a frame although the client lost nothing |

In doubt it was the client. The report names every repeated run with its client, its reason and what the client did.
More than 3 for one client or 10% of all runs, and the session stops.
Each run of Brmble also says what it lost. That is shown next to the delays.

### Is sound lost?

Written on 2026-12-27, after the first session and before any recording was judged this way. The delay of a burst says
nothing about this: ten lost packets change neither it nor how clear it is. And only Brmble counts what it loses, Mumble
does not. So `bursts.sound_lost` looks for every packet in the recording, by the same rule for all clients.

- **The rule**: a packet is lost if its 10 ms of sound are less than 0.5 alike (correlation) to what was sent, anywhere
  within 12 ms of their place. Concealment cannot pass: the signal is noise that never repeats. The only thing that
  differs between the clients is where the 10 ms begin, 6.5 or 2.5 ms before the packet: the look-ahead of the encoder.
- **It sees only the bursts, 20% of the time.** Four of five losses happen where it cannot look. In a run of 20 s it sees
  about 350 packets, so *0 lost* in one run means: less than 0.9% of all packets, with 95% confidence, if each has the
  same chance. Losses that come together can still be missed as a whole.
- A **jump** is a packet that is heard more than 3 ms from where the one before it was: the client put sound in between
  or left some out. A packet that comes more than 12 ms from its place counts as lost.

The limit was chosen from losses made on purpose (seed 1), and then tried on others (seed 2). Both went through the
encoder and decoder of libopus with the settings of each client, a delay of a part of a sample, and 24 bits (*measured*,
but without devices or a jitter buffer):

| Setting | A packet that was heard, least alike | A lost packet, most alike (seed 1) | Lost packets found (seed 2) | Wrongly called lost, without losses (seed 2) |
|---|---|---|---|---|
| `tuned`, 40 kb/s | 0.57 | 0.39 | 1201 of 1201 | 0 of 23,010 |
| `tuned-72k` | 0.84 | 0.38 | 1206 of 1206 | 0 of 23,010 |
| `brmble`, 72 kb/s | 0.83 | 0.42 | 1182 of 1182 | 0 of 23,010 |

So one lost packet inside a burst is found with at least 99.7% certainty, also at 40 kb/s (95% confidence). There the
distance to the limit is much smaller. Other sound or noise in a recording makes the packets less alike, so on a real
device `tuned` is the first to get packets wrongly called lost. `least_alike` shows how close it came. At 72 kb/s about 3
of 100 losses make a packet next to them count as lost too.

Brmble says itself when it lost something: `while_recording` is what it counted during the 20 s, the rest was before or
after. Its listener connects only once its loudspeaker runs, as Mumble does by itself. Before that, 2 to 4 packets came
too late in the first 0.2 s of every run with an imagined loudspeaker that opens after 80 ms. Since then there were none
in 8 of 8 (*measured*). What is left there comes later, about 2 per minute on a PC at 67 to 81% load. An imagined
loudspeaker has no priority over other programs, so this says nothing about a real one.

### A short session

`python -m m1win.side plan --short` prints it: one run of each Mumble and two of Brmble in a random order, only to see if
sound is lost. It says nothing new about the delay. The microphone is open for about 2.3 minutes and never longer than
150 s; one run can take 45 s at most. The packet check is left out, because the first session gave its answer for this PC.
Everything else is as in the long one.

### Nobody can hear it

Two numbers matter, both relative to full scale, with the listeners at 1% of their volume:

| | At the loudspeaker |
|---|---|
| The signal: noise bursts of 0.4 s every 2 s, as an average (RMS) | **-110 dBFS** |
| Its highest single sample | -96 dBFS |
| **Hard limit for every single sample**, whatever a client delivers | **-90 dBFS** |

- The limit is the last step before the device in everything that plays: in Mumble our plugin
  (`mumble_onAudioOutputAboutToPlay`, right before Mumble hands the sound to Windows), in Brmble `PlaybackOut::limit` when
  it writes into the buffer of the device, and `streams.limited` in the harness. Without a limit the plugin silences a client.
- If full scale were 105 dB in the room, which is loud, a sound that stays at the limit would be about 12 dB. A quiet
  bedroom has 20 to 30 dB. The signal itself would be 5 dB below what a person can hear at all (*inferred*).
- 1% is the lowest volume at which Mumble plays anything. Step 1 shows whether the loopback still sees the signal. If
  not, the session ends: it never plays louder.
- The real Mumble uses the limit (*measured* under Wine, listener at full volume): its highest sample was -58.1 dBFS, and
  -64.7 dBFS with a limit of -65. The 0.3 dB is one step of the 16-bit null device there.

### The microphone closes, whatever hangs

- **Two guards.** Inside, a thread ends the process when a run takes 90 s, when the session takes too long, after the PC
  slept, or 8 s after a sign of the owner. It writes and prints nothing before that. Outside, the process that
  started the session reads the same limits from shared memory, and ends the session 3 s later if it still runs. That
  one also works when Python itself hangs. It takes away what is left, and only then says what happened.
- **A stream or a client that does not stop ends the session.** `microphone.jsonl` says "closed" only after our own
  streams have ended and every client is gone. An opening without that word counts for its full time.
- **A crash writes no memory to disk.** Windows makes no report of the harness and its clients: they all get
  `SEM_NOGPFAULTERRORBOX`, and the harness checks that of each client before it runs and again when it is connected. A
  crash of a test program with it left no report or event (*measured*). Mumble also writes a dump of its own, `mumble.dmp`
  next to its settings (`os_win.cpp:85`). There the harness puts a folder with that name, so Mumble cannot. All files of a
  client are removed after its run, and the session stops if that fails.
- **The server is on this PC.** The harness refuses a docker that does not go to a local pipe.
- What stays possible: a dump that somebody makes on purpose, one of the whole PC after a blue screen, and memory that
  Windows puts in its page file.

```bash
cd plugin && cargo build --release && cd ../brmble && cargo build --release     # then fill in local.toml
uv run python -m m1win.side plan           # with --short: four runs
uv run python -m m1win.side dry-run        # our own server and Brmble on imagined devices; opens no audio device
uv run python -m m1win.side check          # silent, opens no audio device
uv run python -m m1win.side run --owner-agreed --quiet-file FILE
```

**The owner must agree first**, for that day.

## The virtual cable route

```
harness plays speech --> [feed ~~cable~~ mic] --> talker --> local server --> listener --> [sink]
                                          |                                                  |
                                          +--> recorded (left)       recorded by loopback (right)
```

- **feed and mic** are the two sides of one virtual microphone driver. **sink** is a silent playback device of a
  *different* virtual driver.
- With one cable for both sides the talker would hear the listener, because Mumble plays the same sound on both
  channels. That is why two drivers are needed.
- Both recordings carry time stamps of the Windows performance counter, so they are on one clock. The harness fits
  a line through the stamps and reads both streams out at the same moments (`timeline.py`).
- The left channel is recorded at the microphone, *after* the cable. The cable's delay is therefore not in the
  result and does not have to be subtracted.

### Options on the PC (read-only inspection, 2026-12-26)

| Route | Usable | Delay it adds to the result | What it needs |
|---|---|---|---|
| Steam Streaming Microphone as feed and mic, Steam Streaming Speakers as sink | **Recommended, not proven.** Only third parties report that this pair works as a cable, and one report says it does not. `calibrate` decides | None by design. The loopback time stamp may be off; `calibrate` measures that | The owner enables two disabled playback devices. Reversible, no new driver |
| VB-CABLE as feed and mic, Steam Streaming Speakers as sink | Fallback | Same | Administrator rights for a new driver, removable. Check the licence. One disabled device enabled |
| Voicemeeter | No | - | It carries the owner's own sound and microphone, and its routing would have to change |
| Loopback of a real device with the client's volume at 0 | No | - | It is unclear if the recording is taken before or after that volume |
| WASAPI exclusive mode | No | - | It blocks both the loopback and the second recording of the microphone |

Exclusive mode could make Mumble faster than what we measure here. The frozen reference settings do not use it.

## What the owner has to approve or do

1. **Enable two playback devices**: Settings > System > Sound > More sound settings > Playback, right-click, Show
   disabled devices. Enable "Speakers (Steam Streaming Microphone)" and "Speakers (Steam Streaming Speakers)".
   To undo it, choose Disable.
2. **Check afterwards** that the default playback and recording devices are still the same, and that Voicemeeter
   still works. Windows may make a newly enabled device the default. The harness refuses to run if one of its
   devices is a default.
3. **Agree on a time.** `--owner-agreed` states that this happened. Only the person who has that agreement adds it;
   scripts and tests never do.

During a run:

- With silent virtual devices nothing is audible. Still, assume that everything played to `sink` can be heard.
- No window appears. The clients run on a hidden desktop.
- The microphone icon in the taskbar will probably show that a program uses a microphone. It is the virtual one.
- Do not plug in, unplug or change audio devices, do not start Mumble or open a `mumble://` link, and do not run
  heavy programs. Above 50% load of the PC a run is invalid. That includes **builds and tests of other agents**: on
  2026-12-26 they kept this PC at 100%.
- Other calls and games keep working. No volume, default device or Voicemeeter setting is changed.

## Setting up

The harness needs Python 3.13 that does **not** come from the Microsoft Store. The Store version starts its real
process outside our control, so the harness refuses it.

```bash
uv venv --managed-python --python 3.13 && uv sync
cp local.example.toml local.toml        # ignored by git: it holds device ids
uv run python -m m1win.inventory        # read-only, prints ids. Do not commit the output
```

The client is unpacked, not installed:

1. Download `mumble_client-1.5.939.x64.exe` and its `.sig` from the GitHub release of mumble-voip/mumble. Compare
   the SHA-256 with the digest on the release page, and check the PGP signature and the Authenticode signature.
2. The file is a WiX bundle. Take the MSI out of it and run `msiexec /a <msi> /qn TARGETDIR=<folder>`. That only
   copies files: no service, autostart, registry entry or firewall rule.
3. It needs the Visual C++ runtime, which this PC already has.

Make the speech file with the rig: `python ../../spikes/audio-research/rig/mkinput.py input.wav 40 <speech files>`.

## Use

```bash
uv run python -m m1win.measure check                       # dry run, silent, about 6 seconds
uv run python -m m1win.measure calibrate --owner-agreed    # the route without Mumble, about 1.5 minutes
uv run python -m m1win.measure run --owner-agreed          # 20 runs of all four variants
uv run python -m m1win.measure clean                       # after a crash
```

`run` takes an **estimated** 80 minutes for 4 variants x 20 runs with 41 s of speech: 17 s per run for starting,
warm-up and analysis, plus two calibrations. It stops by itself after 1.5 times the estimate plus 5 minutes.
Always do `calibrate` and a short `run --runs 1` first.

- Exit codes: 0 done, 2 refused or broken harness, 4 time limit, 130 Ctrl+C. Also for the plugin route: 5 not stopped in
  time after a sign of the owner, 6 a stream or client did not stop, 7 ended by the guard outside.
- Results go to the folder in `local.toml`, one folder per run, in the format of the rig's `compare_runs.py`.
- `analysis.py` is the only link to the analysis code. It now calls the script of the research rig. Switch it to
  the library in `harness/` when that is merged.

## How a run goes

1. Fresh profiles and certificates, two fresh clients, a random warm-up of 3-8 s and a random start within 20 ms.
   The seed is recorded. Every round holds each variant once, in random order.
2. The clients may only have streams on `mic` and `sink`. Mumble falls back to the **default** device when it cannot
   open the given one, so the harness checks this from the start and ends the session at once if it happens.
3. Recorded per run: delay per chirp, dropouts, gain, engine periods, buffer sizes as logged by Mumble, CPU load,
   gaps and clock error of the recording, and UDP packets at the server.
4. A run is invalid only for a cause outside the client: a gap in the recording, a clock error, an interrupted
   test speech, a PC that other programs keep busy, or a server that is not ours or does not work. At most 3
   repeats per variant and 10% per session, then the session stops with exit code 2.
5. A client that fails, does not connect or sends its voice over TCP, or a run in which nothing arrives, is a result of
   that client. It counts and stays visible as a run without output. See [whose fault it is](#whose-fault-is-it).

### Calibration

| Part | What it tells |
|---|---|
| `cable` | Delay of the virtual cable, and proof that it carries sound at all. Not part of the result |
| `loopback` | Difference between the time stamps of the recording and the device's own clock. An error in the result |
| `clock` (in each part) | `timing_error_ms` should be far below 1 ms. If it is not, find out why before a session |
| `floor` | Delay of the shortest path a client could have, with the stream settings of tuned Mumble |

### The settings of the clients

The reference files in `harness/rig/settings/` are used unchanged; Windows uses the same names. The
base in `mumble.py` adds what an unattended run needs. Two points matter when comparing with other numbers:

- Echo cancellation is off, as in the Linux rig. Mumble's own default on Windows is on.
- Both clients use WASAPI shared mode. At the default output delay Mumble asks for a 60 ms buffer; at output delay
  1 it leaves the size to Windows.

### Is it really our own server?

Other test programs on this PC also run Mumble servers in docker, and docker's port forwarding has led to the wrong
container. Junk audio from another test once reached a server of this harness. So every server gets:

- its own certificate, made by the harness, so the fingerprint is known beforehand. The clients accept only that one;
- its own random password;
- a check at the start and before and after every recording: the certificate on the TCP port is ours, our UDP
  packets arrive in the counter inside our own container, and no unknown user has logged in.

If the check fails, the run is invalid. Results made with it carry `own_server_verified` and `server_verified=yes`,
so `compare_runs.py` never mixes them with others.

## Clean-up

- The clients are in a Windows job that ends with the harness, also when it is killed.
- The server container ends when the harness no longer holds its input open. A server that does not listen to that is
  ended after 5 s. It also has its own time limit.
- Only a folder with throw-away profiles can stay behind after a kill. `clean` removes it. It only touches folders
  with the mark file of this harness, in its own folder in `%TEMP%`.

`tests/` checks this with real containers and a harmless process: a hard kill, Ctrl+C and the time limit. The
tests use no audio.

## Rehearsal

`rehearsal/rehearse.py` runs the harness and the real `mumble.exe` under Wine, in a container with silent devices
only. It tests the code without touching the audio of the PC: device calls, profiles, both clients, playing,
recording and analysis. **It is not a measurement and its numbers say nothing about Windows**, because the audio
path is not real WASAPI. It does not test two things, which `tests/` covers instead: the time stamps, which Wine
gives when a block is read, and the hidden desktop, which Wine does not have.
