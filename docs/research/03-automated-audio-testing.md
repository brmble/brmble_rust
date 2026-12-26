# Automated, objective audio testing

Research date: 2026-12-26. Companion document: [02-audio-stack.md](02-audio-stack.md).

Marks: **[ran]** executed here, **[read]** read in the source, **[inferred]** reasoning, **[memory]** not re-checked, **[proposal]** a number I chose that must be calibrated on the first baseline run.

## Summary

- **It works without people.** Two unmodified official Mumble clients ran unattended in a container and gave repeatable numbers: median delay 116.5, 116.5 and 116.7 ms, ViSQOL 3.89, 3.90 and 3.89 over three runs. [ran]
- **Quality scores alone are not enough.** In my fault test, ViSQOL, PLCMOS and DNSMOS did not notice 20 ms extra delay, 200 ppm drift, or (for DNSMOS) almost any fault. Direct signal measurements caught them. Both kinds are needed.
- **"As good as Mumble" becomes a statistical A/B test**: same audio, same network trace, same analysis. We pass when the confidence interval excludes being worse by more than an agreed margin.
- Compare against **two** Mumbles: default settings and low-latency settings. Beating only the default would be too easy.

---

## 1. Perceptual metrics

### 1.1 Comparison

| Metric | Needs reference | Sample rate | Good for | Weak at | Licence | Runs on Windows |
|---|---|---|---|---|---|---|
| **ViSQOL v3** | Yes | Speech 16 kHz, audio 48 kHz | Codec, resampler, noise, general regressions | Delay; short gaps; penalises generated concealment. Its authors advise against automated regression tests in *audio* mode without retraining | Apache-2.0 | Yes, `visqol-python` 3.8.0 [ran] |
| **PLCMOS** | No | 16 kHz only | Loss and concealment. System-level rank correlation 0.95 in its paper | English modal speech only; other languages and higher rates not validated | MIT package (`speechmos`) | Yes [ran] |
| DNSMOS | No | 16 kHz, 9 s windows | Noise suppression | Dropouts: per-file correlation 0.52 on loss data | MIT package | Yes [ran] |
| AECMOS | Needs mic and far-end signals | 16 and 48 kHz models | Echo, double talk | Everything else | MIT package | Yes, same package |
| PESQ | Yes | 8 and 16 kHz | Comparison with old papers | Time warping; rank correlation 0.54 on loss data. ITU deleted P.862 in January 2024 | Reference code terms unclear | Needs a compiler |
| POLQA (P.863) | Yes | Up to fullband | Best standard for warped, fullband speech | Cost, closed | **Commercial licence** (OPTICOM and partners) | With licence |
| STOI, ESTOI | Yes, aligned | 10 kHz internally [memory] | Intelligibility in noise | Rank correlation 0.26 on loss data; breaks under time shift | MIT (`pystoi`) | Yes |
| SI-SDR | Yes, sample aligned | Any | Unit tests of linear stages | Meaningless after a codec or time stretching | Trivial | Yes |
| NISQA | No | Up to 48 kHz [memory] | Second opinion | | Code MIT, **weights non-commercial** | Yes |
| SCOREQ | Both modes | 16 kHz | Second opinion | | Code MIT, **weights non-commercial** | Yes |
| WARP-Q | Yes | 16 kHz [memory] | Time-warped speech | Little used | Not confirmed | Yes [memory] |
| Speech recognition error rate | Transcript | 16 kHz | Lost words, other languages | Recognisers hide damage and can invent text | `faster-whisper` MIT | Yes |

Sources: [ViSQOL v3 paper](https://ar5iv.labs.arxiv.org/html/2004.09584), [visqol-python](https://pypi.org/project/visqol-python/), [PLCMOS paper](https://arxiv.org/abs/2305.15127) (tables 2 and 3, section 4.4), [P.862 status](https://www.itu.int/rec/T-REC-P.862/en), [P.863](https://www.itu.int/rec/T-REC-P.863/en), [NISQA](https://github.com/gabrielmittag/NISQA), [SCOREQ](https://github.com/alessandroragano/scoreq).

### 1.2 Recommended set

| Use | Metric | Catches | Misses |
|---|---|---|---|
| **Gate** | ViSQOL speech mode | Codec, resampler, noise and processing damage | Delay, drift, single short gaps, everything above 8 kHz |
| **Gate** | PLCMOS | Bad concealment | Delay, level, content above 8 kHz |
| **Gate** | Word error rate, relative to Mumble | Lost words, swallowed starts of speech | Mild quality loss |
| **Gate** | Signal measures (section 2) | Delay, drift, gaps, clipping, level, bandwidth | "Does it sound nice" |
| Report only | ViSQOL audio mode, 48 kHz | Large fullband problems | Small ones |
| With processing on | DNSMOS and AECMOS | Noise suppression, echo | Dropouts |

NISQA and SCOREQ weights may not be used commercially, so keep them out of the pipeline unless the owner decides Brmble is strictly non-commercial.

Rules for use:

- Install ViSQOL **with** the lattice model (`visqol-python[lattice]`) and fail if it is absent. Without it, default-Mumble recordings scored about 4.74 instead of 3.89. [ran]
- Pin versions and model hashes. Never compare scores across versions.
- Score clips of 5 to 10 seconds, each aligned on its own, so delay changes between sentences do not count as damage.
- Never judge by the absolute score. Only paired differences count.

---

## 2. Signal measures

These carry the most weight, because they are exact and explain *what* is wrong.

| Measure | Method | Output |
|---|---|---|
| Mouth-to-ear delay | Record input and output on **one clock** as two channels. Cross-correlate a 40 ms chirp, 300-8000 Hz, every few seconds | Median, p5, p95, maximum |
| Delay over time | Sliding cross-correlation on the speech, 2 s window, 0.5 s step | Curve, number and size of jumps |
| Drift | Slope of that curve over a long run | ppm |
| Dropouts | 5 ms frames where the input is active and the output is 30 dB lower | Count, length, time |
| Discontinuities | Prediction error against its local median, plus energy above the source's bandwidth | Count, time |
| Inserted or skipped audio | Delay jumps, plus engine counters | Count, ms |
| Clipping | Runs of 3 or more samples at the peak | Count |
| Gain | Level difference on active frames | dB |
| Frequency response | Sweep, processing off | dB per third-octave |
| Noise floor | Level when the input is silent | dBFS |
| Several speakers | 4, 8 and 16 synchronised talkers; clipping and per-talker error | Counts |
| Start of speech | Level of the first 100 ms compared with the input | dB, ms lost |

Tone tests such as sweeps must run with noise suppression and AGC off, because those remove tones.

**Counters from our own engine**, on every run: underruns, late, lost, duplicate and reordered packets, concealed ms by type (PLC, FEC, DRED), stretched ms, jitter buffer level and target, callback time (p50, p99, maximum), allocations in the audio threads, clipped samples. Official Mumble offers no such counters, so comparisons use only the recorded audio.

---

## 3. The Mumble baseline

### 3.1 Three ways to run it

| | A. Official client in Linux container | B. Official client on Windows | C. Mumble source in a headless harness |
|---|---|---|---|
| Status | **Working** [ran] | Not tried, needs a virtual audio device | Not built |
| Codec, jitter, mixing, processing | Mumble's own code | Mumble's own code | Mumble's own code |
| Device layer | PulseAudio with null sinks | WASAPI, the real thing | None |
| Same as a real Windows call? | Sound yes, delay approximately | **Yes** | Sound nearly, delay no |
| Repeatable | Good, real time | Good, real time | Exact, faster than real time |
| Work | Small | Medium | Medium: `AudioOutputSpeech` needs `ClientUser`, Qt and one global setting. The build already has an object library, `mumble_client_object_lib` |
| Use | **Daily baseline** | **Final acceptance** | Only if exact jitter buffer comparisons are needed |

Recommendation: A now, B before release, C only on demand.

### 3.2 How the container rig works [ran]

- One Debian container with two clients, one server, PulseAudio and a virtual display (Xvfb).
- One stereo null sink is both sides of the call: **left is the talker's microphone, right is the listener's speaker**. Client A records left, client B plays into right. One recording of that sink is aligned to the sample, so delay needs no clock synchronisation.
- `tc netem` works in this machine's WSL2 kernel. It applies to each hop, so loopback traffic passes it **twice**.

What is needed to start without any dialog, from `src/mumble/main.cpp` and my runs:

| Obstacle | Solution |
|---|---|
| Audio wizard | `misc.audio_wizard_has_been_shown = true` in the settings JSON |
| Certificate wizard | Put a PKCS#12 file without password, named `MumbleAutomaticCertificateBackup.p12`, in the folder given with `--default-certificate-dir` |
| Untrusted server certificate | Give the server a certificate for `localhost` and add it to the system trust store |
| Connect | Start with `mumble://name@localhost:64738/` |
| Settings | `-c file.json`, and `-m` for more than one client |
| Update and usage checks | Off in the settings JSON |

`mumble rpc` can mute, deafen and start or stop talking. Linux also has D-Bus. `--dump-input-streams` writes the raw and processed microphone signal to files.

### 3.3 Results so far

One English speaker, about 40 s per run, ViSQOL speech mode with lattice. All on client 1.5.857, some while other work used the CPU.

| Condition | Delay median (range) ms | ViSQOL | Silent 10 ms frames |
|---|---|---|---|
| Default, run 1 | 116.5 (96-120) | 3.89 | 1 |
| Default, run 2 | 116.5 (97-133) | 3.90 | 1 |
| Default, run 3 | 116.7 (97-121) | 3.89 | 4 |
| Noise suppression off | 116.5 (107-119) | 4.19 | 0 |
| Low latency: output delay 1, 10 ms packets, NS off | 56.5 (56-67) | 4.17 | 0 |
| 10 ms and 2.5% loss per hop, seed 1 | 136.5 (136-139) | 3.80 | 5 |
| Same, seed 2 | 136.5 (136-141) | 3.74 | 2 |
| 30 ± 10 ms jitter per hop | 206.5 (197-211) | 3.90 | 1 |
| Burst loss, Gilbert-Elliott 2%/30% per hop | 136.5 (117-146) | 3.36 | 19 |

These show that the method works. They are **not** the baseline yet: that needs version 1.5.939, more speakers and more seeds. The delay includes a few unknown milliseconds from PulseAudio.

### 3.4 Fair comparison rules

1. Two references: **Mumble default** and **Mumble tuned**.
2. Same bitrate and packet size in at least one comparison, so we do not win by using more bandwidth.
3. Processing off on both sides, and separately each client's defaults.
4. Test all four pairs: Mumble→Mumble, Mumble→Brmble, Brmble→Mumble, Brmble→Brmble. FEC and DRED can only help in the last one.
5. For delay inside the container, Brmble must also play through PulseAudio there. That needs a small development-only Linux device backend (`cpal` can serve). A headless peer with a virtual device is fine for quality, but not for a delay comparison.
6. Interleave the runs (A, B, A, B), so machine load affects both equally.

---

## 4. Test layers

| Layer | What runs | When | Proves | Cannot prove |
|---|---|---|---|---|
| **L0** Units | Crypto against Mumble's vectors, framing, resampler, limiter | Every change, seconds | Parts are correct | Anything about the whole |
| **L1** Offline simulation | Real engine, virtual clock, virtual devices, packet traces | Every commit, target under 3 minutes | Sound and jitter behaviour, exactly repeatable; hours of drift in seconds | Real scheduling, WASAPI, real server |
| **L2** Real server | Headless Brmble, official Mumble and official server 1.5.939 through a trace-driven network | Before merge and nightly | Interoperability, A/B against Mumble, reconnect, TCP fallback | Windows audio path |
| **L3** Windows devices | Real client with WASAPI through a virtual cable | Nightly on a Windows PC | Real delay, underruns, thread priority under CPU load, device change | Microphones, speakers, rooms |
| **L4** Physical loopback | Audio cable from output to input on a real sound card | Before release | Drivers, converters, real clock drift | Acoustics |

### Network impairment tools

| Tool | Use |
|---|---|
| **Our own UDP proxy** (recommended) | Listens on TCP and UDP. Applies a trace by *packet number*, so packet 517 is lost in every run and for both clients. Can block UDP, change address, reorder and duplicate. It cannot read the encrypted packets and does not need to |
| `tc netem` in the container | Quick checks. A seed does not give the same losses when timing differs |
| `clumsy` on Windows | Manual checks only. Needs administrator rights and a driver |

Offline (L1) and live (L2) use the same trace files.

### L3 without buying hardware

- [VB-CABLE](https://vb-audio.com/Services/licensing.htm) is donationware, can be installed silently, and needs a paid licence for professional use. **It installs a driver, so the owner must decide.**
- This PC already lists `Voicemeeter Input (VB-Audio)` and a `Steam Streaming Microphone`. [ran] They may serve as a virtual cable. I did not touch them.
- Playback can be recorded with WASAPI loopback without any driver, in shared mode only ([Microsoft](https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording)). The microphone side does need a virtual device.
- Virtual devices have their own buffering. Measure an empty path first and subtract it.

### Mobile later

L0, L1 and nearly all of L2 carry over unchanged, because they test the portable engine and the protocol. L1 should run already with random callback sizes from 1 to 4096 and device rates of 16, 24, 44.1 and 48 kHz. L3 and L4 must be rebuilt per platform. Emulators and simulators do not say anything useful about latency, so that needs one real Android phone and one iPhone with an audio adapter in loopback. Building for iOS needs a Mac. [inferred]

---

## 5. Network profiles

| ID | Profile | Definition | Origin |
|---|---|---|---|
| N0 | Perfect | No impairment | |
| N1 | Good wired | 10 ms, jitter 1 ms, no loss | [proposal] |
| N2 | Home Wi-Fi | 20 ms, jitter 8 ms, 0.5% loss, a 60 ms spike every 10 s | [proposal] |
| N3 | Random loss | 2%, 5% and 10% | [proposal] |
| N4 | Burst loss | Gilbert-Elliott, enter 2%, leave 30% | [proposal] |
| N5 | Real loss, short bursts | Teams traces, bursts up to 120 ms | [PLC Challenge](https://github.com/microsoft/PLC-Challenge) |
| N6 | Real loss, long bursts | Same set, 120-320 ms | Same |
| N7 | Mobile jitter | Six delay and error profiles, 7500 packets each, 0 to 5.9% loss | [3GPP TS 26.114](https://www.etsi.org/deliver/etsi_ts/126100_126199/126114/16.07.00_60/ts_126114v160700p.pdf), table 8.1, attached files |
| N8 | Reorder and duplicate | 2% reordered by 1-3 packets, 1% duplicated | [proposal] |
| N9 | Delay step | 20 to 80 to 20 ms | [proposal] |
| N10 | No UDP | UDP blocked, then restored | Mumble's TCP fallback |
| N11 | Clock drift | ±50, ±100, ±200 ppm | [proposal] |
| N12 | Network change | 2 s outage, then a new source address | [proposal], also for mobile |

About the Teams traces: I downloaded the 2022 blind set, 194 MB. It holds 966 traces with 20 ms per entry. Median loss is 11% and median longest burst 110 ms. [ran] The set was deliberately balanced over loss levels, so it is **harder than normal use** and contains **no jitter**. The repository is MIT; no separate data licence is stated.

Also record our own traces: a small probe that sends numbered packets every 10 ms between real users and the Brmble server for an hour. No audio is involved. This is the best source for what our users really have.

---

## 6. Speech and sound material

| Set | Native rate | Licence | Use |
|---|---|---|---|
| [VCTK 0.92](https://datashare.ed.ac.uk/handle/10283/3443) | 48 kHz, 110 English speakers | CC BY 4.0 according to dataset catalogues; check the licence file | **Main set, fullband.** 11 GB, so pick a subset |
| PLC Challenge references | 16 kHz | Public-domain LibriVox podcasts; includes transcripts | PLCMOS, word error rate |
| [Multilingual LibriSpeech, Dutch](https://www.openslr.org/94/) | 16 kHz [memory] | CC BY 4.0 | **Dutch**, with transcripts |
| [Flemishguy 1.0](https://mozilladatacollective.com/datasets/cmiupbboq01i4mf071clmd43n) | Not confirmed | CC0 according to its listing | Dutch, one speaker |
| Common Voice Dutch | MP3 [memory] | CC0 | Variety of speakers. Already compressed, so unsuitable as a quality reference |
| [EARS](https://github.com/facebookresearch/ears_dataset) | 48 kHz, anechoic | **Non-commercial** | Avoid, or local use only |
| Generated signals | 48 kHz | Ours | Chirps, sweeps, steps, silence, noise |

- I found no open Dutch corpus that is confirmed as 48 kHz. Dutch therefore tests intelligibility, not fullband quality.
- Several talkers: mix VCTK speakers in the harness, one talker per simulated client.
- Non-speech: laughter, keyboard, music and a cough. Check only for gaps and clipping there; the speech metrics are not valid.
- Never use recordings of real Brmble conversations.

---

## 7. Statistics and acceptance

### 7.1 Method

- The unit is a **pair**: the same clip and the same trace through Mumble and through Brmble. We analyse the difference.
- **Non-inferior** means: the lower end of the 95% bootstrap interval of the mean difference is above minus the margin. **Better** means it is above zero.
- Resample by clip *and* by trace seed, because clips that share a trace are not independent.
- All gates must pass. Report each profile separately; never average them together.

**Sample size.** In my trial the paired standard deviation was 0.39-0.59. For a margin of 0.1 with 90% power that gives about **130-300 pairs per profile**. [ran] For live tests, start with 60 pairs nightly and 300 before a release. L1 has no such limit.

### 7.2 Proposed thresholds

Compared with the **better** of Mumble default and tuned, unless stated.

| Measure | Pass | Origin |
|---|---|---|
| Delay, N0-N1, container rig | Median no more than 5 ms above *tuned* Mumble and at least 40 ms below *default* | [proposal] |
| Delay, Windows device path, no network | Median ≤ 60 ms, p95 ≤ 75 ms | [proposal] |
| Delay under jitter (N2, N7) | Median no higher than Mumble, at equal or better quality | [proposal] |
| ViSQOL and PLCMOS, every profile | Non-inferior, margin **0.10** | [proposal] |
| PLCMOS, N4-N6, Brmble to Brmble | **Better** by at least 0.15 | [proposal], trial showed +0.36 to +0.43 |
| Word error rate | No more than 1 percentage point above Mumble | [proposal] |
| Concealment caused by jitter, N7 | **Below 1%** of active frames per profile | 3GPP TS 26.114, 8.2.3.2.3 |
| Jitter buffer delay, N7 | At least 90% of frames within the reference curve + 60 ms | 3GPP TS 26.114, 8.2.3.2.2 |
| Dropouts, N0-N1, one hour | **0** | [proposal] |
| Underruns on Windows, one hour, 80% CPU load | 0 at normal, at most 1 with load | [proposal] |
| Drift, ±200 ppm, one hour | Delay stays within ±10 ms, no dropouts | [proposal] |
| Clipping | 0 added samples for one talker at -3 dBFS peak | [proposal] |
| Gain, processing off | ±0.5 dB | [proposal] |
| Response, processing off, 64 kb/s | ±1 dB, 100 Hz to 12 kHz | [proposal] |
| Allocations in audio threads | 0 | [proposal] |
| Callback time | p99.9 below 50% of the period | [proposal] |

For context, [ITU-T G.114](https://www.itu.int/rec/T-REC-G.114/en) sets 400 ms one way as a planning limit; earlier versions called delays under 150 ms unproblematic for most uses. The network needs its share of that, so every client millisecond counts.

After the first complete baseline: check the spread between identical Mumble runs (A against A). The margin must be larger than that spread. Then **freeze** the numbers in a file under version control. Changing a threshold is a decision for the owner, never for the coding agent.

---

## 8. Testing the test system

A harness that finds nothing may simply be blind. Faults are therefore injected on purpose, and each must be found.

### 8.1 First trial [ran]

Six clips through Opus at 40 kb/s, then one fault. Average values; the bold ones reveal the fault.

| Fault | ViSQOL | PLCMOS | DNSMOS | Delay ms | Delay span ms | Slope ppm | Dropouts (5 ms) | Clip runs | Gain dB | Energy > 9 kHz dB |
|---|---|---|---|---|---|---|---|---|---|---|
| None | 4.23 | 4.48 | 3.16 | 6.5 | 0.0 | 0 | 0 | 0 | -0.2 | -62 |
| One 10 ms gap | 4.21 | 4.39 | 3.16 | 6.5 | 0.0 | 0 | **1.0** | 0 | -0.3 | **-57** |
| Five 10 ms gaps | 4.16 | 4.23 | 3.15 | 6.5 | 0.0 | 0 | **4.7** | 0 | -0.7 | **-49** |
| 10 ms skipped | 4.19 | 4.38 | 3.18 | **1.5** | **10.6** | -1402 | 0.2 | 0 | -0.4 | -58 |
| 20 ms extra delay | 4.23 | 4.48 | 3.16 | **26.5** | 0.0 | 0 | 0 | 0 | -0.2 | -62 |
| 20 ms jump halfway | 4.16 | 4.42 | 3.19 | 9.8 | **20.0** | 3854 | **4.8** | 0 | -1.1 | -55 |
| 200 ppm drift | 4.23 | 4.46 | 3.19 | 5.6 | 1.4 | **-203** | 0 | 0 | -0.3 | -64 |
| Bad resampler | **3.84** | **4.22** | 3.15 | 6.5 | 0.0 | 0 | 0 | 0 | -0.2 | **-34** |
| Clipping | **3.96** | **4.24** | 3.17 | 6.5 | 0.0 | 0 | 0 | **3719** | -0.3 | -51 |
| 6 dB too quiet | 4.23 | 4.37 | 3.20 | 6.5 | 0.0 | 0 | 0 | 0 | **-6.3** | -62 |
| Noise at -50 dBFS | **2.41** | **3.20** | **2.89** | 6.5 | 0.0 | 0 | 0 | 0 | -0.2 | -28 |

Lessons:

- One 10 ms gap costs only 0.02 ViSQOL points. A listener hears a click; the average hides it.
- Delay, drift and level are invisible to the quality scores.
- The gap detector needs a better version: it reported 4.7 where 5 gaps of two frames each should give up to 10, because some fell in weak passages.
- The clean delay of 6.5 ms equals the known Opus look-ahead, so the delay method is accurate.

### 8.2 Required self-test

Runs before every full session. The session is invalid if one of these is missed:

1. All faults in the table, plus: swapped packets, FEC switched off, frozen jitter buffer, one speaker missing, first 60 ms of speech lost.
2. **A against A**: two identical runs must report "no difference".
3. **Known better and worse**: 64 kb/s must beat 24 kb/s on a clean link, and deep PLC must beat plain PLC.
4. **Mutations in the engine** (margin set to 0, resampler replaced, limiter removed): at least one gate must fail per mutation.

---

## 9. The loop for an AI coding agent

One command, three sizes. [proposal]

```text
cargo xtask audio --quick      # L0 + L1, every edit
cargo xtask audio --full       # adds L2 with cached Mumble results
cargo xtask audio --release    # adds L3, 300 pairs, fresh Mumble runs
```

- Exit code 0 is a pass, 1 a failed gate, 2 a broken or invalid harness. The agent must not "fix" the engine after a 2.
- Results go to `target/audio/<run>/report.json` with a short `report.md`.
- Mumble recordings are cached by client version, settings, clip and trace.

```json
{
  "status": "fail",
  "engine_commit": "abc123",
  "self_test": "pass",
  "gates": [{
    "id": "dropouts.N2", "pass": false, "value": 3, "limit": 0,
    "mumble": 0, "first_seen_in": "L1",
    "evidence": [{
      "clip": "vctk_p226_014", "trace": "N2_s07", "at_ms": 4210,
      "wav": "clips/17_out.wav", "spectrogram": "clips/17.png",
      "events": "buffer level 0, target 20 ms, packet 421 arrived 34 ms late"
    }],
    "hint": "late packets while target stayed low: see DelayManager",
    "repro": "cargo xtask audio --clip vctk_p226_014 --trace N2_s07"
  }]
}
```

What makes this useful for an agent:

- Every failure has a time, the engine's events around it and a **single-case command** that repeats it exactly in L1.
- Failures found in L2 or L3 are replayed in L1 by recording the arrival times. If the problem disappears there, the cause is in the device or network layer.
- The agent can view the spectrogram image. It cannot listen, so all evidence is numbers, text or pictures.
- Trends are kept, so slow decline within the margin is visible too.

Protection against gaming the test: thresholds, corpus and baseline are read-only for the agent; a hidden set of clips and traces runs only before release; and improvement in one gate never compensates for failure in another.

---

## 10. What this cannot cover

| Gap | Why | Cheapest reduction without listeners |
|---|---|---|
| Real microphones | Virtual cables deliver perfect audio | Play a reference through a small speaker to the real microphone, automatically at night, and compare with the official client |
| Room echo | Depends on speakers and room | Simulate with public room responses, score with AECMOS, plus the setup above |
| Bluetooth headsets | Codec, extra delay and rate switching sit in the headset | One headset beside the speaker and microphone, before a release |
| All drivers and sound cards | Endless variety | Opt-in statistics from users: underruns, period, delay estimate, no audio |
| Taste | Metrics predict averages. ViSQOL and PLCMOS were trained mainly on English | Use several independent metrics; include Dutch word error rate |
| Annoyance of rare events | One click per ten minutes hardly moves a score | Hard limits on counts instead of averages |

What a pass does allow us to say: *under these network conditions, with this material, Brmble is measurably no worse than official Mumble within the agreed margin, and has lower delay and no dropouts.* It does not prove that every person will prefer it.

---

## 11. Reproducing the trials

The scripts are throwaway code, kept in `spikes/audio-research/` as a starting point for milestone 0.

| File, under `spikes/audio-research/` | Purpose |
|---|---|
| `rig\` (`Dockerfile`, `run.sh`, `mkcfg.py`, `mkinput.py`, `analyse.py`, `run1.sh`) | Official Mumble in a container |
| `plc\src\bin\plc.rs`, `plcbench.py`, `clean.py` | Loss strategies |
| `faults.py` | Fault injection |
| Not kept (`mob\`) | Android and iOS build check |

## Not verified

- Official Mumble on Windows with a virtual cable.
- Any test through the proposed UDP proxy, which does not exist yet.
- Word error rate and AECMOS in practice.
- The 3GPP profile files: I read their description, not the files.
- Dutch material with any metric.
