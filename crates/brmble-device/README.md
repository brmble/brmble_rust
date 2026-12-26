# brmble-device

Microphone and loudspeaker for the engine: one interface, a backend for each platform, and an imagined computer for
tests. Part of milestone 4 in [docs/PLAN.md](../../docs/PLAN.md).

**Status: the Windows backend has not run on a real device yet.** Everything above it is tested on the imagined
computer. Numbers below are marked *read* (documentation or source), *inferred* (follows from the design) or
*measured*.

| Platform | Backend |
|---|---|
| Windows 10 and later | `Wasapi`: shared mode, driven by events, shortest period |
| Android, iOS, Linux, macOS | Not yet. There `system()` has no devices, which is a normal state |
| Tests and CI | `fake::Fake`: virtual clock |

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

With the engine of milestone 3 that is as follows. The first line is the plan, because the capture side of the engine
is not there yet:

```rust
reader.read(|piece| capture.push(piece.samples, piece.time, |packet| send(packet)));
writer.fill(|out| playout.render(out, backend.now(), budget));
```

`fill` calls the closure once per round with everything that is missing, because `Playout` has a time budget per round.
The ring is part of `PlaybackWriter`, so `output_queue` and `Playout::fill` of the engine are not needed.

### Measuring the delay

The interface can be measured at the same points as official Mumble in `harness/windows`:

- `Captured::time` is the time stamp of the device for the first sample of a packet. It does not depend on when a
  thread woke up. `Backend::stamp()` makes it comparable with a loopback recording by another program.
- `Captured::samples` can be written. A test puts its signal there, right before the encoder, so no sound in the room
  is needed.
- `PlaybackWriter::heard_at()` says when the next written sample will be heard.

## Where the delay is

For a device with a period of 3 ms, such as the playback device of the Mumble baseline, and for one that only offers
10 ms. All *inferred* from the design unless marked.

| Part | 3 ms | 10 ms only | Tuned Mumble 1.5.939 |
|---|---|---|---|
| Microphone: a period has to be complete | its period, 7 ms for 336 frames | 10 ms | 10 ms (*read*) |
| Capture ring | 0, the thread runs at once | 0 | 0 |
| Converter, only if the device is not at 48 kHz | 0.7 ms at 44.1 and 96 kHz (*measured* on the filter alone) | same | Speex, not compared |
| Playback ring | one period: 3 ms | 10 ms | 0, it decodes in the audio thread (*read*) |
| Buffer of the device | two periods: 6 ms | one period: 10 ms | full buffer, 1056 frames = 22 ms (*measured* in PR #6) |
| Windows engine and driver | the same for both | the same | |

So playback should win about 13 ms on the first device and 2 ms on the second. That is a prediction to test, not a
result.

**The phase between the two devices.** The delay of official Mumble moved by up to 10 ms between runs with the phase
between the clocks of the two devices (*measured* in PR #6). A packet waits for the next round of the loudspeaker, so
here that is at most one short period plus one of the microphone. The test
`the_phase_between_two_devices_matters_little` checks it on the imagined computer.

**When a computer is too slow for this**, the delay grows step by step, and only there:

1. Each time that the device runs out of sound, its buffer is filled one period deeper.
2. An engine that is too late makes the ring one period deeper, up to 20 ms in total.
3. Three bad moments within 10 s make the driver open the device with twice the period, up to the default.

Each fault is counted in `Stats`. Whether the device ran out of sound does not follow from how late a thread was. It
follows from the position of the device, which stands still during silence: `Stats::starved` is the number of frames
that it fell behind. On the imagined computer that is right to within the error of the time stamps.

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
  can be such a headset too. A headset with its own USB receiver counts as USB, also if the receiver uses Bluetooth.
- On many laptops headphones and speakers are **one** device for Windows. Pulling the plug changes nothing that a
  program sees here, so the sound goes to the speakers. Mumble has the same.
- A USB headset in another port can get another id. To Windows it is a new device, so the stream waits for a choice.
- While there is no device, nobody asks the engine for sound. After an outage it has to skip what is too old.

## Clock drift

Every device has its own clock. `clock()` of both halves gives how far it is off from the clock of the computer, in
ppm with an error, from the time stamps of the last minute. `ClockRate::relative_to` gives the drift between two
devices, for echo cancellation. The device layer does not correct drift: the jitter buffer of the engine absorbs that
between sender and loudspeaker.

## Choices for Windows

**The crate `windows`, not `wasapi`.** We need `windows` anyway for the thread priority, events and the clock. The
crate `wasapi` 0.28 fixes an older version of it, logs in its audio path and copies through one more buffer (*read*). It
would save about ten calls. The price is more `unsafe` code of our own, all in `src/wasapi/`.

**Shared mode with `IAudioClient3`.** Other programs keep their sound. The period is the shortest that the device
offers. If that fails, the default way of Windows Vista and later is used. The stream takes the format of the device, so
Windows does not convert.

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
