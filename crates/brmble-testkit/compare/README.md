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

The interval of a difference is a bootstrap over the clips, 4000 draws with a fixed seed. A clip is drawn with both of its calls, because those are not independent.

## The trial with lost packets

Which way to send helps most when packets are lost. The result is in the [README of `brmble-testkit`](../README.md#sending-more-when-packets-are-lost).

```bash
python teams.py LOSSY_SIGNALS WORK/traces even   # N5 and N6
bash trial.sh HARNESS WORK                       # every cell, or those named after WORK
bash line.sh WORK                                # the narrow line
python pack.py WORK/results results              # two small files of it
python verdict.py results                        # the rules
python trial.py results                          # all tables
python line.py results/line.jsonl
```

A cell takes 10 to 20 minutes with 4 threads and has 9 GB of sound, which is removed after scoring. `BIN` is a directory with the programs if they are built already.

**Speech:** the calibration speakers, `speech.py calibration 1440`: 190 clips. SHA-256 of the samples: `6c681636387e3f312a401caa02f3384d1222e54545d532fe5c0748a4651a1701`. Every trace has two calls that say the same at two places, so there are 380 scores in 190 pairs for each cell. Voice activation, lead 5 ms, callbacks of 480 samples.

**Losses:** N1 to N4 are made again with seed 7. N5 and N6 are calls in Microsoft Teams from the [PLC Challenge](https://github.com/microsoft/PLC-Challenge), the archive `blind.tar.gz` of 2022, SHA-256 `8db6de0d66bc10528eef854bde0bd06e29aba757045dad895f2e35e6c340eb71`. They are not in this repository. Only the files with an even number are used here; the odd ones are for the gate, and so are the traces in `traces/`.

### Cells

72 and 43 are kb/s. The listener is our engine, and for M and MB the model of tuned Mumble.

| Cell | What is sent |
|---|---|
| A72, A43 | The low-delay coder, as now |
| E72, E43 | The same with a copy of the packet from two places back. The listener waits 20 ms longer while more than 3% is lost, until it is less than 1% (over about 2 s) |
| B72, B43 | The speech coder with FEC for 15% loss. The listener waits 10 ms longer by the same rule |
| S72, S43 | The speech coder without FEC, as a control |
| E72w | As E72, but always waiting: a check of the simulator |
| L72 | Copies from one to four places back, and a wait of 40 ms. For information |
| M72, M43 | As A |
| MB72, MB43 | As B |

### Rules, fixed before any score was seen

1. A candidate wins with a PLCMOS at least 0.15 above M72 on N4, N5 and N6, each with the 95% interval above zero, and above A72 with the interval above zero.
2. Delay with the codec on N4: median and p95 at most 15 ms above M72.
3. Median and p95 of the delay on N1 and N2: at most 1 ms above A72.
4. Gaps and jumps of the delay per minute on N4, N5 and N6: at most 0.5 above M72, or 10% if that is more.
5. For B: MB72 at most 0.10 below M72 in PLCMOS and ViSQOL on N1, and in PLCMOS on N4, with the whole interval.
6. PLCMOS and ViSQOL on N1: at most 0.10 below A72, with the whole interval.
7. If both win it is E, unless B is 0.10 better on N4, N5 and N6.
8. Switch on at the lowest of 2, 5 and 10% loss where the gain over A72 is at least 0.10 with the interval above zero, and at every higher step too. Off at half of that.

If E72w does not bring back the computed part of the missing speech within 5 points, the simulator is wrong and nothing is judged. A slot of 20 ms is lost as a whole, so a copy two places back can restore only the last 20 ms of each gap.

| Missing speech that comes back | N4 | N5 | N6 |
|---|---|---|---|
| Computed from the losses | 29.8% | 73.2% | 42.3% |
| Measured | 29.7% | 73.7% | 42.8% |

**Rule 3 was not fair to B**: its coder needs 4 ms more by itself. B does not win without that rule either, because of rule 6.

`verdict.py` was committed before any score was seen, and the scores in a later commit.

The narrow line is a fixed rate with a queue of 100 ms; what would wait longer is lost. "Worse" means more missing speech than without copies, or a median delay more than 20 ms above that.
