# brmble-testkit

Development tools for the audio tests. Never part of a release.

## brmble-netproxy: the same bad network for every client

The proxy sits between one or more clients and a Mumble server. It passes TCP through and impairs UDP by **time since the start of the audio**, so official Mumble and Brmble meet the same bad moments in the same words. It never looks inside a packet.

```text
clients ── TCP and UDP, one port ──► brmble-netproxy ──► Mumble server
                                          ▲
harness ── HTTP on loopback ──────────────┘   start signal, statistics
```

### One run

```bash
brmble-netproxy run --listen 127.0.0.1:64737 --server 127.0.0.1:64738 \
                    --control 127.0.0.1:64780 --up traces/N4.json
```

1. Start the proxy. It prints one line when it is ready: `{"control":"127.0.0.1:64780","listen":"127.0.0.1:64737","server":"127.0.0.1:64738"}`. Port 0 picks a free port, and that line then says which.
2. Start the clients and let them connect to the `listen` address.
3. Wait until `GET /stats` shows every client with `before_start` above zero. Until then its voice does not use UDP.
4. `POST /start` just before the audio starts. The answer says exactly when trace time 0 is.
5. Afterwards read `GET /stats`, and `GET /packets` for details, **while the clients and the server still run**. If `problems` is not empty, the run is invalid.
6. Stop the process.

One process is one run: a second start is refused, and nothing is reset.

`--up` impairs client to server, `--down` server to client. Leave one out and that direction is forwarded untouched. A voice packet passes both, so **to apply a profile once, use only `--up`**. The same trace in both directions hits the same moments twice; use another seed for independent losses. `--offset-ms 40000` begins 40 s into the trace, so one file of an hour serves many different runs.

All clients in a direction meet the same decisions. That is on purpose.

### Control interface

HTTP on a loopback address; any other address is refused at start. No body, no authentication.

| Request | Answer |
|---|---|
| `POST /start` | Trace time 0 is 20 ms from now, the shortest lead possible. JSON, see below |
| `POST /start?in_ms=500` | Trace time 0 is half a second from now, so the caller can prepare playback |
| `GET /stats` | JSON, see below |
| `GET /packets` | CSV with one line per packet; only after the start |

Errors have status 400, 404, 405, 409 or 503 and a JSON body with `error`. 503 means that the machine was too busy to start in time; use a new process.

The answer to `/start` has `start_unix_ms`, trace time 0 on the wall clock, and `uncertainty_ms`, how far off that can be because two clocks cannot be read at the same moment. The lead exists so that no packet can arrive after trace time 0 without the forwarding threads knowing about it.

```python
import json, urllib.request
def call(path, method="GET"):
    request = urllib.request.Request("http://127.0.0.1:64780" + path, method=method)
    return urllib.request.urlopen(request).read().decode()

start = json.loads(call("/start?in_ms=250", "POST"))   # play when time.time() * 1000 == start["start_unix_ms"]
stats = json.loads(call("/stats"))
```

In a container without Python or curl: `docker exec NAME /brmble-netproxy start --control 127.0.0.1:64780`, and the same with `stats` or `packets`.

**`/stats`**: `problems`, `phase` (`waiting`, `running`, `ended`), `time_ms` on the scale of the trace, the traces in use, `receive_lag` (below), TCP totals, and:

| Field | Meaning |
|---|---|
| `server_gone`, `client_gone` | Reports during the trace that nobody listens there. The packets count as `forwarded`, but are lost outside the trace |
| `refused_packets`, `receive_errors`, `log_missed` | Clients above the limit of 256, failed receives, packets missing from `/packets` |

Per client and direction:

| Field | Meaning |
|---|---|
| `received` | Arrived while the trace ran. Always equals `forwarded + lost + dropped + waiting` |
| `forwarded`, `lost`, `delayed`, `reordered`, `duplicated` | What was done to them. `reordered` means held back; if nothing was sent meanwhile, nothing overtook it |
| `dropped` | Not in the trace: packet above 2048 bytes, more than 16,384 waiting, or sending failed |
| `missing_copies` | Duplicates of which only one copy could be sent |
| `before_start`, `after_end` | Packets outside the trace. Not part of the other counts |
| `first_ms`, `last_ms` | First and last arrival, relative to the start |
| `late_max_ms`, `late_over_1ms` | How much later than planned packets left the proxy |

**A run is valid if `problems` is empty.** It lists every reason in words:

- the start signal came too late, or the trace has ended;
- `dropped`, `missing_copies`, `server_gone`, `client_gone`, `refused_packets`, `receive_errors` or `log_missed` is not 0;
- more than 1% of the packets left over 1 ms late, or one over 10 ms, half a slot;
- outside Linux: the same limits for the receive lag, or fewer than 50 probes per second.

Also check that `received` is what the client should have sent: voice through TCP is not in it. The limits are a [proposal].

**`/packets`** columns: `time_ms` (arrival, relative to the start), `direction`, `client`, `bytes`, `fate` (`sent`, `lost`, `dropped`), `reordered`, `copies`, `delay_ms` (asked by the trace), `late_ms` (added by the proxy). The log holds 2 million packets; `log_missed` counts the rest.

### Trace files

The files in `traces/` are the reference, also for the offline simulator. Version 1:

```json
{
  "format": "brmble-net-trace",
  "version": 1,
  "name": "example",
  "description": "What it is and where it comes from.",
  "seed": 1,
  "slot_ms": 20,
  "duration_ms": 60000,
  "keep_order": true,
  "periods": [
    {"start_ms":0,"duration_ms":5000,"loss":0.005,"delay_ms":20.0,"jitter_ms":8.0},
    {"start_ms":5000,"duration_ms":20,"loss":1.0}
  ]
}
```

| Field of a period | Meaning; zero if left out |
|---|---|
| `start_ms`, `duration_ms` | Multiples of `slot_ms`; required. Sorted, no overlap |
| `loss`, `reorder`, `duplicate` | Chance per slot, 0 to 1 |
| `delay_ms`, `jitter_ms` | Evenly spread from `delay_ms - jitter_ms` to `delay_ms + jitter_ms`. Jitter may not exceed delay |
| `reorder_min_ms`, `reorder_max_ms` | How long a reordered packet is held back, evenly spread |

- Time that no period covers is a perfect network.
- `keep_order` (default true): the path is a queue, so a late packet holds up those behind it, and a delay spike empties at 1 ms per ms. With false, every slot has its own delay and packets can overtake.
- **Before the start** only the fixed delay of the first moment applies: no loss, jitter, reordering or duplicates. Clients connect normally, and the delay does not jump at the start.
- **After the end** only the fixed delay of the last moment applies, and `phase` becomes `ended`.
- An unknown field, version or impossible value is an error.
- Recorded traces fit as well. Teams traces (N5, N6) are periods of 20 ms with `loss` 1; the 3GPP profiles (N7) are periods of 20 ms with their own `delay_ms` or `loss` 1, and `keep_order` false.

`brmble-netproxy check FILE...` validates files and shows what they do.

### How chance depends on time and seed

A decision is a pure function of the trace, the seed and the arrival time (`src/network.rs`, no clock, sockets or state). Everything random is drawn **once per slot** of `slot_ms`, never per packet, so pings and other clients cannot shift anything. The exact formula is in that file; a Python version of it is short and gave the same values.

A slot is 20 ms, the longest packet of the clients that are compared. A lost slot costs a 20 ms client one packet and a 10 ms client two: the same 20 ms of speech. What remains different: a packet carries the audio from *before* it was sent, so the lost piece can lie up to 20 ms earlier or later in the speech, depending on when in the slot each client sends.

### Profiles

`brmble-netproxy generate` writes these into `traces/`; a test keeps files and generator equal. All are one hour with seed 1. `generate N4 --seed 7 --dir DIR` makes another one of the same kind.

| File | Content | Loss, mean burst in the file |
|---|---|---|
| N0 | Nothing | 0 |
| N1 | 10 ± 1 ms | 0 |
| N2 | 20 ± 8 ms, 0.5% loss, every 10 s one slot with 60 ms extra | 0.51%, 20 ms |
| N3-2, N3-5, N3-10 | Random loss | 2.05%, 5.00%, 9.95%; 20-22 ms |
| N4 | Gilbert-Elliott **per slot**, enter 2%, leave 30% | 6.34%, 67 ms |
| N8 | 2% held back 20-80 ms, 1% duplicated. 1 to 3 packets of 20 ms, or 1 to 7 of 10 ms, pass a held one | 0 |

The exact definitions are in [document 03, section 5](../../docs/research/03-automated-audio-testing.md#5-network-profiles).

### Delay of the proxy itself

`brmble-netproxy measure [--delay-ms 10] [--load-threads N]` sends packets directly and through the proxy in turn and compares them. Measured 2026-12-26 on a Ryzen 7 9850X3D while other work used about half of the CPU; 6000 packets per direction, worst direction shown. Milliseconds on top of the planned delay:

| | Median | p99 | Maximum |
|---|---|---|---|
| Windows 11, N0 | 0.03 | 0.06 | 0.50 |
| Linux container (WSL2), N0 | 0.04 | 0.10 | 0.66 |
| Windows 11, 10 ms delay | 0.49 | 0.58 | 1.13 |
| Linux container (WSL2), 10 ms delay | 0.08 | 0.14 | 1.88 |

Without delay the receiving thread sends the packet itself. With delay a separate thread sleeps until it is due. Rust sleeps with a high-resolution timer on Windows, so the 15.6 ms system tick plays no part, but it still fires in steps of about 0.5 ms: an earlier measurement had a median of 0.22. When packets already wait, one that must leave earlier can be up to 1 ms late. The forwarding threads never print, write files or wait for the statistics.

### Receive lag

The arrival time decides which slot a packet meets. A receiving thread that gets the CPU too late would therefore change what happens to a packet, so `receive_lag` in `/stats` shows how long packets wait for it.

- **Linux** (`"method": "kernel"`): the kernel stamps every packet, and that time is used. The lag is corrected, and only reported. What it does to the sending shows up in `late_max_ms`.
- **Elsewhere** (`"method": "probes"`): the time after receiving is used. Every 5 ms a small packet with the time inside goes into each receiving socket and waits for the same thread; above 16 clients they take turns. The lag is measured, not corrected; too much of it makes the run invalid. A single stall that falls between two probes goes unnoticed.

Measured with `measure`, worst direction, in ms. The load is busy threads in the same process, all limited to two CPUs:

| | Median | p99 | Maximum | Run |
|---|---|---|---|---|
| Windows 11 | 0.04 | 0.07 | 1.14 | Valid |
| Windows 11, 4 busy threads | 0.01 | 0.04 | 0.25 | Valid |
| Windows 11, 12 busy threads | 0.04 | above 10 | 45 | Invalid |
| Linux container | 0.04 | 0.08 | 0.50 | Valid |
| Linux container, 4 busy threads | 0.02 | 4.6 | 10.6 | Corrected; invalid because packets left too late |

### In the container rig

```bash
docker build -f crates/brmble-testkit/Dockerfile -t brmble-netproxy .
docker run --rm brmble-netproxy measure
```

The image holds one static binary and `/traces`. A rig that runs everything in one container takes both with `COPY --from=brmble-netproxy`, as the Dockerfile shows. The control interface is only reachable inside its own network namespace, so a proxy in a separate container shares the namespace of the harness (`--network container:NAME`) or is controlled with `docker exec`. Start such a container with `--init`, or `docker stop` takes ten seconds.

### Not there yet

- **N10, blocking UDP** (milestone 2): a period with `loss` 1 already blocks UDP for a while after the start. Blocking it from the first packet needs a switch in `forward` in `src/proxy/udp.rs`.
- **N12, another source port** (milestone 2): replace `Client::socket` during the run. An outage of 2 s is a period with `loss` 1.
- N5, N6 and N7 need a converter for the original files.

## brmble-peer: a user without a screen

Joins a channel, sends given Opus packets at exact times and records what it hears.

```bash
BRMBLE_PASSWORD=... brmble-peer --server 127.0.0.1:64738 --name anna --channel Team --wait-for ben \
                                --send speech.jsonl --record heard.jsonl
```

It connects, joins, and waits until everybody in `--wait-for` is in the same channel. Then it prints one line with `unix_us`: time 0 on the wall clock, which is 200 ms ahead at that moment. `--help` lists the other options.

Both files have one JSON object per line. A packet to send is `{"at_us": 20000, "sequence": 2, "last": false, "opus": "hex"}`, with the sequence in units of 10 ms. The record has a line for every packet that was sent or received, for everything else that happened, and with the counters at the end. `at_us` of a received packet is when it came out of the socket.

Without real-time priority a packet can leave late when the computer is busy, so look at the `sent` lines before trusting a measurement. The place for the Opus codec is described in `src/peer.rs`; until then a script has to encode and decode, as `official/tones.py` does.

## official/check.sh: our client with the official one

Runs the official client, a server and `brmble-peer` in containers. Both sides send a row of tones at the same time, and a script checks that every tone arrived at the right moment. Then a muted user of ours loses the network and comes back; look at `after.png` to see how the official client shows that user. It needs an image with the official client, see the script.

## fake_server and relay: for tests of the client

`FakeServer` is a small Mumble server on localhost, and `Relay` a router that can change ports, cut connections and block UDP. The tests of `brmble-client` use both.

## The simulator: an hour of a call in seconds

`brmble_testkit::sim` plays speech through a trace to a receiver, on a virtual clock. It uses the same traces and the same network code as the proxy. The same input always gives the same output, to the sample.

```text
speech ─► talkers ─► network ─► receiver ─► device ─► sound, log, report
          encoder    trace      engine      callbacks
```

It has any number of talkers, packets of 10 to 60 ms, a listener whose clock drifts, and callbacks of any size that come late. The log holds every concealed piece, every change of the delay and the delay over time.

Audio counts as played when the mixer takes it, not when it is decoded: a receiver can decode ahead and throw that away. The delay runs from the mouth to the device of the listener, without the look-ahead of the encoder, which the report gives apart as `codec_ms`: 6.5 ms for Mumble below 64 kb/s and 2.5 ms from there on.

### Gates of milestone 3

`tests/gates.rs` runs them on the engine. A short version runs in CI. The versions of an hour take about 1.5 minutes:

```bash
cargo test --release -p brmble-testkit --test gates -- --ignored
```

| Gate (`docs/research/03`, 7.2) | Short, in CI | Long |
|---|---|---|
| Drift ±200 ppm: delay within ±10 ms, no dropouts | 150 s | 1 h each way |
| Recovery within 5 s after a stall of 200 ms and after the steps of N9: lowest and highest delay | Yes | - |
| No dropouts on N0 and N1 | 60 s, at 3 phases | 1 h, at 3 phases |
| Gain ±0.5 dB; response ±1 dB from 100 Hz to 12 kHz at 64 kb/s | Yes | - |
| No clipping with one talker at -3 dBFS | Yes | - |
| No allocation | `tests/no_alloc.rs` of the engine | - |
| Playout round with 10 talkers who lose the same packet: p99.9 below half a period | - | `cargo bench -p brmble-engine --bench playout`, by hand |

A delay only counts if all speech of that time was played from its packets and is in the sound, within 3 dB per half second.

Deliberate faults must make them fail: a receiver that goes silent, a buffer that never waits, no concealment, no drift correction, another resampler. Only `margin` at zero is not noticed, because the virtual threads always wake in time. Those tests are in the same file. The feature `faults` of the engine exists only for them.

**Not possible yet:** the cells of section 7.3, because they need the real client against real Mumble on the rig, and N5 and N6, whose traces do not exist yet. Dropouts are counted by the engine itself; the detector of the harness does not listen along yet.

## brmble-sim: compare jitter buffers on the same packets

```bash
cargo run --release -p brmble-testkit --bin brmble-sim -- --speech speech.wav --voice-activity --lead-ms 5 traces/*.json
```

An hour of one talker takes about 10 s on five threads of the development PC. `speech.wav` is one channel at 48 kHz. `--help` shows all options. `--out DIR` writes the sound of every call (left what was said, right what was heard) and its log.

| Receiver | What it is |
|---|---|
| `brmble` | `brmble-engine`, called as the client will call it |
| `mumble-default` | A **model** of official Mumble 1.5.939 with packets of 20 ms |
| `mumble-tuned` | The same with packets of 10 ms |
| `neteq` | WebRTC's jitter buffer, as ported to Rust in the crate [`neteq`](https://crates.io/crates/neteq), with its default settings and its own concealment |

All of them meet the same packets at the same times and decode with the same libopus.

**The model of Mumble is not Mumble.** Its jitter buffer is the C code that Mumble uses, compiled from `vendor/speexdsp`. The code around it is a port of `AudioOutputSpeech.cpp`. Threads and sound card are missing, so the numbers say how the two buffers compare and not how fast either client is. The rig decides that. In particular:

- Mumble's setting "output delay" is not in these numbers. It is the largest difference between the default (5) and the tuned client (1).
- So the model of the default client differs from the tuned one only in the length of its packets. Both use the same jitter buffer setting.

### What the numbers mean

- **Delay:** from the moment a sample was said to the moment the device takes it. It includes the length of the packet, the network and the wait for the next callback of 10 ms. It does not include the codec (6.5 ms) or the buffers of the devices. For our engine it includes `--lead-ms`: Mumble decodes in the callback of the device and we on a thread before it.
- **Missing:** speech that was not played from what was sent, whether something was made up for it or not.
- **Jumps:** changes of the delay by 4 ms or more within speech. That is where the detector of the harness starts to count.

### Results

[measured, 2026-12-26] One hour per trace in 5 calls with different phases, one talker, 40 kb/s, voice activity, speech from the evaluation part of the corpus, `--lead-ms 5`. The settings of the engine were chosen on the calibration part.

Delay p50 / p95 / p99, ms

| Trace | `brmble` | `mumble-tuned` | `mumble-default` | `neteq` |
|---|---|---|---|---|
| N0 | 22 / 26 / 26 | 31 / 39 / 39 | 39 / 57 / 59 | 36 / 41 / 44 |
| N1 | 34 / 38 / 38 | 41 / 49 / 49 | 49 / 67 / 69 | 46 / 51 / 54 |
| N2 | 50 / 54 / 54 | 63 / 77 / 97 | 79 / 97 / 107 | 96 / 116 / 122 |
| N3-2 | 22 / 26 / 26 | 33 / 39 / 39 | 49 / 59 / 59 | 36 / 43 / 46 |
| N3-5 | 22 / 26 / 26 | 33 / 39 / 39 | 53 / 59 / 59 | 36 / 44 / 47 |
| N3-10 | 22 / 26 / 26 | 35 / 39 / 39 | 53 / 59 / 59 | 36 / 44 / 47 |
| N4 | 22 / 26 / 26 | 33 / 39 / 39 | 45 / 59 / 59 | 36 / 43 / 46 |
| N8 | 22 / 26 / 26 | 35 / 63 / 85 | 55 / 85 / 105 | 58 / 82 / 92 |

Missing %, gaps per minute, jumps per minute

| Trace | `brmble` | `mumble-tuned` | `mumble-default` | `neteq` |
|---|---|---|---|---|
| N0 | 0.00, 0, 1 | 0.64, 38, 76 | 0.02, 1, 103 | 0.11, 39, 4 |
| N1 | 0.00, 0, 1 | 0.64, 38, 76 | 0.02, 1, 103 | 0.11, 39, 4 |
| N2 | 1.21, 21, 2 | 1.31, 31, 29 | 1.13, 25, 91 | 0.96, 72, 36 |
| N3-2 | 2.05, 61, 1 | 2.69, 98, 76 | 2.07, 61, 108 | 2.15, 102, 24 |
| N3-5 | 4.96, 142, 1 | 5.59, 178, 76 | 4.98, 142, 110 | 5.04, 187, 44 |
| N3-10 | 9.98, 272, 1 | 10.61, 306, 77 | 9.99, 270, 111 | 9.99, 322, 77 |
| N4 | 6.24, 59, 1 | 7.10, 105, 101 | 6.45, 59, 140 | 6.18, 106, 20 |
| N8 | 2.08, 62, 1 | 2.44, 83, 63 | 1.54, 44, 95 | 1.42, 110, 85 |

PLCMOS, with the mean difference from `mumble-tuned` for the same clip and its 95% interval (196 clips each; higher is better):

| Trace | `brmble` | `mumble-tuned` | `mumble-default` | `neteq` |
|---|---|---|---|---|
| N1 | 3.97 (-0.02 [-0.04, +0.01]) | 3.98 | 3.99 (+0.00 [-0.02, +0.03]) | 4.03 (+0.05 [+0.02, +0.08]) |
| N2 | 3.92 (+0.02 [-0.00, +0.04]) | 3.90 | 3.92 (+0.02 [-0.01, +0.05]) | 3.99 (+0.09 [+0.05, +0.13]) |
| N3-2 | 3.90 (+0.01 [-0.01, +0.04]) | 3.89 | 3.87 (-0.02 [-0.05, +0.01]) | 3.93 (+0.04 [+0.00, +0.07]) |
| N3-5 | 3.80 (+0.04 [+0.00, +0.08]) | 3.76 | 3.72 (-0.04 [-0.08, -0.00]) | 3.76 (+0.00 [-0.04, +0.04]) |
| N3-10 | 3.59 (+0.07 [+0.02, +0.12]) | 3.52 | 3.44 (-0.08 [-0.13, -0.03]) | 3.45 (-0.07 [-0.13, -0.02]) |
| N4 | 3.68 (-0.02 [-0.07, +0.02]) | 3.70 | 3.66 (-0.04 [-0.08, -0.00]) | 3.62 (-0.08 [-0.14, -0.03]) |
| N8 | 3.91 (+0.03 [+0.00, +0.06]) | 3.89 | 3.91 (+0.02 [-0.01, +0.05]) | 3.99 (+0.11 [+0.07, +0.14]) |

**Where we are better than the model of tuned Mumble.** The delay is 7 to 13 ms shorter at the median and 11 to 37 ms at p95. Mumble keeps one packet as margin and decodes another one ahead (`INTERAURAL_DELAY`). It also starts a new jitter buffer for each piece of speech. In the model that costs a concealed packet at each start and a delay that grows in the first pause, also on a perfect network. Without voice activity that part disappears. Our delay is then 11 to 13 ms shorter, and on most traces the number of gaps is the same:

Delay p50 / p95 / p99, ms

| Trace | `brmble` | `mumble-tuned` | `mumble-default` | `neteq` |
|---|---|---|---|---|
| N0 | 22 / 26 / 26 | 35 / 39 / 39 | 63 / 69 / 75 | 36 / 40 / 40 |
| N1 | 34 / 38 / 38 | 45 / 49 / 49 | 73 / 79 / 85 | 46 / 50 / 50 |
| N2 | 50 / 54 / 54 | 63 / 67 / 67 | 95 / 113 / 117 | 99 / 116 / 120 |
| N3-2 | 22 / 26 / 26 | 35 / 39 / 39 | 57 / 67 / 77 | 35 / 44 / 47 |
| N3-5 | 22 / 26 / 26 | 35 / 39 / 39 | 57 / 69 / 77 | 35 / 44 / 46 |
| N3-10 | 22 / 26 / 26 | 35 / 39 / 39 | 55 / 67 / 75 | 36 / 44 / 48 |
| N4 | 22 / 26 / 26 | 35 / 39 / 39 | 55 / 59 / 59 | 35 / 43 / 47 |
| N8 | 22 / 26 / 26 | 35 / 47 / 59 | 87 / 115 / 123 | 60 / 81 / 89 |

Missing %, gaps per minute, jumps per minute

| Trace | `brmble` | `mumble-tuned` | `mumble-default` | `neteq` |
|---|---|---|---|---|
| N0 | 0.00, 0, 0 | 0.00, 0, 0 | 0.00, 0, 1 | 0.00, 0, 0 |
| N1 | 0.00, 0, 0 | 0.00, 0, 0 | 0.00, 0, 1 | 0.00, 0, 0 |
| N2 | 1.21, 21, 0 | 1.13, 21, 0 | 0.87, 21, 5 | 0.87, 42, 31 |
| N3-2 | 2.05, 60, 0 | 2.05, 60, 0 | 2.05, 60, 4 | 2.04, 64, 16 |
| N3-5 | 5.00, 142, 0 | 5.00, 142, 0 | 5.00, 142, 6 | 4.98, 151, 36 |
| N3-10 | 9.95, 269, 0 | 9.95, 269, 0 | 9.95, 269, 7 | 9.88, 286, 67 |
| N4 | 6.34, 57, 0 | 6.55, 66, 27 | 6.44, 57, 39 | 6.18, 68, 12 |
| N8 | 2.04, 60, 1 | 2.03, 60, 2 | 0.66, 18, 14 | 1.18, 78, 63 |

**Where we are worse.**

- **Reordered packets (N8).** We do not wait for them: 2.1% is missing, against 1.5% for default Mumble (0.7% without voice activity) and 1.4% for NetEq. They pay 30 to 65 ms more delay for that. `--set loss-cost=40` makes the same choice for us: 0.7% missing at 82 ms, on the calibration speech.
- **Wi-Fi (N2).** Default Mumble and NetEq miss up to 0.35 percentage points less, at 30 to 50 ms more delay. Tuned Mumble misses 0.1 less without voice activity.
- **PLCMOS against NetEq.** NetEq scores 0.06 to 0.08 higher on N1, N2 and N8, at 12 to 46 ms more delay. We score 0.15 higher on N3-10. The other differences are within the noise.
- **PLCMOS against tuned Mumble is mostly a draw.** Only N3-5, N3-10 and N8 are above zero, by 0.03 to 0.07. On N1 and N4 the mean is 0.02 lower. The margin of the gates is 0.10, and no interval reaches it.

ViSQOL is 0.05 to 0.14 higher than that of tuned Mumble on all seven traces, but it only counts on a clean network, because it does not judge concealment well.
