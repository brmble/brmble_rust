# Audio research spikes

Throwaway code that produced the numbers in `docs/research/02-audio-stack.md` and `03-automated-audio-testing.md`. It is kept as a starting point for the test harness (milestone 0), not as production code. Paths and inputs are those of the original trial and may need changes before it runs elsewhere.

| Path | Purpose |
|---|---|
| `rig/` | Two official Mumble clients and a server, unattended in one container |
| `faults.py` | Injects known faults and checks which measurements notice them |
| `plcbench.py`, `clean.py`, `plc/` | Compares FEC, DRED and deep PLC on loss traces |
