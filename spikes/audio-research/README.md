# Audio research spikes

Throwaway code that produced the numbers in `docs/research/02-audio-stack.md` and `03-automated-audio-testing.md`. The production version is [harness/](../../harness/README.md); the container rig and the reference settings moved there. Paths and inputs are those of the original trial and may need changes before it runs elsewhere.

| Path | Purpose |
|---|---|
| `faults.py` | Injects known faults and checks which measurements notice them |
| `level.py` | How much PLCMOS and ViSQOL react to level alone |
| `plcbench.py`, `clean.py`, `plc/` | Compares FEC, DRED and deep PLC on loss traces, with 20 ms packets. Set `PLC_EXE` to the built `plc` program |
| `decbench/` | Elapsed time of decoding and concealment per 10 ms frame |
| `samplesize.py` | The sample sizes and allowances in document 03, section 7 |
