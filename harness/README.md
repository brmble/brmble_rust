# Audio test harness

Decides whether audio is as good as official Mumble, without human listeners. The specification is [docs/research/03-automated-audio-testing.md](../docs/research/03-automated-audio-testing.md); section numbers below refer to it. This is the measuring part of milestone 0 in [docs/PLAN.md](../docs/PLAN.md). Our own engine is not tested here yet.

## Run it

Needs [uv](https://docs.astral.sh/uv/), and docker for the rig. Run everything in this folder.

```sh
uv sync --extra metrics
uv run harness fetch                  # once: 800 MB of speech, see corpus/
uv run harness selftest --offline     # no docker, only the offline gates
uv run harness selftest               # records official Mumble 128 times as well

# As long as there is no verdict of the final proof (see below), these two refuse. Develop with:
uv run harness selftest --offline --split calibration
```

| Exit code | Meaning |
|---|---|
| 0 | Every gate passed |
| 1 | A gate failed. `report.md` names it, with a command that repeats one failing case and keeps its audio |
| 2 | There is no verdict: the harness is broken, its input is invalid, or nothing failed but there were not enough speakers to prove it |

`selftest` and `report` write `report.json` and a short `report.md` to a new folder under `out/`.

| Command | Purpose |
|---|---|
| `harness proof` | The final proof, once. See below |
| `harness selftest --recordings DIR` | The self-test with recordings that exist already |
| `harness selftest --split calibration` | The self-test on calibration speakers, while developing. Ten speakers are too few to pass |
| `harness record --variant tuned default --seeds 10 --repeats 2` | Record official Mumble, in real time: about 85 s for each minute of audio |
| `harness record --variant tuned default --split calibration --per-speaker 3 --parallel 8` | Three recordings of every speaker, eight side by side: the input of `calibrate` |
| `harness report DIR` | Spread over repeated runs, Mumble against Mumble |
| `harness analyse FILE.wav [--reference IN.wav]` | All signal measures of one file as JSON, with the time of every event |
| `harness trial gap_10ms codec-40k-10ms/p250/0` | Repeat one case of the self-test |
| `harness calibrate DIR [--write]` | New limits from calibration speakers. Writing them is an owner decision |
| `harness false-alarms [--write]` | Count false alarms of the present limits. Needs `harness fetch --false-alarms`, 900 MB more |

A session of recordings gives no verdict when more than 10% of its runs were spoilt by the machine, or when one needed more than three tries. `selftest`, `report` and `calibrate` then all end with exit code 2. They do the same with recordings of other settings or another image than the present ones, and, except for `report`, of a damaged network. With several sessions in one folder, each is judged on its own.

`HARNESS_WORKERS` or `--workers` limits the number of processes. When several people or agents measure on one machine, set `HARNESS_PAUSE_FILE` to a path: while that file exists, the harness starts no new item and no new recording.

## How it judges

The left channel of a recording is what went into the talker's microphone, the right channel is what the listener's speaker got. Both are on one clock. Every detector compares the two, so a silence or a click that was already in the input is not an event.

| Measure | How |
|---|---|
| Delay | A 2 s sliding correlation over speech, a path through 10 ms steps that finds the time and size of each jump, and chirps between the clips as a check. Opus at 40 kb/s bends chirps, so only clear ones count |
| Gap | The output is 30 dB below what the input predicts. Finds 6 ms or more, where the input is within 30 dB of the speech level |
| Discontinuity | An energy step that speech cannot make: in the prediction error, or above 20.4 kHz |
| Mismatch | The waveform itself differs from the input for 20 ms: swapped, concealed or replaced audio |
| Clipping | Three or more equal samples at a peak that was cut off, at full scale, 5 samples long, or with a twin of the same height within a second. Only what the input does not have counts |
| Other | Drift, gain, noise floor, energy per band, lost speech onsets, delay that stays high after a stall, missing talkers |
| ViSQOL, PLCMOS | Per clip, after both sides are brought to the same active speech level. ViSQOL runs with the lattice model and fails if that is missing. The model files are checked by SHA-256 |

Audio around the chirps is not judged for events, because Opus distorts a chirp more than speech.

A long dropout is one event, so `gap_ms` gives the total length of missing speech beside the count. A clip in which the input cannot be recognised gets the lowest scores, however good it sounds; its raw scores stay in `report.json`. A run without any output keeps its place in the report, with its name, and in the comparison of events.

Without any output, every trial in a recording is a failed measurement: a fault is not found and a control is not quiet.

Values are compared as they are and rounded only in the reports. Before anything is judged, a recording must have the SHA-256 that its `run.json` gives, at least 80% of its chirps at the declared places, and the declared speech in its input channel.

Repeated runs are compared in pairs. The intervals draw speakers, traces and runs together, because the same speakers come back in every input.

`mismatch` is reported but does not count in `events_per_minute`: it also reacts to correct loss concealment.

### Limits

All limits are in [config/limits.json](config/limits.json). Changing one is an owner decision.

1. `calibrate` uses **calibration** speakers only. A limit is the worst score that good audio reached plus a margin that is fixed in `calibrate.py`. The gap limit is the 30 dB of the specification. The waveform match has a budget of one false event per hour instead.
2. `false-alarms` then counts false alarms on 28 **other** speakers, 24 of them the evaluation speakers.
3. The self-test injects faults in audio of 64 **proof** speakers that nothing else uses, offline and in recordings.

A fault with a time is only "found" when the right detector reports it at that time. A fault without a time must move its own measure outside the calibrated range, in the right direction.

Each codec setting and each variant of Mumble is a **profile** and is judged on its own. A row passes when at least 95% right is proven with 95% confidence. Two pieces of one speaker are not independent, so the count is per speaker: with 64 speakers and 128 trials there may be two misses. Controls, which must stay quiet, have the same rule. Mixes of talkers share their speakers, so for them the share must be 95% and no interval is given. The list of gates is fixed, and one without a result fails.

A gate has **passed**, has **failed**, or there were **not enough speakers to prove** it. The last is for development on the ten calibration speakers: the report shows the share that was found, which must be 95% as well. In the final proof it does not exist, and what is not proven has failed.

ViSQOL and PLCMOS must drop for a bad resampler and for noise. For clipping they are only reported: the owner decided on 2026-12-26 that our own detector decides there.

## Results

**Nothing here is final yet.** The proof on unused speakers has not been run, and the recordings of Mumble have to be made again with the present rig. Until then:

| Part of [config/limits.json](config/limits.json) | State |
|---|---|
| `detectors`, except the two talker limits | Final for this proposal. Calibration speech through Opus, 3.1 hours. The same values as before |
| `ranges` of the three codec settings | Final for this proposal. 151 pieces of the ten calibration speakers per codec |
| `ranges` of `rig-tuned` and `rig-default` | **Not final.** Made from 7 recordings with an older rig |
| `talker_peak_db`, `talker_spread_ms` | **Not final.** Recordings also count for these |
| `false_alarms` | Final for this proposal. Counted with the detector settings above |

### Faults found, calibration speech, offline

Measured on 2026-12-26 on the speakers that the limits come from, so this says that the parts work and not how good they are. Six pieces of each of ten speakers. Ten speakers cannot prove 95%, whatever the result, so every gate about a fault is red in this mode. The clipping rule was widened afterwards, which can only add cases that it finds.

| Fault | 40 kb/s, 10 ms | 72 kb/s, 10 ms | 40 kb/s, 20 ms |
|---|---|---|---|
| Gap of 10 ms; five gaps; dropout of 2 s; output that dies | 60/60 each | 60/60 each | 60/60 each |
| 10 ms skipped; step of 20 ms; 20 ms more delay | 60/60 each | 60/60 each | 60/60 each |
| Delay that stays after a stall | 58/58 | 58/58 | 58/58 |
| Drift of +200 and -200 ppm | 60/60 each | 60/60 each | 60/60 each |
| Bad resampler; treble lost; 6 dB too quiet; noise at -50 dBFS | 60/60 each | 60/60 each | 60/60 each |
| Clipping of all speech, 2% of the samples | 60/60 | 60/60 | 60/60 |
| First 60 ms of speech lost | 59/59 | 59/59 | 59/59 |
| Five swaps of two packets | 60/60 | 60/60 | 60/60 |
| Concealment that restarts; silence in place of late callbacks | 60/60 each | 60/60 each | 60/60 each |
| Missing talker; packets buffered by count | 10/10 each | 10/10 each | 10/10 each |
| Must stay quiet: four controls | 0 alarms | 0 alarms | 0 alarms |
| For information: one single swap | 48/60 | 55/60 | 59/60 |
| For information: correct concealment that is flagged | 38/60 | 22/60 | 34/60 |

So one single swap of two packets is **not** detected reliably, and `mismatch` cannot tell correct concealment from a fault.

### False alarms

Counted on 2026-12-27 in speech of 28 speakers that no limit comes from, through Opus without loss: 10.4 hours per codec setting. The same speech goes through each codec, so the columns may not be added up.

| Detector | 40 kb/s, 10 ms | 72 kb/s, 10 ms | 40 kb/s, 20 ms | Highest 95% limit per hour |
|---|---|---|---|---|
| Clipping | 2 | 0 | 3 | 0.7 |
| Gap | 3 | 4 | 3 | 1.4 |
| Discontinuity, delay jump, delay that stays, lost onset | 0 each | 0 each | 0 each | 0.3 |
| Mismatch | 50 | 3 | 54 | 7.0 |

The clipping detector gave 1.2 per hour on such speech before it was changed. The change was made on calibration speech.

`mismatch` got a budget of one per hour on calibration speech and gives about five at 40 kb/s on other speakers. It is reported only, and does not count in the events per minute.

### Clipping

Only the detector decides about clipping. What it can see, in words of calibration speech with a ceiling on their highest peaks (measured, 530 words through each of the three codecs, nine ceilings each):

| Samples cut in the word | 3 or fewer | 4-5 | 6-10 | 11-20 | 21 or more |
|---|---|---|---|---|---|
| Found | 0% | 18% | 77% | 98% | 100% |

A ceiling 2 dB below the peak of the word is found in 100% (rounded), 1 dB in 98%, 0.5 dB in 85%. In a hiss each peak is only one or two samples wide, and there clipping can stay unseen.

The two alarms in the earlier calibration recordings of Mumble were real: Mumble amplifies the first word after a pause about four times and reaches full scale for three samples, in both variants at the same word. The input is at 24% of full scale there.

The injected clipping used to cut 0.1% of the samples of this material, against 2.1% in the first trial. It now follows the level of the speech and cuts 2%. ViSQOL then drops by 0.47 to 0.74 and PLCMOS by 0.61 to 0.69, so the earlier failure of that gate came from the injector. The owner knew this when he confirmed that only the detector decides.

### Mumble against Mumble

From 13 valid runs of about one minute each, made before `run.json` held hashes. **They have to be made again**, and `harness report` refuses the old ones.

| Variant | Runs | Delay, median per run |
|---|---|---|
| `tuned` | 10 (5 texts, twice) | 56.4 to 66.5 ms, sd 4.2 |
| `default` | 3 | 116.4 to 116.5 ms, sd 0.02 |

Tuned Mumble has two states that lie 10 ms apart, between runs and within one. Ten runs are too few to freeze a delay limit; milestone 1 plans 20 or more per variant.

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

Runs are invalid when the machine or the rig is at fault: more than 50% processor load on the host, a wake-up more than 20 ms late, a wrong version, an incomplete recording, or a server, display, PulseAudio or proxy that stopped. A bad result is never a reason to drop a run. A client that crashes or never connects is a bad result: the run is valid, the recording is silent, and `client-error.txt` says why. Only when the machine was above 50% during the start can nobody tell, and then the run is invalid. Runs wait until the machine is below 40%.

An existing recording is used again only if duration, network, proxy, image, settings and material are the same. The settings that each client really got are compared with the frozen ones.

Recordings can run side by side for the self-test (`--parallel`). Do not do that to compare delay.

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
| `PROXY_CMD` | Started in the container before the clients. It must stay in the foreground: when it ends, the run is invalid |
| `PROXY_READY_PORT` | Wait until this TCP port answers |
| `CLIENT_A_PORT`, `CLIENT_B_PORT` | The port on 127.0.0.1 that the talker or the listener connects to. The server is on 64738 |
| `AUDIO_START_CMD` | Run at the moment the audio starts, for example to start a loss trace |

```sh
uv run harness record --seeds 1 --repeats 1 --env CLIENT_B_PORT=5000 PROXY_READY_PORT=5000 \
  "PROXY_CMD=python3 /rig/forward.py 5000 64738 30"
```

Other variables are refused, so nothing can replace the frozen settings. `rig/forward.py` only adds a fixed delay. It exists to test the hook.

## Speech material

Nothing here is in the repository. `harness fetch` downloads it to `data/` and checks every file by SHA-256.

| Set | Used | Licence, read at the source |
|---|---|---|
| [VCTK 0.92](https://datashare.ed.ac.uk/handle/10283/3443), microphone 2, 48 kHz | 98 of 110 speakers, and 4 more for the false alarms. 4760 files, 557 MB, and 7925 more for the false alarms, 939 MB. Only these are fetched from the 11 GB archive | CC BY 4.0. Veaux, Yamagishi, MacDonald, University of Edinburgh |
| [PLC Challenge 2022](https://github.com/microsoft/PLC-Challenge) blind set references | 48 clips, 233 MB archive | The repository is MIT. Its paper calls the source a public domain podcast set (LibriVox). There is no separate statement for the audio |

Every speaker has one task:

| Split | Speakers | For |
|---|---|---|
| `calibration` | 10 | Limits, and all development |
| `evaluation` | 24 | Mumble against Mumble. Also part of `false_alarms` |
| `false_alarms` | 28 | Ten hours in which no sentence repeats: all speech of the evaluation speakers and of 4 more |
| `proof` | 64 | The self-test, and nothing else |

## The final proof

The proof speakers can prove something only once, so there is one command for them, without options: `uv run harness proof`. It makes the 128 recordings and gives the verdict. [config/proof.json](config/proof.json) declares what it does: the plan, the speech and the limits by hash, how the faults are placed, and what counts as a pass. That was written before anybody saw a result.

**The limits are not frozen yet**, so `limits_sha256` is empty and the command refuses.

It starts only when no limit is listed under `not_final`, speech, limits and plan are the declared ones, the false alarms were counted with the present detectors, code included, and every file of the harness is committed. Before a verdict it checks that exactly the planned recordings, speakers, trials and gates are there.

`attempts` in the same file is the log. The start is written there before the first recording, and the verdict before anything is shown. Commit the file after each of them.

| What happens | Then |
|---|---|
| Pass or fail | Final. The command refuses from then on |
| The machine spoilt too many recordings (exit code 2) | The attempt is closed with the reason, and the next one makes new recordings |
| It was stopped, or something else is broken (exit code 2) | The attempt stays open. The next call goes on with the recordings that exist |

Until there is a verdict, every other command refuses these speakers, also when a recording of them is given with another `--split`. After it they are a fixed regression set: a detector that is changed because of them needs new speakers for its proof. VCTK has 5 speakers left.

## Tests

```sh
uv run pytest -n auto
```

These use synthetic signals and need no corpus and no docker. CI runs them on every pull request. They prove that each fault reaches its detector; how often faults are found in real speech is what the self-test measures.
