# Audio research spikes

Throwaway code that produced the numbers in `docs/research/02-audio-stack.md` and `03-automated-audio-testing.md`. It is kept as a starting point for the test harness (milestone 0), not as production code. Paths and inputs are those of the original trial and may need changes before it runs elsewhere.

| Path | Purpose |
|---|---|
| `rig/` | Two official Mumble clients and a server, unattended in one container |
| `rig/settings/` | The settings that define the reference clients, see below |
| `rig/repeat.sh`, `rig/compare_runs.py` | Repeat one configuration with varied start timing and show the spread. Only runs with the same settings, network and input are compared |
| `rig/floor.sh` | Delay of the PulseAudio path alone, without Mumble |
| `faults.py` | Injects known faults and checks which measurements notice them |
| `level.py` | How much PLCMOS and ViSQOL react to level alone |
| `plcbench.py`, `clean.py`, `plc/` | Compares FEC, DRED and deep PLC on loss traces, with 20 ms packets. Set `PLC_EXE` to the built `plc` program |
| `decbench/` | Elapsed time of decoding and concealment per 10 ms frame |
| `samplesize.py` | The sample sizes and allowances in document 03, section 7 |

## Reference settings

Each file holds only the differences from a normal Mumble configuration. `rig/mkcfg.py` merges them into the unattended base (continuous transmission, echo cancellation off, no dialogs).

| File | Meaning |
|---|---|
| `default.json` | Mumble defaults |
| `tuned.json` | Output delay 1, 10 ms packets, noise suppression off, 40 kb/s. This is "tuned Mumble" in the research |
| `tuned-ns-on.json` | The same with default noise suppression |
| `tuned-72k.json` | `tuned.json` at 72 kb/s, where Mumble switches to Opus low-delay mode. The fastest variant so far |

The Dockerfile is not pinned. On 2026-12-26 it gave Mumble 1.5.857-2. Pin it before producing a baseline.
