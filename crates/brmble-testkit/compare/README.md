# The comparison of jitter buffers

This makes the tables in the [README of `brmble-testkit`](../README.md#brmble-sim-compare-jitter-buffers-on-the-same-packets). Exploratory: simulator and model, not the gate of [document 03](../../../docs/research/03-automated-audio-testing.md).

```bash
bash run.sh HARNESS WORK          # everything
bash run.sh HARNESS WORK calls    # one step: speech, calls, starts, reorder or clips
python tables.py results          # only the tables, from the numbers that are here
```

- `HARNESS` is the directory of the audio harness, with its Python environment and its corpus. It is on the branch `feat/m0-harness` (pull request 9) until that is merged.
- `WORK` gets the speech and the sound of the calls, some 20 GB. Neither belongs in the repository.
- `THREADS=8` by default.

The trial with lost packets has its own steps, see [below](#the-trial-with-lost-packets).

## Speech

`results/speech.json` names the sentences of every clip, where the clip is, and the SHA-256 of its samples. `speech.py` chooses them with a fixed seed from the evaluation part of the corpus. A clip counts as the same only if its hash is the same.

The corpus is VCTK 0.92 by Junichi Yamagishi, Christophe Veaux and Kirsten MacDonald, The Centre for Speech Technology Research, University of Edinburgh, under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Only names and hashes of its files are here, no sound.

## Phases and places

An hour of a trace is 5 calls of 12 minutes, which say the same. In `calls.jsonl`, `starts.jsonl` and `reorder.jsonl` every call has:

| Field | Meaning |
|---|---|
| `run` | The number of the call. The line with null is all calls of that receiver together |
| `phase_us` | When the callbacks of the device come, against the packets of the talker |
| `offset_ms` | Where in the trace the call starts |
| `block` | Samples per callback at 48 kHz |
| `report` | All counts in ms of speech, and the delays |

The receivers with the same length of packets get the same calls, so they can be compared in pairs by `trace`, `voice_activity` and `run`.

## Scores

`clips.csv` has one line per clip, call and receiver, so pairs are made by `trace`, `call` and `clip`. PLCMOS v2 and ViSQOL run as in the harness, which checks its models:

| Model | SHA-256 |
|---|---|
| PLCMOS v2 | `c0ad3fc64ef9682b4749c0e96636b41c73b4b30bd123b9348feea06a96895286` |
| ViSQOL lattice | `4bd031d6c95594ae2cd1d471aa6611bff26b3bbf816528431ff1741bcd798dc6` |

The interval of a difference is a bootstrap over the 24 speakers, 4000 draws with a fixed seed. A speaker is drawn with all clips and both calls of each, because what one speaker says is not independent. Until 2026-12-28 the clips were drawn. Of the 24 intervals 16 became wider, and no end moved by more than 0.01.

### Every clip was cut up to 10 ms too late

**All scores that are published here come from clips that began up to 10 ms too late, and they stay as they are.** `brmble-sim` begins its sound with the first callback of the device, which comes a phase later than the speech. The delays in its log count from the start of the speech. `score.py` took them as places in the file. Now it takes the phase off, which it reads from what `brmble-sim` prints, and it stops if a call has none. `test_score.py` checks that with known phases, also with `brmble-sim` itself.

The clip that was scored began too late by the phase of its call: 5 ms with one call, 2.5 and 7.5 ms with two, and 1 to 9 ms with five. On the same call that was the same for every cell. There is 100 ms around each clip, so no speech was cut off.

**What it did to the scores.** The sound of the second exam and of the deciding cells of the trials was made again, and each clip was scored both ways. [measured, 2026-12-29, all on one computer with a processor of AMD. Cut as it was, it gave the published numbers of the exam again: no number in the table below by more than 0.005 off]

- **ViSQOL did not notice.** It aligns the two sounds by itself. No mean moved by more than 0.0001 (N1 for four cells, N3-5 for M72 and MX34).
- **PLCMOS did, without a direction.** One clip moves by 0.09 to 0.17 on average in the exam, and by up to 1.5. The mean of a cell on one kind of loss moves by at most 0.02 there, and in all 33 cases the interval includes zero.
- **So PLCMOS depends on where exactly a clip begins.** A difference between two cells moved by up to 0.03 with the low-delay coder, and by up to 0.06 with the speech coder. The intervals over speakers do not show that. A difference that is closer to its limit than this says little.

**No outcome changes.** Nothing was judged again. This is how far each published number was from its limit, and how much the same number moves when the phase is taken off:

| | Closest to its limit | Published | Limit | Moves by |
|---|---|---|---|---|
| Second exam, rule 1 | Mean against M72 on N4 | +0.245 | 0.15 | -0.004 |
| Rule 5 | Low end of ViSQOL on N3-5 | -0.041 | -0.10 | 0.000 |
| Rule 5 | Low end of PLCMOS on N3-5 | -0.026 | -0.10 | +0.001 |
| Rule 6 | Low end on N1 | -0.002 | -0.10 | 0.000 |
| Rule 8 | Mean against A72 on N3-5 | +0.296 | 0.10 | 0.000 |
| Rule 12 | Mean against A72 on N3-4 | +0.226 | 0 | +0.002 |
| Rule 14 | Low end against A72 on N7 | +0.207 | -0.05 | +0.018 |
| First trial, E43, rule 1 | Mean against M72 on N4 | +0.271 | 0.15 | +0.006 |
| E43, rule 8: not on at 2% loss | Mean against A72 on N3-2 | +0.056 | 0.10 | +0.021 |
| Concealment, rule 2 | Low end of PLCMOS on N1 | -0.018 | -0.10 | -0.001 |
| DRED, rule 1: no gain on N4 | Low end of D90 against A72 | -0.021 | 0 | -0.006 |

**Three single numbers would be on the other side of their limit, all in cells that also failed for something else:**

- **B72, the speech coder with FEC.** Its PLCMOS goes up by 0.04 on every trace but N6, and we do not know why. The low end on N1 goes from -0.135 to -0.073, so it would pass rule 6. It still fails rule 3, which is about delay: 4.0 ms longer than A72 on N1 and N2, with 1 ms allowed.
- **G43, the guard.** Its mean against M72 on N4 goes from +0.149 to about +0.153 and would pass 0.15, and on N6 from +0.156 to about +0.127 and would not. On N5 it fails both ways. The guard also failed rules 1 and 4 of its own, and those have no scores.

**Not made again:** E72, M34, MB72, E43 against M43 and A43, ViSQOL in the trials, and the comparison of `run.sh` with the speech that it had. With the speech of the trial the difference between `brmble` and `mumble-tuned` moves by -0.01 to +0.03. The lowest end of an interval is then -0.094, on N1, and was -0.079. That comparison is exploratory and no gate.

## The trial with lost packets

Which way to send helps most when packets are lost. The result is in the [README of `brmble-testkit`](../README.md#sending-more-when-packets-are-lost).

```bash
python teams.py LOSSY_SIGNALS WORK/traces even   # N5 and N6
bash trial.sh HARNESS WORK {A72,E72,B72,S72,E72w,L72,A43,E43,B43,S43}-deep M72 M43 MB72 MB43
bash trial.sh HARNESS WORK {G43,U43}-deep        # the sender that decides itself, for its part of the verdict
bash line.sh WORK                                # the narrow line
python pack.py WORK results                      # three small files of it
python verdict.py results                        # the rules
python trial.py results                          # all tables
python line.py results/line.jsonl
bash guard.sh WORK                               # the guard that failed, into WORK/results
python guard.py results                          # its rules
python cases.py make WORK                        # who shares which line, into WORK/results
python cases.py show results
```

A cell takes 10 to 20 minutes with 4 threads and has 9 GB of sound, which is removed after scoring. `BIN` is a directory with the programs if they are built already.

**Speech:** the calibration speakers, `speech.py calibration 1440`: 190 clips of ten speakers. SHA-256 of the samples: `6c681636387e3f312a401caa02f3384d1222e54545d532fe5c0748a4651a1701`. `trial.sh` stops if it finds other speech. Every trace has two calls that say the same at two places, so there are 380 scores for each cell. Voice activation, lead 5 ms, callbacks of 480 samples.

**Intervals:** 4000 draws of ten speakers, each with all clips and calls, because what one speaker says is not independent. The rules use these. Ten are few to draw from, so `verdict.py results t` shows the same rules with a t-interval over the means of the speakers.

**Losses:** N1 to N4 are made again with seed 7. N5 and N6 are calls in Microsoft Teams from the [PLC Challenge](https://github.com/microsoft/PLC-Challenge), the archive `blind.tar.gz` of 2022, SHA-256 `8db6de0d66bc10528eef854bde0bd06e29aba757045dad895f2e35e6c340eb71`. They are not in this repository. Only the files with an even number are used here; the odd ones are for the gate, and so are the traces in `traces/`.

### Cells

72 and 43 are kb/s. The listener is our engine, and for M and MB the model of tuned Mumble. Our engine had deep concealment then. That is what `-deep` behind a cell means in the commands above; without it a cell has plain concealment, as the program now.

| Cell | What is sent |
|---|---|
| A72, A43 | The low-delay coder, as now |
| E72, E43 | The same with a copy of the packet from two places back. The listener waits 20 ms longer while more than 3% is lost, until it is less than 1% (over about 2 s). It knows only what a real one can know: a gap in the numbers inside a piece of speech |
| B72, B43 | The speech coder with FEC for 15% loss. The listener waits 10 ms longer by the same rule |
| S72, S43 | The speech coder without FEC, as a control |
| E72w | As E72, but always waiting: a check of the simulator |
| L72 | Copies from one to four places back, and a wait of 40 ms. For information |
| M72, M43 | As A |
| MB72, MB43 | As B |
| G43, U43 | A sender that decides during the call by what the server tells it, with real copies: as A72, and with a copy at 43 while much gets lost. G43 has the guard that failed, U43 has none. They came later, see [below](#a-guard-that-failed) |

### Rules

These were fixed before any score was seen. One more came later, see below them.

1. A candidate wins with a PLCMOS at least 0.15 above M72 on N4, N5 and N6, each with the 95% interval above zero, and above A72 with the interval above zero.
2. Delay with the codec on N4: median and p95 at most 15 ms above M72.
3. Median and p95 of the delay on N1 and N2: at most 1 ms above A72.
4. Gaps and jumps of the delay per minute on N4, N5 and N6: at most 0.5 above M72, or 10% if that is more.
5. For B: MB72 at most 0.10 below M72 in PLCMOS and ViSQOL on N1, and in PLCMOS on N4, with the whole interval.
6. PLCMOS and ViSQOL on N1: at most 0.10 below A72, with the whole interval.
7. If both win it is E, unless B is 0.10 better on N4, N5 and N6.
8. Switch on at the lowest of 2, 5 and 10% loss where the gain over A72 is at least 0.10 with the interval above zero, and at every higher step too. Off at half of that.

E43 is what would be built, so it has to pass all of them by itself: against M72 and A72, and against M43 and A43.

**One rule came later.** After the first scores were seen, E43 was held to rule 5 as well, with M43 against M72: listeners with official Mumble get 43 kb/s while copies are on. It passes: PLCMOS +0.02 [0.01, 0.03] on N1 and +0.01 [-0.01, 0.03] on N4, and ViSQOL -0.02 [-0.03, -0.01] on N1.

If E72w does not bring back the computed part of the missing speech within 5 points, the simulator is wrong and nothing is judged. A slot of 20 ms is lost as a whole, so a copy two places back can restore only the last 20 ms of each gap. `pack.py` computes that from the losses of the whole hour.

| Missing speech that comes back | N4 | N5 | N6 |
|---|---|---|---|
| Computed from the losses | 30.1% | 73.5% | 43.2% |
| Measured | 29.7% | 73.7% | 42.8% |

**Rule 3 was not fair to B**: its coder needs 4 ms more by itself. B does not win without that rule either, because of rule 6.

`verdict.py` was committed with the eight rules before any score was seen, and the scores in a later commit.

### Repaired after a review

The first runs had faults, so all cells ran again with the same seeds. The eight rules did not change, and the outcome did not either. The one that came later, for E43, was added in this repair.

| PLCMOS against M72 | N4 | N5 | N6 |
|---|---|---|---|
| E72, first runs with intervals over clips | +0.25 [0.20, 0.29] | +0.45 [0.40, 0.51] | +0.56 [0.51, 0.62] |
| E72, first runs with intervals over speakers | +0.25 [0.16, 0.33] | +0.45 [0.37, 0.54] | +0.56 [0.48, 0.64] |
| E72, new runs | +0.24 [0.16, 0.33] | +0.45 [0.37, 0.53] | +0.56 [0.48, 0.64] |
| E43, first runs with intervals over clips | +0.27 [0.22, 0.32] | +0.47 [0.42, 0.53] | +0.58 [0.52, 0.64] |
| E43, first runs with intervals over speakers | +0.27 [0.20, 0.34] | +0.47 [0.40, 0.55] | +0.58 [0.50, 0.65] |
| E43, new runs | +0.27 [0.20, 0.34] | +0.47 [0.39, 0.55] | +0.58 [0.50, 0.66] |
| E43, new runs with a t-interval | +0.27 [0.19, 0.35] | +0.47 [0.38, 0.57] | +0.58 [0.49, 0.67] |

- **Intervals** were over clips, as if every clip had a speaker of its own, so they were too narrow. The draws have a fixed seed, so the table comes out the same every time.
- **The listener** in the simulator also knew of losses at the start of speech and in pauses, which nobody can see. No mean score of any cell moved by more than 0.01.
- **The narrow line** left out what Mumble itself puts around the sound, 4 to 7 bytes for each packet, and 2 bytes of the copy. The largest change is 0.9 points of missing speech, for E72.
- **A copy that came before its late packet** was thrown away.
- **`verdict.py`** did not judge E43 by all rules, and did not stop when the check of the simulator failed. **`trial.sh`** took any speech that was there. Neither did harm: the check had passed, and the hash was that of the right speech.

### Small faults that are still there

They stay, because the scores could not be made again exactly without them.

- **The listener waits for copies with all talkers at once**, as long as the one that lost most needs it, and somebody who fell silent keeps their loss. That makes the delay with copies longer, so it is against them. Every call of the trial has one talker, so this only counts for the narrow line with four.
- **A copy can cross the end of an utterance** if the next one begins exactly 200 ms after the last loud sound, because their numbers then follow each other. That is for copies, but all it can bring back is the quiet end of the first one.
- **The last packet of an utterance** is one byte short on the narrow line if its sound is less than 128 bytes, because its length also says that it is the last. That is for A72 and E43 alike, and not for E72.

### A guard that failed

On a line that is full copies can do harm. So a sender would need a guard that stops them there. This one was tried with [`guard.sh`](guard.sh) and does not pass, so **the client has no guard**. It is only in the simulator, in [`guard.rs`](../src/sim/guard.rs).

A sender knows little: every 5 s the server tells how many of its packets arrived, and the pings tell how long the way is. Copies go on when 5% or more is lost and off at 2.5% or less. The guard was fixed before it was built:

- It stops the copies when a report has more than 1.5 times the loss of the last one before them, and at least 5 points more, or when the median ping is more than 40 ms longer.
- They stay off for 60 s, and each next time twice as long, up to 16 minutes. After 10 minutes that went well it starts at 60 s again.

**The rules to pass** were fixed as well, before any score was seen. For one and for four talkers, 2 calls of 10 minutes each, on a line with a queue of 100 ms:

| Rule | One talker | Four talkers |
|---|---|---|
| 1. Line of 0.8 times the need: off again within 10 s, each time | **No**, 10.1 s | **No**, 45 s |
| 2. The same line: at most 2.0 points more missing speech than without copies, and at most 10 ms more median delay | Yes, 15.62% to 14.96%, 148 to 148 ms | Yes, 3.71% to 3.66%, 133 to 133 ms |
| 3. Line of 1.0 with the losses of N4: the same limits | Yes, 5.52% to 5.46%, 48 to 48 ms | **No**, 5.54% to 5.36%, but 33 to 58 ms |
| 3. Line of 1.2 and of 1.5 | Yes | Yes |
| 4. N4 without a narrow line: on for at least 80% of the time that they are without the guard | **No**, 57% | **No**, 40% |
| 4. N5 | **No**, 25% | **No**, 31% |
| 4. N6 | **No**, 18% | **No**, 25% |
| 5. Without the guard, 1 and 2 fail | Yes | Only 1 fails |

**`guard.py` is looser on rule 5 than this text**: it asks that rule 2 fails for one of the two, and then says yes. By the text it is a no for four talkers. It also allows 10.01 s on rule 1, and the guard compares shares that are rounded, so it could miss a rise of exactly 5 points. Neither changes anything here: the longest times are 10.1 and 45 s, and all six rises of exactly 5 points, in calls without a pause, were noticed.

With people who all talk without a pause it is worse. There is no rule for that, because the case was added after the first runs were seen. Missing speech without copies, with the guard, and without the guard:

| Line | One talker | Four talkers |
|---|---|---|
| 0.8, no other loss | 20.1%, 19.4%, 0.2% | 20.3%, **24.4%**, 24.4% |
| 1.0 with N4 | 5.7%, 5.6%, 4.5% | 6.1%, **10.2%**, 12.5% |
| 1.2 with N4 | 5.7%, 5.0%, 4.4% | 5.7%, 4.9%, 4.4% |
| 1.5 with N4 | 5.7%, 4.8%, 4.4% | 5.7%, 4.9%, 4.4% |

**The sound was scored too.** With news that is up to 5 s late the gain over tuned Mumble still has to be 0.15 on N4, N5 and N6 (`verdict.py`):

| PLCMOS against M72 | N4 | N5 | N6 | |
|---|---|---|---|---|
| G43, with the guard | +0.149 [0.070, 0.227] | +0.142 [0.087, 0.199] | +0.156 [0.086, 0.222] | Fails |
| U43, without it | +0.211 [0.133, 0.287] | +0.389 [0.325, 0.452] | +0.525 [0.440, 0.613] | Passes |

What there is to learn from it:

- **Late news is not the problem, the guard is.** Real losses come in bursts, so one report of 5 s often has much more loss than the one before. The guard takes that for harm.
- **One talker on a full line of their own is better off with copies**: 0.5% is missing instead of 15.6%, for 20 ms.
- **Four on one line cannot each guard themselves.** If one stops, the others fill the line, and nobody sees an effect of what they did.
- **The line of a listener is something that no talker can see.** With a line of 0.8 there, copies bring one talker from 17.9% to 13.2% missing speech, and four from 8.6% to 8.7%.
- **The verdict for four talkers rests on talkers who are in step.** All four send at the same moments and in the same order, so the last one gets nearly all the loss: 0, 0, 5 and 81% on the line of 0.8 without pauses. That is not real. On that line the harm for four came from it; on a line of 1.0 harm remains, [see below](#who-shares-which-line). The guard was not run again with talkers who are not in step. It failed with one talker as well, and there is nobody to be in step with.

The guard ran after the playback with real copies was in the engine. What that brings back is what the trial assumed: with copies all the time 4.33, 2.72 and 14.04% is missing on N4, N5 and N6, against 4.32, 2.72 and 14.04% for E43.

### Who shares which line

After the guard failed, [`cases.py`](cases.py) looked at who sees what, and what copies do there. **There are no rules here, and nothing was decided with it.** Here every talker begins at another moment, has a clock that is up to 50 ppm off, and timers of their own for the pings (`--own-clocks`). Each cell is 2 calls of 10 minutes. Copies go on at 5% reported loss and off at 2.5%, without a guard.

Four talkers without pauses on a line of 0.8 times the need now lose 26, 16, 23 and 21%. Copies bring what is missing from 20.3 to 16.7%. In step it went from 20.3 to 24.4%. On a line of 1.0 copies still do harm to four such talkers: 7.3 to 11.7%, and in step 6.1 to 12.5% (with N4, now with N4w).

N4w, N5w and N6w have the losses of N4, N5 and N6 with the delay of N2. "Nonstop" is without pauses. How often a case occurs is a guess [inferred], the rest is measured in the simulator.

| Case | Occurs | What a sender sees | Missing speech and median delay, without copies to with |
|---|---|---|---|
| One talker, a line that loses packets (N3-5, N4 to N6, N4w to N6w) | Often | Loss. The ping is 0 to 18 ms above that of an empty line | 1.1 to 9.9 points less, 17 to 20 ms longer |
| One talker, their line is full of an upload (1 to 10 Mb/s) | Often | 2 to 7% loss, ping 70 to 94 ms longer | 0 to 5.9 points less, 0 to 20 ms longer |
| One talker, the line is too narrow for the voice alone (0.8) | Rare | 17 to 23% loss, ping 72 to 119 ms longer | 15.9 to 1.0%, nonstop 20.4 to 0.9%; 22 ms longer |
| The same, just wide enough (1.0) with N4w | Rare | 6 to 8% loss, ping 29 ms longer, nonstop 119 ms | 6.6 to 4.8%, but **75 to 181 ms**; nonstop 7.0 to 5.1%, 156 to 181 ms |
| Four talkers on one line to the server, 0.8 | Very rare | All see the loss, ping 12 ms longer, nonstop 102 ms | 3.6 to 4.1%, nonstop 20.3 to 16.7% |
| The same, 1.0 with N4w | Very rare | All see the loss, ping 21 ms longer, nonstop 116 ms | 6.6 to 5.2%, but **57 to 159 ms**; nonstop **7.3 to 11.7%**, one of them 7.2 to 15.8% |
| The line of a listener, 1.0 for four voices, one talker with N4 | Rare | Only the loss of their own network. The others see 0% | The others 0 to 0.1%, 38 to 58 ms for all. Nonstop the one with N4 5.7 to 4.4%, the others **0 to 1.8, 2.4 and 2.6%**, 43 to 134 ms for all |
| The same, 0.8, one talker with N4 | Very rare | Only the loss of their own network | The others 3.5 to 4.5%, 132 to 134 ms for all. Nonstop the one with N4 25.7 to 12.3%, the others 18.4 to 25.3%, **one of them 20.9 to 34.2%** |
| The same, 1.0, all four with N4 | Very rare | Only the loss of their own network | 6.1 to 5.1%, 28 to 101 ms; nonstop **6.2 to 8.8%**, 29 to 143 ms |
| The line of a listener is full of a download (5 Mb/s), one talker with N4 or N6 | Fairly often | Only the loss of their own network | That one 7.8 to 5.7% or 25.6 to 16.2%, the others 0.4 points less to 0.3 more, 2 to 3 ms longer |

- **One talker on a line of their own never had more missing speech with copies**, in 40 cells. In one of them the median delay went up by more than 100 ms.
- **The harm is where several voices share a line that they nearly fill themselves.** On the line of a listener no sender can see it.

**Can a sender tell a full line from one that loses packets?** This is about the reports with 5% loss or more. In some of them no ping came back at all. The last two columns are the share of the others whose median ping is more than 30 ms above the lowest:

| Line | Reports | No ping came back | Above the lowest of their own last 2 minutes | Above the ping of the empty line |
|---|---|---|---|---|
| Loses packets, nothing else on it | 2,037 | 12 | 0% | 0% |
| Full of an upload | 1,012 | 0 | 92% | 100% |
| Full of one voice | 1,445 | 10 | 35% | 87% |
| Full of four voices | 2,050 | 138 | 15% | 69% |

- **No ping back in 5 s is a sign of trouble by itself.** It is not in the percentages, because there is no length to compare. It is 7% of the reports with four voices, and less than 1% elsewhere.
- Who talks without a pause keeps the queue full, so the lowest ping of the last minutes is a long one too. The ping of an empty line works better. Here it is the lowest of all calls on that trace, so known afterwards; a client would have to know it from before.
- **It is the wrong question.** A sender who stops on a full line stops where copies help a single talker most, by up to 20 points. That saves at most 4.4 points for four on one line together, and nothing on the line of a listener.

What to keep in mind:

- **The two calls of a cell have the same clocks**, so for four talkers it is one draw of who sends just before whom. There are no intervals; do not read anything into differences of less than about 0.5 points.
- With clocks that are so little apart, talkers change places only over minutes. Within a report of 5 s one of the four still has 70% of all loss (median, nonstop on the line of 0.8). Real packets are less regular before they reach the shared line, so there it is probably less [inferred].
- The queue of 100 ms that drops what comes last, the mild jitter of N2 and the upload are assumptions. The upload is one connection by the rules of TCP Reno, 30 ms away. Wi-Fi that sends again can make pings longer on a line that is not full, and a router that gives every connection its turn can hide a full one [inferred].

### The narrow line

The narrow line is a fixed rate with a queue of 100 ms; what would wait longer is lost. Each packet takes 32 bytes for IP, UDP and the encryption, and what Mumble puts around the sound. "Worse" means more missing speech than without copies, or a median delay more than 20 ms above that.

## Copies inside the present rate, and DRED

Copies pass the trial above but make every talker send more, so they do harm on a full line. This trial asked for two ways that send no more than now. **Neither passed, and nothing of it is in the program.** The rules were in a local commit before any score. That one was never pushed; the commit before this text has them as they were.

| | Outcome |
|---|---|
| **E34:** copies inside 72 kb/s, so 33.6 kb/s twice | **No.** It passed rules 1 to 6, 8 and 9 and failed rule 11. X34, with the repaired concealment and a switch, later passed [a second exam](#outcome-of-the-second-exam) with new speech and losses, but [not the comparison above 8 kHz](#outcome-above-8-khz). Copies stay off |
| **DRED** in 72 and in 90 kb/s (D72, D90) | **No.** Both failed rule 1: no gain on N4 against what we send now, and a small one on N5. Stopped there |

All of it was measured in the simulator with commit `02ba31e11009478dfde4a0604f2e56a8cefd7548` of libopus, from after 1.6.1 and not released. The controls were made again with it. On N6 A72 went from 2.68 to 2.61 and E43 from 3.15 to 3.07; the others moved by at most 0.05. Speech, seeds, traces and calls are those of the first trial. Our side still had deep concealment. So these numbers are not those of the program today, which has libopus 1.6.1 and plain concealment.

### Rules of this trial

Those of the first trial, with E34, D72 or D90 in the place of E43 (rule 5 with 33.6 kb/s, or with D72, heard by the model of tuned Mumble), and:

- Every rule compares cells of this trial, never with stored scores.
- **9. On a full line** (N1, 0.8 and 1.0 times the need, one and four talkers, with pauses and nonstop) E34 and D72 lose at most 0.5 points more packets than A72.
- **10. Time, only for DRED.** Not measured, because DRED stopped before it.
- **11. No restored frame is more than 6 dB louder than the original,** on N4, N5 and N6. A frame has 10 ms. The original is what was said, at the loudest place within 5 ms, and at least -50 dBFS. A frame that is as much too loud without any loss is the coder's own and does not count.

**E34 was thought of after the scores of the first trial were known**, so it had to pass all rules by itself.

### E34

| Rule | N4 | N5 | N6 |
|---|---|---|---|
| 1. PLCMOS against tuned Mumble | +0.27 [0.22, 0.32] | +0.48 [0.39, 0.57] | +0.53 [0.44, 0.61] |
| 1. PLCMOS against A72 | +0.12 [0.10, 0.14] | +0.39 [0.35, 0.43] | +0.45 [0.41, 0.49] |
| 4. Gaps and jumps per minute, tuned Mumble | 51, 250 | 72, 373 | 160, 539 |
| **11. Restored frames that are too loud** | **8 of 2,554** | **15 of 11,126** | **67 of 15,068** |

- **Without loss** (rule 6) it is as good as A72: PLCMOS +0.01 [0.00, 0.03], ViSQOL -0.02 [-0.03, -0.01]. For a listener with Mumble (rule 5) the same: +0.01 [-0.01, 0.02] and -0.02 [-0.03, -0.02].
- **Delay:** 5.6 ms above tuned Mumble on N4 (rule 2), and nothing on N1 and N2 (rule 3).
- **Rule 8:** worth it from 5% loss.
- **A full line** (rule 9) gets no fuller: at most as many packets lost as with A72 in all eight cases. One talker with pauses on a line of 0.8 then misses 0.2% of the speech, and 15.6% without copies.
- **What the scores do not hear:** PLCMOS and our ViSQOL (speech mode) work at 16 kHz, so nothing above 8 kHz counts. There 33.6 kb/s has the right loudness, within 0.2 dB in every band, but not the right detail: from 8 to 12 kHz the signal is 0.6 dB below the error, and 6.9 dB above it at 72 kb/s.

### DRED

A small description of the last speech in every packet, from which a neural network makes the speech again. The least that is of use repeats 80 ms and costs 24 kb/s at 10 ms packets [computed]. It was set once, for 10% expected loss, and not tuned.

| PLCMOS | N4 | N5 |
|---|---|---|
| D72 against A72 | **-0.000 [-0.024, 0.023]** | +0.06 [0.03, 0.09] |
| D90 against A72 | **-0.005 [-0.021, 0.012]** | +0.07 [0.05, 0.09] |
| D72, D90 against tuned Mumble | +0.16, +0.15 | +0.15, +0.16 |

- **Why it stopped before N6 and the other rules.** The rules had this text: "DRED stops early if neither D72 nor D90 is at least 0.15 above M72 on both N4 and N5." **That did not happen:** D72 was +0.156 and +0.153 above M72, and D90 +0.151 and +0.160. We stopped because rule 1 also asks for a gain over A72 on N4, with the interval above zero. Neither had one, so no later outcome could change the verdict. That was a decision during the trial, not a rule from before it.
- It did bring speech back: 10.5 s in one N4 call of 24 minutes.
- **3 to 5% of its restored frames are more than 6 dB too loud**, against less than 1% for E34.
- **For who tries again:** `OPUS_RESET_STATE` also clears the setting for DRED, so it has to be set after every reset. The two faults of 1.6.1 in the [README of the engine](../../brmble-engine/README.md#left-out) are repaired in this commit [read, not tested].

### Too loud after a loss

Rule 11 looks at restored frames only. What somebody hears are all frames, so they were counted afterwards, for information. That does not change the outcome. Frames more than 6 dB louder than the original, per minute of speech, whatever they come from:

| Libopus of this trial | N3-5 | N3-10 | N4 | N5 | N6 |
|---|---|---|---|---|---|
| M72 | 20.3 | 31.4 | 22.9 | 29.3 | 55.9 |
| A72 | 11.7 | 17.1 | 19.5 | 18.4 | 40.0 |
| E34 | 6.2 | 8.1 | 14.5 | 10.2 | 34.8 |

[measured. The fade of the program from 60 to 120 ms is in A72 and E34. M72 is the coder and the concealment of Mumble, without its playout]

- **Most of them are concealed frames,** in every way to send. In the 15 worst of E34 the talker had gone quiet in the gap, and the concealment before the restored frame had talked on.
- **That led to a fault in what we had:** with libopus 1.6.1 our concealment was much louder than that of Mumble. It is [repaired](#concealment-that-is-too-loud).
- **These counts, and that of rule 11, were rounded to 0.1 dB,** so they are slightly low. The worst restored frames are 14 to 17 dB too loud, so rule 11 fails either way.

A new trial of E34 comes after the repair, with rules of its own.

```bash
bash trial.sh HARNESS WORK E34-deep M34          # after the other cells
python pack.py WORK results
python verdict.py results                        # all but rules 9 and 11
cargo run --release -p brmble-testkit --example loud -- E34-deep WORK/trial-speech.wav WORK/traces/N4.json FRAMES.json
```

Rule 11 counts the rows of kind 2 in FRAMES.json, but not those that are as loud without loss. Rule 9 is the mean of `packets_lost` over the two calls:

```bash
for talkers in 1 4; do
    for share in 80 100; do
        for pauses in "" --voice-activity; do
            for way in "--bitrate 72000" "--bitrate 33600 --copies 2 --copy-wait-ms 20"; do     # A72 and E34
                brmble-sim --speech WORK/trial-speech.wav --lead-ms 5 --minutes 24 --runs 2 --receivers brmble \
                    --coder low-delay --talkers $talkers $pauses $way --json \
                    --line-kbps $((102 * talkers * share / 100)) WORK/traces/N1.json
            done
        done
    done
done
```

These commands use libopus 1.6.1. The later one was put in with a `patch` for `opusic-sys`, and that is not kept.

## Concealment that is too loud

Counted on 2026-12-28: how many frames of 10 ms are far louder than what was said, per minute of speech. A frame counts when it is more than 6 or 12 dB above the loudest place of the original within 5 ms.

| Above 6 dB, libopus 1.6.1 | N3-5 | N3-10 | N4 | N5 | N6 | Above 12 dB on N6 |
|---|---|---|---|---|---|---|
| M72 | 10.7 | 15.5 | 14.5 | 14.5 | 25.5 | 6.4 |
| A72 with deep concealment, as the program had it | 14.8 | 25.1 | 29.0 | 24.2 | 66.3 | 19.5 |

[measured with `examples/loud.rs`, the speech and the traces of the trial above]

**The cause:** the neural network of libopus 1.6.1 keeps leftovers of the gap before and starts the next one with them. With the low-delay coder it gets only the last 40 ms of sound, too little to replace them. The maintainer repaired this on 2026-12-07 in 85f943d, 7c734c1, f5247d6 and a8e93f5, which are in no release yet. [read in the source of libopus]

**The repair to judge:** plain concealment by default, which is what Mumble does. The fade between 60 and 120 ms stays.

### Rules for the repair

These were fixed before A72 with plain concealment got any score or count. A72 is now the program with plain concealment, and `A72-deep` is what it was. All of it with libopus 1.6.1, on known traces and the calibration speakers: this is a repair and no exam.

1. **Loud frames**, above 6 dB and above 12 dB, on N3-5, N3-10, N4, N5 and N6:
   - fewer than A72-deep, with the whole interval below zero;
   - the average at most 10% above M72;
   - the upper end of the interval at most 10% of the rate of M72 above it, or 0.5 per minute if that is more. That is what document 03 allows for events.
2. **PLCMOS and ViSQOL** on every trace: the low end of the interval at most 0.10 below M72, as in document 03, section 7.2. The difference with A72-deep is only reported, because these scores reward sound that was made up.
3. **Without loss (N1)** the sound is equal bit for bit.
4. **Missing speech, gaps, jumps and delay** are equal to those of A72-deep. Where the playout takes out a pitch period depends on the sound, so "equal" means: missing speech within 0.1 percentage point, p50 and p95 of the delay within 1 ms, and gaps and jumps together within 0.5 per minute.
5. **Ten talkers who lose the same packet:** the median and the p99.9 of a round in a gap are not longer than with deep concealment.
6. **No new edges:** `concealment_has_no_edges` passes.

For information only: E34 and E43 with plain concealment. The numbers of the trial above are with deep concealment and stay as they are.

If a rule fails, the repair is not merged and the owner decides. The four commits on top of 1.6.1 are no way out: with them N6 still has 40.0 frames above 6 dB per minute, against 25.5 for M72.

**Expected:** all rules pass. PLCMOS comes out about 0.08 lower than A72-deep on N3-10 and 0.03 lower on N3-5, and a little higher on N4, as measured before.

### How to repeat it

After `teams.py`, as above:

```bash
VISQOL=N1,N2,N3-2,N3-5,N3-10,N4,N5,N6 bash trial.sh HARNESS WORK A72 A72-deep M72
mkdir -p WORK/frames
for trace in N3-5 N3-10 N4 N5 N6; do
    for cell in A72 A72-deep M72 E34 E34-deep E43 E43-deep; do
        cargo run --release -p brmble-testkit --example loud -- \
            $cell WORK/trial-speech.wav WORK/traces/$trace.json WORK/frames/$cell.$trace.json
    done
done
python loud.py WORK/trial-speech.json WORK/frames results/loud.json
python loud.py results/loud.json                 # the table of loud frames
python conceal.py pack WORK/trial-speech.json WORK results/conceal.csv
python conceal.py results/conceal.csv results/loud.json                # rules 1 to 4
cargo bench -p brmble-engine --bench playout                           # rule 5: 0 starts against 2
cargo test -p brmble-engine --test loss concealment_has_no_edges       # rule 6
```

### Outcome of the repair

**It passes all six rules.**

| Rule | Outcome |
|---|---|
| 1. Loud frames, per minute | Fewer than A72-deep and not more than M72 on every trace, see the table |
| 2. PLCMOS and ViSQOL against M72 | The lowest end of an interval is -0.02. On average it is above M72 on every trace |
| 3. Without loss | Equal bit for bit |
| 4. Missing speech, delay, gaps and jumps | Missing speech and the delay are equal, gaps and jumps differ by at most 0.07 per minute |
| 5. Ten talkers who lose the same packets | A round in the gap takes 194 to 195 µs at the median and 256 to 263 µs at p99.9. With deep concealment that was 1317 to 1321 and 1748 to 1766 µs. Measured at c2dd7c4 |
| 6. No new edges | The test passes |

| Above 6 dB, per minute (first count) | N3-5 | N3-10 | N4 | N5 | N6 |
|---|---|---|---|---|---|
| A72-deep | 15.0 (14.8) | 25.8 (25.6) | 26.3 (25.9) | 23.7 (23.5) | 66.5 (65.7) |
| **A72, plain** | **10.6** (10.4) | **15.7** (15.3) | **11.4** (11.4) | **14.3** (14.2) | **17.3** (17.0) |
| M72 | 10.6 (10.4) | 15.7 (15.3) | 14.3 (14.3) | 14.3 (14.2) | 25.5 (25.2) |
| E34-deep | 6.1 (5.9) | 7.8 (7.7) | 19.0 (18.9) | 12.1 (11.9) | 56.1 (55.6) |
| E34, plain | 5.8 (5.7) | 7.3 (7.2) | 8.6 (8.6) | 8.2 (8.0) | 14.1 (13.8) |
| E43-deep | 6.5 (6.3) | 8.3 (8.1) | 18.8 (18.6) | 12.9 (12.7) | 55.7 (55.2) |
| E43, plain | 6.1 (5.8) | 7.5 (7.2) | 8.9 (8.8) | 8.6 (8.5) | 15.6 (15.3) |

| Above 12 dB, per minute (first count) | N3-5 | N3-10 | N4 | N5 | N6 |
|---|---|---|---|---|---|
| A72-deep | 2.3 (2.3) | 5.2 (5.2) | 7.2 (7.2) | 5.3 (5.3) | 20.5 (20.3) |
| **A72, plain** | **0.8** (0.8) | **1.8** (1.8) | **1.5** (1.5) | **1.7** (1.7) | **2.8** (2.7) |
| M72 | 0.8 (0.8) | 1.8 (1.8) | 2.4 (2.4) | 1.8 (1.8) | 6.5 (6.4) |
| E34-deep | 0.3 (0.3) | 1.1 (1.1) | 5.2 (5.2) | 2.0 (1.9) | 19.0 (18.9) |
| E34, plain | 0.2 (0.2) | 0.5 (0.4) | 1.1 (1.1) | 0.8 (0.8) | 2.3 (2.3) |
| E43-deep | 0.2 (0.2) | 1.0 (1.0) | 4.8 (4.7) | 2.0 (2.0) | 17.8 (17.6) |
| E43, plain | 0.2 (0.2) | 0.4 (0.4) | 1.2 (1.2) | 0.9 (0.9) | 2.4 (2.3) |

[measured on GitHub's machines with Linux, the loud frames at 6836f60, the first count and the scores at 459f0c6]

- **The first count rounded to 0.1 dB,** so a frame of 6.04 dB did not count. A review found it. Rule 1 passes with both counts, and the test in `brmble-engine` and the file `loud.json` have the right one.
- The table at the top of this section is older. It was rounded as well, and made on Windows, where the same libopus gives other last digits.
- A72 and M72 have the same loud frames where no gap reaches the fade at 60 ms. In longer gaps the fade takes some away.
- E34 is the way with copies at 33.6 kb/s, twice in each packet. It has no scores here.

| Difference | N1 | N2 | N3-2 | N3-5 | N3-10 | N4 | N5 | N6 |
|---|---|---|---|---|---|---|---|---|
| PLCMOS, against M72 | +0.01 [-0.02, 0.03] | +0.01 [-0.01, 0.03] | +0.04 [0.00, 0.06] | +0.06 [0.03, 0.09] | +0.09 [0.06, 0.12] | +0.07 [0.03, 0.11] | +0.04 [0.00, 0.08] | +0.03 [0.02, 0.05] |
| ViSQOL, against M72 | +0.15 [0.12, 0.19] | +0.04 [0.03, 0.05] | +0.13 [0.10, 0.17] | +0.12 [0.09, 0.16] | +0.13 [0.10, 0.16] | +0.17 [0.14, 0.20] | +0.14 [0.11, 0.16] | +0.16 [0.14, 0.19] |
| PLCMOS, against A72-deep | 0.00 [0.00, 0.00] | -0.01 [-0.01, 0.00] | -0.01 [-0.02, 0.01] | -0.01 [-0.04, 0.02] | -0.03 [-0.08, 0.01] | -0.06 [-0.10, -0.02] | -0.03 [-0.06, 0.00] | -0.07 [-0.12, -0.02] |
| ViSQOL, against A72-deep | 0.00 [0.00, 0.00] | -0.02 [-0.02, -0.01] | -0.01 [-0.01, -0.01] | -0.02 [-0.03, -0.01] | -0.05 [-0.06, -0.03] | -0.05 [-0.06, -0.04] | -0.04 [-0.05, -0.03] | -0.12 [-0.14, -0.10] |

[measured, PLCMOS and ViSQOL of 190 clips, each twice. The intervals draw whole speakers]

**The scores are a little lower than with deep concealment,** clearly so on N4, N5 and N6 and for ViSQOL on every trace with loss. That was foreseen for N3-5 and N3-10, but on N4 a small gain was expected and PLCMOS lost 0.06. The rules only report this difference, because these scores reward sound that is made up.

**How this got into the program:**

- **PLCMOS hardly hears loudness,** and it liked the network a little better. On N6 a libopus with fewer loud frames even scored lower.
- **The level check of the harness** looks at a whole piece and at the noise floor, not at each frame in a gap.
- **Our test of edges** uses a held vowel. Nobody goes quiet in it, so talking on is right there.
- **There was a hint:** on N4 the network scored 0.03 below plain concealment. It was written down, and explained with the long gaps.

Now two tests in `brmble-engine` count loud frames where the talker goes quiet in a gap.

## A second exam for copies inside the present rate

E34 failed on rule 11, and that stays a no. The concealment is [repaired](#concealment-that-is-too-loud) since then, and most loud frames came from there. So copies at 33.6 kb/s got one more exam, on losses and sentences that no trial had heard, and **X34 [passed it](#outcome-of-the-second-exam)**. Everything up to the outcome was written before it. **It runs once. A bad result is not repeated, and no limit moves.** All of this was committed before any score of it.

**What is judged is X34:** 72 kb/s as now, and every packet with a copy at twice 33.6 kb/s while the server says that packets get lost. That goes on at 5% and off after three reports in a row with 2.5% or less. There is no guard. A report comes every 5 s, and one with fewer than 100 packets, so mostly silence, is put together with the next. X34 and A72 both have the plain concealment of the program.

### Said before

1. **A rule was quoted wrongly.** The first plan asked that copies are on for 80% of the speech on N4, N5 and N6, as "the old rule 4 of the guard". That rule was about the time that they are on without the guard, and now there is none. It stays as a rule of its own, 13 below.
2. **The switch was changed after the scores of E34 and U43 were known.** In U43 it went off after one report of 5 s with 2.5% or less.
3. **Why:** losses come in bursts, so a bad network has quiet reports too. U43 was on for 61 and 76% of the speech on N4, 60 and 65% on N5 and 90% on N6 [measured]. So it would have failed rule 13 for certain, and at a steady loss of 4% probably rule 12. Three is the smallest of 1, 3, 6 and 12 with which both hold. That was computed from the losses of the first trial and the pauses in the speech, without sound or scores. It has the same reports of at least 100 packets, but not the pings, and the times are of the clips:

    | On, and changes per minute of speech | N4 | N5 | N6 | 5% | 4% | 3% | 2% |
    |---|---|---|---|---|---|---|---|
    | Off after one report | 75%, 3.3 | 66%, 3.2 | 91%, 1.7 | 91%, 1.2 | 62%, 2.4 | 9%, 0.9 | 0%, 0.0 |
    | Off after three | 98%, 0.2 | 92%, 0.9 | 99%, 0.1 | 100%, 0.0 | 98%, 0.1 | 51%, 0.4 | 1%, 0.0 |

4. **What one report would have given:** about +0.19 against M72 on N4, which is the +0.27 of E34 times 70%, so close to the limit of 0.15 [inferred]. That +0.27 had deep concealment. Without it A72 lost 0.06 there, so X34 may be some 0.05 lower as well [inferred].
5. **The price of three:** when a network gets better, copies stay on some 10 s longer, and at a steady 3% they are on for half of the time. They take no more bits, but above 8 kHz 33.6 kb/s has the right loudness and not the right detail. **What that costs a listener is not known:** PLCMOS and our ViSQOL do not hear it. Later the sound up there was [measured, and it did not pass](#outcome-above-8-khz). In what PLCMOS does hear it was a gain against A72: +0.04 [0.02, 0.07] at 2% loss and +0.27 [0.25, 0.30] at 5%, with copies always on [measured, libopus 02ba31e and deep concealment]. 3% was not measured.
6. **After this X34 is frozen.** Any other switch means another exam with other losses.
7. **The scripts were tried first,** to see that they work: one minute of old speech, seeds 301 to 305, and N4 in the place of N5, N6 and N7. The verdict of that was printed and seen, with all counts of rule 11. It is far too little to say anything, and X34 was not changed after it.
8. **What each draw has to show alone was changed after that try,** before any score of the exam:
    1. The author's text asked in rule 1 for a mean of at least 0.15 above M72 in each draw alone.
    2. The try failed that. Its draws were +0.11, +0.15, +0.04, +0.25 and +0.29 on N4, +0.10, +0.53, +0.10, +0.31 and +0.10 on N5, and +0.09, +0.18 and +0.26 on N6.
    3. The coordinator of the work loosened it to 0.10 without knowing that, because at 0.15 a good way fails it too often by chance. The author had not read that part of the output yet, and had only told that rule 11 failed.
    4. The author then read all of it and told the coordinator, who took the 0.10 back.
    5. A reader chose it anew: the same one who chose the limits of rule 11, and who has seen no result. They knew the purpose, how many draws and clips there are, and a guessed spread of 0.04 between draws. They did not know that there had been a clause, nor that a try had failed one. It was taken over as it is.

    **It is easier to meet than the 0.15 for each draw,** and the try would have passed it, with 0.14, 0.15 and 0.13. The reasons of that reader: it asks directly whether there is still a clear gain without the best draw, so one draw of 0.30 and two of 0.075 fail, and three near 0.15 pass. It is 0.10 because leaving out the best one lowers the average by chance alone, and 0.15 a second time would only repeat the main rule. With that guessed spread a true gain of 0.15 fails it in about 9% of the cases with three draws and 2% with five, and one of 0.20 almost never [computed by hand]. If the spread is far above 0.04, that is a finding about the exam and no reason to move the 0.10. So the verdict prints it.
9. **The scripts were repaired after a review, before any score.** Loud frames are now counted on the packets of the simulator: before, speech was encoded on through silence, so that the last two frames of a piece of speech had copies that nobody sends. Missing or broken numbers no longer pass, nothing is rounded before it is compared, and rule 9 counts to the end of the call. No limit moved by that. The numbers of A72 on which the limits of rule 11 were chosen did, on the same old speech and losses [measured]:

    | A72, per minute of speech | N3-5 | N3-10 | N4 | N5 | N6 |
    |---|---|---|---|---|---|
    | a, b, d when the limits were chosen | 10.6, 1.3, 0.8 | 15.7, 2.5, 1.8 | 11.4, 1.5, 1.5 | 14.3, 1.5, 1.7 | 17.3, 3.6, 2.8 |
    | a, b, d now | 10.8, 1.0, 0.5 | 15.1, 1.9, 1.3 | 11.6, 1.5, 1.5 | 14.4, 2.1, 1.4 | 24.1, 4.5, 4.1 |
    | c before the concealment was repaired | 1.9% | 2.1% | 4.8% | 1.6% | 2.1% |
    | c when the limits were chosen | 1.4% | 1.3% | 3.3% | 1.1% | 1.1% |
    | c now | 1.7% | 1.5% | 2.2% | 1.2% | 1.6% |

    **What X34 has to reach in c moved with the repair of the concealment,** and became harder. The tables above this section were counted with the old way.
10. **Rule 11a got a ceiling after that repair,** before any score. With 24.1 on N6 in the place of 17.3, the same 25% would allow 6.0 in the place of 4.3. The author and the coordinator both knew results, so neither could decide whether that is right. The reader who chose the limits got the new numbers of A72 and M72 only, and nothing about X34. They kept the 25% and put a ceiling of 5.0 on it, because in their first answer they had called a limit between 2 and 5 defensible. So the ceiling comes from that answer and not from the new numbers. On the old speech it binds only on N6. They kept e and f as they are.
11. **How `loud.rs` compares with what the program plays.** It has no playout. The sound of the program itself, from the simulator with the real playout, has fewer frames that are more than 6 dB too loud, on the old speech [measured]:

    | A72, a per minute of speech | N3-5 | N3-10 | N4 | N5 | N6 |
    |---|---|---|---|---|---|
    | `loud.rs` | 10.8 | 15.1 | 11.6 | 14.4 | 24.1 |
    | What the program plays | 8.8 | 10.2 | 11.0 | 11.4 | 20.5 |

    All cells are counted with the same measure, so the rules compare like with like. But **the numbers per minute are not what a listener hears.** For M72 this was not compared, because its delay moves within a clip.

    One more difference is known and was left as it is. After a pause of 1 s `loud.rs` starts with a fresh decoder, counted from the last packet. The program counts from where the concealment ended, which is at most 0.12 s later. That is the same for A72 and X34, and plays a part only in pauses of 1.00 to 1.12 s after a last packet that got lost.
12. **M72 now gives up after 11 lost frames** and is silent then, as Mumble does (`iMissCount > 10`, src/mumble/AudioOutputSpeech.cpp:333 of version 1.5.939), and the next packet gets a new decoder. Before, `loud.rs` concealed for as long as the gap was. Only N4, N5 and N6 have gaps that long. Most numbers of M72 went down by it, which is harder for X34 [measured, old speech, per minute]:

    | M72: a, b, d, e, f | N4 | N5 | N6 |
    |---|---|---|---|
    | Without giving up | 15.9, 2.9, 3.4, 2.1, 0.7 | 14.3, 2.1, 1.4, 1.2, 0.2 | 32.0, 6.5, 7.1, 3.1, 2.1 |
    | As it is now | 14.7, 2.1, 2.5, 1.8, 0.6 | 14.6, 2.1, 1.4, 1.2, 0.2 | 32.0, 5.9, 5.9, 2.3, 1.2 |
13. **What was seen of X34 in the last try,** the one of commit 05416eb, before any score of the exam: its delay, gaps, lost packets, silence and share with copies on, and whether its PLCMOS and loud frames were above or below those of A72 and M72. How much, and which of those rules it met, was hidden. It was again one minute per draw of old speech. Neither X34 nor a rule was changed after it.

### What is new in it

| Part | New | What it says |
|---|---|---|
| N3-4 (a steady 4%), N3-5, N3-10 and N4, seeds 101 to 105 | Other losses of the same kinds | That seed 7 was not luck |
| N5 and N6 from the validation set of 2022 of the PLC Challenge: 509 pieces with 79.3 minutes and 296 with 46.2 | Real losses that were in no trial | The strongest part. The same kind of calls, in Microsoft Teams |
| N7, the 143 pieces of that set with a burst longer than 320 ms, 22.3 minutes | The same | Copies cannot fill such bursts, so only that they do no harm |
| Speech: all calibration sentences that the first trial left, 111 clips with 218 sentences and 12.3 minutes | New sentences, **the same ten speakers** | Nothing about other voices. The evaluation speakers stay closed |

- **The validation set** is the folder `test_train/test/lossy_signals` in `plc2022/split/test_train.zip` of the [PLC Challenge](https://github.com/microsoft/PLC-Challenge), 966 files. SHA-256 over the lines "name losses" in the order of their names: `fbbfe8e6bc4575275194d7454d6d4505a33519a596497e3a6d10fcec30ff1e92`. 14 pieces that are also in the blind set are left out, and 4 others have no loss. The script checks all these counts, and the hash of the blind set. The others are put behind each other in a random order, so where two meet a burst can be longer. That was so in the first trial too. Before this text, nothing was looked at but these counts.
- **Draws:** a call has 14 minutes. There are five for the five seeds, five from N5, three from N6, and one from N7, N1 and N2.

### Rules of the second exam

X34 is compared with A72 and with M72, tuned Mumble that hears A72. MX34 is tuned Mumble that hears X34. All are made again here. Intervals are 95%, over whole speakers. All draws of a kind of loss count together, unless a rule says otherwise. The percentiles of the delay are the mean of those of the draws.

- **1. It helps.** As rule 1 of the first trial on N4, N5 and N6: PLCMOS at least 0.15 above M72 with the interval above zero, and above A72 with the interval above zero. **New: no single draw carries it.** Take the mean of each draw, leave out the highest, and average the others with equal weight. That is at least 0.10 above M72.
- **2, 3, 4 and 6:** as in the first trial, with X34 as the candidate.
- **5. For who has Mumble:** MX34 at most 0.10 below M72 with the whole interval, in PLCMOS and ViSQOL on N1 and on N3-5, and in PLCMOS on N4.
- **8. The switch is at the right place:** on N3-5 and N3-10 PLCMOS is at least 0.10 above A72, with the interval above zero.
- **9. On a full line** X34 loses at most 0.5 points more packets than A72: N1, a line of 0.8 and 1.0 times the need, one and four talkers, with pauses and nonstop. The packets are counted as the server does, pings too, until the end of the call. Around the Opus data the line counts 32 bytes of headers and encryption, and the voice format of Mumble before 1.5. That of 1.5, which the program now speaks with new servers, is 4 to 5 bytes longer. It is the same for all cells, so it stays like this. **New:** on a listener's line with room for exactly four voices, where one of the four has the losses of N4, each of the others misses at most 0.5 points more speech. Everybody has a clock of their own.
- **11. Not too loud.** All frames of speech count, whatever they come from, per minute of speech, on each of N3-5, N3-10, N4, N5 and N6:

    | | What is counted | Against M72 | Against A72 |
    |---|---|---|---|
    | **a** | Frames more than 6 dB louder than the original | The whole interval below 0 | Average at most 0, upper end at most 25% of what A72 has there in this exam, and never more than 5.0 |
    | **b** | Those of a that are above -30 dBFS | The whole interval below 0 | Average at most 0, upper end at most 1.0 |
    | **d** | Frames more than 12 dB louder | The whole interval below 0 | Average at most 0, upper end at most 0.5 |
    | **e** | Moments of three or more frames of a in a row | At most as many, with the allowance of rule 4 | The same |
    | **f** | Frames more than 18 dB louder | At most as many, with the allowance of rule 4 | The same |

    **c.** The share of the restored frames that are more than 6 dB louder is at most that of A72's first good frames after a gap. The allowance of rule 4 is 0.5 per minute, or 10% if that is more. For this rule M72 is the coder and the concealment of Mumble without its playout, as in `loud.rs`. Frames count within the clips, because the limits were chosen on numbers like that.
- **12. It does not flutter:** on N3-4 and N3-5 at most 2 changes per minute of speech, which here is the length of the clips, gaps and jumps as in rule 4, and PLCMOS not below A72: the mean is at least equal, and the interval is above -0.05.
- **13. It is on when it should:** for at least 80% of the speech on N4, N5 and N6, by the length of the clips, and never on N1. The share of what is sent is printed next to it.
- **14. No harm in long bursts:** on N7 PLCMOS as in rule 12.
- **15. No packet is larger** than the one of 72 kb/s in its place. That is the test `the_switch_never_sends_more_than_without_copies`.

Rule 7 chose between two ways and rule 10 was about DRED, so there are none.

**Some rules are checks and no evidence.** Rule 13 and the changes per minute of rule 12 are nearly true by construction, because the switch was chosen so that they hold. So are 6, 9 and 15, and 3 and 5 on N1: without losses X34 is A72, and it never sends a larger packet.

### Outcomes

- **Passed:** every rule holds.
- **Not passed:** at least one does not.
- **Undecided:** no rule fails, but in rule 11 an upper end against A72 is above its limit while the average is not, or c has no frames to compare. Or a check failed, and then nothing is judged:
    - **Everything is there,** once: every cell, trace, draw, clip and case of the full line. Every number is one. Everything was made from the same commit, programs, speech and losses.
    - **The speech** has its hash.
    - **The simulator** brings back as much missing speech as follows from the losses, on N4, N5 and N6, if it always waits for copies (E72w). At most 5 points apart, as in the first trial.

**A job that breaks down** has ended with an error or without its files, and nothing of its scores was printed. It runs again, at most three times, and the outcome says how often that was. A job that gave its numbers never runs again, also not after a failed check.

**A try of the scripts** (`exam.py try`) leaves out the check of the simulator, because it has too little speech for that. Its outcome is always "try" and never one of the three. `test_exam.py` tries the verdict with something wrong on purpose each time, and just below and above the limits of 11a.

**For the report, without any say in the outcome:** N42, which is the losses of N4 with the delays of N2; the delay of X34 and A72 on N5 and N6; the energy above 8 kHz while copies are on; frames that are too loud in the 400 ms behind each clip, where voice activation holds on and a gap can go on; and frames of silence where the original has speech, per minute. A listener hears those as holes, and of the rules only the ones with PLCMOS see them. Silence is below -60 dBFS while the original is above -45 dBFS, which is where voice activation begins here.

**About rule 11:**

- **Who chose its limits:** a reader who had seen what is counted and what A72 has now, and no result of any way with copies. In their words the kind of limit can be defended, but the exact numbers are a judgement: no listening test stands behind them.
- **If an interval over ten speakers is wider than its limit,** the limit does not move. Then the outcome is undecided, and that is not a pass.
- **"Average at most 0" against A72** is more than "not noticeable", as that reader said. It stays, because that is what was agreed: copies have to be better, not only equal.
- **e and f were added** because that reader saw that a, b and d count frames and not moments, and that nothing held back the extreme. Their form was chosen without looking at any number of E34. The author of this text knew none then and looked none up, but did know that the worst restored frame of E34 was 17.2 dB too loud, so just below f. Only the try in point 7 above showed some, after the form was chosen.
- **With 0 as the limit** in the place of these, E34 would have failed on its known scores: b on N6, and d on N4 and N6. The reader was not told.

**The numbers 2, 80% and 0.05, and 0.10 in rule 8,** are the author's choice, made with the scores of E34 and U43 known. By those rules 8 and 13, and rule 12 on N3-5, are likely to pass.

**What a pass would not show:** whether real lines behave like this, whether other voices do, whether somebody hears the difference above 8 kHz, and whether a real Mumble client plays the packets. So copies stay off until those are known.

```bash
python speech.py calibration 840 WORK/exam-speech.wav \
    9fd9179cba0322720a633038787fbdaa5d1e65cbdf52b9305320c46e9a55fc32 190
python -I exam_traces.py BRMBLE_NETPROXY VALIDATION BLIND WORK/traces     # both only the files NAME_is_lost.txt
cargo build --release -p brmble-testkit --bins --example loud
bash exam.sh HARNESS WORK                                                 # with rule 15
python exam.py pack WORK results
python exam.py results
```

### Outcome of the second exam

**X34 passed: every rule holds.** On losses and sentences that no trial had heard, it gives speech that PLCMOS likes better than that of tuned Mumble and of what the program sends now, and it is not too loud after a loss.

**What this does not say:** it was measured in the simulator only, with the same ten speakers as before. Copies cost 20 ms of delay while they are on. Somebody who listens with Mumble has a small real loss at 5% of random loss. Real lines, the sound above 8 kHz and a real Mumble client were not tested. The sound above 8 kHz was measured after the exam, and that was [not passed](#outcome-above-8-khz). **So copies stay off.**

The exam ran once, on 2026-12-28 with commit 6fce28d, on eight machines of GitHub (run 52291693143). No job had to run again. The losses had the hashes that were published before, and the check of the simulator was at most 1.02 points off. `python exam.py results` prints the verdict with its numbers; the table of missing speech comes from the same files. All of it is measured.

**The exam compared X34 from machines of AMD with A72 from machines of Intel,** and M72 from both. Nobody knew that then, and it came out with check 7 of [above 8 kHz](#above-8-khz). The encoder of libopus uses two approximations that the makes round in different ways, so the same program makes slightly different packets. [`exam-makes.json`](results/exam-makes.json) says which file is from which make.

- **It is small in what rule 11 counts.** With A72 and M72 made on AMD as well, no count of a loss moves by more than 2 loud frames or moments, or by more than 4 silent frames. The largest are 94 to 92 frames above 12 dB and 9,691 to 9,687 silent ones, both of A72 on N6. [measured: runs 52422447479 and 52425259656]
- **Single frames can differ a lot.** On AMD 0.8% of all frames that were sent are more than 0.1 dB off and 0.06% more than 1 dB. A few concealed ones are silent on one make and not on the other. [measured, same runs]
- **Rule 11 would have the same outcome** [inferred from those counts, the rule was not computed again].
- **The scores of PLCMOS hardly depend on it.** With all four cells made on one computer of AMD, no number that a rule about scores uses moves by more than 0.005. The low end of X34 minus A72 on N7 goes from 0.207 to 0.212. No mean of A72 on a kind of loss moves by more than 0.003, one of M72 by at most 0.001, and those of X34 and MX34 stay the same. A single clip of A72 moves by up to 0.24, in PLCMOS or ViSQOL. [measured after the exam, on 2026-12-29. The exam was not judged again]

**It helps** (rule 1, PLCMOS of X34 minus that of the other):

| | Against M72 | Against A72 | Each draw against M72 | Without the best draw | Spread of the draws |
|---|---|---|---|---|---|
| N4 | +0.245 [0.202, 0.298] | +0.162 [0.129, 0.202] | 0.244, 0.243, 0.235, 0.228, 0.274 | +0.238 | 0.017 |
| N5 | +0.477 [0.418, 0.538] | +0.417 [0.358, 0.478] | 0.559, 0.496, 0.454, 0.471, 0.406 | +0.457 | 0.056 |
| N6 | +0.521 [0.475, 0.565] | +0.501 [0.457, 0.545] | 0.511, 0.502, 0.550 | +0.507 | 0.026 |

What a draw has to show alone was changed before the exam, see point 8 above. That made no difference: every draw is above 0.15 too.

**It is not too loud** (rule 11). For X34 the frames per minute of speech, then how much more than A72 that is with its interval, and the limit of the upper end:

| | a, more than 6 dB | b, those above -30 dBFS | d, more than 12 dB |
|---|---|---|---|
| N3-5 | 1.6, -5.0 [-5.9, -4.0], 1.7 | 0.0, -0.8 [-1.0, -0.6], 1.0 | 0.0, -0.7 [-1.0, -0.4], 0.5 |
| N3-10 | 2.6, -9.6 [-11.5, -8.0], 3.1 | 0.1, -1.6 [-1.9, -1.3], 1.0 | 0.1, -1.3 [-1.7, -0.8], 0.5 |
| N4 | 5.9, -2.5 [-3.3, -1.8], 2.1 | 0.7, -0.7 [-1.2, -0.2], 1.0 | 0.8, -1.0 [-1.5, -0.5], 0.5 |
| N5 | 4.7, -5.1 [-6.4, -3.7], 2.4 | 0.4, -1.0 [-1.5, -0.6], 1.0 | 0.3, -0.8 [-1.2, -0.5], 0.5 |
| N6 | 18.2, -4.0 [-7.0, -1.2], 5.0 | 2.6, -1.1 [-2.3, +0.1], 1.0 | 2.8, -1.3 [-2.8, +0.2], 0.5 |

Against M72 all these intervals are below 0, and c, e and f hold everywhere. The ceiling of 5.0 made no difference.

**The other rules:**

- **2.** The delay on N4 is 10.6 ms above that of M72, of the 15 that are allowed.
- **4.** X34 has 50, 78 and 184 gaps and jumps per minute on N4, N5 and N6, and M72 253, 362 and 563.
- **5.** MX34 is at most 0.041 below M72 with the whole interval, of the 0.10 that is allowed.
- **8.** PLCMOS is 0.296 above A72 on N3-5 and 0.610 on N3-10.
- **9.** A full line loses at most 0.01 points more packets than with A72.
- **12.** The switch changes 0.15 times per minute at a steady 4%, and 0.08 times at 5%. PLCMOS on N3-4 is 0.226 above A72.
- **13.** Copies are on for 98, 90 and 99% of the speech on N4, N5 and N6, and never on N1.
- **14.** PLCMOS on N7 is 0.303 [0.207, 0.417] above A72.
- **3, 6 and 15** hold, nearly by construction.

**Missing speech, and the delay with the codec:**

| X34, A72, M72 | N3-4 | N3-5 | N3-10 | N4 | N5 | N6 | N7 |
|---|---|---|---|---|---|---|---|
| Missing, % | 0.3, 4.0, 5.3 | 0.4, 5.0, 6.3 | 1.3, 10.1, 11.4 | 4.6, 6.4, 8.0 | 3.1, 9.3, 10.6 | 16.3, 27.3, 29.0 | 25.3, 32.9, 34.8 |
| Delay p50, ms | 48.1, 28.1, 37.5 | 48.1, 28.1, 37.5 | 48.1, 28.1, 37.5 | 48.1, 28.1, 37.5 | 44.1, 24.1, 37.5 | 44.7, 24.7, 37.5 | 48.1, 28.1, 37.5 |

**Say this with it:**

- **Copies cost 20 ms of delay** against A72 while they are on. No rule limits that: rule 2 only looks at M72.
- **There is a small real loss for who listens with Mumble.** On N3-5 the ViSQOL of MX34 is 0.033 [0.026, 0.041] below that of M72. PLCMOS shows no difference there: +0.001 [-0.026, +0.029].
- **N6 stays bad.** With X34 16% of the speech is missing, and there are 264 frames of silence per minute where the original has speech. A72 has 27% and 420.
- **The same ten speakers.** The sentences are new, the voices are not.
- **Only in the simulator.** The losses are fixed, so they do not react to what is sent. Mumble is our own libopus with Mumble's rules for playing, on our packets.
- **Behind the clips** X34 has slightly more frames that are over 6 dB too loud than A72: 35 against 29 on N3-5, and 37 against 33 on N4, in all calls together. None is over 18 dB.
- **With the delays of N2,** the losses of N4 give X34 +0.139 [0.096, 0.188] against M72 and +0.164 [0.137, 0.197] against A72.
- **PLCMOS and ViSQOL do not hear** what 33.6 kb/s costs above 8 kHz. Only the loudness there was measured in the exam, and it is right to 0.1 dB. More was measured [later](#outcome-above-8-khz), and that did not pass.

## Above 8 kHz

**[Not passed](#outcome-above-8-khz), so copies stay off.** The exam could not say what copies do to the sound above 8 kHz, and this comparison was made for that. Whether somebody hears the difference is still not known. **What is compared, and by which rule, is in [`above-8-khz.md`](above-8-khz.md).** All versions are from before any L, S or T of X34 or MX34:

```text
SHA-256 db0567341100b9dfd95c228ae640a880ce480d8e2ef7da314ac316514e5a346b  the rule, with check 7 for each make of processor
SHA-256 894ebf8badbba3983665644e64952b34f33f35b0eb5a933a28595e6822979ae0  the rule from 2026-12-28 on, commit 6607457
SHA-256 37be8dba5aa1ec8e06e2a95213d7a69c5b39fe23690be52577be00b1df67322f  the same rule, commit 7fdb50e
SHA-256 24a577fe1dacb5562a4ada8029ca868390e0ca4380139aa6a782dad336c819ed  the first version, commit 67c69e7
```

The first version was written before there was any script. It could never give an answer, and the page says why, what changed and what that costs. The owner agreed to the change on 2026-12-28, before any real number. **Between 7fdb50e and 6607457 only two sentences differ, and nothing that decides.** The page said that speech is sent "above -45 dBFS", and now has the number that the program uses. And it says that a verdict only counts from the workflow.

**The newest version changes check 7, after that check was not good.** The page says why and what had been seen by then. The owner agreed to this version on 2026-12-29, before any L, S or T of X34 or MX34 had been seen.

The hashes are of the file with line ends of one character, as in the repository. If it is another one now, the rule was changed afterwards.

**The scripts came after the first version, and had only heard made-up sound when the second was written.** `above.py` measures and decides, `above_checks.py` has the checks, `above_visqol.py` the second witness, and `above_run.py` runs all of it in two steps:

```sh
python above_run.py HARNESS WORK speech    # once, for all steps
python above_run.py HARNESS WORK seven     # on Intel, for check 7
python above_run.py HARNESS WORK checks    # this and the next one on AMD
python above_run.py HARNESS WORK verdict   # and the names of checks that were not good
```

- **HARNESS and WORK** are as for `exam.sh`, and the traces are those of `exam_traces.py`. N3-3 is made from N3-5 here.
- **`checks` cannot give a number of X34 or MX34.** It asks for their sound on one trace only and looks at its place in time. The function that measures refuses both until `verdict`, and that one refuses without `checks`.
- **`verdict` prints nothing before it has all numbers,** so a run that breaks down has shown none.
- **The speech is made once,** and every machine gets that file. Its hash is that of the samples.
- **Check 7 compares what the exam wrote down of each file,** and not the file: what it counted, and a hash of which frames there are. The log only says good or not good. Which files were not the same is in `checks.json`.
- **On GitHub** the workflow `Above 8 kHz` does the two steps, only by hand and only on `main`. `verdict` wants the number of the run of `checks`, the hash that it printed, and the names of the checks that were not good. For check 7 it first asks for a machine with a processor of Intel, and everything else runs on AMD.
- **The checks ran twice and `verdict` once.** Run 52394362641, with the rule of commit 6607457: check 7 was not good and all others were, only 8-12 kHz is judged, and ViSQOL may speak. Run 52488669334, with the newest rule: all were good, and the rest was the same. The verdict came after that one, see [the outcome](#outcome-above-8-khz). [measured]
- **A verdict only counts from that workflow;** one that was made by hand does not. It keeps the outcome as an artifact before it prints it, and it runs no second time. The outcome goes to `results/above-8-khz.json`, because artifacts are deleted after 90 days. That file is there now, so both the workflow and the script refuse another one.
- **What is no number is no pass.** If a score, a difference or an end of an interval is not finite the outcome is undecided, unless an average is above its margin somewhere else.
- **In the part with playout,** which has no say, frames are left out in which one of the two skipped or repeated something, and the report says how many. Many of those are where packets were lost, so both look better there than they sounded.
- **`test_above.py`** tries this on sound that `made_up.py` makes. However X34 sounds there, `checks` prints and writes the same.

### Outcome above 8 kHz

**Not passed: 7 of 36 averages are above their margin.** So the leaner copies, twice 33.6 kb/s in the place of 72, stay off. This is not run again and no margin moves.

It ran once, on 2026-12-29 with commit 75ea721 (run 52509717691, attempt 1), after the checks of run 52488669334. All checks were good. The outcome is in [`results/above-8-khz.json`](results/above-8-khz.json), byte for byte as the workflow wrote it. That file has the 36 comparisons, and the sums behind them for X34 and MX34 but not for M72. What stands below about ViSQOL, the bands that were not judged and speech without losses comes from the text report of the same run. All numbers of this section are measured, in the simulator, where it does not say otherwise.

**What the three measures mean.** Each says how far the sound is from the original, so less is better:

- **L:** how far the loudness of the whole band is off, over blocks of 40 frames.
- **S:** the same for four pieces of the band apart. It says whether the loudness is spread over the band as in the original. That is called detail below.
- **T:** the share of single frames of 10 ms whose loudness is more than 6 dB off. That happens mostly where a packet was lost.

**S from 8 to 12 kHz, minus tuned Mumble (M72), in dB.** The margin is 0.5, for the average and for the upper end of the interval:

| Loss | X34, who listens with Brmble | | MX34, who listens with Mumble | |
|---|---|---|---|---|
| N3-3 | +0.482 [+0.369, +0.581] | upper end above | +0.539 [+0.442, +0.630] | **average above** |
| N3-4 | +0.594 [+0.413, +0.755] | **average above** | +0.714 [+0.567, +0.860] | **average above** |
| N3-5 | +0.495 [+0.316, +0.652] | upper end above | +0.655 [+0.519, +0.790] | **average above** |
| N4 | +0.552 [+0.400, +0.688] | **average above** | +0.694 [+0.550, +0.829] | **average above** |
| N5 | -0.029 [-0.259, +0.189] | holds | +0.512 [+0.398, +0.638] | **average above** |
| N6 | -1.023 [-1.340, -0.738] | holds | +0.281 [+0.193, +0.386] | holds |

- **All seven are S:** two of X34 and five of MX34. Two more of X34 do not hold either, because the upper end is above the margin. The other 27 hold.
- **L and T hold everywhere,** for both listeners and on all six losses.

**L and T from 8 to 12 kHz, minus tuned Mumble.** The margins are 0.5 dB and 1 percentage point:

| Loss | L of X34, dB | L of MX34, dB | T of X34, points | T of MX34, points |
|---|---|---|---|---|
| N3-3 | -0.152 [-0.186, -0.117] | +0.039 [+0.026, +0.050] | -1.322 [-1.507, -1.106] | +0.098 [+0.024, +0.166] |
| N3-4 | -0.340 [-0.405, -0.277] | +0.047 [+0.029, +0.063] | -2.732 [-3.147, -2.308] | +0.124 [+0.029, +0.220] |
| N3-5 | -0.446 [-0.524, -0.379] | +0.043 [+0.022, +0.062] | -3.491 [-3.995, -3.035] | +0.156 [+0.047, +0.256] |
| N4 | -0.145 [-0.168, -0.125] | +0.076 [+0.059, +0.091] | -1.385 [-1.481, -1.287] | +0.102 [+0.002, +0.229] |
| N5 | -0.787 [-0.983, -0.647] | +0.037 [+0.014, +0.056] | -5.892 [-7.127, -5.011] | +0.161 [+0.007, +0.325] |
| N6 | -1.535 [-1.761, -1.324] | +0.033 [+0.010, +0.057] | -10.781 [-12.316, -9.506] | +0.197 [-0.024, +0.376] |

- **X34 is better than tuned Mumble in L and T on all six losses,** and on N6 in S too, each time with the whole interval. On N5 no difference in S was found.
- **MX34 is better in nothing.** It is worse in L and S on all six losses and in T on five. In L and T that is far within the margin.
- **Why, probably:** fewer bits cost detail all the time, and a copy only helps where a packet was lost. With few losses the first weighs more, and with many the second. Who listens with Mumble has the cost and does not use the copies. [inferred] Without any loss, which was measured too but had no say, S from 8 to 12 kHz is 1.156 dB at 33.6 kb/s and 0.123 at 72.

**12 to 16 and 16 to 20 kHz were not judged,** so the outcome says nothing about them. Only six and none of the ten speakers have the 10 s of sound that a band needs, and eight have to [measured, run 52488669334]. Without a say: the average of S was more than 0.5 dB above that of M72 there too, in both bands, on N3-3, N3-4, N3-5 and N4 for both listeners.

**The second witness does not speak against the outcome.** It could only take a pass away, so it decided nothing. ViSQOL for 48 kHz, which hears the whole sound, minus M72:

| | N3-3 | N3-4 | N3-5 | N4 | N5 | N6 |
|---|---|---|---|---|---|---|
| X34 | -0.092 [-0.105, -0.077] | -0.111 [-0.131, -0.089] | -0.092 [-0.113, -0.069] | -0.141 [-0.163, -0.119] | -0.033 [-0.055, -0.006] | +0.053 [+0.028, +0.076] |
| MX34 | -0.126 [-0.141, -0.109] | -0.182 [-0.203, -0.160] | -0.182 [-0.204, -0.160] | -0.177 [-0.199, -0.154] | -0.153 [-0.174, -0.132] | -0.134 [-0.151, -0.114] |

More than 0.10 below with the whole interval would have made a pass undecided. That is so for X34 on N4 and for MX34 on all six.

**What this says:** with these copies the detail from 8 to 12 kHz is further from the original than with tuned Mumble, by more than the margin that was set before. That holds for some losses with Brmble and for most with Mumble.

**What it does not say:**

- **Whether somebody hears it.** No people listened, and that is still not known. The margin is a judgement about what is known of hearing.
- **How it is on real lines or in a real Mumble client.** This is the simulator, with ten speakers and without playout.
- **Anything about other copies.** Only X34 and MX34 were compared with tuned Mumble, so only this way to send copies was judged.

**For the owner: what these copies bring and what they cost.** The rule asks for this after a no. What they bring, and the delay, is from [the second exam](#outcome-of-the-second-exam):

- **They bring better speech where much is lost.** PLCMOS is 0.245, 0.477 and 0.521 above tuned Mumble on N4, N5 and N6, and 0.162, 0.417 and 0.501 above what the program sends now. [measured]
- **They bring back lost speech.** On N4, N5 and N6 4.6, 3.1 and 16.3% is missing. With tuned Mumble that is 8.0, 10.6 and 29.0%, and with what the program sends now 6.4, 9.3 and 27.3%. [measured]
- **They cost 20 ms of delay** against what the program sends now, while they are on. Against tuned Mumble that is 10.6, 6.6 and 7.2 ms more on N4, N5 and N6. [computed from the measured medians]
- **They cost detail from 8 to 12 kHz.** At 3 to 5% of loss and on N4, S is 0.48 to 0.59 dB further off than with tuned Mumble. On N5 no difference was found, and on N6 it is 1.0 dB better. [measured]
- **Who listens with Mumble only pays.** S is 0.28 to 0.71 dB further off, and Mumble does not use the copies. At 5% of loss the ViSQOL for 16 kHz is 0.033 lower, and PLCMOS shows no difference. [measured]

## The switch in the client

The client can now do what X34 did: `brmble talk --copies loss`. **It is off without that option,** and the app has no way to turn it on. The rule is in [`copies.rs`](../../brmble-proto/src/copies.rs) of `brmble-proto`, and the simulator uses the same code.

**It is about time and not about a number of reports.** In the exam a report came every 5 s. A real server answers late when the network is bad, or several times within a moment. So every report has two times, when we asked and when the answer came, and between two reports only the time from the first answer to the second question counts.

| Number | Where it comes from | At the edge |
|---|---|---|
| On at 5% loss, still on above 2.5% | The exam | Exactly 5% is on, and exactly 2.5% counts as little |
| A piece of time counts from 100 packets | The exam. At 5% that is about five lost ones | Fewer: it is put together with the next. Pings count as packets |
| And from 4 s | The exam. We ask every 5 s, so an answer may take up to 1 s | Shorter: the same |
| Off after 12 s with little loss | New. The exam took three reports in a row. Three pieces of 4 to 5 s are never less than 12 s, and two always are | A server that answers every 10 s ends copies after two answers, and one that answers every 15 s after one. Two pieces that were put together count for their whole time as well, where the exam counted one report |
| Off after 30 s without a piece that counts | The exam only began to count again then, and left copies on | No answer for so long, or somebody who is silent and only sends pings |

These also mean no copies, and the count begins again: a new connection, voice over TCP, new keys or a resync of the encryption, and a count that goes back. An answer that leaves one of the numbers out is no report. When copies end, they end from the next packet that is made: one or two that wait at that moment still leave with theirs, but over TCP it is taken out. With another format than 72 kb/s in packets of 10 ms there are none either, also if that is because the server allows less. `--copies always`, which is for tests, does not look at the rule, but it sends none over TCP either.

**Is it still X34?** The program of the exam (fed8b5d) and the new one made every call of the exam again, with its speech and its losses.

- **Yes.** In all 40 cases every packet has the same bytes and leaves at the same moment: the 30 series of losses and the ten lines that share their room. With four talkers on a line of 0.8 times the need the switch goes on 54 times in two calls of 14 minutes. The 23 calls whose frames were judged by loudness give the same files too. [measured: run 52308545904]
- **The comparison can say no.** Against a program that never sends copies, all cases differ in which copies went on, and the others are the same.
- **So without loss nothing changes:** on N1 and N2 the program with the switch sends exactly what the one without sends.
- **A real server switches it too.** Official Mumble server 1.5.939 with 12% loss on the way to it for 11 s: copies go on, a lost packet comes back from one, and after that they go off. [measured once, in the test `copies_go_along_while_the_server_misses_much`]
- **What the new rule does elsewhere was not in the exam,** such as late answers and long pauses. Tests hold what it does there, but nobody measured how that sounds.

**In a real call the last packet of an utterance can be without its copy.** After a mute only that packet may still leave, and a copy in it would bring back one that was just thrown away. The same goes for a key that we hear of late and for a stricter rule, if they take back sound that was already here. Nobody mutes in the simulator, so there the last packet always has one.

**One difference was a fault of the client.** When the format changes, X34 forgets the packets that it kept for copies, and the client did not. They are of 72 kb/s, so the first two packets with a copy had 138 bytes and not 90. That is repaired, and it never happened to anybody, because nothing sent copies.

### A real call once more

`brmble talk --show-copies` prints a line for each answer of the server and for each change of the switch, also when no copies are sent:

```text
copies: asked 10.000000000 answered 10.040300000 good 934 late 2 lost 66 resync 0
copies: on 10.040300000
copies: anew 61.200000000
```

The times count from the start of the program. `anew` says that the count began again without an answer: voice over TCP, new keys, or the end of the connection. **There is no name and no address in these lines,** so they can be kept when the rest of the log cannot. No other line begins with `copies:`, whatever name somebody has.

```console
$ cargo run --release -p brmble-testkit --example replay -- LOG.txt
10 answers of the server
the call: on after 3, off after 6
the rule: on after 3, off after 6
the simulator: on after 3, off after 6
all the same
```

This gives the same answers to the rule alone and to a talker of the simulator, and says whether all three change at the same answers. So it shows two things that the 40 cases above cannot: whether the client gives the rule what a real server says at the right moment, and whether the simulator does the same with real answers. It says nothing about sound.

The simulator looks every 10 ms, so it hears an answer up to 10 ms later than the call did. An answer that close to one of the limits in time can differ without a fault.

**No log of the rig was done again this way yet.** The tests do it with made-up calls, with a call over the fake server, and with the official server when one is there.

### Listeners who do not know copies

A copy is in the padding of an Opus packet, which a decoder has to skip. [`decoders.py`](decoders.py) gives the same call to two decoders of one libopus, with the copies and without them, and looks whether every sample is the same. **None differs,** in libopus 1.3.1, which is in the first Brmble, 1.4, 1.5.2, which is in Mumble 1.5.857 for Windows, and 1.6.1, which is ours and that of Mumble in the rig. That is over 88,000 packets that were decoded and 4,500 that were concealed, as floats, as whole numbers, and with error correction from the next packet. One wrong byte in one packet is found. [measured: run 52310342467, with builds from the released source; the library of the first Brmble itself gave the same with other speech]

This is about the decoder alone. Whether the program around it plays the packets as well is for the rig to show. **Nobody has tried N4 from Brmble to Mumble there.** Rule 5 of the exam covers it, but only in the simulator.
