# Official Mumble on Windows, unattended

Measures the delay, dropouts and level of two official Mumble 1.5.939 clients on one Windows PC, through virtual
audio devices. Nobody has to speak or listen, and nothing is audible. Part of milestone 1 in
[docs/PLAN.md](../../docs/PLAN.md).

**Status, 2026-12-26: prepared, not measured.** There are no Windows numbers yet. No audio device of the PC was
opened.

## The route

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

- Nothing is audible and no window appears. The clients run on a hidden desktop.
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

- Exit codes: 0 done, 2 refused or broken harness, 4 time limit, 130 Ctrl+C.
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
   test speech, a busy PC, voice over TCP, a server that is not ours, or a client that did not start. At most 3 repeats per variant and 10%
   per session, then the session stops with exit code 2.

### Calibration

| Part | What it tells |
|---|---|
| `cable` | Delay of the virtual cable, and proof that it carries sound at all. Not part of the result |
| `loopback` | Difference between the time stamps of the recording and the device's own clock. An error in the result |
| `clock` (in each part) | `timing_error_ms` should be far below 1 ms. If it is not, find out why before a session |
| `floor` | Delay of the shortest path a client could have, with the stream settings of tuned Mumble |

### The settings of the clients

The reference files in `spikes/audio-research/rig/settings/` are used unchanged; Windows uses the same names. The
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
- The server container ends when the harness no longer holds its input open. It also has its own time limit.
- Only a folder with throw-away profiles can stay behind after a kill. `clean` removes it.

`tests/` checks this with real containers and a harmless process: a hard kill, Ctrl+C and the time limit. The
tests use no audio.

## Rehearsal

`rehearsal/rehearse.py` runs the harness and the real `mumble.exe` under Wine, in a container with silent devices
only. It tests the code without touching the audio of the PC: device calls, profiles, both clients, playing,
recording and analysis. **It is not a measurement and its numbers say nothing about Windows**, because the audio
path is not real WASAPI. It does not test two things, which `tests/` covers instead: the time stamps, which Wine
gives when a block is read, and the hidden desktop, which Wine does not have.
