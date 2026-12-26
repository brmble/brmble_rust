# Audio test harness

Decides whether audio is as good as official Mumble, without human listeners. The specification is [docs/research/03-automated-audio-testing.md](../docs/research/03-automated-audio-testing.md); section numbers below refer to it. This is the measuring part of milestone 0 in [docs/PLAN.md](../docs/PLAN.md). Our own engine is not tested here yet.

## Run it

Needs [uv](https://docs.astral.sh/uv/), and docker for the rig. Run everything in this folder.

```sh
uv sync --extra metrics
uv run harness fetch                  # once: 640 MB of speech, see corpus/
uv run harness selftest --offline     # no docker
uv run harness selftest               # records four fresh runs of official Mumble as well
```

| Exit code | Meaning |
|---|---|
| 0 | Every gate passed |
| 1 | A gate failed. `report.md` names it, with a command that repeats one failing case and keeps its audio |
| 2 | The harness is broken or its input is invalid. There is no verdict about the audio |

Every command writes `report.json` and a short `report.md` to a new folder under `out/`.

| Command | Purpose |
|---|---|
| `harness selftest --recordings DIR` | The self-test with recordings that exist already |
| `harness record --variant tuned default --seeds 10 --repeats 2` | Record official Mumble, in real time: about 75 s for each minute of audio |
| `harness report DIR` | Spread over repeated runs, Mumble against Mumble |
| `harness analyse FILE.wav [--reference IN.wav]` | All signal measures of one file as JSON, with the time of every event |
| `harness trial offline gap_10ms codec-40k-10ms 3` | Repeat one case of the self-test |
| `harness calibrate DIR [--write]` | New limits from calibration speakers. Writing them is an owner decision |

`HARNESS_WORKERS` or `--workers` limits the number of processes.

## How it judges

The left channel of a recording is what went into the talker's microphone, the right channel is what the listener's speaker got. Both are on one clock. Every detector compares the two, so a silence or a click that was already in the input is not an event.

| Measure | How |
|---|---|
| Delay | Chirps between the clips, a 2 s sliding correlation, and a path through 10 ms steps that finds the time and size of each jump |
| Gap | The output is 30 dB below what the input predicts. Finds 6 ms or more, where the input is within 30 dB of the speech level |
| Discontinuity | An energy step that speech cannot make: in the prediction error, or above 20.4 kHz |
| Mismatch | The waveform itself differs from the input for 20 ms: swapped, concealed or replaced audio |
| Other | Drift, clipping, gain, noise floor, energy per band, lost speech onsets, delay that stays high after a stall, missing talkers |
| ViSQOL, PLCMOS | Per clip, after both sides are brought to the same active speech level. ViSQOL runs with the lattice model and fails if that is missing. The model files are checked by SHA-256 |

Audio around the chirps is not judged for events, because Opus distorts a chirp more than speech.

A long dropout is one event, so `gap_ms` gives the total length of missing speech beside the count. A clip that is silent or cannot be recognised gets the lowest scores and is not left out.

`mismatch` is reported but does not count in `events_per_minute`: it also reacts to correct loss concealment.

### Limits

All limits are in [config/limits.json](config/limits.json). Changing one is an owner decision.

1. `calibrate` uses **calibration** speakers only. A limit is the worst score that good audio reached plus a margin that is fixed in `calibrate.py`. The gap limit is the 30 dB of the specification. The waveform match has a budget of one false event per hour instead.
2. The number of false alarms is then measured on **evaluation** speakers.
3. The self-test injects faults in audio of evaluation speakers, offline and in recordings.

A fault with a time is only "found" when the right detector reports it at that time. A fault without a time must move its own measure outside the calibrated range. A fault must be found in 95% of the trials; controls that must stay silent may alarm in 5%.

## Results

<!-- results -->

## What is not covered

The self-test lists these in every report. They need parts that do not exist yet, and are not imitated.

<!-- not covered -->

`packets_buffered_by_count` and `talker_missing` are made by mixing single-talker recordings. The rig has one talker.

## The rig

One container with the Mumble server, two official Mumble clients and PulseAudio with virtual devices. It uses no real sound device and has no network, only loopback: a client cannot contact anything outside and can reach no other server than its own. Containers are named `m0rig-*` and remove themselves.

Runs are invalid when the machine is at fault: more than 50% processor load on the host, a wake-up more than 20 ms late, a wrong version or an incomplete recording. A bad result is never a reason to drop a run. Runs wait until the machine is below 40%.

The delay measured here is indicative. PulseAudio in a container is not Windows with WASAPI.

### Where the client comes from

The plan asks for 1.5.939 on both sides. Checked on 2026-12-26:

| Source | Result |
|---|---|
| Official server image `mumblevoip/mumble-server` | Has 1.5.939. Used for the server, pinned by digest |
| Official client for Linux | No binary for 1.5.939 |
| Mumble PPA, Debian snapshots | Stop at 1.3.4 and 1.5.857 |
| Arch, Alpine, Flathub, nix | Have 1.5.939, but as third-party builds that roll forward |
| **Official source archive** | **Used.** Pinned by SHA-256 and built without patches, on the same base image as the server |

Only options that do not touch audio are switched off (overlay, updater, plugins and so on, see [rig/Dockerfile](rig/Dockerfile)). Packages come from one snapshot date of the Ubuntu archive. The rig writes the reported versions with every run and refuses others. A local build is not the binary that Windows users run; the baseline on Windows remains a separate step.

The files in `rig/settings/` define the reference clients and are frozen. A test checks their hashes.

### Hook for a network proxy

`rig/run.sh` can route either client through another program. Nothing is routed by default.

| Variable | Meaning |
|---|---|
| `PROXY_CMD` | Started in the container before the clients |
| `PROXY_READY_PORT` | Wait until this TCP port answers |
| `CLIENT_A_PORT`, `CLIENT_B_PORT` | The port on 127.0.0.1 that the talker or the listener connects to. The server is on 64738 |
| `AUDIO_START_CMD` | Run at the moment the audio starts, for example to start a loss trace |

```sh
uv run harness record --seeds 1 --repeats 1 --env CLIENT_B_PORT=5000 PROXY_READY_PORT=5000 \
  "PROXY_CMD=python3 /rig/forward.py 5000 64738 30"
```

`rig/forward.py` only adds a fixed delay. It exists to test the hook.

## Speech material

Nothing here is in the repository. `harness fetch` downloads it to `data/` and checks every file by SHA-256.

| Set | Used | Licence, read at the source |
|---|---|---|
| [VCTK 0.92](https://datashare.ed.ac.uk/handle/10283/3443), microphone 2, 48 kHz | 34 of 110 speakers, 3480 files, 406 MB. Only these are fetched from the 11 GB archive | CC BY 4.0. Veaux, Yamagishi, MacDonald, University of Edinburgh |
| [PLC Challenge 2022](https://github.com/microsoft/PLC-Challenge) blind set references | 48 clips, 233 MB archive | The repository is MIT. Its paper calls the source a public domain podcast set (LibriVox). There is no separate statement for the audio |

Speakers are split once: 10 for calibration, 24 for evaluation. No speaker is in both.

## Tests

```sh
uv run pytest -n auto
```

These use synthetic signals and need no corpus and no docker. CI runs them on every pull request. They prove that each fault reaches its detector; how often faults are found in real speech is what the self-test measures.
