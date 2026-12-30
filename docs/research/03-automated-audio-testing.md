# Automated, objective audio testing

Research date: 2026-12-26. Companion document: [02-audio-stack.md](02-audio-stack.md).

Marks: **[ran]** executed here, **[read]** read in the source, **[inferred]** reasoning, **[memory]** not re-checked, **[proposal]** a number I chose that must be calibrated on the first baseline run.

## Summary

- **It works without people.** Two unmodified official Mumble clients ran unattended in a container and gave usable numbers. With default settings the median delay was 116.5-116.7 ms in five runs. Tuned Mumble is less stable: its median moves by 10 ms between runs: 56.5 or 66.5 ms at 40 kb/s, 52.5 or 62.5 ms at 72 kb/s. [ran] A reference is therefore a **distribution over many runs**, not one number.
- **Quality scores alone are not enough.** In my fault test, ViSQOL, PLCMOS and DNSMOS did not notice 20 ms extra delay, 200 ppm drift, or (for DNSMOS) almost any fault. Direct signal measurements caught them. Both kinds are needed.
- **"As good as Mumble" becomes a statistical A/B test**: same audio, same network trace, same analysis. We pass when the confidence interval excludes being worse by more than an agreed margin.
- The bar is Mumble **tuned for low latency** (decided by the owner). Default Mumble is measured too, as context.
- Container delay is indicative. **The binding latency comparison runs on Windows.**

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
| **Gate**, per release of the codec path | Response and band energy at 48 kHz: VCTK speech for both clients, sweeps for Brmble alone | Lost treble, which every metric above misses | Subtle fullband damage |
| Report only | ViSQOL audio mode, 48 kHz | Large fullband problems | Small ones |
| With processing on | DNSMOS and AECMOS | Noise suppression, echo | Dropouts |

NISQA and SCOREQ weights may not be used commercially, so keep them out of the pipeline unless the owner decides Brmble is strictly non-commercial.

Rules for use:

- Install ViSQOL **with** the lattice model (`visqol-python[lattice]`) and fail if it is absent. Without it, default-Mumble recordings scored about 4.74 instead of 3.89. [ran]
- Pin versions and model hashes. Never compare scores across versions.
- Score clips of 5 to 10 seconds, each aligned on its own, so delay changes between sentences do not count as damage.
- Never judge by the absolute score. Only paired differences count.
- **Bring the active speech level to the same value before PLCMOS.** Turning clean speech down by 6 dB cost 0.05 PLCMOS, and by 12 dB 0.15, on 12 clips; ViSQOL moved at most 0.04. [ran, `spikes/audio-research/level.py`] Mumble's AGC is always on, so its level differs from ours. Report the level difference separately, and test at three input levels.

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

Tone tests such as sweeps must run with noise suppression and AGC off, because those remove tones. Mumble's AGC cannot be switched off, so these tests run on Brmble alone, against fixed limits.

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

**The reference clients are defined by files**, in `harness/rig/settings/`: `default`, `tuned` (output delay 1, 10 ms packets, noise suppression off, 40 kb/s), `tuned-ns-on` and `tuned-72k`. From 64 kb/s Mumble switches to Opus low-delay mode, which removes 4 ms of look-ahead, so the high-bitrate variant is an opponent too. After the baseline these files are frozen.

**Version.** The rig installs from Debian unstable without a pin and gave 1.5.857. Milestone 0 pins it, preferably on 1.5.939, the version of the server image. The two versions have identical capture, output and WASAPI code, but conceal lost packets differently (02, section A.1), so loss results from 1.5.857 may not be used as the baseline.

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

**Official Mumble does not play the last packet of an utterance.** It decodes one packet ahead. When it has decoded the one that says "this was the last one", it drops the speaker with that packet still in its buffer (`AudioOutputSpeech.cpp`, 1.5.857 and 1.5.939). [read] With Brmble as the talker and packets of 10 ms, its sound stopped exactly 10.0 ms before the end of the last packet in 66 of 67 ends. [ran] So every talker seems to end one packet early there, and that is no fault of the talker. No measure of the rig is affected today, because both clients send all the time. It does matter for D7, D13 and every other test in which somebody stops sending.

### 3.3 Results so far

One English speaker, about 40 s per run, ViSQOL speech mode with lattice. All on client 1.5.857, some while other work used the CPU. "Tuned" is `settings/tuned.json`.

| Condition | Delay median (range) ms | ViSQOL | Silent 10 ms frames |
|---|---|---|---|
| Default, run 1 | 116.5 (96-120) | 3.89 | 1 |
| Default, run 2 | 116.5 (97-133) | 3.90 | 1 |
| Default, run 3 | 116.7 (97-121) | 3.89 | 4 |
| Noise suppression off | 116.5 (107-119) | 4.19 | 0 |
| Default, 2 more runs | 116.5, 116.5 | 3.89, 3.89 | 0, 3 |
| **Tuned**, 6 runs with 3 s warm-up | 56.5 in five, 63.0 in one | 4.17-4.19, and 4.04 | 0-1, and 6 |
| **Tuned**, warm-up 5.5 s and 7.3 s | 66.5, 66.5 | 4.19, 4.18 | 0, 0 |
| Tuned at 72 kb/s, 3 runs | 52.5, 52.5, 62.5 | 4.41-4.44 | 0-1 |
| Tuned with noise suppression on, 3 runs | 56.5 in all three | 3.90-3.94 | 1-3 |
| 10 ms and 2.5% loss per hop, seed 1 | 136.5 (136-139) | 3.80 | 5 |
| Same, seed 2 | 136.5 (136-141) | 3.74 | 2 |
| 30 ± 10 ms jitter per hop | 206.5 (197-211) | 3.90 | 1 |
| Burst loss, Gilbert-Elliott 2%/30% per hop | 136.5 (117-146) | 3.36 | 19 |

What this shows:

- **Tuned Mumble moves in 10 ms steps**, within a run and between runs. The warm-up time does not explain it: 3.51 s and 3.50 s gave 62.5 and 52.5 ms, and 5.4 s and 6.2 s gave the lower value where 5.5 s and 7.3 s had given the higher one. The cause is unknown. A 5 ms difference cannot be judged from one run.
- **The strongest opponent is tuned Mumble at 72 kb/s:** 4 ms faster in the lower state (52.5 ms) and clearly better on ViSQOL (4.41-4.44 against 4.17-4.19). It uses more bandwidth, so it is the bar for latency, and for quality only when Brmble gets the same bandwidth.
- Noise suppression costs quality on this clean recording and no delay.
- One clean tuned run was worse on everything: delay up to 101 ms, six silent frames, ViSQOL 0.14 lower. The PC was busy with other work, so its cause is unknown. A real-time rig needs a quiet machine and a rule for such runs (section 7).
- **PulseAudio's share depends on what the client asks for.** The path without Mumble measured about 7 ms when asked for 1 ms and about 20 ms when asked for 20 ms, from only 1-3 chirps. [ran, thin] Log the buffer request of both clients.

These are **not** the baseline yet: that needs the pinned version, more speakers and more runs.

### 3.4 Fair comparison rules

1. The bar is **tuned Mumble**, in the best of its frozen variants per measure. Default Mumble is reported as context.
2. **Equal total bandwidth on every quality gate**, headers and FEC included, so we do not win by using more.
3. **There is no "processing off" comparison with Mumble**: its AGC is always on (`AudioInput.cpp:752-765`). [read] It switches on dereverberation as well, but in the SpeexDSP that it builds that switch does nothing: the only code that would use it is commented out (`preprocess.c`, "unused"). [read] Against tuned Mumble, Brmble runs with its own processing off, and the speech level is made equal before scoring. Tests that need processing off, such as gain, response and sweeps, run on Brmble alone. Each client's processing is compared separately in milestone 6 (section 7.5).
4. Test all four pairs: Mumble→Mumble, Mumble→Brmble, Brmble→Mumble, Brmble→Brmble. FEC and DRED can only help in the last one.
5. For delay inside the container, Brmble must also play through PulseAudio there. That needs a small development-only Linux device backend (`cpal` can serve). A headless peer with a virtual device is fine for quality, but not for a delay comparison.
6. Interleave the runs in pairs, each pair in random order, so machine load and the phase of the device clocks affect both equally.
7. Start every run fresh, with random timing, for both clients. That samples the 10 ms steps instead of hiding them.
8. **Windows decides on latency**, but only within one session: neighbouring runs of both clients, with the same way of putting the sound in and the same measuring points (7.1). A number of Mumble from an earlier session is context, not a bar. Container delay only warns.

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
| **Our own UDP proxy** (recommended) | Listens on TCP and UDP. Applies a trace by **time since the start of the audio**, which the harness signals. Can block UDP, change its source port towards the server as a router does, reorder and duplicate. It cannot read the encrypted packets and does not need to |
| `tc netem` in the container | Quick checks. A seed does not give the same losses when timing differs |
| `clumsy` on Windows | Manual checks only. Needs administrator rights and a driver |

**Why time and not packet number:** a 10 ms client sends twice as many packets as a 20 ms client, and pings count too. By number, the same trace would hit different speech. A trace is a list of periods with loss and delay in milliseconds, plus a seed. The same bad moments then hit the same words for both clients; within a period, the exact packets still differ slightly. Offline (L1) and live (L2) use the same trace files.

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
| N1 | Good wired | 10 ms, jitter 1 ms, no loss | [proposal, frozen in milestone 1] |
| N2 | Home Wi-Fi | 20 ms, jitter 8 ms, 0.5% loss; every 10 s one slot with 60 ms on top of the 20 ms | [proposal, frozen in milestone 1] |
| N3 | Random loss | 2%, 5% and 10% of the slots | [proposal, frozen in milestone 1] |
| N4 | Burst loss | Gilbert-Elliott per slot, enter 2%, leave 30%; everything is lost in the bad state, nothing in the good state | [proposal, frozen in milestone 1] |
| N5 | Real loss, short bursts | Teams traces, bursts up to 120 ms | [PLC Challenge](https://github.com/microsoft/PLC-Challenge) |
| N6 | Real loss, long bursts | Same set, 120-320 ms | Same |
| N7 | Mobile jitter | Six delay and error profiles, 7500 packets each, 0 to 5.9% loss | [3GPP TS 26.114](https://www.etsi.org/deliver/etsi_ts/126100_126199/126114/16.07.00_60/ts_126114v160700p.pdf), table 8.1, attached files |
| N8 | Reorder and duplicate | 2% of the 20 ms slots held back by 20-80 ms, 1% duplicated | [proposal, frozen in milestone 1] |
| N9 | Delay step | 20 to 80 to 20 ms | [proposal] |
| N10 | No UDP | Blocked from the start; and blocked during a call, then restored on the same port | [proposal] |
| N11 | Clock drift | ±50, ±100, ±200 ppm | [proposal] |
| N12 | Network change | New source port during a call; and a 2 s outage followed by a new source address | [proposal], also for mobile |

The files in `traces/` are the reference for N0-N4 and N8. They follow these rules [proposal, frozen in milestone 1]:

- **Impairment follows time, not packets.** Time is cut into slots of 20 ms, counted from the start of the audio. Loss, jitter, holding back and duplication are drawn once per slot, and all packets sent in that slot share the result. A client with 10 ms packets loses two where a client with 20 ms packets loses one: the same speech.
- **N4** has an average burst of 1 / 30% = 3.3 slots, so 67 ms, whatever the packet length.
- **Jitter of x ms** is spread evenly from -x to +x around the delay.
- **The path is a queue.** A late packet holds up the ones behind it, so jitter never changes the order. After the spike in N2 the delay falls by 1 ms per ms until it is normal again, and everything that was held up arrives together.
- **N8** is the exception: a packet that is held back is overtaken. In the trace, 1 to 3 packets of 20 ms or 1 to 7 of 10 ms pass it.

N10 and N12 are function tests for the rules in 01, section 3.4, items 6 and 7: voice continues through TCP, and UDP returns after at most one reconnect. Mumble is no reference there, because it does not fall back once UDP has worked in a connection (`ServerHandler.cpp:659`). [read] How they run and how long the gaps are: [README of the testkit](../../crates/brmble-testkit/README.md#a-call-while-the-network-changes-n10-and-n12).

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
- **Non-inferior** means: the lower end of the 95% bootstrap interval of the mean difference is above minus the margin. **Better by at least x** means two things: the mean difference itself is at least x, and the lower end of its interval is above zero. For delay and counts, where lower is better, the signs are reversed.
- Resample by speaker, trace and run together. Clips that share one of these are not independent.
- Report each profile separately; never average them together.
- Gates are split. **Blocking gates** decide pass or fail; everything else is reported. Fewer blocking gates means fewer false alarms.

**Sample size.** `n = ((z_interval + z_power) × sd / margin)²`, for an engine that is exactly equal to Mumble, a margin of 0.10 and a two-sided 95% interval:

| Chance that an equal engine passes one gate | n at sd 0.39 | n at sd 0.59 |
|---|---|---|
| 90% | 160 | 366 |
| 99% | 280 | 640 |
| 99.84%, so at least 95% over the 32 gates of section 7.3 | 368 | 841 |

- All gates must pass, so power per gate matters. At 90% per gate, an equal engine would pass all 32 gates only 3% of the time if they were independent, and at most 90% if they moved together. The last row holds for any correlation.
- The sd of 0.39-0.59 comes from FEC with deep PLC and speech enhancement against plain PLC, offline, at 11-28% loss. It is a placeholder. Between seven identical tuned runs on a clean link it was 0.17 per clip. Milestone 1 measures the real value from Mumble against Mumble per profile, and n follows from that.
- These n assume independent pairs and a normally distributed mean. Shared speakers, traces and runs raise the number.
- **"Better" gates** need an engine that really is better. With n from the last row, a true gain of 0.20 passes in 99% of cases, and a true gain of exactly 0.15 in half of them.
- **Delay** is counted in runs, not pairs. If half of the runs sit 10 ms higher, as tuned Mumble does, the standard deviation is 5 ms, and the last row asks for 49 runs per client for a tolerance of 5 ms. Twenty runs are enough to measure the spread, not to decide.
- **Delay on Windows is compared in pairs of neighbouring runs, never with an earlier session.** In the first Windows series the delay between two devices moved by about 6 ms without any client: 22.2 ms before the series and 16.5 ms after it. [ran] That is more than the tolerance of 5 ms, so a stored number of Mumble cannot decide. The same series shows that neighbours share this phase: the difference between two variants stayed within 3.0-5.0 ms over 24 pairs, while each variant alone moved by about 10 ms. The Windows gate therefore needs:
  - Mumble and Brmble in the **same session**, on the same devices, as pairs of neighbouring runs in random order;
  - **equal bandwidth** for both, headers included;
  - the **same injection point and measuring points** for both. If the sound enters Mumble after its own processing, it enters Brmble after its processing too, and both parts are measured apart;
  - the **pair** as the unit: the interval is that of the median of the differences. A pair with a run without output stays visible;
  - an invalid run is repeated right away, so that it keeps its neighbour.
- **Mumble against itself** needs its own size, see section 8.2.
- All these numbers come from `spikes/audio-research/samplesize.py`.

**Reruns.** Decided before the run, equal for both clients: a run is invalid only for a cause outside the client, namely the PC load above a limit, a failed recording or a clock error in the harness. An invalid run is repeated for both clients, **at most 3 times per cell and for at most 10% of all runs in a session** [proposal]. Beyond that the session stops with exit code 2, broken harness. A bad result is never a reason to repeat. Report the number of invalid runs.

### 7.2 Proposed thresholds

Compared with **tuned** Mumble, unless stated. "Blocking" gates decide; the others report until milestone 1 shows they are stable. Section 7.3 says for which profiles and client pairs a gate blocks, section 7.4 from which milestone.

| Measure | Pass | Origin |
|---|---|---|
| **Delay on Windows, N1** (blocking) | Upper end of the 95% interval of (Brmble − tuned Mumble) for the run medians at most +5 ms; random starts, number of runs from 7.1 | Tolerance decided by the owner, 2026-12-26 |
| **Delay on Windows under jitter, N2** (blocking) | The same +5 ms, for the median **and** the 95th percentile of each run | Tolerance decided by the owner, 2026-12-26 |
| **Delay on Windows under burst loss, N4** (blocking) | The same rule with at most +15 ms. The extra 10 ms is one packet that FEC has to wait for (02, section B.2); it is only allowed if the PLCMOS gain on N4 is reached | Tolerance decided by the owner, 2026-12-26 |
| Delay on Windows without network, absolute | Median ≤ 60 ms, p95 ≤ 75 ms | [proposal], provisional until tuned Mumble is measured on Windows. The first measurement gave 80.6-84.9 ms, after a correction of 10.0 ms: 70.6-74.9 ms was reported first (02, section D.5). So tuned Mumble is 21-25 ms above this median, not 11-15 ms. The delay counts from the first recorded sample. A number that counts from the uncorrected stamp of Windows looks 10 ms too good, and must not be held against this limit. The limit stays as it is until the owner freezes the thresholds |
| Delay in the container rig | Report the same interval | Indicative only |
| Delay under N3, N5, N6 and N7 | Report the same interval | Indicative only |
| **ViSQOL and PLCMOS**, cells of 7.3 (blocking) | Non-inferior, margin **0.10** | [proposal] |
| PLCMOS, N4-N6, Brmble to Brmble (blocking) | **Better by at least 0.15** as defined in 7.1: the mean difference, not the lower end of the interval, must reach 0.15. A mean of 0.18 with interval [0.04, 0.32] passes | [proposal]. The trial showed +0.24 to +0.28 for FEC with deep PLC, with 20 ms packets and no jitter (02, section A.5) |
| Word error rate, N1 and N4 | No more than 1 percentage point above Mumble. Reported | [proposal] |
| **Events per minute**: gaps, discontinuities and delay jumps together, cells of 7.3 (blocking) | Upper end of the 95% interval of (Brmble − Mumble) at most 0.5 per minute, or 10% of Mumble's rate if that is more. The three kinds are also reported apart | [proposal] |
| Dropouts, one hour on N0 and one on N1 (blocking) | Our own counters for underruns and concealed audio are **0**, and the detector reports no more than its frozen allowance (below) | [proposal] |
| Concealment caused by jitter, N7 | **Below 1%** of active frames per profile | 3GPP TS 26.114, 8.2.3.2.3 |
| Jitter buffer delay, N7 | At least 90% of frames within the reference curve + 60 ms | 3GPP TS 26.114, 8.2.3.2.2 |
| Recovery after a 200 ms stall, and after the delay step of N9 (blocking) | Delay back within 10 ms of normal in 5 s | [proposal] |
| Underruns on Windows, one hour, 80% CPU load (blocking) | 0 at normal, at most 1 with load | [proposal] |
| Drift, N11 up to ±200 ppm, one hour (blocking) | Delay stays within ±10 ms, no dropouts | [proposal] |
| Clipping (blocking) | 0 clipped samples added, for one talker at -3 dBFS peak and, once the limiter exists, for 8 such talkers at once. Only our own detector decides. ViSQOL and PLCMOS do not have to drop for clipping, and are reported as information (owner decision, 2026-12-26, confirmed after the injector was corrected: it had cut 0.1% of the samples, against 2.1% in the first trial, and at the right strength ViSQOL does drop, by at least 0.47 behind the codecs and 0.34 in recordings of Mumble) | [proposal] |
| Gain, processing off, Brmble alone (blocking) | ±0.5 dB | [proposal] |
| **Level over all texts** (blocking) | At most 1 dB softer or louder than what should come out, with the whole 95% interval. When Mumble talks that is Mumble to Mumble with the same speech, when Brmble talks the microphone through Opus alone. The five texts that differ most are shown (section 8.4, G) | Decided by the owner, 2026-12-28, when it was known that Brmble passes it |
| Response at 48 kHz, processing off, 64 kb/s, Brmble alone (blocking) | ±1 dB, 100 Hz to 12 kHz | [proposal] |
| Allocations in audio threads (blocking) | 0 | [proposal] |
| Render callback and playout round, 10 talkers losing the same packet (blocking) | p99.9 below 50% of the period | [proposal] |

Average scores hide rare faults: one 10 ms gap per clip costs only 0.02 ViSQOL and 0.09 PLCMOS (section 8.1) and would pass. That is why events are counted and block on their own.

**Allowance for the dropout detector.** Recordings of Mumble may contain real dropouts, so they cannot show how often the detector is wrong. Calibrate on audio that is good by construction: at least 10 hours of the test material, encoded and decoded offline without loss. Every detection there is false. Take the upper 95% limit of that rate; the allowance is the smallest count that a one-hour run exceeds with a chance of at most 1%. Example: no false alarm in 10 hours gives at most 0.30 per hour and an allowance of 2. The allowance is frozen with the other thresholds. It never excuses a real fault, because the engine's own counters must be zero as well.

For context, [ITU-T G.114](https://www.itu.int/rec/T-REC-G.114/en) sets 400 ms one way as a planning limit; earlier versions called delays under 150 ms unproblematic for most uses. The network needs its share of that, so every client millisecond counts.

After the first complete baseline: check the spread between identical Mumble runs (A against A). The margin must be larger than the uncertainty that this spread leaves in the mean. Then **freeze** the numbers in a file under version control. Changing a threshold is a decision for the owner, never for the coding agent.

### 7.3 Which cells block

All cells are a [proposal], frozen with the thresholds. "M" is official Mumble, "B" is Brmble, and the first letter is the sender. The reference is always M→M on the same profile at the same total bandwidth: M→B tests our receiver, B→M our sender.

| Profile | ViSQOL | PLCMOS | Events per minute | Delay on Windows, B→B |
|---|---|---|---|---|
| N1 good wired | B→B, M→B, B→M | - | B→B, M→B, B→M | Median |
| N2 home Wi-Fi | B→B, M→B | B→B, M→B | B→B, M→B | Median, p95 |
| N3 random loss, 5% only | Report | B→B, M→B | B→B, M→B | Report |
| N4 burst loss | Report | **B→B better by 0.15**; M→B, B→M | B→B, M→B, B→M | Median, p95 (+15 ms) |
| N5 real, short bursts | Report | **B→B better by 0.15**; M→B | B→B, M→B | Report |
| N6 real, long bursts | Report | **B→B better by 0.15**; M→B | B→B, M→B | Report |

- That makes **32 non-inferiority gates** (5 ViSQOL, 8 PLCMOS, 14 events, 5 delay) and 3 "better" gates.
- ViSQOL only reports under loss, because it penalises generated concealment.
- The other blocking rows of 7.2 have absolute limits and need no comparison with Mumble; they use N0, N1, N9 and N11. N10 and N12 are function tests. N3 at 2% and 10%, N7 and N8 report.
- A failed cell is a failed session. A gain in one cell never makes up for a loss in another.

### 7.4 Which gates apply when

A milestone is judged only on what it has built. From then on its gates stay active.

| Milestone | Gates that must pass | Engine mutations that must be caught |
|---|---|---|
| 0 | Self-test items 1 and 2 (section 8.2) | None, there is no engine yet |
| 1 | Self-test item 3, Mumble against Mumble | None |
| 2 | Units, and the connection checklist including N10 and N12 | None |
| 3 | Drift, recovery, dropout counters, gain, response, clipping for one talker, allocations and time budget in the simulator. The cells of 7.3 with the headless client, except delay; N4-N6 only as non-inferior | Buffer margin 0, concealment off, drift correction off, resampler replaced |
| 4 | Delay on N1 and N2; dropouts and underruns in one hour on the Windows device path | The same |
| 5 | The three "better" cells; delay on N4; clipping with 8 talkers at once | Also FEC off (seen on N4) and limiter removed (seen with 8 loud talkers) |
| 6 | Section 7.5, without the rows for echo and double talk | Also noise suppression off. Echo cancellation off only counts once there is one |
| 7 | Everything, on Windows, at full sample size | All |

### 7.5 Noise, echo and level (milestone 6)

**The rows for echo and double talk are not asked in phase 1** (2026-12-29): it has no echo cancellation, because [ours did not pass](../../crates/brmble-testkit/README.md#the-verdict-not-passed). In that point phase 1 is behind official Mumble for users with loudspeakers.

All numbers are a [proposal]. Both clients run with their processing on; Mumble with its defaults, including echo cancellation, which needs its own settings file because the rig switches it off now. The harness mixes the signals into the virtual microphone. For echo it feeds each client's own output back through a room response.

| Condition | Material | Blocking measure, against Mumble |
|---|---|---|
| Clean speech | The normal speech set | ViSQOL non-inferior, margin 0.10 |
| Noise | Speech with fan, keyboard and babble noise at 5 and 15 dB | DNSMOS overall **and** speech quality non-inferior, margin 0.10 each; word error rate at most 1 percentage point higher |
| Echo, only the far end talks. **Not asked in phase 1** | Three room responses, delay 20, 80 and 200 ms | AECMOS echo score non-inferior, margin 0.10 |
| Double talk. **Not asked in phase 1** | The same rooms, both ends talk | AECMOS echo score **and** degradation score non-inferior, margin 0.10 each |
| Level | Speech at -40, -26 and -12 dBFS | Spread of the output level over the three inputs at most 1 dB more than Mumble; 0 clipped samples; noise in pauses at most 1 dB louder |

**"0 clipped samples" in the row "Level" means added ones**, as in section 7.2 (explanation of 2026-12-28; the limit is the same). The peaks of the calibration voices are 15 to 21 dB above their level [measured]. At -12 dBFS the input is clipped before a client gets it, so no client could pass another reading.

**Decision:** milestone 6 is done when every row that phase 1 asks for passes. Better noise suppression does not make up for more echo or damaged speech. Sample sizes follow section 7.1, with the spread measured from Mumble against Mumble under the same conditions and the number of gates in this table. AECMOS and DNSMOS have not been tried on the rig, so their spread is unknown, and the margins may change before they are frozen.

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
- **This was offline**, with an exact reference. In the live rig tuned Mumble itself shows 10 ms steps, and four of eight clean runs contained one frame counted as a dropout and one contained six. A 20 ms delay and a single gap must be shown to stand out there too.

### 8.2 Required self-test

Items 1, 2, 4 and 5 run before every full session, as far as the parts exist (section 7.4). The session is invalid if one of these fails:

1. **Every fault is found**, offline and injected into rig recordings:
   - all faults in the table above;
   - swapped packets, one speaker missing, first 60 ms of speech lost;
   - from the defects in document 01: delay that stays high after a stall (D2), odd callback sizes that insert silence (D5), concealment that is not continuous (D6), speech lost when push-to-talk is pressed again (D7) or at its start (D13), a mix of 10, 20, 40 and 60 ms senders (D15), clock drift (D11).
   D7 and D13 need a rig that switches transmission on and off. That does not exist yet.
2. **False alarms are known**, measured on audio that is good by construction (section 7.2). Counts on clean Mumble recordings are reported beside it, because those may contain real faults.
3. **A against A**: two sets of identical Mumble runs must pass the *non-inferiority* gates in both directions. Do not test for "no difference": by design that fails one time in twenty per measure. With one client pair there are 18 gates (7 quality, 6 events, 5 delay). To let a sound harness pass all of them in both directions at least 95% of the time, the quality gates need **373 pairs at sd 0.39 and 854 at sd 0.59**, slightly more than a release run; same assumptions as in 7.1. This is done when the baseline is made and after every change to the harness, the reference or a metric, not before every session.
4. **Known better and worse**: 64 kb/s must beat 24 kb/s on a clean link, and FEC must beat plain PLC under burst loss.
5. **Mutations in the engine**: at least one gate must fail per mutation. A mutation counts only from the milestone that builds the part, with a signal that uses it (section 7.4).

### 8.3 Smallest useful first version

Milestone 0 builds only this:

- an analysis library: chirp and sliding delay, gaps, discontinuities, delay jumps, clipping, gain, band energy, and level-corrected ViSQOL and PLCMOS;
- a fault injector for offline files and rig recordings;
- the container rig, pinned, with the frozen settings files;
- the UDP proxy with time-based traces for N0, N3, N4 and a jitter profile;
- a report over repeated runs, Mumble against Mumble.

**Later:** the engine simulator (milestone 3), Windows devices (milestone 1 for Mumble, 4 for Brmble), N10 and N12 (blocking UDP and changing the port are added to the proxy in milestone 2), N7, 16 talkers, DNSMOS and AECMOS (milestone 6), Dutch, the hidden test set, and L4.

---

### 8.4 Questions before the proof, and the answers

**The owner followed the advice in all four, on 2026-12-27.** Later that day he froze the limits, see below. The proof has not started.

| Question | Answer | Where it is |
|---|---|---|
| A | 2: only report ViSQOL for this one case | `REPORTED_ONLY` in `selftest.py` |
| B | 4: the middle way | `gain_low_rig_db` and `treble_rig_db` in `calibrate.py`, for recordings only |
| C | 4: leave out exactly the disturbed stretch | `other_mode` in `detect.py` |
| D | 3: freeze the limit as it is, and compare Brmble with Opus alone | `bare.py` |

No other limit moves. For A, B and C he saw a summary, without the numbers. The words of the answers are in [the plan](../PLAN.md#decided-by-the-owner). One question about the proof came up later and is still open: [how much speech](#how-much-speech-for-the-proof-open).

What follows under A to D is the text as it was before the answers. Everything there is measured on calibration speech, unless it says "inferred" (worked out from measured numbers) or "judged" (an opinion). The advice is that of the agent that built the harness.

#### A. ViSQOL for a bad resampler, with default Mumble

The self-test demands that ViSQOL drops by 0.1 when a bad resampler is injected. In 30 recordings of default Mumble it drops by 0.075, with a standard error of 0.034 over ten speakers. PLCMOS drops by 0.35, where 0.05 is demanded. Our own detector finds the fault in 60 of 60 pieces, 28 dB or more past its limit. It only looks above 20.4 kHz, so a resampler that goes wrong only below that would escape it (inferred).

| Choice | Effect |
|---|---|
| 1. Keep the demand | The proof probably fails here: the chance to pass is about 1 in 4 (inferred from the mean, its standard error and 64 new speakers) |
| **2. Only report ViSQOL for this one case (advice)** | One of 171 gates less. Our detector and PLCMOS keep deciding |
| 3. Only report it in all five profiles, as for clipping | Five gates less. Not needed: the other four drop by 0.19 to 0.38 |

#### B. Wider ranges for healthy Mumble

The old ranges came from 7 recordings with an older rig, the new ones from 60 with the present rig, with the same margins. The old ones call 1 of 60 good pieces of tuned Mumble bad, and 5 of 60 of default Mumble. The new ones call none bad.

**The middle way** is the new ranges with less room where people would hear the difference most (judged: level and treble). The margin is 0.5 dB instead of 1 dB for "too quiet", and 0.5 dB instead of 2 dB for treble that is too weak.

What is found of a fault, in 60 pieces (inferred: the known effect of the fault, added to the measured clean value). The strengths are a selection. For both variants there is a row for every kind of fault of which the new ranges find less:

| Fault | Tuned: old, new, middle way | Default: old, new, middle way |
|---|---|---|
| 3 dB too quiet | 41, 16, 30 | 54, 16, 26 |
| 4 dB too quiet | 57, 36, 48 | 59, 33, 42 |
| 5 dB too quiet | 60, 57, 58 | 60, 52, 58 |
| **6 dB too quiet, as in the self-test** | 60, 59, 60 | 60, 59, 59 |
| 3 dB too loud | 27, 21, 21 | 27, 18, 18 |
| 4 dB too loud | 47, 41, 41 | 44, 34, 34 |
| 5 dB too loud | 57, 55, 55 | 57, 53, 53 |
| 6 dB too loud | 60, 59, 59 | 60, 59, 59 |
| Treble 4 dB weaker | 15, 11, 30 | 11, 14, 26 |
| Treble 6 dB weaker | 43, 39, 47 | 30, 33, 46 |
| Treble 8 dB weaker | 57, 52, 60 | 47, 47, 59 |
| Noise in pauses at -72 dBFS | 0, 0, 0 | 60, 0, 0 |
| Noise in pauses at -67 dBFS | 60, 0, 0 | 60, 60, 60 |
| Clock drift of 24 ppm | 52, 0, 0 | 56, 40, 40 |
| 3 clipped peaks per minute | 0, 60, 60 | 3, 1, 1 |
| 7 clipped peaks per minute | 60, 60, 60 | 60, 4, 4 |
| Energy above 20.4 kHz at -77 dB | 22, 3, 3 | 60, 0, 0 |

With all three sets every piece is found from: 7 dB too quiet or too loud, treble 10 dB weaker, noise at -65 dBFS, drift of 35 ppm, 10 clipped peaks per minute, and energy at -73 dB. The bad resampler of the self-test is at -45 dB or higher.

The limits themselves. "Smallest" widens only what a good piece breaks, and no further than needed for all 60:

| Limit | Old | Smallest | Middle way | New |
|---|---|---|---|---|
| Tuned, lowest and highest gain (dB) | 2.5 and 8.0 | **2.3** and 8.0 | 1.8 and 8.4 | 1.3 and 8.4 |
| Default, lowest and highest gain (dB) | 3.0 and 7.9 | **1.9** and 7.9 | 1.4 and 8.4 | 0.9 and 8.4 |
| Weakest treble, tuned and default (dB) | -4.7 and -6.3 | -4.7 and -6.3 | -3.6 and -4.7 | -5.1 and -6.2 |
| Default, noise in pauses (dBFS) | -75.5 | **-73.5** | -67.6 | -67.6 |
| Default, clipped peaks per minute | 6.6 | **7.5** | 9.4 | 9.4 |
| 4 dB too quiet still found, tuned and default | 57 and 59 | 57 and 52 | 48 and 42 | 36 and 33 |
| Good pieces of an unknown speaker called bad, tuned and default | 1 and 5 | 1 and 3 | 0 and 1 | 0 and 1 |
| Chance that healthy Mumble passes the proof, tuned and default (inferred) | 0.5 and 0.02 | 0.5 and 0.1 | 0.9 and 0.5 | 0.9 and 0.5 |

An "unknown speaker" is one that was left out when the limits were made. For the chance: at most 2 of the 128 pieces of the proof may be called bad. It is rough. It treats pieces as independent, and it is on the low side for the last three columns, because there each limit came from nine speakers instead of ten. The one piece of default Mumble that remains is clipped by Mumble itself, at 7.4 peaks per minute.

**The same margin of 0.5 dB for "too loud"** would find 4 dB too loud in 50 and 44 pieces. But one more good piece of an unknown speaker is then called bad in both variants (1 and 2), and the chances drop to about 0.5 and 0.3. So it is not in the middle way.

| Choice | Effect |
|---|---|
| 1. The new ranges | One procedure for all limits, no exceptions |
| 2. The old ranges | Default Mumble very probably fails the proof: the chance to pass is about 0.02 (inferred) |
| 3. The smallest widening | Finds the most, except weak treble. The chance that default Mumble passes is about 0.1 (inferred) |
| **4. The middle way (advice)** | Good recordings do as well as with the new ranges. At 4 dB too quiet it brings back about half (tuned) or a third (default) of what those lose, and it finds weak treble better than the old ranges did. "Too loud" stays as with the new ranges |

#### C. False alarms of `mismatch` that our own chirp causes

`mismatch` finds swapped and replaced audio. The self-test also has a gate on its false alarms. At 40 kb/s Opus takes our test chirp for music, and codes a stretch of the speech behind it in another mode. There `mismatch` raises false alarms. They come per piece, but the limit was counted per hour, on pieces of 62 s, and the proof uses pieces of 14 s.

| 128 pieces as in the proof | 40 kb/s, 10 ms | 72 kb/s, 10 ms | 40 kb/s, 20 ms |
|---|---|---|---|
| Allowed now | 8 | 3 | 9 |
| Expected, from 14, 0 and 14 alarms in 151 calibration pieces (inferred) | 11.9 | 0 | 11.9 |
| Expected, from the count on 28 other speakers (inferred) | 8.7 | 0.3 | 10.5 |

So the proof fails on each of the two settings at 40 kb/s with a chance of about one half or more (inferred). It can be done only once. More silence behind the chirp does not help: 1, 2 and 3 s were tried.

**Trial: leave out exactly the disturbed stretch.** It follows from the input alone: the packets that get another mode with the chirps than without them, and 20 ms before and 40 ms after. This leaves 0 of 14, 0 of 0 and 0 of 14 false alarms, and 5.6%, 0% and 5.8% of the speech is no longer judged by `mismatch`. All other detectors keep judging it. The faults in the 60 pieces of the self-test, now > with the stretch left out:

| Profile | Speech not judged by `mismatch` | Five swaps | One single swap (information) | Concealment that restarts | Swaps that fell in the stretch |
|---|---|---|---|---|---|
| 40 kb/s, 10 ms | 5.5% | 60/60 > 60/60 | 50/60 > 45/60 | 60/60 > 60/60 | 15/17 > 0/17 |
| 72 kb/s, 10 ms | 0.0% | 60/60 > 60/60 | 55/60 > 55/60 | 60/60 > 60/60 | 0/0 > 0/0 |
| 40 kb/s, 20 ms | 5.5% | 60/60 > 60/60 | 59/60 > 54/60 | 60/60 > 60/60 | 21/21 > 0/21 |
| Mumble tuned | 5.9% | 60/60 > 60/60 | 59/60 > 59/60 | 60/60 > 60/60 | 30/30 > 30/30 |
| Mumble default | 5.1% | 60/60 > 60/60 | 59/60 > 59/60 | 59/59 > 59/59 | 18/18 > 18/18 |

So every fault that must be found is still found in every piece where it had a place. What it costs: behind the codecs a swap inside the stretch is no longer seen at all. In recordings of Mumble this choice changes almost nothing (18 mismatches become 17), and no gate depends on it there. The packets themselves are not known there, so the stretch was worked out with our own encoder.

| Choice | Effect |
|---|---|
| 1. Keep it | The proof may fail through our own test signal |
| 2. No gate on these false alarms | Three gates less, and nobody notices when `mismatch` gets noisier |
| 3. Count per piece of 14 s | With the ten calibration speakers 40 alarms would be allowed instead of 8 or 9, about 20 with 28 speakers (inferred). The gate hardly protects then (judged) |
| **4. Leave out the disturbed stretch (advice)** | The number allowed does not go up. `mismatch` misses what happens only in that stretch. To build: about 30 lines and tests, then count the false alarms again |

#### D. `mismatch` was never set for the way Brmble sends

Added on 2026-12-27, after the first recordings of Brmble in the place of Mumble. Nothing was changed for it.

**What happens.** In 40 recordings of Brmble to Brmble at 40 kb/s `mismatch` went off 6 times, at 4 texts. Nothing was wrong with the sound: at all six moments the recording is the same as Opus alone, with a difference of 46 to 134 dB below the sound, once the packets start at the same place in the text. Opus rounds differently when they start elsewhere: at another place that was tried, no alarm was left. In the same 30 texts Opus alone also raised 3 alarms in the mode of Mumble, and 1 in that of Brmble.

**The comparison is built now, and it confirms this** (*measured* on the same 40 recordings, 82,464 packets with sound). All 6 mismatches are at places where the recording is what Opus alone gives. Of all packets 99.1% are, most of them to the last bit or two. The other 0.9% differ by up to -7 dB against their own sound. Ten texts were recorded twice, and 145 of the 190 differences in the second recording are at the same place in the first. So most of them do not come from the call; another build of the same Opus may do it (*inferred*). A lost or changed packet differs by more than -10 dB, and only 3 packets did. One thing had to be found first: with packets of 10 ms it matters for Opus whether a sound begins in an even or an odd packet.

**Why.** The limits come from three settings of Opus, each as Mumble makes them. At 40 kb/s Mumble uses the mode `AUDIO`, and Brmble always uses `LOWDELAY`. That combination was never among them. The cause of question C cannot play a part here: this mode has no other one to switch to.

The limit was meant to give about 1 false alarm per hour.

| Opus alone, 151 calibration pieces, packets of 10 ms | Alarms | Per hour of speech |
|---|---|---|
| 40 kb/s, as tuned Mumble (the control: the 14 of question C) | 14 | 23.2 |
| **40 kb/s, as Brmble** | 3 | 5.0 |
| 72 kb/s, as both | 0 | 0.0 |

**What it means for a frozen limit.** Today `mismatch` decides nothing about a client: it is counted apart, and not among the events per minute. So freezing it as it is lets nobody pass or fail. But its number stands in the report, and is easily read as damage. A gate on it later would blame Brmble for what Opus does.

| Choice | Effect |
|---|---|
| 1. Freeze it as it is | Every mismatch of Brmble has to be looked into by hand, as was done here |
| 2. Set the limit with the setting of Brmble too | Fewer false alarms perhaps, but the limit can only become looser, for Mumble as well. Then it finds fewer real swaps |
| **3. Freeze it as it is, and compare Brmble with Opus alone (advice)** | We know exactly how Brmble sets Opus, so in a good network a recording must be the same as Opus alone. If it is, the mismatch is marked as one of Opus. If it is not, something is wrong in Brmble, however small. This is much sharper than any limit, and it changes no limit. It does not work with lost packets, nor when Brmble works on the voice from milestone 6 on. To build: about 60 lines and tests (estimate) |

#### Small changes of the delay

Added on 2026-12-27. A Brmble that changes its speed by 0.4% moves its delay by less than 1 ms, and `mismatch` called the speech behind that another waveform: 24 times in one recording. That is a false alarm of the detector and not a fault that anybody hears. The harness now counts in two ways, with and without following such changes, and counts apart the moves that a cut and a change of speed explain equally well. No limit moved at first. The two of `mismatch` did later that day, see [below](#the-limits-are-frozen). The [README of the harness](../../harness/README.md) has what each way finds and misses.

#### The ranges after the new calibration

The rig keeps the blocks of the virtual devices at 0.5 ms now, so Mumble was recorded again: 30 recordings of each variant, 60 pieces. The ranges of recordings come from those, with the middle way of question B (*measured*, 2026-12-27).

| Limit | Tuned: before, now | Default: before, now |
|---|---|---|
| Lowest gain (dB) | 1.3, **1.9** | 0.9, **1.6** |
| Highest gain (dB) | 8.4, 8.5 | 8.4, 8.5 |
| Weakest treble (dB) | -5.1, **-3.7** | -6.2, **-4.9** |
| Noise in pauses (dBFS) | -65.2, -64.3 | -67.6, -67.1 |
| Energy above 20.4 kHz (dB) | -76.1, -75.2 | -73.5, -77.6 |
| Clock drift (ppm) | 26.6, 23.3 | 23.0, 22.6 |
| Clipped peaks per minute | 2.0, 2.0 | 9.4, 6.0 |
| Highest delay (ms), see question E | 71.4, 72.4 | 131.4, **111.9** |

"Before" is the file as it was, without the middle way. Five numbers became looser, by 0.1 dB to 0.9 dB: both highest gains, both noise floors, and tuned Mumble above 20.4 kHz. The rule that makes them did not change, except for one thing: a piece with a click does not set the band above 20.4 kHz any more, because a click is loud there too and has its own detector. With it, one click would have made that limit -71.6 for tuned Mumble.

#### E. Delay limits and the talkers of one mix

**The owner agreed to all three on 2026-12-27:**

| Limit | Before | Now | Rule | Recordings behind it (median delays) |
|---|---|---|---|---|
| Highest delay, tuned Mumble | 71.4 ms | **72.4 ms** | Lowest half recording + 15 ms | Before: 30, from 56.4 to 66.5 ms. Now: 30, from 57.5 to 67.0 ms |
| Highest delay, default Mumble | 131.4 ms | **111.9 ms** | Lowest half recording + 15 ms | Before: 30, all 116.4 to 116.5 ms. Now: 30, from 97.0 to 106.0 ms |
| Difference between the talkers of one mix | 10.1 ms | **10.1 ms**, and the known delay of each recording is taken off before the mix | Largest difference + 10 ms | Before: 0.06 ms. Now, without taking anything off: 9.6 ms with tuned and 17.0 ms with default Mumble, which would have made it 27.0 ms |

**Where the numbers come from** (*measured* again on 2026-12-27, with the function that also judges): the lowest delay in half a recording is 57.438 ms with tuned Mumble and 96.938 ms with default Mumble. The self-test judges halves, so the limits come from halves. The lowest whole recordings have 57.469 and 96.969 ms, and would give 72.5 and 112.0 ms.

The limit for tuned Mumble is 1 ms looser. The one for default Mumble is 19.5 ms stricter: with the old one, a client that is 20 ms slower than the fastest default Mumble would have passed. In 26 more recordings of tuned Mumble, made one at a time, the delays were again 57.5 to 67.0 ms (*measured*).

**Why the talkers differ.** The self-test mixes recordings to imitate several talkers in one client. In the old rig every start gave the same delay. Now each recording has its own, because it was another start of the clients. The talkers in one client do not differ like that.

**How it is taken off.** The delay is measured in each recording by itself, before there is a mix. A fault that is put into the mix comes later, so it stays. All mixes that the self-test makes of calibration speech (*measured*):

| Mixes | Healthy, called wrong | Largest difference | One talker 12 ms late, found |
|---|---|---|---|
| Default Mumble, 30 | 0 | 0.12 ms | 120 of 120 |
| Tuned Mumble, 30 | 0 | 0.12 ms | 120 of 120 |
| Opus alone, 90 | 0 | 0.12 ms | 360 of 360 |

One recording of default Mumble steps by 10 ms within the clip. Its delay in the longest part of the clip is taken off, as the mix is measured in the same way.

#### The limits are frozen

**The owner agreed on 2026-12-27 to freeze all of `harness/config/limits.json`.** He was told what is in it, in groups, and where each group comes from:

| Group | Where the numbers come from |
|---|---|
| Ranges of recordings of Mumble | The worst of 60 good pieces per variant, plus a margin that was fixed before |
| Ranges of speech through Opus alone | The worst of 151 good pieces per setting, plus the same margins |
| Limits of the detectors for clicks and lost starts | The worst of 60 minutes of good speech per setting, plus a margin that was fixed before |
| Limits of the detector for mismatches | At most one false event per hour, see below |
| Limit for a missing talker | The middle between the weakest talker that was there and the strongest that was not |
| Limits of the detectors for gaps and changes of the delay | Chosen beforehand, from this document and from how Mumble works |
| When a recording is refused | Chosen before the first recording |
| Counted false alarms | The fixed rule of section 7.2, on 28 other speakers |

His conditions: the count is in the file, and an independent review of the change is done. What was put to him apart:

- **Three kinds of limits became looser with the new recordings, by the same rule:** the highest gain, the noise in pauses, and for tuned Mumble the energy above 20.4 kHz. The table above has the numbers.
- **The limit for a missing talker is 8.1 dB** and no longer 7.6. That is what the rule gives when the delay is taken off before the mix. A peak below it means that the talker is missing, so 8.1 is the stricter one.
- **The hash covers the whole file.** So nothing in it can change without him.
- **Two limits of `mismatch` are 0.85 and 0.33.** He first agreed to 0.84 and 0.55, after he was told that they give about one false alarm per hour. The count gave 2.4, 1.0 and 2.0 per hour. The rule turned out to allow one per hour for each of the two bands, in three settings together. So his choice did not count any more. The rule now does what its name says, and he chose again before the new count was opened. That count gave 10, 7 and 13 in 10.4 hours per setting, which is 0.96, 0.67 and 1.25 per hour. It is in the file as it came out, and it was agreed beforehand that these limits do not change a third time because of a count. The [README of the harness](../../harness/README.md#how-the-two-limits-of-mismatch-came-about) has the whole history.
- **"3.1 hours of good speech" is about half an hour of different speech:** 501 sentences of ten speakers, each used about twice in every setting. He was first told only the 3.1 hours, and was told the other number before he chose the last pair.
- **The proof allows more false alarms than were counted,** by the rule of section 7.2. He was told this before he chose the last pair. The README has both numbers.

**Found after he had agreed:** the ranges of Mumble and the 8.1 dB come from recordings that the harness as it is now refuses, because the rig refuses more strictly since. The same rule was applied to 60 new recordings. It gives nearly the same ranges, and no limit was moved because of that. He was told about the refused recordings before he allowed the proof. The [README](../../harness/README.md#results) has both outcomes, and what cannot be shown any more.

#### How much speech for the proof

The owner agreed to a rehearsal first, and to 512 pieces instead of 128 with the same demand. After that a count showed that the chosen speech is too little: 20 sentences of each of the 64 proof speakers make 4 to 6 pieces each. So the choice was put to the owner again. **He chose 512 pieces, with more sentences of the same speakers (2026-12-27).** This text and the program that draws them were committed before the draw.

| Choice | Three weak gates all pass, as known now | New speech |
|---|---|---|
| 1. 128 pieces | 0.06 to 0.26 | None |
| 2. 256 pieces | 0.11 to 0.64 | None |
| **3. 512 pieces (chosen)** | 0.24 to 0.99 | 20 more sentences of each of the same speakers, 149 MB |

**Why the chances are so wide** (computed; pieces count as independent). Three gates each missed 1 of 60 pieces. The high end takes that as the true rate. The low end takes into account that 1 of 60 can also come from a rate of 5% or more, with every rate equally likely beforehand. With another assumption the low end is higher: 0.4 instead of 0.24 for 512. How much speakers differ is not in it at all, because ten speakers say too little about that. It can only make the chances smaller.

**The rehearsal can narrow this.** 24 speakers with 6 pieces each give 144 pieces more, of speakers that no limit comes from. For the three gates together with 512 pieces:

| Missed per gate, in 60 and 144 pieces together | Chance with 512 pieces | With 128 |
|---|---|---|
| 1 | 0.96 to 1.00 | 0.59 to 0.93 |
| 3, the same share as now | 0.72 to 1.00 | 0.19 to 0.36 |
| 6 | 0.17 to 0.42 | 0.02 |

It also shows for the first time whether the misses come from a few speakers.

**When the rehearsal is good enough for the proof.** Fixed on 2026-12-28 at 00:06, before the self-test with the final limits was done and before anything in the rehearsal was measured:

1. No gate has failed, by the rule of the harness: at least 95% is found, the false alarms are within what is allowed, and the scores drop enough. "Not enough speakers to prove it" is normal with 24 speakers, and it is no failure.
2. No gate has more than 3 misses in the self-test and the rehearsal together (60 and 144 pieces). The table above is the reason: with 3 misses the proof passes with a chance of 0.72 to 1.00 for the three weak gates, and with 6 only with 0.17 to 0.42.
3. If one of the two does not hold, the proof waits for the owner. It can be done only once.

There was no such rule before. The owner had said yes to the proof on the condition that the rehearsal is good, and the agents that build and coordinate this project then worked out what "good" means. So the rule is not his, and he hears that.

**The outcome, on 2026-12-28: not good enough.** The rehearsal was judged once, with the frozen limits. Both parts of the rule say no: two gates failed, and three have more than 3 misses together. The [README](../../harness/README.md#rehearsal-on-evaluation-speech) has the numbers. So the proof was not started, and the 64 speakers are still unused.

What the owner has to decide before there can be a proof:

1. **The ranges for untouched speech and the limit for a missing talker.** They come from ten speakers, and more speakers would make them wider. But the ten cases that were looked at all come from the volume control of Mumble (inferred from the gain over time and from the samples). In three it pushes the voice into full scale, which is really in the recording. In three it makes the speech softer than in any calibration piece. In three the measure mistakes the moving volume for lost treble, and one is softer only in the median. So more speakers alone may not be enough. Every way out changes what is frozen.
2. **Which speakers a second rehearsal uses.** If limits change because of this outcome, the 24 evaluation speakers are no longer independent of them.
3. **Five swapped packets at 40 kb/s with 10 ms.** A swap in a voiced sound can leave the wave nearly as it was. First it has to be clear, on calibration speech, whether a better detector exists. If not, the question is what the harness has to find here.

**How the sentences are drawn.** Written before anybody has heard or measured one of them. `corpus/make_manifest.py --more-proof` does it:

1. The speakers stay the same 64, and their 20 sentences stay.
2. A sentence can be taken if it is of the same corpus and microphone, has a number above 24 (the first 24 are the same text for everybody), and is in none of our lists.
3. The order comes from one `random.Random(20261226 + 2)`. The speakers go in the order of the list. For each, the sentences that can be taken are sorted by name and then shuffled.
4. Each speaker gets 20 more, and then one at a time until there are 8 pieces, counted as `material.speaker_piece` does. The list of a speaker is then the 20 that were there, followed by the new ones in the order of the draw. Only the length of a file decides, never its sound or a score. The program reads the length from the first bytes of the file, so the choice is made before any speech is downloaded.
5. If a speaker still has too few, a file cannot be fetched, or all together are more than 250 MB, the whole draw stops and nothing is changed. No other speaker takes the place, and the owner decides again. It is not expected: each has at least 200 sentences above number 24.
6. Until the proof nobody listens to the new sentences and no measure runs on them. Only their checksums are compared.
7. The new list, its hash and the number of pieces are committed before the rehearsal starts. **No result of the rehearsal changes the sentences, the speakers or the number.** What it may lead to is a repair of a detector, made with calibration speech, or a new decision of the owner about a gate.

**The draw** (2026-12-27): 20 more were enough for every speaker. That is 1280 sentences, 68 minutes and 149 MB. The speakers now have 8 to 13 pieces each, and the proof uses 8. The lengths, the names and the checksums were checked, and nothing else.

#### Where else the proof can fail

Two more gates missed one of 60 in the self-test: one word clipped by 2 dB at 72 kb/s, and 6 dB too quiet with default Mumble. With tuned Mumble the last one is also missed once under the new ranges, but not with the middle way. A gate may miss 2 of 128. If one in 60 is the true rate, each passes with a chance of about 0.6, and about 0.5 when that rate is as uncertain as it is (inferred). No limit was moved for this: a fault that is really missed more often than that should fail the proof.

#### A fault in the detector for lost starts, repaired

It looked at the first 200 ms of an utterance, and that window could run into the next one. After a very short sound that arrived intact (less than 20 ms), a pause of about 160 ms and a hole at the start of the next word, it called **both** starts lost. The hole was real and the first start was not. This came up in review. Now the window ends with its own utterance, and the false alarms were counted again.

#### F. A volume that moves, voices at full scale, and the blind spot behind our chirps

Added on 2026-12-28, after the rehearsal. **This was a proposal. The owner agreed to it on 2026-12-28, together with part G.** What follows is the text from before that. The code and the candidate limits are on a branch, `not_final` is filled there, and so no proof can start with them. Everything below was measured on calibration speech: 60 pieces for each variant of Mumble, and 151 pieces for each codec setting. The idea comes from looking at evaluation speech, so the 24 evaluation speakers cannot prove it.

| What changes | Why | Before | Proposed |
|---|---|---|---|
| Treble | The volume control makes one part of the speech louder than another. Now every moment counts as loud as the input is there | -3.7 dB tuned, -4.9 default | -1.1 and -4.1 |
| Too soft, too loud | The level of the whole piece, and not the median of the gain. The margin for "too soft" stays the 0.5 dB of question B | Gain 1.9 to 8.5 dB tuned, 1.6 to 8.5 default | Level 3.2 to 8.0 and 3.2 to 7.9 |
| Above 20.4 kHz | A voice peak cut off at full scale is loud there too. The windows that touch one do not count, unless there are more such peaks than Mumble makes | -75.2 and -77.6 dB | The same limits |
| Cut-off peaks | Counted and reported for each side. In a recording of Mumble they are real, as its clicks are, so they are no false alarm of the control | Only runs of 3 samples or more were seen | Every sample at full scale. A client may have 10.8 or 11.5 per minute, and Brmble may not have more than Mumble with the same speech |
| Blind spot of `mismatch` | Behind a chirp it saw nothing in the whole stretch that Opus codes in another mode. Now it is blind only where Opus alone breaks the wave as well. Later narrowed again, see "A review of the frozen state" in section G | 5.6% of the speech | 0.07% with 10 ms, 0.13% with 20 ms |

All other limits stay as they are frozen, the two match limits too. Behind a codec the level gets limits of its own kind as well: -1.0 or -1.2 to between 1.7 and 1.9 dB, where the gain had -1.2 or -1.6 to between 0.9 and 1.0 dB. No cut-off peak was seen there, and 2 per minute are allowed.

**What is found, before and after** (pieces, of 60 for each variant):

| Fault | Tuned: before, after | Default: before, after |
|---|---|---|
| Treble 10 dB down or gone, also with a volume that moves by 8 dB | 60, 60 | 60, 60 |
| Treble 6 dB down | 49, **60** | 45, **55** |
| Treble 6 dB down while the volume moves | 49, **60** | 39, **55** |
| Treble 4 dB down | 29, **60** | 25, 28 |
| Treble 3 dB down | 17, **55** | 15, *10* |
| Treble 2 dB down | 7, **54** | 9, *5* |
| 6 dB too soft | 60, 60 | 60, 60 |
| 4 dB too soft | 48, **60** | 44, **60** |
| 3 dB too soft | 32, **54** | 30, **54** |
| 2 dB too soft | 12, **22** | 8, **23** |
| 4 dB too loud | 37, **59** | 33, **59** |
| Bad resampler, and the same 10, 20 and 30 dB weaker | 60, 60 | 60, 60 |
| The same, 40 dB weaker | 13, 13 | 25, 24 |
| 3 dB too loud, so that peaks are cut off (any alarm) | 58, 59 | 56, **59** |

In italics what is found less well: with default Mumble a loss of treble of 3 dB or less. It is no fault of the self-test. A loss of level is found in every piece from 3.8 dB with tuned and 3.7 with default Mumble. That was 5.5 and 5.8.

**The first version of this proposal had a looser limit for "too soft"**: the middle between good speech and speech that lost 6 dB, so 2.3 dB. That gave away the margin that the owner had chosen at question B, and the text did not say so. A second reader found it. With the margin back, **3 of the 288 good pieces of the rehearsal are too soft**: two with tuned Mumble (2.9 and 3.2 dB) and one with default (3.0), from two speakers. None is too loud. Only the level was measured for this count, and no limit moves because of it.

**The rule about cut-off peaks in the comparison.** When Brmble talks, all its peaks together may not be more than those of Mumble with the same speech. Without a volume control it should have none. When Mumble talks to Brmble, Mumble's own volume control makes them, and never twice the same. Then it counts only if more texts have more of them than fewer, beyond what chance does in 1 of 20 series. If the rule is broken the comparison fails.

**Swaps.** Of 755 swapped pairs 207 were missed, and in 47 of those the wave did fall below a limit. 45 of the 47 lay in the blind spot, and at the other two the event came 3 and 4 ms too late to be counted. With the smaller blind spot 593 are found instead of 548, inside it 46 of 53 instead of 1, and 1 of 151 pieces has fewer than two of its five swaps found instead of 3. The price is in recordings, where nobody knows at which moment the packets begin: then `mismatch` gives 11 false alarms instead of 5 in 604 pieces with packets of 10 ms, and 10 instead of 5 with 20 ms. No gate counts those in recordings. Behind a codec the place is known, and nothing is added.

**The self-test with the candidate** has the same state for all 170 gates. Five swaps at 40 kb/s with 10 ms go from 59 to 60 of 60, and no gate has more misses. Of the faults that are only reported, one swap goes from 45 to 50 and from 54 to 59 of 60 at 40 kb/s, and four others in recordings change by one. In both variants that is the same text: it has a new false alarm of `mismatch`, faults keep away from such places, and so they were put elsewhere. It ran with ranges that were all made anew. After that the limits that have no new measure were put back to the frozen ones. With exactly those, a bad resampler, lost treble, 6 dB too soft and clipping were measured again in all 120 pieces: 60 of 60 each for both variants, and no alarm on untouched speech. For delay, drift and noise it was worked out from the measured values that no verdict changes.

**Leave one speaker out:** with nine speakers 1.7% of the untouched pieces fall outside for tuned Mumble before, and none after. For default Mumble it goes from none to 3.3%, so two pieces of 60: one is 0.1 dB below the limit that the other nine speakers give, and one loses 3.6 dB of treble also with the volume taken out. Default Mumble suppresses noise as well, and that may be the cause of the second (inferred).

**A clean control is possible, and is not needed for this.** Mumble that may not make speech louder (`--explain`) gave no click, no clipped peak and no cut-off peak in 38 pieces of an older series, and two mismatches. It would let the control count events too. It costs a third variant in every series: 30 recordings for the calibration, and as many as one variant in each rehearsal and in the proof.

**What a new rehearsal can look like.** Ten speakers are left: six that no list has, and four that were only used to count false alarms, so for those gates they are not new. Twelve pieces of each make 120 pieces per gate and 60 mixes of talkers, from 120 recordings. The rule to fix beforehand: no failed gate, and at most 3 misses in 120 pieces, or 2 in 60 mixes.

| True share of misses | A gate gets through the rehearsal | It passes the proof (17 of 512) |
|---|---|---|
| 1% | 0.97 | 1.00 |
| 2% | 0.78 | 0.98 |
| 3.3% | 0.44 | 0.57 |
| 5.6%, as untouched speech had | 0.09 | 0.01 |

(Computed; pieces count as independent.)

**Two weak spots of default Mumble, looked at on calibration speech.** Together they were 8 misses in the rehearsal. In both, Mumble moves its own buffer by 10 ms at an unlucky moment. That is healthy behaviour of Mumble, and our detectors did not expect it.

| | A talker who is there is called missing | A skip of 10 ms is not called a jump |
|---|---|---|
| Missed in the rehearsal | 3 controls and 2 missing talkers of 72, all from one recording | 3 of 144 |
| Cause | That recording has 1.5 s of speech in the 4 s of the mix, and the step falls in the middle. The match with his voice falls apart in two halves | In two, Mumble went up by 10 ms in the pause before, and the skip took it back after 0.15 and 0.5 s of speech. That is too little to pay for two jumps. In the third the client had left out soft speech, and there the detector put the jump 0.95 s too early |
| Repair | A talker is also there if his voice matches with one step of at most 30 ms. What it is compared with may step as well | A jump costs half after a pause of 100 ms, and half where the click detector sees a break. Its time lies between the last and the first moment at which the output really had that delay |
| On calibration speech, one step made on purpose | Talkers missed: 32 of 1830 before, 0 after. Seen although not there: 0 of 1680, before and after | Skips found after such a step: 209 of 277 before, 268 after. Skips at the places of the self-test: 357 of 360 before, 359 after |
| False alarms on untouched recordings | 0 of 210 mixes, as before | No new jump in 120 pieces |
| The known misses | All repaired | Two of three. The last has 0.15 s of speech between the two jumps |

**The repair for the talkers is a loosening.** `talker_peak_db` stays 8.1. `talker_step_db`, 7.1, is a second way to be recognised, for when Mumble steps: who reaches one of the two counts as heard. So somebody who is not there has two chances to be taken for heard. On calibration speech nobody who was left out reached it: the highest was 6.2, in 600 trials.

**No other fault is found less well:** in 1196 trials on calibration speech with 14 kinds of fault and control, in all five profiles, every one that a gate counts was right. One swapped pair, which is only reported, was missed in 3 of 50; two of those were missed before as well, and of the third that is not known. The calibration code itself gives 7.1 dB for the limit of a talker with a step. The proposal first had 7.2, from a separate script with other mixes. With 7.1 the 257 extra mixes behind the codec are all right as well, and in the 150 recordings nobody who was taken out came above 4.3. With a price of less than half for a jump, the first false one appeared, so half it is.

**In every missed skip the click detector did sound, within 1 ms of the right moment.** So nothing went by unnoticed, but it was not called a jump. In the trials on calibration speech a click or a jump was found in 635 of 637. The gate asks for the jump. Whether a click at the right moment is enough is a question for the owner (section G), and nothing was changed for it.

**What the chances become** (computed from the misses of both series; the repairs were made with some of these very misses in view, so the real chances are lower):

| | A rehearsal with ten speakers | The proof |
|---|---|---|
| All 170 gates at once: this proposal, with 0.5 dB for "too soft" | 0.21 | 0.56 |
| And the talkers repaired | 0.34 | 0.70 |
| And the skips repaired | 0.39 | 0.73 |

The rehearsal allows 3 misses in 120 pieces, or 2 in 60 mixes. The proof allows 17 in 512, or 12 in 256.

These are the high end: section G has the careful numbers too, and the chances of another form.

What is left are single misses of twelve gates, one or two in about 200 each. There is no third weak spot among them that stands out.

**150 more recordings, to see the repairs on steps that Mumble makes itself. This was written before the first one was made** (2026-12-28). Until now the steps were made by us, because Mumble's own are rare: 2 in 60 pieces.

- **What:** default Mumble, calibration speech only, the frozen image and settings, three at a time. No limit comes from them.
- **Order:** 15 rounds, and in each round every one of the ten speakers has one recording. The first four rounds have texts that were not recorded before. So what is there can be counted at any moment. It stops for other work on the same computer, never because of a result: nobody looks at one before the last recording is made.
- **Compared:** the detectors of `main` (old) and those of this proposal as they are in the commit with this text (new).

| What is counted | How |
|---|---|
| Steps of Mumble itself, in untouched pieces | A step is confirmed if the delay over windows of 2 s, which knows nothing of the price of a jump, changes by the same amount within 1 ms. Otherwise it is a false one |
| Skips of 10 ms | Two in every piece, at places as the self-test takes them. And up to three just after every step of Mumble, within 0.1 to 0.6 s of speech |
| Talkers | Mixes of four, with the first clip of every piece once as the first of a mix. And for every step of Mumble one more mix, with the 4 s around that step. Each time: is somebody called missing who is there, and is the one who was taken out noticed |
| False alarms | Untouched pieces outside the proposed ranges, per measure |

**The repair is not good if one of these is true:**

1. The new path has at least 2 false steps more than the old one.
2. At the places of the self-test it finds fewer skips than the old one, or less than 95%.
3. Just after a step of Mumble it finds fewer skips than the old one, or less than 85%.
4. In more than 1% of the mixes a talker who is there is called missing, or one who was taken out is not noticed. Or one of the two is worse than with the old rule.

With fewer than 5 steps of Mumble, point 3 decides nothing, and that is said. If more than 2% of the untouched pieces lie outside the proposed ranges, those are too tight even for voices they were made with. Then the proposal says so, and no limit moves without the owner. If a repair is not good, it leaves the proposal, and another version needs other recordings. If all is good, that still says nothing about voices that nobody has heard: these are the speakers of the calibration.

**What happened with these recordings** (written when all were made, before anybody looked at a result):

- A first session does not count. 2 of its 11 runs were refused because the computer was too busy, and the rig allows 10%. The recordings began again from the start, in a new folder.
- The second session has all 150, 15 of each speaker. 12 of its 162 runs were refused (7.4%): 11 for a load just above 50%, and 1 because it only overlapped the start of another timing measurement. Each was made again.
- Most were made two at a time, and not three as planned, because the computer had less room. The session stopped once for other work, after the first round.
- The scripts that count were finished before that: `own_steps.py` with SHA-256 `b1b9d7b85f0e6b07` and `os_eval.py` with `058015741425dd8e` (the first 16 digits). They are not in the repository. They make two things in the rule exact. A talker who was taken out counts as noticed only if both the first of the mix and the trial of the self-test show it. And the distance of the nearest click is counted for every skip.

**The outcome of the 150 recordings: by the rule above both repairs are good.** None of the four points is true. (300 pieces, measured on 2026-12-28.)

| | Old | New |
|---|---|---|
| 1. False steps in untouched pieces | 1 | 1 |
| 2. Skips at the places of the self-test | 600 of 600 | 600 of 600 |
| 3. Skips just after a step of Mumble | 41 of 45 | 44 of 45 |
| 4. Somebody who is there called missing, in 313 mixes | 0 | 0 |
| 4. The one who was taken out not noticed | 0 | 0 |
| Untouched pieces outside the ranges | 19 (6.3%), with the frozen ranges | 5 (1.7%), with the proposed ones |

- **The script counted three steps too many.** It gave 15 steps of Mumble, and there are 12, in 12 pieces. In two pieces old and new put the same step at different moments, and it counted both. In a third the windows of 2 s jumped down and up again without a step. And the one "false" step is a real one, too close to the beginning to be confirmed. This was found after the outcome was known, and the script was not changed. Counted by hand without them, point 3 is 33 of 36 and 35 of 36. No verdict changes.
- **For the talkers this shows that the repair does no harm, and not that it helps.** The old rule made no mistake here either. The rare case, with little speech and a step in the middle, did not come up. That it helps was only seen with steps that were made on purpose.
- **For the skips the gain is small:** two or three cases.
- **Of the five pieces outside the ranges** three have a higher delay than default Mumble may have (112.4 to 115.9 ms, and the limit is 111.9). That limit is not part of this proposal. The other two have a treble 0.1 dB too low, and too many runs of clipped samples. With 1.7% the ranges stay just under the 2% of the rule.
- **A click or a jump.** At the places of the self-test there was a click within 5 ms in only 533 of 600. A click or a jump was there in all 600, and in all 45 after a step. So the click cannot replace the jump, and it fills what the jump misses.
- **The distance of the click** was counted in these 645 trials and in the 637 that existed. If there was a click near the skip, it was always within about 1 ms. None was between 1 and 12 ms away. So 5 ms is wide enough, and it matters little where exactly the limit lies.

#### G. Another form of the proof (agreed on 2026-12-28)

Added on 2026-12-28, and changed the same day after a second reader and after the 150 recordings.

**The owner said yes to both questions below on 2026-12-28, and the code is built.** He was also told that a failed rehearsal uses up the last ten new voices. **The same day he saw the new limits beside the old ones and agreed to them,** see below. They are frozen since then. Nothing of the last ten speakers or of the proof speakers has been used for them.

**The two questions, as they were asked.** Before our measuring tool may judge Brmble, it must prove that it hears faults.

**A. May the tool and its proof change like this?** The advice is yes.

| What changes | What it gives | What you give up |
|---|---|---|
| 1. The tool allows for Mumble's own volume control and timing | Good speech is called bad less often: 5 of 300 pieces instead of 19 | Somebody in a group also counts as heard in a second way, for when Mumble shifts. That is easier than before |
| 2. "Too soft" is judged beside a second recording of the same speech | A loss of 2 dB should then be heard (computed, not yet tried with a real loss) | For one recording by itself it gets worse: a loss of 3 dB is found in 29 of 60 pieces, where it was 54 |
| 3. Two situations decide: Mumble set for low delay, and the way Brmble sends | The proof is about what the verdict needs | A proof for ordinary Mumble and for two other settings. They are only measured and published |
| 4. 10 ms that are missing count as found if the tool hears the tick **or** sees the shift | It fits what a listener hears | The demand that it sees the shift |
| 5. The 24 voices we already used help to set the limits, by the same rule as before | Fewer false alarms with new voices | They can never be proof again, and limits only get wider |

**Points 3, 4 and 5 each make it easier to pass, and so does the second way in point 1.** With a yes you approve the rule for the new limits, and not yet the limits. Before they are frozen you see a table with the old and the new ones, treble included.

The chance to pass the proof is then 78 to 95%, and 42 to 78% for the rehearsal before it. The low numbers are the safer guess. The rehearsal uses the last ten new voices. If it fails, there are two ways on: speech from another source, or ten of the 64 voices of the proof.

**B. May Brmble get a new demand?** Over all texts together it may be at most 1 dB softer or louder than it should be. The advice is yes.

- It was set after it was known that Brmble passes it. So it guards against a loss that comes later, and it proves nothing about today.
- A mean can hide a loss in a few texts. So the worst texts stand next to it.
- Mumble makes voices louder by itself, about 5 dB with our test speech, and Brmble does not yet. That is no fault, and the report says it next to the verdict.

**What was found while building it:**

- **Real losses confirm the computed ones.** Losses of 2, 3 and 4 dB were made in the audio of 60 pieces for each of the five profiles, all calibration speech. Beside the same speech every one was found, everywhere. By itself, tuned Mumble gave 22, 54 and 60 of 60, as computed. No untouched piece was called wrong (measured, with the limits from before the 24 speakers).
- **Two limits for a mix of talkers stay as they were frozen,** because the rule does not work on the mixes of the 24. In three of the 72 mixes of default Mumble one talker changes his delay by 10 ms within the clip. He is there, but his peak (5.0 to 5.4 dB) is lower than the highest one of somebody who is not (6.4 dB). So nothing lies between them, and `talker_peak_db` stays 8.1. The new `talker_step_db` finds him. The same step would widen the allowed difference between talkers from 10.1 to 19.9 ms, for tuned Mumble as well. It stays 10.1, and all mixes are within it.
- **The limits for single moments,** such as a gap or a click, still come from the ten calibration speakers only. Their false alarms are counted on the 24, so they may not learn from them.

**A review of the frozen state** found two more things in `mismatch`, on 2026-12-28. Both excused too much, so both repairs make the detector stricter. No limit changed with them.

- **One band excused the other.** `mismatch` compares the wave in a low and a middle band. At a moment where Opus alone breaks the wave in one of them, a fault in the other did not count either. Now each band is excused by itself.
- **Nine places of the packets were tried behind our own codec too.** In a recording nobody knows where the packets begin, so what Opus breaks at any of nine places is no fault there. Behind our own codec the place is known, and this text said so, but the code tried all nine. Now it takes the one that is known.

What it changes (measured, calibration speech):

- In 60 pieces at 40 kb/s with 10 ms, 62 seconds lie in stretches that Opus codes in another mode. The old code excused 0.175 s of that. With the known place it is 0.092 s. All of it is in the low band.
- **Each excused moment is 20 ms wider on both sides than what Opus breaks.** The detector compares windows of 20 ms, and in a recording the delay is only known as the median of the chirps, while it can move in between. Without that room, a moment that Opus broke could count as a fault because it came a little earlier or later. Behind our own codec the delay is known to within 1 ms, so there it is more than needed, and a real fault that close to such a moment is not seen. It stays as it is, because the 0.092 s above already include it: that is all that is excused in 60 pieces. How much of it is this widening was not measured apart.
- **In the self-test nothing changes.** Untouched speech, one swap and five swaps give the same answer in all 300 pieces of the five profiles, down to the number of mismatches. No other fault is judged by this detector.
- **The faults were real all the same.** At three such moments the middle band was turned upside down. The old code found two of the three. With either repair it is three.
- **The two limits hold.** On 2.6 hours of calibration speech for each setting, the speech that the limits were made with, the rule gives 0.85 and 0.33 again. At most 0.38 false alarms an hour are left in each band, where 0.50 are allowed. The counts are the same with and without the repairs.

The same review led to four changes outside the detectors: `proof.json` names every gate that decides, and not only how many there are; nobody can look at single results of the speech for the false alarms; speech that is not recognised has no level; and the table about the level says "unknown" where the verdict does.

**The count of false alarms was started once before that review, and stopped after five minutes,** because these two repairs change what is counted. No total was made, printed or seen. So the count is still made once. The stopped one is the first line in `config/false-alarms.json`.

**A second part of the review** looked at everything around the detectors, also on 2026-12-28. No detector and no limit changed with it:

- **The proof needs the rehearsal.** The command did not ask for it. Now it wants "passed", or "not passed" with the written decision of the owner. After "failed" it never starts.
- **The instrument of the proof is that of the rehearsal.** The hash of the detectors left out the code that makes the faults, judges and adds up. Now one hash covers all code, the rig, the versions and the limits.
- **A count leaves a trace.** It could be seen and repeated without one. Now the start is written first, the totals before they are shown, and another count needs a reason. The detectors have to be the same before and after it, and as committed.
- **Two of these commands cannot run at the same time.**
- **Speech that is kept is closed where it is read,** and no longer only in the commands. One script for the simulator went past the old check. It was never used with these speakers, as far as its results in the repository say.
- **`harness trial` judges as the self-test does.** It did not know the codec, so it could show another outcome for the same case.
- **The table "Change of the speech level"** leaves out recordings in which the speech was not recognised, and says how many.

**Frozen again.** After both parts of the review the full self-test was run once more (measured, 2026-12-28 to 29, commit `d70660d`, calibration speech, 60 pieces for each profile, the same 60 recordings). All 170 gates, every number of every fault and the scores are the same as before the repairs: none failed, and of the 67 that decide 15 are proven, while for 52 ten speakers are too few to prove what was found. So the detectors as they are in that commit are the frozen ones (`detectors_sha256` starts with `65deea1421ca`), with the unchanged `limits.json`. The count of false alarms is made with these.

**One shared file came in before the count.** The harness for muting changes `opus.py`, which is part of that hash, so that file went to `main` first. The hash is now `c681b7f0832f`. The old and the new file gave the same 3,211,260 packets on the 60 calibration pieces, byte for byte. The part of the self-test that encodes was run again on commit `493536d`: 2967 trials, untouched speech and scores, and every number is the same (measured, 2026-12-29).

**The count of false alarms** was made once, on 2026-12-29, with commit `493536d`: 10.4 hours for each setting. **No detector is over its number.** The rule for that was written down before the stopped count: a detector is over when the count makes it allow more in one hour than in the limits of 2026-12-27.

- All 21 totals are the same as on 2026-12-27.
- `mismatch` has 10, 7 and 13, which is 0.96, 0.67 and 1.25 an hour for both bands together. The budget was one an hour, on calibration speech. So 40 kb/s with 20 ms is still above it on other speech, as it was when the owner chose these limits. That setting decides nothing.
- The totals are in `limits.json`, so `proof.json` and `rehearsal.json` have the new hash of that file.

**The new limits.** The owner saw them on 2026-12-28 next to the ones that were frozen on 2026-12-27, and agreed to exactly these numbers. "Found" counts pieces in which the fault was made: 204 of Mumble and 136 for the way Brmble sends. "Wrong" is good speech outside a limit: for the old limits in the 144 pieces of the 24 speakers, for the new ones in all 204.

| What it guards | Frozen on 2026-12-27 | New | Found, old and new | Wrong, old and new |
|---|---|---|---|---|
| Tuned: too soft, one piece by itself | 1.9 dB above the input | 2.4 dB, another measure | 3 dB softer: 98, 109. 4 dB: 166, 196. 6 dB: all | 2, 0 |
| Tuned: too soft, beside the same speech | none | 1.4 dB | 2 dB softer: 202 with the new one. 3 dB: all | 0 with the new one |
| Tuned: too loud | 8.5 dB | 8.0 dB | 3 dB too loud: 66, 141. 6 dB: 196, all | 0, 0 |
| Tuned: treble | -3.7 dB | -1.1 dB | 3 dB less: 50, 196. 6 dB: 173, all | 4, 0 |
| Tuned: bad resampler | -75.2 dB | -76.3 dB | as injected: all. 40 dB weaker: 44, 61 | 0, 0 |
| Tuned: speech at full scale | 2.0 per minute | 6.1 per minute | all speech clipped: all. 3 dB too loud: 183, 174 | 2, no longer counted: Mumble does this itself |
| Tuned: noise in pauses | -64.3 dBFS | -63.7 dBFS | noise of -62 dBFS: all | 0, 0 |
| Tuned: delay and clock | 72.4 ms, 23.3 ppm | 72.4 ms, 23.4 ppm | 20 ms and 200 ppm more: all | 0, 0 |
| 40 kb/s, 10 ms: level | -1.6 to 0.9 dB | -2.0 to 2.4 dB, and 0.6 dB beside the same speech | 2 dB softer by itself: 136, 104. Beside the same speech: all. 3 dB softer or louder: all | 0, 0 |
| 40 kb/s, 10 ms: treble, resampler, noise, full scale | -2.2 dB, -73.8 dB, -64.8 dBFS, 2.0 per minute | -2.2 dB, -72.4 dB, -63.7 dBFS, 6.7 per minute | treble 3 dB less: 135, 130. Resampler 30 dB weaker: 136, 131. As injected: all | 0, 0 |
| Somebody missing in a mix | peak of 8.1 dB | the same, or a step of 7.1 dB | somebody missing: all | default: 3 of 288 talkers, 0. Tuned: 0, 0 |
| Default (decides nothing): treble | -4.9 dB | -4.6 dB, another measure | 3 dB less: 41, 12. 6 dB: 144, 191 | 2, 0 |

- **The zeros flatter,** because the new limits come from the same recordings. With each speaker left out of the limits that judge him, 0 of 204 good pieces of tuned Mumble fall outside, 1 of 204 of default Mumble, and 0 of 856 for the way Brmble sends.
- **Beside the same speech the limit is 1.4 dB. It was 1.1 dB** when only the ten calibration speakers set it. The rule and its margin of 0.5 dB are the same, but with the 24 speakers the two variants of Mumble differ by up to 0.90 dB with one text, where it was 0.62. A loss of 2 dB is still found in 202 of 204 pieces.
- **The full self-test passed with these limits before they were frozen** (measured on 2026-12-28, calibration speech, 60 pieces for each profile). In the 67 gates that decide nothing was missed: 15 are proven, and for 52 ten speakers are too few to prove what was found. None of the other 103 failed. One control gave one alarm there: default Mumble moved its delay by 10 ms itself, just before the stall that we add.
- **Speech that is 1 to 2 dB too loud, in the way Brmble sends,** had not been tried when he agreed. The self-test then did it, in 60 pieces: beside the same speech 1 dB and 2 dB are found every time. By itself, 1 dB is never found and 2 dB in 1 piece. In recordings of Mumble 2 dB is found every time, and 1 dB in 1 of 60, because the limit there is 1.4 dB.

**Before,** all 170 gates had to pass at once: five profiles, with every fault in each. **Now two profiles decide, with everything that is checked in them, and the other three are measured and published.** So no fault is left out, and nobody has to believe that the list was not chosen by what passed.

| The two profiles that decide | Why |
|---|---|
| Tuned Mumble, recorded | The plan compares Brmble with it. That was fixed before anything was measured |
| 40 kb/s with packets of 10 ms | This is how Brmble sends |

**What has to pass in both,** each with the present demand: at least 95% right, so at most 17 misses in 512 pieces, or 12 in 256 mixes. What a listener notices was reasoned, and not tried with listeners.

| Must be found | What a listener notices |
|---|---|
| No output at all; 2 s missing; one talker missing | Nobody is heard, a sentence is gone, or one person is not heard and the others do not know it |
| The first 60 ms of a word missing | Words without their beginning |
| A gap of 10 ms; five of them; **a skip of 10 ms** | A tick each time, whether something is silent or left out |
| Five swapped packets | A voice that stumbles |
| **Concealment that starts again with every lost packet** | A stutter where a packet was lost, instead of a smooth bridge |
| **Zeros at the end of an audio callback** | A voice that is chopped all the time. In the old client, with a chosen output device, 12% of the output was silence |
| Clipping of all speech; **one word clipped by 2 dB** | A harsh voice, or a harsh edge on one loud word, which is how it happens in practice |
| Treble gone; a bad resampler | A dull voice, or a metallic edge |
| 6 dB too soft; noise at -50 dBFS | A weak voice, or hiss in every pause |
| 20 ms more delay; a step of 20 ms; delay that stays after a stall; delay from a buffer that counts packets | Answers come later, and people talk at the same time |
| A clock that is 200 ppm too fast or too slow | In an hour 0.7 s more delay, or as much speech lost |

Four controls must stay silent: untouched speech, a mix in which everybody is there, a delay that recovers, and the splice of the concealment without a loss.

That is 26 for each profile. With them come 8 gates for ViSQOL and PLCMOS and 7 for the counted false alarms, because the pass criteria in [PLAN.md](../PLAN.md#pass-criteria) use both. **Together 67 gates.**

**Rules for the public table,** fixed beforehand:

1. It is in the same report as the verdict. It has the misses and the trials of all 170 gates, and of the faults that are only reported.
2. What misses more than 17 of 512 gets the label "this instrument does not see this reliably". So the table has the same limit as the list. A control gets "gives false alarms here".
3. No verdict about Brmble may rest on something with that label, in that profile.
4. The verdict says in words: "compared with Mumble tuned for low latency. This says nothing about Mumble with its default settings". If Brmble ever sends in another way, no verdict holds for that until its own profile has passed.

**There is no second set of speech** for a gate that just fails. One limit, and a result is final.

**A skip of 10 ms counts as found with a click or a jump.** A listener hears a tick, and no "jump". The report says which of the two there was, or both.

- **The click:** at most 5 ms from the skip. In all three misses of the rehearsal it was within 1 ms. With 5 ms a click at the next packet does not count, since packets are 10 ms apart. By accident it almost never happens: even with one false click every minute, 1 time in 6000 (computed). In 1282 trials on calibration speech the click was within about 1 ms, or there was none nearby. A click alone is not enough: at normal places it was there in 533 of 600.
- **The jump:** as now, 10 ms with 2.5 ms of room, and at most 0.25 s outside the two moments between which the delay changed. It cannot be placed more exactly, because in a pause there is no delay to hear.
- **This makes the demand easier,** and all three known misses would count as found. So it is a decision of the owner. A step of 20 ms must still be seen as a jump. Otherwise nothing on the list would prove that a change of the delay is seen at all.
- The repair of the skip in section F is then no longer needed for this gate. It stays, because the 150 recordings show no harm, and because the report then has the right moment and size of the step.

**The 24 speakers of the rehearsal go to the calibration,** 34 instead of 10.

- **No new recordings are needed.** All 144 were made with the present image of the rig and the frozen settings of both variants (read from every `run.json`). Each speaker has 3 for each variant, as in the calibration.
- The ranges are made again with the unchanged rule and margins, and frozen before the rehearsal.
- **The false alarms are counted again too,** because the detectors have changed. That happens once, after the limits are frozen, on the same 10.34 hours as before. Only totals come out. **Four of the last ten speakers are in that speech,** with 1458 of its 10805 sentences, so they are used for this count a second time. Without them it would be 8.84 hours, and section 7.2 demands ten. So for seven of the 67 gates, the counted false alarms behind the codec (gap, click, jump of the delay, wrong waveform, delay that stays, lost start, clipping), only six of the ten rehearsal speakers are new. For the other 60 all ten are new. If a detector is wrong more often than allowed, nothing is tuned on these speakers.
- With it comes a table of what is found before and after: level and treble at every strength, the weaker resamplers, noise, and all gates.
- **"Too soft" for one piece by itself** then gets a wider limit, 2.4 dB with tuned and 2.5 with default Mumble instead of 3.2 (inferred from the measured levels). That would lose half of the losses of 3 dB. The next part takes that away.
- These 24 can never be evidence again. The rehearsal then has the last ten speakers.

**How the speech of the second rehearsal is drawn.** Written before one sentence was drawn, and before anybody heard or measured one. `corpus/make_manifest.py --rehearsal` does it:

1. **The speakers are all that are left:** everybody with recordings of microphone 2 in VCTK 0.92 who is not in `calibration`, `evaluation` or `proof`. That is ten, so there is nothing to choose. Six of them are in no list. Four are also in `false_alarms`, and there they only count.
2. **Two of the six were left out of the earlier draws, and not because of their sound:** p362 has 112 usable sentences where the draws asked for 200, and s5 has a name with another letter. Two speakers of VCTK, p280 and p315, have no recordings of microphone 2. They stay out, because another microphone is another sound.
3. **Sentences 1 to 24 are skipped,** as always: every speaker reads the same text there.
4. The other sentences of a speaker are sorted by name and shuffled with `random.Random(20261229)`, the speakers in the order of their names. The first 40 are taken, and then one at a time until there are 12 pieces.
5. The length of a sentence is read from the first bytes of its file. Nothing else about the sound takes part. The four have all their usable sentences in `false_alarms`, so theirs are the same sentences as there.
6. Only the chosen files are fetched, from the same archive as the rest, with their SHA-256 in the list. With more than 80 MB nothing is fetched.
7. The list, its hash and the number of pieces are committed before the rehearsal starts. **No result of the rehearsal changes the sentences, the speakers or the number.**

**The draw** (2026-12-28, after the rule was committed): 43 to 49 sentences of each speaker, 461 together, 25 minutes and 56 MB. 181 of them are also in the count of false alarms. Names, lengths and checksums were checked. Nobody listened to a sentence, and nothing about its sound was measured, not even how loud it is.

**The plan of the second rehearsal.** `harness rehearsal` does it, and `harness/config/rehearsal.json` declares it.

| | |
|---|---|
| Speakers | The last ten. **None of the 24,** because limits come from them now: that they pass would prove nothing. The 204 recordings that exist cannot be used for the same reason |
| Recordings | 120: every speaker says 12 pieces, two in a recording, with tuned and with default Mumble. Default Mumble is needed too, because "too soft" is judged beside it |
| Trials | 120 pieces for every fault in every profile, and 60 mixes of four talkers. Behind a codec each speaker takes part in more mixes for that, each with other sentences |
| Quiet PC | About 32 minutes (inferred: 144 recordings took 38 minutes, three at a time), and more if some have to be made again |
| Calculating | 2 to 4 hours with 6 threads (inferred from two earlier runs on a busy PC) |
| Good enough | The table under "What the rehearsal decides", at the end of this part. Only the 67 gates count |
| Chance to pass | 42 to 78% (computed before the last repairs) |

What is opened, and when:

1. The list, its hash and the plan are committed first. No result changes them.
2. During the recordings only their validity is checked, and no score.
3. The self-test runs once. The verdict is written down before it is shown, and all 170 gates are published.
4. If it passes, the proof uses exactly the same code and limits.

**If this rehearsal does not pass, there are no unused speakers left outside the 64 of the proof.** Then this happens:

- **Just not passed** (one or two gates with 4 or 5 misses, or 3 in the mixes): the owner chooses between the proof without any change, knowing the chance, and no proof.
- **Failed:** no proof with this instrument. What was missed is looked at, and repaired with calibration speech. A repaired instrument needs another rehearsal with new voices. They can come from another free source of speech, at 48 kHz and just as clean, which has to be found and agreed on first. Or they are ten of the 64, and then the proof has 54 speakers and passes a good instrument less often. The owner chooses. (Ten is too many, see the correction under "In every case" below.)
- **Until there is a proof** the comparison of Brmble with Mumble can be published only with the words "the instrument is not proven".

**Too soft: beside Mumble, with the same speech.** A listener notices a loss of 3 dB, and it is a likely fault. With a limit for one piece by itself it is found in 9 of 10 pieces, and with the wider limit that the 24 speakers bring in half of them. The softness of a good piece comes from the speech: the text with 2.9 dB is the softest with both variants of Mumble (2.9 and 3.0). It is not the start of a call: the first clip of a recording is only 0.1 to 0.2 dB softer than the second. How loud the voice is at its loudest does not explain it either (correlation -0.1 to -0.3), so what does is not known.

But Mumble does nearly the same with the same speech every time. Between two recordings of one text the level differs by at most 0.62 dB (480 pairs, SD 0.17), while the texts run from 3.7 to 7.0 dB. So a piece is held against another recording of Mumble with the same speech. The limit follows from calibration speech with the same margin of 0.5 dB: 1.1 dB. (With the 24 speakers it became 1.4 dB, see above. The table here is from before that.)

| Way (tuned Mumble; default is alike) | Found at 2 dB | 3 dB | 4 dB | Good pieces called too soft |
|---|---|---|---|---|
| One piece, limit 3.2, as in section F | 22 of 60 | 54 of 60 | 60 of 60 | 2 of the 144 of the 24 speakers |
| One piece, limit 2.4, with the 24 speakers | 4 of 60 | 29 of 60 | 57 of 60 | 0 by construction |
| The mean of 6 pieces of a speaker | 9 of 10 | 10 of 10 | 10 of 10 | 1 of the 24 speakers |
| **Beside Mumble, limit 1.1 dB** | **60 of 60** | **60 of 60** | **60 of 60** | **0 of 144** (at most 0.8 softer) |

At 1.5 dB it still finds 59 of 60. No new recordings are needed: both variants record the same texts, in the rehearsal and in the proof. (Measured levels; the loss is computed from them. Losses made in the audio gave the same numbers, see above.)

**What it cannot see, and who the partner is:**

- **A fault that is in both recordings cancels.** Only the wide limit for one piece is left for that. With the 24 speakers it finds a loss of 4 dB in 57 of 60 pieces, and every one only from 4.6 dB.
- **In the proof the partner of tuned Mumble is default Mumble.** So default Mumble does take part in a gate that decides, although the verdict says nothing about it. It is only the ruler there: a second recording of tuned Mumble with the same speech is not in the plan. On calibration speech it makes no difference that can be seen: tuned beside tuned differs by at most 0.53 dB (144 pairs, SD 0.16, some with an older image of the rig), and tuned beside default by at most 0.62 dB (486 pairs, SD 0.17). The other way is to record tuned Mumble twice. That costs 60 more recordings in the rehearsal and 256 in the proof.
- **In the comparison with Brmble this does not come up.** There the partner is tuned Mumble to tuned Mumble, with the same speech.

**What the level says about Brmble.** Mumble has an automatic volume control on the side of the talker, and it cannot be switched off. Brmble has none until milestone 6. So with the same voice Brmble can be several dB softer without a fault: Mumble made the calibration speech 3.7 to 7.0 dB louder, and a softer voice gets more, up to 29.5 dB (read in the source, [02](02-audio-stack.md)).

*What the plan said until 2026-12-28:* the level is not in the pass criteria of [PLAN.md](../PLAN.md#pass-criteria). It is made equal before ViSQOL and PLCMOS, and the difference is reported. Only in milestone 6 it decides, with the spread over three input levels (section 7.5).

*What was wrong with that:* nothing warned for a real loss. The level is a number in the report, but the scores do not see it, because the level is made equal first. And the report called **every** low level "expected" when Brmble talks, a loss of 6 dB as well. Only the comparison with Opus alone would have noticed it, and that is for Brmble to Brmble in a good network and decides nothing.

**Agreed and built: the level is compared with what should come out, and that depends on who talks.**

| Who talks | What should come out | Compared with |
|---|---|---|
| Mumble, to Brmble | What Mumble makes of this voice. The volume control works before the packets are sent, so a Brmble that listens must not change it | Mumble to Mumble, the same speech |
| Brmble, to Mumble or to Brmble | What the microphone got. Without a volume control Brmble must not change it | The input of the same speech, sent through Opus alone |

- **This is a new pass criterion for Brmble, and part of the verdict.** Over all texts together Brmble may not be more than 1 dB softer or louder than what should come out (95% interval). That is about the smallest difference that a listener notices (general knowledge, not measured here). A mean can hide a loss in a few texts. So the five texts that differ most stand next to it, and every text outside the limit for one piece is shown with its place.
- **The missing volume control is no fault in it.** It is a number in the report, in plain words next to the verdict: "with this speech Brmble is so many dB softer than Mumble, because Mumble raises the voice and Brmble does not". A listener does notice that, so it may not be left out. But it says nothing about a loss.
- **Both rules are proven by the two profiles that decide.** Recorded tuned Mumble proves the first one, with a loss made on purpose beside the same speech without it. The profile behind the codec proves the second one, because there the input is what it is compared with.
- **The word "expected" is gone** for a low level.
- **Tried on real recordings of Brmble** with calibration speech, 51 of each combination in two series (measured). When Brmble talks its level is 0.1 dB above that of Opus alone, and between -0.1 and 0.2 dB in every piece. When it listens to Mumble it is 0.0 dB beside Mumble to Mumble, and between -0.6 and 0.5 dB. So today Brmble passes both. Beside a talking Mumble it is 5.3 dB softer, between 3.5 and 7.0 dB.
- **The worst texts of those recordings,** in dB: when it listens to Mumble -0.63, 0.50, -0.47, -0.42 and -0.42. When it talks to Mumble 0.24, 0.22, 0.21, 0.20 and 0.18, and to Brmble 0.24, 0.23, 0.22, 0.22 and 0.20.
- **The 1 dB was set after it was known that Brmble passes it.** It was written down on 2026-12-28 from general knowledge, and about an hour and a half later the recordings above were measured for it. But a report of 2026-12-27 already had the level of Brmble: 0.1 dB louder than the microphone when it talks, and as loud as Mumble when it listens. That it was not looked up is something nobody can check, and no commit shows the order. So this guards against a loss that comes later. It is no proof that Brmble was good at a demand it did not know.
- **A loss of 3 dB is found by both.** The limit for one piece is 1.4 dB beside Mumble (it was 1.1 dB before the 24 speakers), and 0.6 dB beside Opus alone.
- **When Brmble has a volume control,** the second rule is checked with that control off, and with it on section 7.5 decides.

**For the owner, in one sentence:** milestone 6 already plans an automatic volume for Brmble, and whether it is then on by default, so that a soft talker is as loud as in Mumble, stays his choice (open question 5 in PLAN.md).

**The chances of a "yes"** (computed from all misses that are known, after every check in this section and in section F):

| | | A rehearsal with ten speakers | The proof |
|---|---|---|---|
| All 170 gates | without the 24 speakers | 0.03 to 0.41 | 0.24 to 0.78 |
| | with them | 0.04 to 0.45 | 0.25 to 0.79 |
| **The 67 gates** | without the 24 speakers | 0.38 to 0.73 | 0.76 to 0.93 |
| | **with them** | **0.42 to 0.78** | **0.78 to 0.95** |

- **The high number** takes every gate as good as it was so far. The numbers in section F were made in that way, and so they are the high end. **The low number** adds half a miss to every gate, because no miss in 60 pieces does not prove that there never is one. The truth probably lies in between. The repairs were made with some of these misses in view, so nearer to the low number is the safer guess.
- **More trials made the low number better.** Eight gates behind the codec were tried fewer than 100 times, and now 151 pieces and 291 mixes: one miss, in five swaps. Untouched speech was judged there with ranges from the nine other speakers, and gave no alarm in 151 pieces. In the 67 three gates are left with only 60 trials, all with tuned Mumble: a bad resampler, lost treble and five swaps.
- **The 24 speakers change little in this table,** because it only counts what was missed so far. What they are for is a new voice: that it lies outside everything seen so far goes from 1 in 11 to 1 in 35, for one measure and one side. What the wider ranges do to the treble is not calculated yet.
- **The scores and the counted false alarms** are taken as passed, because they never came near their limits.
- **Split over the three outcomes of the rehearsal** (computed on 2026-12-29, for the 67 gates with the 24 speakers; the outcomes are in the next table):

  | | Low | High |
  |---|---|---|
  | Passed | 0.42 | 0.78 |
  | Not passed | 0.38 | 0.17 |
  | Failed | 0.20 | 0.05 |
  | The proof, once the rehearsal has passed | 0.91 | 0.98 |
  | Both pass | 0.38 | 0.76 |

  The calculation has the same misses and the same formula as the table above. 52 of the 67 gates are about faults, 6 of them in mixes. The other 15 are the scores and the counted false alarms, and count as passed. For each of the 52, the misses so far give a beta distribution for its true rate. Without a miss, the high number takes a tenth of one. From that follow the chances of at most 3, of 4 or 5, and of more misses in 120 pieces, and for mixes of at most 2, of 3, and of more in 60. "Passed" is the first for all gates. "Not passed" is the second for one or two gates and the first for the rest. "Failed" is what remains. For the proof after a pass, the pieces of the rehearsal are added to what is known of each gate. Gates and pieces count as independent. How much voices differ is not in it, and can only make these chances worse.
- **A bad gate still does not get through:** one that really misses 5.6% passes the proof with a chance of at most 0.04, with 170 gates and with 67. But a bad gate in the other three profiles stops nothing any more. It only shows in the table.

**What the rehearsal decides,** written before there is one. It proves nothing, good or bad. It only keeps us from using up the 64 proof speakers on an instrument that would fail anyway. The demand of the proof is the same after every outcome. So no outcome makes a wrong "yes" more likely, as long as nothing changes afterwards.

| Outcome over the 67 gates | What follows |
|---|---|
| Every gate has at most 3 misses in 120 pieces or 2 in 60 mixes, and the scores and the counted false alarms are within their limits | **Passed.** The proof starts with exactly this code and these limits |
| One or two gates have 4 or 5 misses, or 3 in the mixes, and nothing is worse | **Not passed, and the report says so.** The owner chooses: the proof without any change, knowing the chance, or no proof. After 4 misses the proof passes that gate with a chance of about 0.5, after 5 with 0.3 to 0.4 (computed) |
| Anything worse | **Failed.** No proof with this instrument |

In every case:

1. It is judged once. All 170 gates are published with their misses.
2. Nothing changes between the rehearsal and the proof: no limit, detector, injector, speech or list. If something has to change, it is another instrument. That needs a new rehearsal, with speakers that nobody has looked at.
3. The ten speakers are used up. They can help to set limits afterwards, and never prove anything.
4. Then no speakers are left for another rehearsal. The owner chooses between speech from another source and ten of the 64 proof speakers. With the 54 that remain the proof has 432 pieces and may have at most 13 misses for the same demand (computed), so a good instrument passes less often. **Corrected on 2026-12-29: 54 speakers cannot pass at all.** The proof counts per speaker, and without one miss 54 speakers prove 94.6%, where 95% is demanded. It takes at least 59 (computed with the harness's own rule). So at most five of the 64 can be taken away, not ten.
5. Without a proof there is no "yes" about Brmble. The comparison with Mumble may still be published, with the words "the instrument is not proven". A fault that it finds in Brmble is repaired all the same.

**The outcome, on 2026-12-29: not passed.** One gate has 4 misses where 3 are allowed: five swapped packets at 40 kb/s with 10 ms, in 119 pieces. Nothing is worse. **The owner chose on the same day: no proof now, and the detector is repaired first.** The repaired instrument then needs another rehearsal with new voices. The comparison of Brmble with Mumble may be published meanwhile, as point 5 says. The [README](../../harness/README.md#second-rehearsal-on-the-last-ten-speakers) has all misses, the chance of the proof and the times.

**The order:** the choice of the owner (2026-12-28), the code for these rules, the new ranges, his look at them, the freeze with the count of false alarms and a new declaration in `proof.json`, a review, then the rehearsal, and then the proof.

**One fixed instrument** (chosen on 2026-12-29). The rehearsal and the proof run with the harness as it is in the merge commit of #92, each in its own worktree, and `main` goes on. The other way was to finish all other work on the harness first, such as the measurement of muting. Any repair in it afterwards would have closed the way to the proof.

What it means:

- **The proof holds for that instrument,** and not for the harness as it is on `main` later. The hash that every attempt records says which one it is. It covers the code in `harness/src/brmble_harness`, `harness/rig`, `uv.lock` and `limits.json`.
- **The log may be committed on top.** The proof wants to see the committed result of the rehearsal. So its worktree gets that one commit too. The log is not in the hash, so the instrument stays the same.
- **Brmble is compared with Mumble by that same instrument,** with a newer Brmble. A comparison made with a later harness may not say that its instrument is proven, as long as that one has no proof of its own.

**How a newer Brmble gets into the old instrument** (read in the code, and not tried yet). In the worktree of the proof, `uv run harness compare --commit COMMIT` takes any commit that this repository knows. It builds the program in Docker from `Cargo.toml`, `Cargo.lock` and `crates` of that commit, puts it in `harness/out/brmble`, and mounts it in the rig. So no file in the hash changes. The report names the commit and the hash of the program. It does not name the hash of the instrument, so that has to be written beside the result.

It works as long as the newer Brmble keeps to what the instrument expects. On 2026-12-29 `main` still does, as far as the code says:

| The instrument expects | If that changes |
|---|---|
| The example `brmble-pulse` of `brmble-cli`, with the feature `pulse`, that builds with Rust 1.100 from those three paths | It does not build, and there is no result. `brmble.Dockerfile` is not in the hash, so the Rust version can be raised there |
| `talk` with `--server`, `--name`, `--microphone`, `--loudspeaker`, `--bitrate`, `--packet` and `--mode continuous`, and the command `quit` | The client fails. That counts as a failure of Brmble, so it has to be looked at first |
| The line "Sending: ..." at the end, with packets, their length and kb/s | The comparison stops with an error. It also stops if copies of packets are sent, because then the line is longer |
| Opus with the least look-ahead, without a mode for speech | **Nothing stops.** Some comparisons with Opus alone would then be wrong. Whoever changes this in Brmble needs another instrument |

**It compares Brmble with its default choices.** Noise suppression and copies are off unless they are asked for, and the instrument cannot ask for them. Another bit rate or packet length can be chosen with `--brmble`, but only 40 kb/s in packets of 10 ms is what the proof is about.

#### H. A repair for swapped packets, and three more rehearsals (agreed on 2026-12-29)

The second rehearsal missed one gate by one piece, and the owner chose to repair the detector first (part G). A search on used speech gave one candidate. **On 2026-12-29 the owner said yes to the three questions below.** These rules were committed before any sound of the new speakers was heard or measured.

**1. An exception for the new detector.** The rule that was written before the search said: no more false events than today's detector. The candidate did not meet it. In plain words: it finds swapped packets much better, and it also calls more good sound wrong.

| Measured on used speech, 44 speakers | Today's detector | The candidate |
|---|---|---|
| Five swaps missed, 40 kb/s with 10 ms, 34 speakers that no limit of today's detector comes from | 9 of 263 pieces | **1 of 263** |
| False events, 40 kb/s with 10 ms, packets where the self-test has them, 415 pieces | 0 | 0 |
| The same with the packets at three other places, 1245 pieces | 15 | **19** |
| 40 kb/s with 20 ms, false events | 1 | **3** |
| Recordings of default Mumble, false events | 50 | **351** |
| Recordings of tuned Mumble, false events | 10 | 12 |

The limit of the candidate was chosen on one half of the speakers and tried on the other half, in both directions. So these numbers are blind for that limit. They are not blind for one other choice: that the 2.5 s after a chirp are left to today's detector. That came after looking at false events of both halves.

What was agreed:

- **It is used in one situation only:** 40 kb/s with packets of 10 ms, sent with our own settings of Opus. That is the profile `codec-40k-10ms`, and recordings in which Brmble talks. In every other profile, and whenever Mumble talks, only today's detector counts.
  **Correction of 2026-12-29, after the owner's yes:** for recordings in which Brmble talks this was never tested. Brmble uses another mode of Opus than Mumble, with a look-ahead of 2.5 ms and not 6.5 ms. The search took 6.5 ms for both, so there it compared with the wrong moment and could not report anything. That it added no false events there meant nothing. In the profile `codec-40k-10ms` Opus runs in the mode that Mumble picks, and there 6.5 ms is right, so the table above stands. The new detector is used in that profile only, until it was measured with Brmble's mode as well. What is good enough was written down before that.

  **That measurement was done the same day, and all four demands hold** (*measured*, used speech):

  | Demand, written down before the first number | Own mode of Opus, 415 pieces | Recordings of 2026-12-27, 120 halves |
  |---|---|---|
  | By itself it finds at least half of the planted swaps | 1219 of 2070 | 348 of 600 |
  | Untouched, it adds no more events than today's detector has | 8 against 18, and 11 against 23 with the packets elsewhere | 3 against 11 |
  | Pieces with two or more events: at most one more | 1 against 1, and 4 against 4 | 0 against 0 |
  | Pieces with five swaps that both together miss: no more than today | 0 against 4 | 0 against 0 |

  In the 120 halves of the comparison with Mumble it adds 22 events to the 76 of today's detector. An event there can be real, so those decide nothing. A part of the first column was seen before the run was complete, and nothing was changed. **It stays off there all the same:** it does not count where Mumble talks, so Brmble would be judged with two detectors and Mumble with one.
- **It counts beside today's detector, and never replaces it.** What only the new one saw is shown apart. The numbers of `mismatch` in different profiles may not be compared with each other, and the table says so.
- **One new limit, by a fixed rule:** the lowest limit with which it adds no event to those of today's detector on the 415 untouched pieces of the 44 used speakers, with the packets at 0, 2.5, 5 and 7.5 ms, and 1 dB on top. In the search that is 4.9 dB. If the finished code gives another number, that is explained first.
- **One new count of false alarms** on the ten hours that are kept for it. The demand is the old one: the count may not lead to more than 6 events that are allowed in one hour, as the code works it out from the number of events and their spread between speakers. **If the count is over, this detector is dropped.** There is no second limit and no second count. The chance that it stays within is between 1 in 6 and 3 in 4 (computed).
- **The old counts stay the limit of the gates,** and the new count is written beside them. Otherwise a detector with more false alarms would give itself more room.
- **It cannot make Brmble pass or fail.** `mismatch` decides nothing about a client (part D). The repair is there so that the instrument may say that it sees swapped packets.

**A known weakness: 46 false events after a change of delay.** On the control `stall_delay_recovers` the speech comes 160 ms late for 3 seconds, and then on time again. In 410 pieces the candidate added 46 events in those 3 seconds, where today's detector has 8 in all. In 7 pieces there were two or more, and in none with today's detector. It compares with Opus alone at one delay for the whole piece, and allows 10 ms around it, so with 160 ms it probably compares with the wrong moment (inferred from the code). No gate looks at `mismatch` there. But **in a report about Brmble, what only the new detector saw after a change of delay of more than 10 ms is not to be trusted,** and the report says so. On the other control, `plc_procedure_only`, it added nothing.

**2. New voices from another collection.** VCTK has no unused speakers outside the 64 of the proof. The new ones come from [SLR83](https://www.openslr.org/83/): English of Britain and Ireland, 120 speakers, one microphone for all, stored at 48 kHz with 16 bits, CC BY-SA 4.0 (Demirsahin and others, LREC 2020; read in the paper).

- **A rehearsal is now 30 speakers with 4 pieces each, and 2 mixes that start with each.** It was 10 speakers with 12 pieces and 6 mixes. The number of pieces (120) and of mixes (60) stays, and so do the misses that are allowed. More speakers say more about new voices, and less about a single one. **This is a change of the form after a failure.** The owner was told that, and agreed.
- **The recordings stay the same in number:** 120, of which 60 with tuned and 60 with default Mumble.

**3. At most three rehearsals, with strict rules.**

1. Three lists of 30 speakers are drawn at once, before anybody hears or measures them. Their order is fixed, and they are used in that order.
2. The next list opens only for an instrument that is another one than the one that failed. It was repaired on used speech, reviewed and frozen first.
3. Every rehearsal is logged and published with all its gates, also a failed one.
4. **After two that did not pass everything stops, and the owner is asked.** The third list does not open by itself.
5. A list that was used is used speech. It may help with repairs, and never judges again.
6. The outcomes and what follows from them are those of part G: passed, not passed, failed. The 64 stay closed until one has passed and the owner gives a new go.

**The cause of a failure never changes the outcome.** Failed is failed, and the list is spent, whatever the reason. The other recordings may be named as the cause only at gates on untouched speech, and where the range of the level, the treble or the noise was left. **A planted fault that was missed always counts against the instrument,** however the voice sounds.

**The chance** (computed): that this road ends in a passed rehearsal is about one in two (0.5 to 0.65), and much lower at worst. The count of false alarms weighs most in it. Two other gates had 2 misses in 120 the last time, and this repair does nothing about them. After a pass the proof has a good chance: about 0.99 when each gate stays as it was, and 0.44 in the worst case. The owner was told both.

**How the lists are drawn.** Written before the index with the names was fetched, so with knowledge of the web page and the paper only. `corpus/make_slr83.py` does it, with the names, the texts and the sizes of the files. Nothing about the sound takes part.

1. **Who takes part:** everybody who is not in one of the two Welsh archives. By the paper 101 speakers were recorded in one sound-insulated room in London and 19 in quiet rooms in Cardiff. That those 19 are the 19 Welsh speakers is inferred from the numbers. If there are not 120 speakers in all, or not 101 outside the Welsh archives, nothing is drawn.
2. **A speaker is left out** when all lines together do not give 12 pieces. If fewer than 96 speakers remain, nothing is drawn.
3. **The order:** the archives of women by name, then those of men by name. In each archive the speakers are sorted and then shuffled with `random.Random(20261230)`.
4. **Who is for checks:** all but 90, evenly over that order: with n speakers and c = n - 90, speaker i (from 0) is one when floor((i + 1) c / n) is larger than floor(i c / n).
5. **The lists:** the 90 that remain are dealt in turn over three lists. So every list has as many of each archive as the others, give or take one. Then the same random numbers decide which list is the first, the second and the third.
6. **Who is checked:** of the speakers for checks, the women and the men are shuffled apart. The first three women and the first three men are the 6 of the check. If there are fewer than three women, men take their places. The others are not used.
7. **The lines:** those of a speaker are sorted and shuffled, and taken one at a time until there are 4 pieces, or 12 for the 6 of the check. A line is passed over when somebody earlier in the same list has the same text, without capitals and punctuation. Otherwise two talkers in one mix could say the same. If a speaker then has too few lines, nothing is drawn.
8. **The lists are committed before one file with sound is fetched,** with the size and the CRC-32 that the archive gives for every file. The SHA-256 is added when the files are there.

**What is checked before the first rehearsal, on the 6 speakers only.** They get 12 pieces each, so 72. Nobody listens to the three lists, and nothing about their sound is measured.

| Checked | Demand |
|---|---|
| Real sound at 48 kHz | Energy between 8 and 20 kHz that follows the voice, and no edge at 8, 11 or 16 kHz |
| Noise in the pauses, with the speech at -26 dBFS | Under -63.7 dBFS |
| Hum, clipping, holes above 16 kHz as mp3 makes them | None |
| **The frozen ranges for a whole piece,** in every profile, with 72 recordings of Mumble | **At most 2 of the 72 pieces outside, in each profile** |

In the last one every range counts that the self-test holds an untouched piece against. That includes the level beside the same speech, and it is found in the same way: behind a codec the same speech once more with its packets half a packet later, and in a recording the other variant of Mumble. The outcome is written down in [check.json](../../harness/config/check.json), and without a pass there no rehearsal starts.

If the last one fails, no limit is changed. Then another collection gets the same check, and the owner hears it. When really 1% of the pieces falls outside, this passes with a chance of 0.96, at 3% with 0.63 and at 5% with 0.30 (computed, pieces independent).

**The numbers that the first three demands did not have. Agreed by the owner on 2026-12-30,** before any sound of SLR83 was heard or measured. If the collection does not meet them, it is not used without him. He also agreed to freeze all limits again after the review, with `left_over_db` = 4.9 as the only new one. If the review changes a limit or one of these numbers, this yes does not cover it. Every limit comes by a rule from the 60 pieces of the ten calibration speakers of VCTK, who are used up. So this asks whether SLR83 is as clean as what the harness was made with. There are two sorts. **Of each piece:** hum, holes, clipping and noise. The limit is the worst of the 60 plus a margin, and all 72 pieces have to be within it. **Of the median of the 72:** how the collection was stored. The limit lies halfway between the median of the 60 pieces and that of the same pieces with the damage planted in them. A limit on every piece was tried first, on VCTK only, and it was empty: speakers differ so much there that speech stored at 16 kHz would have passed. The code is `collection.py`, the command `harness collection`.

| Demand | Measure, on the files as they are stored | Limit | Reason, and where it comes from |
|---|---|---|---|
| Energy that follows the voice | Level of 8 to 20 kHz in the 10% loudest windows of 20 ms, minus that in the 10% quietest (medians) | Median: halfway to the damage: stored at 16 kHz, with noise at -80 dBFS | Speech that was stored at 16 kHz has only noise there, and that does not move with the voice. Halfway is judgement, and so is the noise |
| No edge at 8, 11 or 16 kHz | Mean level in the 1 kHz below, minus that in the 1 kHz above, in the loud windows | Median: halfway to the damage: stored at 16 kHz, stopped at 10.8 kHz, stopped at 15.8 kHz | These are half of 16, 22.05 and 32 kHz, and 16 kHz is also where many mp3 files stop (general knowledge, not looked up). Halfway is judgement |
| No hum | Strongest line at a multiple of 50 or 60 Hz up to 400 Hz above what lies around it, in the tenth of the time that has the least | Each piece: worst and 3 dB | The mains have 50 Hz in Europe and 60 Hz in America. The margin is judgement |
| No holes above 16 kHz | Share of the loud windows in which 17 to 20 kHz is more than 20 dB under its own median | Each piece: worst and 2 percentage points | An mp3 encoder leaves the band above 16 kHz out in some windows and not in others (general knowledge, not looked up). It is measured from 17 kHz, because what a filter leaves at its edge would fill the hole: a planted hole was missed with 16. 20 dB and 2 points are judgement |
| No clipping | Events of the clipping detector, with silence as its input | Each piece: 0 | Speech has three equal samples by chance about once in two minutes, so counting those would fail good files. The detector's own rule leaves them out (`detect.clipping`) |
| Noise | Level that 5% of the windows of 20 ms stay under, without what is below 80 Hz | Each piece: -63.7 dBFS | The number of the rule above, from `limits.json`. Not measured as in the self-test: the harness puts digital silence between sentences, so there it could never fail |

What the rule gives (*measured*, 60 pieces of VCTK, with the speech at -26 dBFS):

| Measure | Good speech | With the damage | Limit |
|---|---|---|---|
| Follows the voice, median | 11.6 dB | 1.6 dB | at least 6.6 dB |
| Edge at 8 kHz, median | 2.6 dB | 11.2 dB | at most 6.8 dB |
| Edge at 11 kHz, median | 3.1 dB | 15.9 dB | at most 9.5 dB |
| Edge at 16 kHz, median | -0.2 dB | 14.5 dB | at most 7.1 dB |
| Hum, worst piece | 6.6 dB | 19.4 dB or more with a tone of 100 Hz at -70 dBFS | at most 9.6 dB |
| Holes, worst piece | 0% | 14% or more with holes of 30 ms | at most 2% |
| Clipping, worst piece | 0 | median 4.5 per piece at 1 dB, and none in some pieces | 0 |
| Noise, worst piece | -64.8 dBFS | over the limit in all 60 with noise at -60 dBFS | at most -63.7 dBFS |

With 6 of these 10 speakers in place of all, in all 210 choices: good speech fails "follows the voice" in 7% and the edges never, and damaged speech never passes. The limits come from the same speakers, so on others it can be worse.

**What is weak in it:** the margins are judgement. One speaker with a bad recording does not move a median, so that is seen only if he has hum, holes, clipping or noise. VCTK has another microphone and another room, so a limit can fail without anything being wrong. Then the collection is still not used without the owner, as for the ranges.

**The order:** these rules, the lists, the files, the code with its limit, a review, the freeze, the one count, the check of the 6 speakers, the first rehearsal. Every step that fails its demand stops the rest.

**The outcome on 2026-12-30: the check failed.** So no rehearsal starts, and what comes next is for the owner. No limit was changed. The count of false alarms before it did hold: the second detector adds 2 events in 10.4 hours, and no detector is allowed more in one hour than before ([limits.json](../../harness/config/limits.json)). All 72 recordings of the check were valid on the first try.

| Demand | Limit | Measured | Met |
|---|---|---|---|
| Follows the voice, median | at least 6.6 dB | 41.3 dB | Yes |
| Edge at 8, 11 and 16 kHz, median | at most 6.8, 9.5 and 7.1 dB | 3.8, 2.7 and 2.3 dB | Yes |
| **Hum** | at most 9.6 dB in each piece | **31 of 72 pieces above it, worst 16.7 dB** | **No** |
| Holes, clipping | at most 2%, and 0 | 0 in every piece | Yes |
| Noise | at most -63.7 dBFS in each piece | worst -79.4 dBFS | Yes |
| Frozen ranges behind Opus | at most 2 of 72 outside | 0 in each of the three | Yes |
| **Frozen ranges in recordings of Mumble** | at most 2 of 72 outside | **3 with tuned and 3 with default Mumble** | **No** |

Afterwards these six speakers were looked at again, only to understand it. The outcome stays as it is.

- **There is real hum of the mains, and it is very soft** (*measured*). In three speakers the strongest line is at 100 Hz in all 12 pieces, and it is there in the pauses too. The same measure beside the frequencies of the mains gives less for them: medians of 3.2 to 6.2 dB, against 10.7 to 14.0. In their 30 pieces above the limit the line is at -109 to -103 dBFS with the speech at -26 dBFS, so at least 77 dB under the voice. A louder line, at -82 dBFS and 98 Hz, is in one piece of a speaker without hum. It stands out by only 4.4 dB, so it is not over the limit and probably his voice (*inferred*). A fourth speaker is over the limit in one piece. His strongest line lies at 118 to 122 Hz, another one from piece to piece, so that is probably his voice (*inferred*).
- **The measure compares with what lies around the line, and these files are quiet** (*measured*). Their floor is near -90 dBFS, against -62 dBFS in the calibration pieces, where the strongest line was not softer. There the noise covers it: the worst of those 60 pieces has 6.6 dB.
- **The three pieces are the same in both variants of Mumble, and all are too soft** (*measured*). Mumble makes this speech 4.6 dB louder in the middle (tuned), and these three only 1.6 to 2.0 dB, where the range begins at 2.4. With default Mumble it is 1.4 to 2.2 dB, and the range begins at 2.5. Behind Opus alone no piece is outside. So it comes from the volume control of Mumble, which is always on (*inferred*). What in the speech causes it is not known.
- **The two have nothing to do with each other** (*measured*): the correlation of the hum with the level is -0.08 and -0.11, and the speaker with the most hum has no piece outside.
- **What it would mean for a rehearsal** (*computed*, from 3 of 72, so rough): the gate on untouched recordings of tuned Mumble allows 3 misses in 120. It would get more than that with a chance of about 0.74.

**After that failure: a repair, agreed by the owner on 2026-12-30. It departs from what was agreed before.** The agreement was that no limit would change because of what comes out. This change was made after the outcome was seen, and it makes passing easier. The first check stays a failure in [check.json](../../harness/config/check.json), and its six speakers are used speech now.

1. **The level of one piece by itself is only published,** for untouched recordings of Mumble. Mumble has a volume control of its own, and what that does to one piece is no fault of the instrument. The number of pieces outside the range and their names are in every report. Beside the same speech in the other variant nothing changes: 1.4 dB.
2. **The median of all pieces has to be within the range of a piece:** 2.4 to 8.0 dB for tuned and 2.5 to 7.9 dB for default Mumble. These are the frozen numbers. A loss of 4 dB, planted in every piece of both variants, has to bring the median under the range. That proves it every time.
3. **What the median does not see:** a loss that is in both recordings of fewer than half of the pieces, of one speaker for instance. The range for each piece did catch a part of that. With one speaker 6 dB softer in both variants the median noticed nothing in 16 of 16 tries (*measured* on used speech). A loss that is the same everywhere it sees from about 2 to 3 dB on: 3 dB was missed with tuned Mumble on VCTK (2.42 dB, and the range begins at 2.4).
4. **Planted losses are judged as strictly as before,** with one exception. By itself a planted loss counts only when the untouched piece was inside the range. The others are *apart*: there the loss has to be found beside the same speech. **This exception is only for recordings of Mumble,** and behind Opus alone nothing changes. How many pieces are apart is in the table of every report. In used speech that was 0 of 60 for VCTK and 3 of 72 for the six speakers, in each variant (*measured*).
5. **Hum is a fault only when it is loud enough to matter as well:** the same line of the mains stands out by more than 9.6 dB, as before, and is louder than -77.6 dBFS with the speech at -26 dBFS. This is the only new number. It lies halfway between the loudest line of the mains in the 60 pieces of VCTK (-80.7 dBFS) and the weakest of those pieces with a tone of 100 Hz at -70 dBFS (-74.4 dBFS). It comes from VCTK only, but it was chosen while we knew that the six speakers are under it (-81.9 dBFS at most).
6. **One new check,** on the five speakers who were drawn for checks and were not used: one woman and four men, 12 pieces each, so 60. At most 1 of the 60 may be outside the ranges in each profile, where it was 2 of 72. The level by itself does not count there, and everything else does. The medians of point 2 have to be right for both variants of Mumble. All other demands stay.
7. **If it fails, SLR83 is dropped** and another collection is looked for. There is no third repair. The code has no way around that: after a failure in [check-2.json](../../harness/config/check-2.json) it refuses every rehearsal, whatever a decision in that file says. Every verdict closes the check, also a pass. Its start is written before any of its sound is opened, and after a stop it only goes on with the same recordings and the same instrument.

The chance to pass was computed before the choice: 0.88 when 1% of the pieces is really outside, 0.46 at 3% and 0.19 at 5%.

**The draw** was made under this decision, which names these five speakers and the 60 pieces. It leaves nothing to choose: `make_slr83.py --second-check` repeats the first draw, has to get the lists that are committed, and goes on with the same random numbers. That gave 174 lines. They were committed before one of those files was fetched.

**What the agreement did not say: whether the median also decides in the rehearsals and in the proof.** We took the stricter reading. It decides for tuned Mumble, as everything in that profile, and for default Mumble it is published. So 69 of 174 gates decide, where it was 67 of 170, and the declarations of the coming rehearsals and of the proof name the two new ones. What that costs (*computed*): with whole speakers drawn again from the ten of VCTK or from the six of SLR83, 20,000 times each, the two gates failed in none, for a rehearsal (30 speakers with 4 pieces), for the proof (64 with 8) and for the check (5 with 12). So it takes nothing from the chance to pass that this could show. It says little about a voice that is unlike these sixteen.

The detectors and `limits.json` did not change, so the count of false alarms still holds. The freeze had to be made again, because the limits of the check and the plan of the rehearsal are other ones, and before that nobody could hear the five speakers. It was made on 2026-12-30, after the review. **The order:** this code, a review, the freeze, the 60 recordings, the check, the first rehearsal.

**The outcome of the second check on 2026-12-30: it failed. SLR83 is dropped.** By point 7 there is no third repair, and no rehearsal starts with this collection. One piece of 60 has one event of the clipping detector in the file itself, and the limit is 0. All 60 recordings were valid, and it was judged once ([check-2.json](../../harness/config/check-2.json)).

| Demand | Limit | Measured | Met |
|---|---|---|---|
| **Clipping** | 0 in each piece | **1 event in 1 of 60 pieces, `som09334/2`** | **No** |
| Frozen ranges, behind Opus and in recordings of Mumble | at most 1 of 60 outside | 0 in each of the five profiles | Yes |
| Median of the level | 2.4 to 8.0 dB tuned, 2.5 to 7.9 dB default | 3.98 and 3.97 dB | Yes |
| The same with 4 dB less planted everywhere | under 2.4 and 2.5 dB | -0.02 and -0.03 dB | Yes |
| Hum | not over 9.6 dB and over -77.6 dBFS in the same line | no piece. The loudest line that stands out is at -104.4 dBFS | Yes |
| Holes | at most 2% | 0 in every piece | Yes |
| Noise | at most -63.7 dBFS in each piece | worst -83.5 dBFS | Yes |
| Follows the voice, median | at least 6.6 dB | 40.0 dB | Yes |
| Edge at 8, 11 and 16 kHz, median | at most 6.8, 9.5 and 7.1 dB | 2.3, 3.0 and 2.0 dB | Yes |

- **Everything else held.** That does not change the outcome.
- **Published, as agreed: seven pieces are outside the range of the level by themselves,** the same seven with tuned and with default Mumble. All are too soft, from -0.7 to 2.3 dB (tuned). They are of three speakers, and their names are in the file.
- **By the rules of the first check this one would have failed on more.** Seven of 60 pieces outside is more than was allowed then, and in 25 pieces a line of the mains stands out by more than 9.6 dB.
- **Both checks failed on something in single pieces of the source.** Part I has a filter for that.

#### I. A filter on the source, before a new collection is used (built and agreed on 2026-12-30, not used yet)

Both checks of SLR83 failed on single pieces of the source. At one clipped piece in 132, 60 pieces are all free of it with a chance of about 0.63 (*computed*, from one event, so rough). So a check that wants every piece to be perfect says little about a collection. `harness sieve` measures every file of the source first, and what has a flaw is not drawn. This was tried on used speech only: the ten calibration speakers of VCTK and the eleven speakers of the two checks, 977 files.

**What goes out,** with the limits of the check and no other:

1. A file with a clipped event, or with hum, holes or noise over the limit in the file by itself.
2. All files of a speaker who has hum, holes or noise over the limit in all his files joined.
3. A speaker, only when too few files are left for his pieces. That number has one place, `selftest.PIECES`, where the check and the rehearsals take it too. It has to be enough for every list that is drawn from the collection, and a collection without a number there is refused. One bad file never takes a speaker. In SLR83 about 1 file in 377 was clipped, and at that rate about 30% of the speakers with 130 files have one (*computed*).
4. The collection is refused when more than 10% of the files go out, or a quarter of the speakers. The owner agreed to these two numbers.

**The level is no reason to go out.** It only shows after the volume control of Mumble, so that would be choosing by the outcome.

**How this form was chosen** (*measured*). The limits for hum, holes and noise were made on whole pieces, and the expectation was that they read the voice itself in one short file, so that joined files would be better. The first half is right and the second is not:

- **On untouched speech every file by itself takes 11 of 977 files:** 6 for hum, 3 for noise, 1 for holes and 1 for clipping. That is 4 of 600 in VCTK and 7 of 377 in SLR83. No speaker goes out. Joined to 15, 30 or 60 seconds, or per speaker, only the clipped one goes.
- **In seven of the eleven the filter is wrong, in four it is right.** In the six with "hum" it is the voice: in the pauses of the same file that line is 18 to 61 dB softer, and real hum of the level that was read would be there. The one with "holes" has one loud window of 28 without the highest tones. The three with noise really have a steady floor over the limit, by at most 1.7 dB. The clipped one is real: four samples at full scale. Most people would probably call all but the clipped one good. **Nobody listened to them:** this is from the numbers.
- **But joined files hardly see a flaw that only a part of the files has,** because these measures look at the quietest tenth. The share of the damaged files that is found, with damage planted in used speech:

| Planted | Each file | Joined to 30 s | Speaker as a whole | **As built** | Good files out, as built |
|---|---|---|---|---|---|
| 100 Hz at -70 dBFS, in all files | 98% | 100% | 100% | 100% | - |
| 100 Hz at -70 dBFS, in half of them | 98% | 10% | 0% | 98% | 2 of 489 |
| 100 Hz at -70 dBFS, in a tenth | 99% | 0% | 0% | 99% | 6 of 878 |
| Noise at -60 dBFS, in all files | 99% | 100% | 100% | 100% | - |
| Noise at -60 dBFS, in half of them | 99% | 1% | 0% | 99% | 2 of 489 |
| Noise at -60 dBFS, in a tenth | 100% | 0% | 0% | 100% | 2 of 878 |
| Nothing over 16 kHz in 10% of the time, in all files | 71% | 98% | 100% | 100% | - |
| Nothing over 16 kHz in 10% of the time, in half of them | 74% | 81% | 100% | 100% | 489 of 489 |
| Nothing over 16 kHz in 10% of the time, in a tenth | 69% | 22% | 0% | 69% | 1 of 878 |
| The same in 30% of the time, in all files | 91% | 100% | 100% | 100% | - |
| The same in 30% of the time, in half of them | 88% | 100% | 100% | 100% | 489 of 489 |
| The same in 30% of the time, in a tenth | 90% | 72% | 57% | 95% | 491 of 878 |

- **So the filter takes both:** each file, and the speaker as a whole. It costs about 1% of files that are good or nearly so, and 2% in SLR83. That is a small preference for files with pauses, and it is known now.
- **Its weakest point is holes.** A flaw in a small part of the time is missed in a part of the files. When a flaw is in many files of a speaker, good files of his go out with them.

**The check after it is smaller:** the frozen ranges, the medians of the level, and the medians that say whether the sound is really 48 kHz. Hum, holes, noise and clipping of each piece are still published there, and decide nothing. This does not reopen the second check, which stays failed.

**What the filter hides:** how the harness behaves on a voice with hum or clipping, as real users have. **The 64 speakers of the proof are not filtered.** So a rehearsal is on clean speech and the proof is not, and a passed rehearsal promises a little less. What went out is published with names and reasons.

**What the owner agreed to on 2026-12-30:** the Basque, Catalan and Galician speech of [SLR76](https://www.openslr.org/76/), [SLR69](https://www.openslr.org/69/) and [SLR77](https://www.openslr.org/77/), this filter first, then the draw, then the smaller check, and **one try**. If that collection is refused or its check fails, there is no repair and no second try, and he chooses what comes next. On the same day he put it on hold: only what was already open is finished. The licence and the indexes were read, the download of the archives was stopped at its beginning, and no sound of it was opened or judged.

**Still to do before that collection is used:** the download, lists with the draw spread over the archives of the collection, their number of pieces in `selftest.PIECES` and their names in `selftest.DRAWN_FROM`, a new declaration of the check, a review and a freeze.

## 9. The loop for an AI coding agent

One command, three sizes. [proposal]

```text
cargo xtask audio --quick      # L0 + L1, every edit
cargo xtask audio --full       # adds L2 with cached Mumble results
cargo xtask audio --release    # adds L3, full sample size, fresh Mumble runs
```

- Exit code 0 is a pass, 1 a failed gate, 2 a broken or invalid harness. The agent must not "fix" the engine after a 2.
- Results go to `target/audio/<run>/report.json` with a short `report.md`.
- Mumble recordings are cached by client version, settings, clip and trace. Cached runs serve for quality only; delay is always measured side by side.
- Cost: 300 pairs of 10 s is about 50 minutes of audio per client, profile and direction, when run one after another. Quality runs can go in parallel containers; delay runs cannot.

```json
{
  "status": "fail",
  "engine_commit": "abc123",
  "self_test": "pass",
  "gates": [{
    "id": "events.N2.B-B", "pass": false, "value": 3.1, "limit": 0.5,
    "mumble": 0.2, "first_seen_in": "L1",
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

What a pass does allow us to say: *under these network conditions, with this material, Brmble is measurably no worse than tuned official Mumble within the agreed margins, and has no dropouts.* It does not prove that every person will prefer it.

---

## 11. Reproducing the trials

The scripts are throwaway code, kept in `spikes/audio-research/`. The rig and the detectors have since moved to `harness/` and changed there; the numbers in this document come from the old scripts, which are in the git history.

| File, under `spikes/audio-research/` | Purpose |
|---|---|
| `plc\src\bin\plc.rs`, `plcbench.py`, `clean.py` | Loss strategies |
| `faults.py` | Fault injection |
| Not kept (`mob\`) | Android and iOS build check |

## Not verified

- Official Mumble on Windows with a virtual cable: quality, dropouts and level. Its delay was measured once by another route (02, section D.5), with a possible constant error of one packet.
- The sound of official Mumble through the UDP proxy. The proxy exists (`crates/brmble-testkit`) and the rig has a hook for it (`harness/README.md`), but no recording has been made with both.
- The cause of the 10 ms steps in tuned Mumble.
- Loss results with client 1.5.939.
- Word error rate and AECMOS in practice.
- The 3GPP profile files: I read their description, not the files.
- Dutch material with any metric.
