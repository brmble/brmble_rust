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
