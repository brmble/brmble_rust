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

## The trial with lost packets

Which way to send helps most when packets are lost. The result is in the [README of `brmble-testkit`](../README.md#sending-more-when-packets-are-lost).

```bash
python teams.py LOSSY_SIGNALS WORK/traces even   # N5 and N6
bash trial.sh HARNESS WORK                       # every cell, or those named after WORK
bash line.sh WORK                                # the narrow line
python pack.py WORK results                      # three small files of it
python verdict.py results                        # the rules
python trial.py results                          # all tables
python line.py results/line.jsonl
```

A cell takes 10 to 20 minutes with 4 threads and has 9 GB of sound, which is removed after scoring. `BIN` is a directory with the programs if they are built already.

**Speech:** the calibration speakers, `speech.py calibration 1440`: 190 clips of ten speakers. SHA-256 of the samples: `6c681636387e3f312a401caa02f3384d1222e54545d532fe5c0748a4651a1701`. `trial.sh` stops if it finds other speech. Every trace has two calls that say the same at two places, so there are 380 scores for each cell. Voice activation, lead 5 ms, callbacks of 480 samples.

**Intervals:** 4000 draws of ten speakers, each with all clips and calls, because what one speaker says is not independent. The rules use these. Ten are few to draw from, so `verdict.py results t` shows the same rules with a t-interval over the means of the speakers.

**Losses:** N1 to N4 are made again with seed 7. N5 and N6 are calls in Microsoft Teams from the [PLC Challenge](https://github.com/microsoft/PLC-Challenge), the archive `blind.tar.gz` of 2022, SHA-256 `8db6de0d66bc10528eef854bde0bd06e29aba757045dad895f2e35e6c340eb71`. They are not in this repository. Only the files with an even number are used here; the odd ones are for the gate, and so are the traces in `traces/`.

### Cells

72 and 43 are kb/s. The listener is our engine, and for M and MB the model of tuned Mumble.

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

### The narrow line

The narrow line is a fixed rate with a queue of 100 ms; what would wait longer is lost. Each packet takes 32 bytes for IP, UDP and the encryption, and what Mumble puts around the sound. "Worse" means more missing speech than without copies, or a median delay more than 20 ms above that.
