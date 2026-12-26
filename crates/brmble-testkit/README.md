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
4. `POST /start` when the audio starts.
5. Afterwards read `GET /stats`, and `GET /packets` for details. Then stop the process.

One process is one run: a second start is refused, and nothing is reset.

`--up` impairs client to server, `--down` server to client. Leave one out and that direction is forwarded untouched. A voice packet passes both, so **to apply a profile once, use only `--up`**. The same trace in both directions hits the same moments twice; use another seed for independent losses. `--offset-ms 40000` begins 40 s into the trace, so one file of an hour serves many different runs.

All clients in a direction meet the same decisions. That is on purpose.

### Control interface

HTTP on a loopback address; any other address is refused at start. No body, no authentication.

| Request | Answer |
|---|---|
| `POST /start` | Trace time 0 is now. JSON with `start_unix_ms` |
| `POST /start?in_ms=500` | Trace time 0 is half a second from now, so the caller can prepare playback |
| `GET /stats` | JSON, see below |
| `GET /packets` | CSV with one line per packet; only after the start |

Errors have status 400, 404, 405 or 409 and a JSON body with `error`.

```python
import json, urllib.request
def call(path, method="GET"):
    request = urllib.request.Request("http://127.0.0.1:64780" + path, method=method)
    return urllib.request.urlopen(request).read().decode()

start = json.loads(call("/start?in_ms=250", "POST"))   # play when time.time() * 1000 == start["start_unix_ms"]
stats = json.loads(call("/stats"))
```

In a container without Python or curl: `docker exec NAME /brmble-netproxy start --control 127.0.0.1:64780`, and the same with `stats` or `packets`.

**`/stats`**: `phase` (`waiting`, `running`, `ended`), `time_ms` on the scale of the trace, the traces in use, TCP totals, and per client and direction:

| Field | Meaning |
|---|---|
| `received` | Arrived while the trace ran. Equals `forwarded + lost + dropped` once nothing is waiting |
| `forwarded`, `lost`, `delayed`, `reordered`, `duplicated` | What was done to them. `reordered` means held back; if nothing was sent meanwhile, nothing overtook it |
| `dropped` | Not in the trace: packet above 2048 bytes, more than 16,384 waiting, or sending failed. Must be 0 |
| `before_start`, `after_end` | Packets outside the trace. Not part of the other counts |
| `first_ms`, `last_ms` | First and last arrival, relative to the start |
| `late_max_ms`, `late_over_1ms` | How much later than planned packets left the proxy |

**A run is only valid if** `phase` is still `running`, `dropped`, `refused_packets` and `log_missed` are 0, and `late_over_1ms` is a small share of `forwarded`.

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
| N8 | 2% held back 20-80 ms (1 to 3 packets of 20 ms pass), 1% duplicated | 0 |

The plan does not say what "jitter 8 ms" or a Gilbert-Elliott step means. These are choices: jitter is even within ±8 ms, as `tc netem` does without a distribution, and a step is one slot of 20 ms, not one packet.

### Delay of the proxy itself

`brmble-netproxy measure [--delay-ms 10]` sends packets directly and through the proxy in turn and compares them. Measured 2026-12-26 on a Ryzen 7 9850X3D while other work used 20-50% of the CPU; 6000 packets per direction, worst direction shown. Milliseconds on top of the planned delay:

| | Median | p99 | Maximum |
|---|---|---|---|
| Windows 11, N0 | 0.03 | 0.06 | 0.39 |
| Linux container (WSL2), N0 | 0.04 | 0.09 | 0.50 |
| Windows 11, 10 ms delay | 0.22 | 0.57 | 1.14 |
| Linux container (WSL2), 10 ms delay | 0.11 | 0.18 | 1.16 |

Without delay the receiving thread sends the packet itself. With delay a separate thread sleeps until it is due; Rust sleeps with a high-resolution timer on Windows, so the 15.6 ms system tick plays no part. When packets already wait, one that must leave earlier can be up to 1 ms late. The forwarding threads never print, write files or wait for the statistics.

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
