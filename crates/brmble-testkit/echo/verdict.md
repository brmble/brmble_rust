# Echo cancellation: the verdict

Written by `examples/echo_verdict.rs`, before it made its first sound.

- Commit, and the number of this opening: `bf6c12515ef8a2995eeaa62f9ee1fa50a706a5f9 278cd87b49aee5a30e99e95ca0136af0`
- The rule, as git names that file: `62083e097e516e5d2d82f388dee39ff61e7459f6`
- Rooms: [101, 102, 103, 104, 105, 106]
- Speech, SHA-256 of all samples: `59507f25423c584739782471ccae487cb1872a603911e7ad71f2cca831c48bca`
- Compiler: rustc 1.100.1 (20ddd0171 2026-11-25)
- Program, SHA-256: `457d5906511ae0636ea13eadc1a4d70ccf2d5b5cea33bf70962f3b5fca7f8fa8`
- Processor: AMD64 Family 26 Model 68 Stepping 0, AuthenticAMD, windows

## The settings

```text
Settings {
    depth: 12.0,
    times: 2.0,
    above: 9.0,
    down: 0.5,
    up: 0.05,
    room: 0.84,
}
```

## The table

### Ours

| # | | This | Mumble | Held against the margin (95%) | Margin | |
|---|---|---|---|---|---|---|
| 1 | echo left in the first 2 s, 20 ms | -6.42 | -5.06 | -6.42 (-7.63 to -5.25), Mumble is no bar: at least 6 dB | -6.00 | **FAILS** |
| 1 | echo left in the first 2 s, 80 ms | -6.40 | -3.29 | +0.02 (-0.48 to +0.49), Mumble is no bar: against ours at 20 ms | 3.00 | passes |
| 1 | echo left in the first 2 s, 200 ms | -6.87 | -0.83 | -0.46 (-0.91 to +0.07), Mumble is no bar: against ours at 20 ms | 3.00 | passes |
| 2 | echo left after 5 s, 20 ms | -16.90 | -15.87 | -1.03 (-1.59 to -0.46), against Mumble | 1.00 | passes |
| 2 | echo left after 5 s, 80 ms | -16.65 | -9.68 | -6.98 (-7.45 to -6.44), against Mumble | 1.00 | passes |
| 2 | echo left after 5 s, 200 ms | -16.69 | -0.93 | +0.22 (+0.01 to +0.47), Mumble is no bar: against ours at 20 ms | 3.00 | passes |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 20 ms | 1.15 | 1.35 | -0.20 (-0.39 to -0.02), against Mumble | 1.00 | passes |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 80 ms | 1.11 | 2.26 | -1.15 (-1.36 to -0.92), against Mumble | 1.00 | passes |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 200 ms | 1.10 | 1.56 | -0.47 (-1.02 to +0.07), against Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 20 ms | 0.61 | 1.33 | -0.72 (-0.90 to -0.57), against Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 80 ms | 0.59 | 1.91 | -1.32 (-1.55 to -1.06), against Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 200 ms | 0.57 | 1.72 | -1.15 (-1.72 to -0.59), against Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 20 ms | 0.38 | 1.86 | -1.48 (-1.70 to -1.21), against Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 80 ms | 0.36 | 2.16 | -1.81 (-2.12 to -1.50), against Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 200 ms | 0.35 | 1.91 | -1.56 (-2.07 to -1.10), against Mumble | 1.00 | passes |
| 5 | *shown:* the same over all frequencies, -10 dB, 20 ms | 1.40 | 3.50 | -2.11 (-3.31 to -1.02), against Mumble | 1.00 |  |
| 5 | *shown:* the same over all frequencies, -10 dB, 80 ms | 1.38 | 4.57 | -3.19 (-4.22 to -2.21), against Mumble | 1.00 |  |
| 5 | *shown:* the same over all frequencies, -10 dB, 200 ms | 1.33 | 4.11 | -2.78 (-3.90 to -1.72), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 20 ms | 0.76 | 3.55 | -2.79 (-4.05 to -1.64), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 80 ms | 0.79 | 4.30 | -3.51 (-4.66 to -2.42), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 200 ms | 0.74 | 4.25 | -3.51 (-4.67 to -2.37), against Mumble | 1.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 20 ms | 0.48 | 4.17 | -3.68 (-5.00 to -2.48), against Mumble | 1.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 80 ms | 0.48 | 4.57 | -4.09 (-5.33 to -2.94), against Mumble | 1.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 200 ms | 0.44 | 4.42 | -3.98 (-5.25 to -2.72), against Mumble | 1.00 |  |
| 6 | echo left while both talk, -10 dB, 20 ms | -16.20 | -14.11 | -2.09 (-3.09 to -0.62), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, -10 dB, 80 ms | -16.65 | -9.06 | -7.58 (-8.31 to -6.72), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, -10 dB, 200 ms | -15.37 | -0.61 | +0.83 (-0.36 to +2.73), Mumble is no bar: against ours at 20 ms | 3.00 | passes |
| 6 | echo left while both talk, +0 dB, 20 ms | -15.83 | -14.45 | -1.38 (-2.17 to -0.57), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +0 dB, 80 ms | -14.56 | -8.81 | -5.75 (-7.12 to -4.36), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +0 dB, 200 ms | -15.07 | -0.70 | +0.76 (-0.44 to +2.35), Mumble is no bar: against ours at 20 ms | 3.00 | passes |
| 6 | echo left while both talk, +10 dB, 20 ms | -12.07 | -13.23 | +1.16 (-0.09 to +2.34), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +10 dB, 80 ms | -10.69 | -8.38 | -2.31 (-4.62 to +0.03), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +10 dB, 200 ms | -12.88 | -0.66 | -0.81 (-1.63 to +0.03), Mumble is no bar: against ours at 20 ms | 3.00 | passes |
| 7 | seconds after a jump from 80 to 20 ms | 2.62 | 2.57 | +0.06 (-0.60 to +0.83), against Mumble | 0.50 | **FAILS** |
| 7 | seconds after a jump from 20 to 80 ms | 2.44 | 7.76 | -5.33 (-6.74 to -3.92), against Mumble | 0.50 | passes |
| 8 | headset, ViSQOL against no canceller | -0.00 | -1.10 | -0.00 (-0.00 to +0.00), against no canceller | -0.10 | passes |
| 8 | headset, level of the voice | 0.00 | -1.43 | +0.00 (+0.00 to +0.00), against no canceller | ±0.50 | passes |
| 8 | headset, 8 to 16 kHz of the voice | -0.00 | -0.75 | -0.00 (-0.00 to +0.00), against no canceller | ±1.00 | passes |
| 8 | headset, 16 to 20 kHz of the voice | -0.00 | -1.66 | -0.00 (-0.00 to -0.00), against no canceller | ±1.00 | passes |
| 9 | headset, game sound against the noise | -230.00 | -28.28 | -230.00 (-230.01 to -230.00), against the noise | -10.00 | passes |

### Decides

| # | | This | Mumble | Held against the margin (95%) | Margin | |
|---|---|---|---|---|---|---|
| 1 | echo left in the first 2 s, 20 ms | -5.06 | -5.06 | -5.06 (-5.92 to -4.06), Mumble is no bar: at least 6 dB | -6.00 | **FAILS** |
| 1 | echo left in the first 2 s, 80 ms | -3.29 | -3.29 | +1.77 (+1.27 to +2.33), Mumble is no bar: against ours at 20 ms | 3.00 | passes |
| 1 | echo left in the first 2 s, 200 ms | -0.83 | -0.83 | +4.23 (+3.35 to +5.00), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 2 | echo left after 5 s, 20 ms | -15.87 | -15.87 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 2 | echo left after 5 s, 80 ms | -9.68 | -9.68 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 2 | echo left after 5 s, 200 ms | -0.93 | -0.93 | +14.94 (+14.40 to +15.54), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 20 ms | 1.35 | 1.35 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 80 ms | 2.26 | 2.26 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 200 ms | 1.56 | 1.56 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 20 ms | 1.33 | 1.33 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 80 ms | 1.91 | 1.91 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 200 ms | 1.72 | 1.72 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 20 ms | 1.86 | 1.86 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 80 ms | 2.16 | 2.16 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 200 ms | 1.91 | 1.91 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 | passes |
| 5 | *shown:* the same over all frequencies, -10 dB, 20 ms | 3.50 | 3.50 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 |  |
| 5 | *shown:* the same over all frequencies, -10 dB, 80 ms | 4.57 | 4.57 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 |  |
| 5 | *shown:* the same over all frequencies, -10 dB, 200 ms | 4.11 | 4.11 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 20 ms | 3.55 | 3.55 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 80 ms | 4.30 | 4.30 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 200 ms | 4.25 | 4.25 | +0.00 (+0.00 to +0.00), against Mumble | 1.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 20 ms | 4.17 | 4.17 | +4.17 (+2.79 to +5.64), by itself | 3.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 80 ms | 4.57 | 4.57 | +4.57 (+3.26 to +5.95), by itself | 3.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 200 ms | 4.42 | 4.42 | +4.42 (+3.04 to +5.78), by itself | 3.00 |  |
| 6 | echo left while both talk, -10 dB, 20 ms | -14.11 | -14.11 | +0.00 (+0.00 to +0.00), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, -10 dB, 80 ms | -9.06 | -9.06 | +0.00 (+0.00 to +0.00), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, -10 dB, 200 ms | -0.61 | -0.61 | +13.50 (+13.02 to +13.94), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 6 | echo left while both talk, +0 dB, 20 ms | -14.45 | -14.45 | +0.00 (+0.00 to +0.00), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +0 dB, 80 ms | -8.81 | -8.81 | +0.00 (+0.00 to +0.00), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +0 dB, 200 ms | -0.70 | -0.70 | +13.75 (+13.06 to +14.39), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 6 | echo left while both talk, +10 dB, 20 ms | -13.23 | -13.23 | +0.00 (+0.00 to +0.00), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +10 dB, 80 ms | -8.38 | -8.38 | +0.00 (+0.00 to +0.00), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +10 dB, 200 ms | -0.66 | -0.66 | +12.57 (+11.17 to +13.90), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 7 | seconds after a jump from 80 to 20 ms | 2.57 | 2.57 | +0.00 (+0.00 to +0.00), against Mumble | 0.50 | passes |
| 7 | seconds after a jump from 20 to 80 ms | 7.76 | 7.76 | +0.00 (+0.00 to +0.00), against Mumble | 0.50 | passes |
| 8 | headset, ViSQOL against no canceller | -1.10 | -1.10 | -1.10 (-1.32 to -0.86), against no canceller | -0.10 | **FAILS** |
| 8 | headset, level of the voice | -1.43 | -1.43 | -1.43 (-1.83 to -1.09), against no canceller | ±0.50 | **FAILS** |
| 8 | headset, 8 to 16 kHz of the voice | -0.75 | -0.75 | -0.75 (-1.28 to -0.37), against no canceller | ±1.00 | **FAILS** |
| 8 | headset, 16 to 20 kHz of the voice | -1.66 | -1.66 | -1.66 (-2.02 to -1.28), against no canceller | ±1.00 | **FAILS** |
| 9 | headset, game sound against the noise | -28.28 | -28.28 | -28.28 (-28.30 to -28.27), against the noise | -10.00 | passes |

### Defaults

| # | | This | Mumble | Held against the margin (95%) | Margin | |
|---|---|---|---|---|---|---|
| 1 | echo left in the first 2 s, 20 ms | -5.09 | -5.06 | -5.09 (-5.97 to -4.08), Mumble is no bar: at least 6 dB | -6.00 | **FAILS** |
| 1 | echo left in the first 2 s, 80 ms | -3.29 | -3.29 | +1.80 (+1.32 to +2.35), Mumble is no bar: against ours at 20 ms | 3.00 | passes |
| 1 | echo left in the first 2 s, 200 ms | -0.83 | -0.83 | +4.26 (+3.38 to +5.04), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 2 | echo left after 5 s, 20 ms | -16.55 | -15.87 | -0.67 (-0.86 to -0.49), against Mumble | 1.00 | passes |
| 2 | echo left after 5 s, 80 ms | -10.31 | -9.68 | -0.63 (-0.88 to -0.40), against Mumble | 1.00 | passes |
| 2 | echo left after 5 s, 200 ms | -1.03 | -0.93 | +15.51 (+14.95 to +16.13), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 20 ms | 2.06 | 1.35 | +0.71 (+0.31 to +1.17), against Mumble | 1.00 | **FAILS** |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 80 ms | 3.11 | 2.26 | +0.85 (+0.43 to +1.31), against Mumble | 1.00 | **FAILS** |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 200 ms | 2.43 | 1.56 | +0.87 (+0.47 to +1.28), against Mumble | 1.00 | **FAILS** |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 20 ms | 2.09 | 1.33 | +0.75 (+0.26 to +1.34), against Mumble | 1.00 | **FAILS** |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 80 ms | 2.70 | 1.91 | +0.79 (+0.32 to +1.31), against Mumble | 1.00 | **FAILS** |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 200 ms | 2.51 | 1.72 | +0.79 (+0.38 to +1.22), against Mumble | 1.00 | **FAILS** |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 20 ms | 2.77 | 1.86 | +0.91 (+0.28 to +1.67), against Mumble | 1.00 | **FAILS** |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 80 ms | 3.09 | 2.16 | +0.92 (+0.33 to +1.62), against Mumble | 1.00 | **FAILS** |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 200 ms | 2.65 | 1.91 | +0.75 (+0.30 to +1.25), against Mumble | 1.00 | **FAILS** |
| 5 | *shown:* the same over all frequencies, -10 dB, 20 ms | 3.67 | 3.50 | +0.17 (+0.11 to +0.23), against Mumble | 1.00 |  |
| 5 | *shown:* the same over all frequencies, -10 dB, 80 ms | 4.83 | 4.57 | +0.27 (+0.13 to +0.47), against Mumble | 1.00 |  |
| 5 | *shown:* the same over all frequencies, -10 dB, 200 ms | 4.42 | 4.11 | +0.31 (+0.16 to +0.54), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 20 ms | 3.66 | 3.55 | +0.11 (+0.08 to +0.15), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 80 ms | 4.45 | 4.30 | +0.15 (+0.10 to +0.21), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 200 ms | 4.45 | 4.25 | +0.20 (+0.10 to +0.33), against Mumble | 1.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 20 ms | 4.26 | 4.17 | +4.26 (+2.88 to +5.73), by itself | 3.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 80 ms | 4.67 | 4.57 | +4.67 (+3.36 to +6.05), by itself | 3.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 200 ms | 4.54 | 4.42 | +4.54 (+3.15 to +5.91), by itself | 3.00 |  |
| 6 | echo left while both talk, -10 dB, 20 ms | -14.14 | -14.11 | -0.03 (-0.05 to -0.01), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, -10 dB, 80 ms | -9.08 | -9.06 | -0.02 (-0.03 to -0.01), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, -10 dB, 200 ms | -0.62 | -0.61 | +13.53 (+13.05 to +13.97), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 6 | echo left while both talk, +0 dB, 20 ms | -14.55 | -14.45 | -0.10 (-0.15 to -0.04), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +0 dB, 80 ms | -8.89 | -8.81 | -0.08 (-0.12 to -0.04), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +0 dB, 200 ms | -0.71 | -0.70 | +13.84 (+13.15 to +14.50), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 6 | echo left while both talk, +10 dB, 20 ms | -13.40 | -13.23 | -0.17 (-0.29 to -0.07), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +10 dB, 80 ms | -8.56 | -8.38 | -0.18 (-0.28 to -0.08), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, +10 dB, 200 ms | -0.70 | -0.66 | +12.69 (+11.24 to +14.08), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 7 | seconds after a jump from 80 to 20 ms | 3.05 | 2.57 | +0.48 (+0.27 to +0.69), against Mumble | 0.50 | **FAILS** |
| 7 | seconds after a jump from 20 to 80 ms | 8.68 | 7.76 | +0.92 (+0.14 to +1.80), against Mumble | 0.50 | **FAILS** |
| 8 | headset, ViSQOL against no canceller | -1.04 | -1.10 | -1.04 (-1.25 to -0.85), against no canceller | -0.10 | **FAILS** |
| 8 | headset, level of the voice | -1.45 | -1.43 | -1.45 (-1.85 to -1.10), against no canceller | ±0.50 | **FAILS** |
| 8 | headset, 8 to 16 kHz of the voice | -1.42 | -0.75 | -1.42 (-2.87 to -0.51), against no canceller | ±1.00 | **FAILS** |
| 8 | headset, 16 to 20 kHz of the voice | -17.37 | -1.66 | -17.37 (-26.47 to -8.98), against no canceller | ±1.00 | **FAILS** |
| 9 | headset, game sound against the noise | -58.17 | -28.28 | -58.17 (-58.18 to -58.16), against the noise | -10.00 | passes |

### FilterOnly

| # | | This | Mumble | Held against the margin (95%) | Margin | |
|---|---|---|---|---|---|---|
| 1 | echo left in the first 2 s, 20 ms | -3.37 | -5.06 | -3.37 (-4.05 to -2.68), Mumble is no bar: at least 6 dB | -6.00 | **FAILS** |
| 1 | echo left in the first 2 s, 80 ms | -1.78 | -3.29 | +1.59 (+1.21 to +2.00), Mumble is no bar: against ours at 20 ms | 3.00 | passes |
| 1 | echo left in the first 2 s, 200 ms | -0.10 | -0.83 | +3.26 (+2.60 to +3.93), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 2 | echo left after 5 s, 20 ms | -11.33 | -15.87 | +4.54 (+4.01 to +5.14), against Mumble | 1.00 | **FAILS** |
| 2 | echo left after 5 s, 80 ms | -5.07 | -9.68 | +4.61 (+4.24 to +4.97), against Mumble | 1.00 | **FAILS** |
| 2 | echo left after 5 s, 200 ms | -0.10 | -0.93 | +11.23 (+10.58 to +11.72), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 20 ms | 0.14 | 1.35 | -1.21 (-1.47 to -0.94), against Mumble | 1.00 | passes |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 80 ms | 0.14 | 2.26 | -2.12 (-2.33 to -1.90), against Mumble | 1.00 | passes |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 200 ms | 0.14 | 1.56 | -1.42 (-1.83 to -1.05), against Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 20 ms | 0.14 | 1.33 | -1.19 (-1.55 to -0.84), against Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 80 ms | 0.14 | 1.91 | -1.77 (-2.07 to -1.47), against Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 200 ms | 0.14 | 1.72 | -1.58 (-2.02 to -1.17), against Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 20 ms | 0.14 | 1.86 | -1.72 (-2.10 to -1.31), against Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 80 ms | 0.14 | 2.16 | -2.02 (-2.37 to -1.66), against Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 200 ms | 0.14 | 1.91 | -1.77 (-2.20 to -1.37), against Mumble | 1.00 | passes |
| 5 | *shown:* the same over all frequencies, -10 dB, 20 ms | 2.43 | 3.50 | -1.07 (-1.23 to -0.88), against Mumble | 1.00 |  |
| 5 | *shown:* the same over all frequencies, -10 dB, 80 ms | 2.43 | 4.57 | -2.13 (-2.40 to -1.87), against Mumble | 1.00 |  |
| 5 | *shown:* the same over all frequencies, -10 dB, 200 ms | 2.43 | 4.11 | -1.67 (-2.27 to -1.12), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 20 ms | 2.43 | 3.55 | -1.11 (-1.42 to -0.84), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 80 ms | 2.43 | 4.30 | -1.86 (-2.23 to -1.52), against Mumble | 1.00 |  |
| 4 | *shown:* the same over all frequencies, +0 dB, 200 ms | 2.43 | 4.25 | -1.82 (-2.48 to -1.20), against Mumble | 1.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 20 ms | 2.43 | 4.17 | +2.43 (+1.23 to +3.75), by itself | 3.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 80 ms | 2.43 | 4.57 | +2.43 (+1.23 to +3.75), by itself | 3.00 |  |
| 3 | *shown:* the same over all frequencies, +10 dB, 200 ms | 2.43 | 4.42 | +2.43 (+1.23 to +3.75), by itself | 3.00 |  |
| 6 | echo left while both talk, -10 dB, 20 ms | -12.12 | -14.11 | +1.99 (+1.64 to +2.35), against Mumble | 3.00 | passes |
| 6 | echo left while both talk, -10 dB, 80 ms | -5.36 | -9.06 | +3.70 (+3.29 to +4.14), against Mumble | 3.00 | **FAILS** |
| 6 | echo left while both talk, -10 dB, 200 ms | -0.09 | -0.61 | +12.03 (+11.85 to +12.19), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 6 | echo left while both talk, +0 dB, 20 ms | -11.54 | -14.45 | +2.91 (+2.31 to +3.57), against Mumble | 3.00 | **FAILS** |
| 6 | echo left while both talk, +0 dB, 80 ms | -5.04 | -8.81 | +3.78 (+3.25 to +4.31), against Mumble | 3.00 | **FAILS** |
| 6 | echo left while both talk, +0 dB, 200 ms | -0.03 | -0.70 | +11.52 (+10.95 to +11.96), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 6 | echo left while both talk, +10 dB, 20 ms | -9.24 | -13.23 | +3.99 (+3.21 to +4.74), against Mumble | 3.00 | **FAILS** |
| 6 | echo left while both talk, +10 dB, 80 ms | -4.18 | -8.38 | +4.21 (+3.55 to +4.79), against Mumble | 3.00 | **FAILS** |
| 6 | echo left while both talk, +10 dB, 200 ms | 0.38 | -0.66 | +9.62 (+8.19 to +10.81), Mumble is no bar: against ours at 20 ms | 3.00 | **FAILS** |
| 7 | seconds after a jump from 80 to 20 ms | 2.68 | 2.57 | +0.12 (-0.09 to +0.34), against Mumble | 0.50 | passes |
| 7 | seconds after a jump from 20 to 80 ms | 10.00 | 7.76 | +2.24 (+1.33 to +3.18), against Mumble | 0.50 | **FAILS** |
| 8 | headset, ViSQOL against no canceller | -0.89 | -1.10 | -0.89 (-1.08 to -0.70), against no canceller | -0.10 | **FAILS** |
| 8 | headset, level of the voice | -0.26 | -1.43 | -0.26 (-0.37 to -0.16), against no canceller | ±0.50 | passes |
| 8 | headset, 8 to 16 kHz of the voice | 0.00 | -0.75 | +0.00 (-0.01 to +0.01), against no canceller | ±1.00 | passes |
| 8 | headset, 16 to 20 kHz of the voice | 0.08 | -1.66 | +0.08 (+0.04 to +0.12), against no canceller | ±1.00 | passes |
| 9 | headset, game sound against the noise | -24.45 | -28.28 | -24.45 (-24.46 to -24.45), against the noise | -10.00 | passes |
