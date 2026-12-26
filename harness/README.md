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

`selftest` and `report` write `report.json` and a short `report.md` to a new folder under `out/`.

| Command | Purpose |
|---|---|
| `harness selftest --recordings DIR` | The self-test with recordings that exist already |
| `harness record --variant tuned default --seeds 10 --repeats 2` | Record official Mumble, in real time: about 75 s for each minute of audio |
| `harness report DIR` | Spread over repeated runs, Mumble against Mumble |
| `harness analyse FILE.wav [--reference IN.wav]` | All signal measures of one file as JSON, with the time of every event |
| `harness trial offline gap_10ms codec-40k-10ms 3` | Repeat one case of the self-test |
| `harness calibrate DIR [--write]` | New limits from calibration speakers. Writing them is an owner decision |

`HARNESS_WORKERS` or `--workers` limits the number of processes. When several people or agents measure on one machine, set `HARNESS_PAUSE_FILE` to a path: while that file exists, the harness starts no new item and no new recording.

## How it judges

The left channel of a recording is what went into the talker's microphone, the right channel is what the listener's speaker got. Both are on one clock. Every detector compares the two, so a silence or a click that was already in the input is not an event.

| Measure | How |
|---|---|
| Delay | A 2 s sliding correlation over speech, a path through 10 ms steps that finds the time and size of each jump, and chirps between the clips as a check. Opus at 40 kb/s bends chirps, so only clear ones count |
| Gap | The output is 30 dB below what the input predicts. Finds 6 ms or more, where the input is within 30 dB of the speech level |
| Discontinuity | An energy step that speech cannot make: in the prediction error, or above 20.4 kHz |
| Mismatch | The waveform itself differs from the input for 20 ms: swapped, concealed or replaced audio |
| Other | Drift, clipping, gain, noise floor, energy per band, lost speech onsets, delay that stays high after a stall, missing talkers |
| ViSQOL, PLCMOS | Per clip, after both sides are brought to the same active speech level. ViSQOL runs with the lattice model and fails if that is missing. The model files are checked by SHA-256 |

Audio around the chirps is not judged for events, because Opus distorts a chirp more than speech.

A long dropout is one event, so `gap_ms` gives the total length of missing speech beside the count. A clip that is silent or cannot be recognised gets the lowest scores and is not left out. A run without any output keeps its place in the report, with its name.

`mismatch` is reported but does not count in `events_per_minute`: it also reacts to correct loss concealment.

### Limits

All limits are in [config/limits.json](config/limits.json). Changing one is an owner decision.

1. `calibrate` uses **calibration** speakers only. A limit is the worst score that good audio reached plus a margin that is fixed in `calibrate.py`. The gap limit is the 30 dB of the specification. The waveform match has a budget of one false event per hour instead.
2. The number of false alarms is then measured on **evaluation** speakers.
3. The self-test injects faults in audio of evaluation speakers, offline and in recordings.

A fault with a time is only "found" when the right detector reports it at that time. A fault without a time must move its own measure outside the calibrated range. A fault must be found in 95% of the trials; controls that must stay silent may alarm in 5%.

## Results

Measured on 2026-12-26 on a 16-thread Windows PC with docker, with the limits of commit `0c5fee3`, which was made before anything was measured on evaluation speakers.

**The self-test fails: 59 of 61 gates pass, exit code 1.** Both failures are open decisions for the owner. No limit was changed after the result was known.

| Failed gate | Result | Why |
|---|---|---|
| ViSQOL must drop 0.1 for clipping | It drops 0.03 | The limit comes from six clips in section 8.1. On 32 clips of calibration speakers the same fault touches at most 0.3% of the samples, and the drop is 0.04. The clipping detector itself finds every case. With the default size of the self-test, the PLCMOS gate for clipping (0.05) fails too |
| `onset_60ms` in recordings, 95% must be found | 37 of 39, 94.9% | The detector reports lost speech in both missed cases (78 and 31 ms), but places it at the soft speech before the loud part, 0.39 and 0.49 s before the mark. The self-test accepts 0.3 s |

### Faults found

Fourteen pieces of speech for each of three codec settings offline; 13 recordings of official Mumble, each used in up to three parts. Parts of one recording are not independent, so the real uncertainty is larger than these counts suggest.

| Fault | Offline | In recordings |
|---|---|---|
| One gap of 10 ms; five gaps; dropout of 2 s; output that dies | 42/42 each | 39/39, 38/38, 38/38, 39/39 |
| 10 ms skipped | **41/42** | 39/39 |
| 20 ms more delay; step of 20 ms; delay that stays after a stall | 42/42 each | 39/39, 39/39, 38/38 |
| Drift of +200 and -200 ppm | 42/42 each | 39/39 each |
| Silence in place of late callbacks | 42/42 | 39/39 |
| Bad resampler; treble lost; clipping; 6 dB too quiet; noise at -50 dBFS | 42/42 each | 39/39 each |
| First 60 ms of speech lost | 42/42 | **37/39** |
| Five swaps of two packets | 42/42 (180 of 210 swaps) | 38/38 (189 of 190) |
| Concealment that restarts, five places | 42/42 (198 of 210 places) | 38/38 (189 of 190) |
| Missing talker; packets buffered by count (both mixed) | 42/42 each | 8/8 each |
| Must stay quiet: untouched audio | 0/84 alarms | 1/47 alarms |
| Must stay quiet: delay that recovers after a stall; concealment procedure without loss | 0/42 each | 0/38 each |
| For information: one single swap | 37/42 | 39/39 |
| For information: correct concealment that is flagged | 24/42 | 11/38 |

So one single swap of two packets is **not** detected reliably, and `mismatch` cannot tell correct concealment from a fault.

### False alarms

10.4 hours of evaluation speech through Opus without loss, so every event is false.

| Detector | Events | Per hour | Upper 95% limit |
|---|---|---|---|
| Gap, discontinuity, delay jump, delay that stays, lost onset | 0 each | 0 | 0.29 |
| Mismatch | 31 | 3.0 | 4.0 |
| Clipping | 12 | 1.2 | 1.9 |

`mismatch` was calibrated for one false event per hour and gives three on new speakers.

### Mumble against Mumble

Valid runs of about one minute each. One of 21 runs was marked invalid, because another program used the PC, and was repeated.

| Variant | Runs | Delay, median per run | Delay jumps | ViSQOL | PLCMOS |
|---|---|---|---|---|---|
| `tuned` | 10 (5 texts, twice) | 56.4 to 66.5 ms, sd 4.2 | 6 | 4.09 | 3.95 |
| `default` | 3 | 116.4 to 116.5 ms, sd 0.02 | 0 | 3.93 | 4.11 |

Tuned Mumble has two states that lie 10 ms apart, between runs and within one. For the same speech in two runs the scores differ by 0.07 (sd of 45 pairs), with a mean difference of -0.003 for ViSQOL and -0.014 for PLCMOS. Ten runs are too few to freeze a delay limit; milestone 1 plans 20 or more per variant.

### Duration

| Command | Time |
|---|---|
| `harness selftest --offline` | 3.6 minutes with 8 processes |
| `harness selftest` | About 11 minutes on a calm PC. This is an estimate: 4 recordings of 85 s, then 5.2 minutes measured with 8 processes. Tried twice while others used the PC; both times it refused the recordings and ended with exit code 2 |
| The proof above: `harness selftest --recordings DIR --seeds 14` | 19 minutes with 8 processes on a busy PC |
| `harness report DIR`, 13 recordings | 1.3 minutes |
| `harness record` | about 85 s per run |

## What is not covered

The self-test lists these in every report. They need parts that do not exist yet, and are not imitated.

| Not covered | Needs |
|---|---|
| D7, speech lost when push-to-talk is pressed again | A rig that switches transmission on and off |
| D13, speech lost at the start of push-to-talk | The same. The effect alone is covered by `onset_60ms` |
| Mutations of the engine (section 8.2, item 5) | Our own engine, milestone 3 |
| Known better and worse (item 4), A against A as a gate (item 3) | Milestone 1. The report shows the spread and the number of pairs that gate needs |

Limits of what is covered:

- A gap in a passage more than 30 dB below the speech level is not reported.
- A change of delay needs about 0.1 s of speech on both sides to be placed exactly. In a pause the event gives the interval instead (`between_s`).
- A single swap of two packets can leave voiced speech almost unchanged, when the pitch period fits into the packet. So the gate uses five swaps and needs two of them; the report also gives the share per swap. The same holds for concealment that restarts (`plc_restarts`).
- With 20 ms packets at 40 kb/s few chirps stay clear. Use the delay of the speech there.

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

The files in `rig/settings/` define the reference clients and are frozen. A test checks their hashes. Each file holds only the differences from Mumble's defaults; `rig/mkcfg.py` puts them on top of what an unattended client needs.

| File | Meaning |
|---|---|
| `default.json` | Mumble's defaults |
| `tuned.json` | Output delay 1, 10 ms packets, noise suppression off, 40 kb/s. This is "tuned Mumble" |
| `tuned-ns-on.json` | The same with noise suppression at its default |
| `tuned-72k.json` | The same as `tuned.json` at 72 kb/s, where Mumble uses the low-delay mode of Opus |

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
