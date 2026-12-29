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
    {"start_ms":5000,"duration_ms":20,"loss":1.0},
    {"start_ms":9000,"duration_ms":2000,"loss":1.0,"tcp_stalled":true},
    {"start_ms":11000,"duration_ms":20,"new_source":"address"}
  ]
}
```

| Field of a period | Meaning; zero if left out |
|---|---|
| `start_ms`, `duration_ms` | Multiples of `slot_ms`; required. Sorted, no overlap |
| `loss`, `reorder`, `duplicate` | Chance per slot, 0 to 1 |
| `delay_ms`, `jitter_ms` | Evenly spread from `delay_ms - jitter_ms` to `delay_ms + jitter_ms`. Jitter may not exceed delay |
| `reorder_min_ms`, `reorder_max_ms` | How long a reordered packet is held back, evenly spread |
| `before_start` | `true`: UDP is also blocked before the start signal, so from the first packet. Only in the first period, with `start_ms` 0 and `loss` 1 |
| `tcp_stalled` | `true`: TCP stands still, new connections too. What was sent goes on afterwards |
| `new_source` | `"port"` or `"address"`: from the start of this period on, the server sees the clients somewhere else |

- Time that no period covers is a perfect network.
- `keep_order` (default true): the path is a queue, so a late packet holds up those behind it, and a delay spike empties at 1 ms per ms. With false, every slot has its own delay and packets can overtake.
- **Before the start** only the fixed delay of the first moment applies: no loss, jitter, reordering or duplicates, unless the first period has `before_start`. Clients connect normally, and the delay does not jump at the start.
- **After the end** only the fixed delay of the last moment applies, and `phase` becomes `ended`.
- An unknown field, version or impossible value is an error.
- Recorded traces fit as well. Teams traces (N5, N6) are periods of 20 ms with `loss` 1; the 3GPP profiles (N7) are periods of 20 ms with their own `delay_ms` or `loss` 1, and `keep_order` false.

`brmble-netproxy check FILE...` validates files and shows what they do.

### Blocked UDP and another network

The last three fields are for N10 and N12, and only work in the proxy: `brmble-sim` refuses them. They also follow the clock of the trace, so a run is repeatable.

| To test | Periods |
|---|---|
| N10, UDP blocked from the first packet | `{"start_ms":0,"duration_ms":40000,"loss":1,"before_start":true}` |
| N10, blocked during a call, then the same port | `{"start_ms":3000,"duration_ms":10000,"loss":1}` |
| N12, new source port | `{"start_ms":3000,"duration_ms":20,"new_source":"port"}` |
| N12, outage of 2 s, then a new source address | `{"start_ms":3000,"duration_ms":2000,"loss":1,"tcp_stalled":true}`, `{"start_ms":5000,"duration_ms":20,"new_source":"address"}` |

- `loss` and `before_start` work in one direction, so give `--up` and `--down` the same file. `tcp_stalled` and `new_source` change the connection as a whole: one of the two files is enough, and two that differ are an error.
- **A new port** only applies to UDP. The next packet of every client leaves from another port. The old one stays open: what the server still sends there counts as `lost`, and the server does not hear about it.
- **A new address** applies to TCP as well. A connection from before gets a reset as soon as the client sends something. The server is not told: for it, that connection is still open and just silent, as after a real change of network. The clients come from `127.0.0.2`, then `127.0.0.3`, so the server has to be on `127.0.0.0/8`. macOS only has `127.0.0.1` by default.
- `sources` per client in `/stats` lists where the server saw it, or `null` without a route to the server. `moved` in the TCP totals counts the connections that broke.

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

- N5, N6 and N7 need a converter for the original files.
- **The files of N7 are not in this repository:** `dly_error_profile_1.dat` to `dly_error_profile_6.dat` of 3GPP TS 26.114, table 8.1. They are in `delay_and_error_profiles.zip`, which is inside [`ts_126114v160700p0.zip`](https://www.etsi.org/deliver/etsi_ts/126100_126199/126114/16.07.00_60/ts_126114v160700p0.zip) at ETSI, next to the PDF of the standard. ETSI does not allow copies without its permission, so everybody has to get them there. A line is the delay of one packet in ms, or -1 for a lost one. A packet is 20 ms, and 40 ms in profile 5. A test has to start at a random line (8.2.3.3).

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

`check.sh FOLDER SPEECH.wav` is another test: a whole call with speech. The official client has its own loudspeaker as microphone, so it says back what it hears. First `brmble talk` calls it, with files for its devices, and then a second official client does. Whoever calls hears himself after both directions, so one clock measures the delay. `brmble-compare` looks for every 200 ms of what was said in what came back.

- What our program reports is the delay up to the imagined device. The official client has the buffers of PulseAudio in its delay.
- Nothing in the container has real-time priority, so a busy computer makes both late. Look at the dropouts in `brmble.txt` before using a number.

## path: everybody of a call on one clock

`Stage` is an imagined computer that follows the real clock. `Stage::enter` starts a complete call on it, with all threads and real sockets, and `compare` finds what one user said in what another one heard. `LongCheck` does that for as long as it takes and leaves no sample out. `tests/call.rs` of `brmble-client` uses it. On a busy computer the imagined sound card itself is late, and then missing sound proves nothing. `Fake::take_overslept` tells how much too late its thread woke up, without any work of ours in it. Only if that was 10 ms or more, a comparison that failed is done again, at most twice. The tests about muting never get another try. The strict tests, on a virtual clock, are in `src/call/whole.rs` there.

## fake_server and relay: for tests of the client

`FakeServer` is a small Mumble server on localhost, and `Relay` a router that can change ports, cut connections and block UDP. The tests of `brmble-client` use both.

### A call while the network changes: N10 and N12

`tests/common/call.rs` in `brmble-client` holds a call of three people. Anna talks and Carl is muted with an open microphone, both behind a proxy with the same trace. Ben talks and has a good network. The same calls run against `FakeServer` in CI, and against the pinned Mumble server with the other tests that need Docker:

```bash
cargo test -p brmble-client --test fake_server -- n1 --nocapture
cargo test -p brmble-client --test real_server -- --ignored n1 --nocapture
```

A call passes if:

- no speech is lost outside the expected gaps, no packet comes more than 0.3 s late and nothing comes twice;
- the client told the program about every gap;
- all speech goes through TCP from the fallback until the reconnect or the return of UDP, in both directions, and over UDP at the end;
- the fallback, the reconnect with its reason, and the return of UDP come when the rules say so;
- nobody hears Carl, and in each of his sessions the others see him muted within 0.1 s and never unmuted after that.

Measured 2026-12-26 on Windows 11, on localhost. Each range is over the three ways of the voice (Anna to Ben, Ben to Anna, Ben to Carl) in four calls, two with `FakeServer` and two with Mumble 1.5.939. **Lost** is speech that never arrived. **Silence** is the longest time without new speech at the listener while the other was talking, so speech that is only held back counts as well. **Latest** is the packet that took longest. The columns **before** say what was lost when three pings a second apart had to go unanswered (nine calls, eight for the one without a pause).

| Case | Anna's voice, before | Now | Ben's voice, before | Now | Silence | Latest | UDP is back | Reconnects |
|---|---|---|---|---|---|---|---|---|
| N10, UDP blocked from the first packet | None | None | None | None | 0.02-0.03 s | 14 ms | Never, all voice through TCP | 0 |
| N10, blocked for 10 s, same port | 3.74-3.90 s | 0.90-0.92 s | 3.76-3.92 s | 0.90-0.96 s | 0.92-0.98 s | 9 ms | 2 s after the block | 0 |
| N10, blocked for 42 s, same port | 3.68-3.88 s | 0.86-0.92 s | 3.68-3.92 s | 0.86-0.96 s | 0.88-0.98 s | 11 ms | 1 s after the block | 1, during the block and in a pause |
| N12, new port, a pause in the call | 3.74-3.88 s | 0.90-0.92 s | 3.74-3.94 s | 0.90-0.96 s | 0.92-0.98 s | 12 ms | 31 s after the change | 1, in the pause |
| N12, new port, nobody ever pauses | 3.82-3.88 s | 0.90-0.92 s | 3.82-3.92 s | 0.90-0.96 s | 0.91-0.98 s | 19 ms | 91 s after the change | 1, costs 0.00-0.04 s more |
| N12, outage of 2 s, then a new address | 4.02-5.92 s | 4.02-4.06 s | 4.00-5.94 s | 4.00-4.06 s | 4.03-4.08 s | 15 ms | At once after the reconnect | 1 |

- The gap is the time in which no ping is answered, see [below](#how-soon-a-call-leaves-a-dead-udp). Until then nobody can know that UDP is dead.
- **Mumble 1.5.939 sometimes damages a packet.** It sends UDP from two threads that encrypt into one static buffer without a lock (`Server::sendMessage`) [read]. So voice that came through the tunnel can get mixed up with the answer to a ping. The listener gets the packet and cannot decrypt it. With 50 pings a second, sent together with the voice, this hit 15, 15, 29 and at least 60 of about 1800 voice packets in four calls; without those pings 0 to 3 in four other calls. In the first 24 calls with Mumble one packet was missing at such a moment, probably for this reason [inferred]. The calls now count such a packet apart, and only if the listener really got one that did not decrypt. With `FakeServer` there may be none. On 2026-12-27 one call on Windows failed because a packet was missing in the tunnel without such a datagram within 0.1 s; one packet in that call came 0.28 s late. The cause is unknown: 16 more calls there and 192 on Linux did not show it.
- **Mumble can refuse the first packet after a login, and tells nobody.** It divides the size of a packet by the time since the connection was made, and drops the packet if that is above its bandwidth limit (`BandwidthRecord::addFrame`) [read]. A packet of 80 bytes comes too soon for 9.3 ms with a limit of 96 kb/s, for 1.6 ms with the default of 558 kb/s and for 0.9 ms with 1 Mb/s [computed]. A login on the same machine took about 10 ms. Measured 2026-12-27 on Linux, with somebody who talks all the time and logs in again and again: with 96 kb/s a packet was lost this way after 884 of 14,313 logins (6%), with 1 Mb/s after none of 7,111. It is always one packet of 20 ms. We leave it: the client would have to hold back speech, and with a round trip of more than about 5 ms the login already takes longer than those 9.3 ms [computed]. So it happens on the same machine or a LAN. The two calls that log in while somebody talks use a server with 1 Mb/s. So this is no new excuse for a lost packet: as before, only one that Mumble damaged is counted apart.
- Others now see Carl muted at once after a reconnect, in one session of all after 6 ms. Before the mute went along with the login, it took up to 31 ms here, and one round trip on a real network [inferred].
- With a new address TCP is dead as well. The client notices that by the ping that it sends there before voice may leave UDP: once the network is back, a reset comes instead of an answer. Voice stays on UDP until then. After that the client waits 2 s, as after every lost connection. So 4 s is the outage of 2 s and that pause.
- **That call can fail on a slow machine.** The new connection has 1 s before the gap is over the 5 s that the test allows. On GitHub 2 of 128 calls failed with 5.08 and 5.24 s: all four calls that ran at that moment were about 1 s late, and the cause was not recorded. It did not happen again in 960 calls with the steps recorded, half of them with the client before the change of 2026-12-27. The longest gap there was 4.48 s, and all 17 calls above 4.2 s ran on one of the eight machines. In the calls whose steps were printed the client noticed the break and connected again within 6 ms of the expected moments. The rest passed before the server saw the connection, or during the login. No request for a connection was sent twice there. [measured]
- **An idea that is not built: a second attempt to connect** after about 300 ms, next to the first. Linux repeats a lost request for a connection only after 1 s. That may have been the second above, which is not proven, and a user on a bad network can lose one too. The price is that the server counts every connection for its automatic ban, by default more than 10 in 120 s (`Meta::banCheck` in `murmur/Meta.cpp`) [read]. Two for each login would use that up twice as fast.
- The real server runs in Docker, which hides the address of the clients behind its own. A new address is therefore only a new port and a new TCP connection for it. Only `FakeServer` sees `127.0.0.2`.

### How soon a call leaves a dead UDP

`tests/fallback.rs` answers three questions with a real `Session`, a model of the server and the traces, on a virtual clock: what a failure of UDP costs, what an outage of the whole network costs, and whether a network that only loses packets makes voice leave UDP. TCP crosses the same network there, and sends again what got lost. The rules are items 5 and 6 of [document 01](../../docs/research/01-existing-brmble.md).

**Where the time goes.** Before, pings went every second and three had to go unanswered: 3 to 4 s, all of it waiting. The change itself takes no time in our direction: the next packet of voice goes through TCP. The server decides about the other direction, and keeps using UDP until something comes through the tunnel (`Server.cpp:1748`) [read]. So the client sends a ping through it at once, and that direction loses one trip to the server more.

| Lost when UDP fails, N1 [simulated, 100 moments each] | Before: least, median, most | Now |
|---|---|---|
| Our voice, both talk | 3.00, 3.60, 3.98 s | 0.82-0.84, 0.94, 0.98-1.06 s |
| Our voice, only we talk | 3.00, 3.60, 3.98 s | 0.80-0.82, 0.94, 1.06 s |
| Voice of the other | 3.02, 3.62, 4.00 s | 0.86, 0.96-0.98, 0.98 s |

It makes no difference whether one direction fails or both. If UDP fails in a silence and the other starts to talk after that, nothing tells us that voice should come: up to 1.8 s, and 5.8 s after a silence of more than 10 s. Before, that was 4 and 8 s.

**How often a working UDP is left for no reason.** Losses that differ per direction, both talk [simulated, 200 hours, before the client asked TCP first, which can only make it rarer; "Now" for N5 and N6 is measured, see below]:

| Network | Before, per hour | Now, per hour | Seemed dead for at most, in the hour of the test (limit 0.80 s) |
|---|---|---|---|
| N0, N1, N8 | 0 | 0 | 0.10 s |
| N2 | 0 | 0 | 0.20 s |
| N3-2, N3-5, N3-10 | 0.2, 2.9, 20 | 0 | 0.20, 0.25, 0.30 s |
| N4 | 5.5 | 0.01 (3000 hours) | 0.50 s |
| N5, real loss, short bursts | 40 | 0 (2.7 hours) | |
| N6, real loss, long bursts | 201 | 1.3 (12.7 hours) | |

N5 and N6 are the Teams traces of document 03, put behind each other in a random order, with other ones for each direction. They are not in this repository. When voice left UDP there, half of the times less than 38% (N5) and 24% (N6) of the packets had come through in the worse direction in the second before.

The six profiles of N7 never make voice leave UDP, in 20 hours each. UDP seemed dead for at most 0.65 s. [simulated] Their files are not here either, see [where to get them](#not-there-yet).

**On N5 and N6 it is worse to leave UDP than to stay, so voice goes only when TCP has just shown that it works.** TCP crosses the same network. It sends everything again that got lost, and holds back what comes after it until then. So just before UDP counts as dead, the client sends its next ping over TCP early. Voice leaves UDP when that is answered. Whole N5 and N6, every trace once per direction and round:

| Lost or late: our voice, voice of the other [measured] | Stays on UDP | Asks first (now) | Did not ask (before) |
|---|---|---|---|
| N6, rounds 1-8, 6.3 hours each | 27.7%, 27.7% | 27.9%, 28.0% | 39.6%, 36.8% |
| N6, rounds 9-16, 6.3 hours each | 28.0%, 28.2% | 27.9%, 28.0% | |
| N5, 2 rounds, 2.7 hours each | 10.0%, 9.8% | 10.2%, 9.8% | 10.3%, 10.1% |
| **Times that voice left UDP, per hour:** N6, N5 | 0, 0 | 1.3, 0 | 56, 7.4 |

- Between asking first and staying there is no difference on N6: less than 0.1 percentage points, with 95% intervals of about 0.5 either way (16 rounds).
- Measured 2026-12-27 with two `brmble-peer`, Mumble 1.5.939 and the TCP of Linux in one container per call. `tc netem` lost what the trace says, for UDP and TCP alike, with 20 ms each way. Both talked all the time. The order within a round was random. The client that stays is the one of before with a limit that it never reaches.
- **Late** is more than 0.2 s later than the network needs. That is the longest wait of our receiver.
- Up to 26 calls ran at the same time, and other programs kept the PC busy. No packet of the other that came over UDP took more than 0.2 s too long, of 6.2 million.
- The clock that played the traces ran 2% slow, so the last 2% of each piece is missing, for every client alike.
- This was measured before one repair. The client did not count the answer to a ping over TCP that left together with the first lost ping over UDP, and then stayed on UDP for up to 5 s more. While both talk, one of 20 pings over UDP leaves with one over TCP, so that touches at most about 1 of 20 silences here. [computed]

**When TCP is silent too,** voice stays on UDP, and a ping follows every 50 ms. The ping over TCP is stuck by then. Nobody waits for it: the first way that answers gets the voice.

- *UDP answers first:* voice stays there. The late answer over TCP changes nothing.
- *TCP answers first:* that took more than 0.2 s longer than a round trip, so it may only say that something got through at last. The client asks once more, and then any answer counts. Only an answer to its latest ping does, so a TCP that is always more than 5 s behind never gets the voice.

| Outage of the whole network [simulated] | 0.9 s | 1.5 s | 2.5 s | 4 s |
|---|---|---|---|---|
| Lost or late, now | 0.9 s | 1.5 s | 3.8 s | 6.6 s |
| Before | 1.5 s | 2.1 s | 4.0 s | 7.3 s |

After 128 lost datagrams neither side can read UDP until TCP brings the nonce. So after 2.5 and 4 s everything waits for the next try of TCP, and TCP waits twice as long every time.

**Does asking break the TCP connection?** It counts as dead when a ping over TCP has no answer for 20 s, and on N6 that happens. Every packet that leaves in a burst of losses is one more chance that TCP starts to wait. So the question takes the place of the next regular ping.

| N6, calls that broke [measured] | Hours each | Stays on UDP | Asks first (now) | First trial | Did not ask (before) |
|---|---|---|---|---|---|
| Rounds 1-8 | 6.3 | 27 | 38 | 48 | 96 |
| Rounds 9-16 | 6.3 | 34 | 16 | | |
| Together | 12.7 | 61 | 54 | | |

- **No difference found between asking first and staying:** 39% fewer to 28% more (95%). A small one is likely: a model of TCP gives 14% more, 14.5 against 12.7 per hour [simulated, 400 hours]. Rounds 9-16 were added after 3 rounds, when the count was 20 against 9 with failed logins, to find out whether that was chance.
- The first trial broke more often than staying: 48 against 27, and the chance of that between equals is 2%. The order was random and the network and the PC were the same, so it was the trial. It sent about 4400 extra pings per hour. The client now asks 108 times per hour.
- What counts is how many pings leave. A single early ping in a burst of losses started a break as often as a regular one: 9 of 664 and 17 of 1377, with the rule of now.
- After a break, a login can fail as well on this network: 46 times when staying, 44 times when asking first. Those are not in the table.

**Shorter is possible, but not without leaving UDP for nothing.** With a limit of 0.6 s a failure costs 0.73 s (median) and N4 leaves UDP 0.3 times per hour; with 0.4 s that is 0.53 s and 5 times. [simulated, 3000 hours, without asking TCP first] A shorter limit also means more questions over TCP.

**What it costs.** While we talk 4 pings per second go out, 4.5 on N4, instead of 1. While only others talk it is 1, and in silence 0.2, as before. In doubt it is 20 per second, for at most a second, or for as long as UDP and TCP are both silent. [simulated] A ping is about 42 bytes with all headers. The server has no limit for them [read].

**What does not work.**

- *Send our last second of speech again through the tunnel.* The listener gets it in one burst. Our model of Mumble plays 10% of it in a talk with pauses and up to 80% in one without, and keeps the delay. With a burst of 1 s in every 37 s and no pauses, the median delay became 0.73 s (tuned) and 1.07 s (default) instead of 0.06 and 0.08 s. [simulated]
- *Send voice both ways while in doubt.* The server counts both copies for the bandwidth limit and sends both on to everybody. With 40 kb/s and packets of 10 ms that is 131 kb/s, more than a server allows that is set to 96. [read, computed] Each copy also makes it change its own direction.

## The simulator: an hour of a call in seconds

`brmble_testkit::sim` plays speech through a trace to a receiver, on a virtual clock. It uses the same traces and the same network code as the proxy. The same input always gives the same output, to the sample.

```text
speech ─► talkers ─► network ─► receiver ─► device ─► sound, log, report
          encoder    trace      engine      callbacks
```

The talkers are perfect, for tests of the receiving side. With `record`, speech goes through a virtual microphone and our own sending side instead:

```text
speech ─► microphone ─► sending side ─► packets with the time they left
          blocks,       engine
          late, gaps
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
| No clipping with one talker at -3 dBFS, and with eight | Yes | - |
| No allocation | `tests/no_alloc.rs` of the engine | - |
| Playout round with 10 talkers who lose the same packet: p99.9 below half a period | - | `cargo bench -p brmble-engine --bench playout`, by hand |

A delay only counts if all speech of that time was played from its packets and is in the sound, within 3 dB per half second.

Deliberate faults must make them fail: a receiver that goes silent, a buffer that never waits, no concealment, no drift correction, another resampler, no limiter. Only `margin` at zero is not noticed, because the virtual threads always wake in time. Those tests are in the same file. The feature `faults` of the engine exists only for them.

### Both sides together

`tests/sending.rs` plays words in a quiet room through both sides, over N0 and N1, and looks for them in the sound of the listener. The start and the end of every word must be there, nothing may be concealed, every packet must leave at the time of its number, and 1 s into a word the delay of its start must be gone. Deliberate faults make these fail: sending starts where speech was recognised, no packet is the last, no hold time, silence takes no numbers, the delay stays.

The other tests are about the key, mute, a new limit of the server and sound that the microphone lost.

`cargo run --release -p brmble-testkit --example sending -- SPEECH.f32` prints how long packets wait on the sending side for several kinds of microphone, and the delay from mouth to ear per part. With 73 s of one speaker in a quiet room, continuous transmission and blocks of 10 ms, without the devices [measured, means in ms]:

| Trace | Packet | Look-ahead | Network | Receiver | Sum | With packets of 20 ms |
|---|---|---|---|---|---|---|
| N0 | 10 | 2.5 | 0.0 | 5.7 | 18.2 | 28.2 |
| N1 | 10 | 2.5 | 10.2 | 5.6 | 28.2 | 38.2 |
| N2 | 10 | 2.5 | 21.7 | 14.1 | 48.3 | 58.4 |

**Not possible yet:** the cells of section 7.3, because they need the real client against real Mumble on the rig, and N5 and N6, whose traces do not exist yet. Dropouts are counted by the engine itself; the detector of the harness does not listen along yet.

## Noise suppression: which one keeps the speech

`src/suppression.rs` judges candidates for the noise suppression of milestone 6. The engine has `rnnoise`, in [two parts](../brmble-engine/README.md#noise-suppression) and off by default. The tool answers two questions: does speech stay whole, and is the click of a mouse gone? It does not compare with Mumble: [that was tried](#against-the-noise-suppression-of-mumble-no-comparison) and did not work. The rows for noise of section 7.5 in `docs/research/03` need DNSMOS and the word error rate, and those for echo and level are about other parts. All of that comes later.

```bash
P="uv run --project harness --extra metrics python crates/brmble-testkit/suppression/score.py"
$P prepare SPEECH      # the calibration sentences: 10 speakers, 60 each
cargo run --release -p brmble-testkit --example suppression -- SPEECH OUT
$P score OUT/clean 20  # ViSQOL, behind Opus at 72 kb/s: 20 sentences of each speaker, as in the table
```

### What is judged

| Name | What it is | Delay |
|---|---|---|
| `nothing`, `mute` | Two fakes. The first has to fail on clicks, the second on speech | 0 |
| `rnnoise` | [`nnnoiseless`](https://crates.io/crates/nnnoiseless) 0.5.2 | 10 ms |
| `rnnoise-24`, `rnnoise-12` | The same, but nothing gets more than 24 or 12 dB weaker. The second is not meant to pass on clicks | 10 ms |
| `webrtc-veryhigh`, `webrtc-moderate` | [`sonora`](https://crates.io/crates/sonora) 0.3.0, the suppressor of WebRTC, at most 21 and 12 dB. For steady noise only: it learns too slowly for a click | 6.8 ms |
| `engine` | The whole sending side of the engine with its noise suppression, up to the encoder | 10 ms |
| `…-key800`, `…-key20` | It hears only what may leave (of the engine, only the filter: its network hears everything): from 800 or 20 ms before a sentence until 200 ms after it, with 4 empty frames around that | The same |

The last ones matter for privacy. A suppressor keeps some sound in its memory. If it also hears what the gate keeps back, some of that can still leave in the first 36 ms after the gate opens, and a little of it later.

### The limits

They were fixed before the first result, and only the owner changes them.

| Measure | Limit |
|---|---|
| Starts, and ends: the first and the last 100 ms of a sentence, in pieces of 5 ms. A piece is lost if it gets more than 10 dB weaker. More than 20 ms lost is a cut | At most 1% of the starts and 1% of the ends, in a quiet room (noise 40 dB below the voice) and with noise 15 dB below it. At 5 dB it is only reported |
| A click in a word: speech that is lost around it, and is not lost without the click | More than 20 ms at no more than 1% of the 100 presses, each counted together with its release |
| A click far from speech, in the quiet room | At least 95% gone: 20 dB weaker, or not above the noise that is left |
| ViSQOL of clean speech, with minus without the suppressor | The lower end of the 95% interval is above -0.10 |

- The speech is measured by itself. A second run has the speech upside down and the noise as it is, and half of the difference is the speech. Without that, a piece 7 dB above the noise that disappears completely would only count as 7.8 dB weaker, because the noise stays.
- **What that does not see:** half of the difference is only the speech if the suppressor does the same in both runs. If it takes a start away completely in one run and leaves it in the other, half of the speech is left. That is 6 dB weaker, and does not count as lost. The first measure compared the mix, and had the opposite weakness: it did not depend on a second run, but noise that stays could hide a loss. Both gave nearly the same for `rnnoise`: 2 starts and 1 end cut in the quiet room with the first, 1 and 1 with this one, and 1 start and no end with noise at 15 dB with both. [measured]
- **For the engine there is a third measure without a second run:** its network hears the mix, and its filter applies those gains to the speech alone. That is exact for the gains. But the filter also looks for the pitch in what it gets, so speech and noise do not add up to the mix exactly. That difference is 44.5 dB below the speech in the quiet room, 22.7 dB with noise at 15 dB and 14.5 dB at 5 dB. [measured]
- Only pieces above the noise count, by 6 dB, and at most 30 dB below the voice. Taking out what is below the noise is no fault. So in noise not every start can be judged. `mute` shows how many can: with noise at 15 dB 533 starts and 162 ends of the 600, at 5 dB 361 and 4. The limits count against all 600.
- Levels are measured from 100 Hz on, because a suppressor may take out rumble. For clicks from 1 kHz on.
- ViSQOL gets the sentences without the noise. In the quiet room a suppressor also earns points for the noise that it takes out (0.12 in a first try with 12 sentences), and that would hide damage to the speech. This is the only change after a first number, and it makes the limit stricter.
- What is left of a click is the sound with the click minus the same sound without it, both behind the suppressor. For a click in a word there is a third run with the click upside down: half the sum of both is the speech, if the suppressor does the same in both.
- The 200 clicks far from speech are 100 presses, each with its release after it, and all 200 count by themselves. The history that the press leaves for the release hardly matters: measured one by one also 33 are gone, and for 95% of the clicks the difference is at most about 0.2 dB. [measured, `rnnoise`]
- In a word there are also 100 presses with their release, but there both count as one: what they take from the speech together may not be more than what one click may take. That is stricter.
- **What this cannot show:** 1% of 600 starts is 6, and 10 speakers only show gross faults. 20 dB weaker is much quieter, not inaudible, so the level above the noise that is left is reported too. ViSQOL hears nothing above 8 kHz, and both sounds get the same level first; so the change of level, and that of 8 to 16 kHz, are reported.
- **The clicks are made, not recorded**, and so is the noise. So this says nothing about the click of the talk button itself. Real ones have been recorded once, see below.

**Real clicks, one recording:** one person, one mouse, one keyboard, 14 or 15 presses of each, and one microphone with something behind it that makes it silent between sounds. [measured, by a program outside this repository; medians, with the lowest and the highest]

| | Mouse, down | Mouse, up | Key, down | Key, up |
|---|---|---|---|---|
| Peak, against the mean level of the voice, dB | -8.5 (-72 to -6) | -6.3 (-67 to -5) | 8.7 (-11 to 19) | -12.9 (-23 to 0) |
| Begins after the event of the button, ms | 34 (-11 to 35) | 36 (-100 to 50) | 13 (-69 to 36) | 44 (-94 to 51) |
| Length, ms | 25 (21 to 26) | 24 (10 to 111) | 32 (10 to 89) | 16 (9 to 125) |
| `rnnoise` makes it weaker by, dB | 18.5 (-4 to 31) | 25.2 (-5 to 32) | 7.2 (0 to 31) | 2.0 (-10 to 23) |
| `webrtc-veryhigh`, dB | 0.8 | 1.1 | 0.6 | 0.7 |

- So a click falls in what a talk key sends. The voice began 360 ms after the press (180 to 600).
- The times have the delay of that microphone in them, so with another one they are different.
- `rnnoise` makes the clicks of this mouse a lot weaker, but not every one, and those of the keys much less. A room that is silent is also not like the rooms of this test. So this is no reason to promise anything about clicks.

**The choice:** of those that pass everything, the one that leaves the least noise; within 1 dB the one with less delay. The way behind the gate is good enough if it passes every limit that the same suppressor passes when it hears everything, and leaves at most 1 dB more noise at 40 and at 15 dB, before and just after a sentence.

`tests/suppression.rs` proves on synthetic speech that both fakes fail, that smaller faults are found, also one that takes a soft start away and leaves the noise, and that a perfect suppressor passes.

### Results

10 speakers with 600 sentences and 200 clicks, and 20 sentences of each speaker for ViSQOL [measured]. At most 6 starts and 6 ends of the 600 may be cut, and at least 190 clicks have to be gone. "Noise" is how much weaker it is before a sentence.

| | Cut at -40 dB, starts / ends | At -15 dB | Clicks gone, of 200 | A click gets weaker by, median | Noise at -40 / -15 dB gets weaker by | 8 to 16 kHz, all / worst speaker | ViSQOL, difference |
|---|---|---|---|---|---|---|---|
| `nothing` | 0 / 0 | 0 / 0 | 0 | 0.0 dB | 0.0 / 0.0 dB | 0.0 / 0.0 dB | - |
| `mute` | 600 / 600 | 533 / 162 | 200 | 99.2 dB | 77.0 / 99.0 dB | -85.9 / -97.1 dB | -3.635 (-3.668 to -3.604) |
| `rnnoise` | 1 / 1 | 1 / 0 | 33 | 10.2 dB | 6.9 / 37.6 dB | -0.2 / -0.6 dB | -0.010 (-0.042 to +0.024) |
| `rnnoise-24` | 1 / 1 | 0 / 0 | 6 | 9.4 dB | 6.6 / 22.9 dB | -0.1 / -0.5 dB | -0.008 (-0.039 to +0.026) |
| `rnnoise-12` | 0 / 0 | 0 / 0 | 0 | 6.6 dB | 5.2 / 11.8 dB | -0.1 / -0.5 dB | -0.003 (-0.031 to +0.027) |
| `webrtc-veryhigh` | 0 / 0 | 1 / 0 | 0 | 4.4 dB | 11.5 / 21.1 dB | -0.8 / -1.7 dB | +0.029 (-0.015 to +0.071) |
| `webrtc-moderate` | 0 / 0 | 0 / 0 | 0 | 3.3 dB | 8.4 / 12.3 dB | -0.8 / -1.5 dB | +0.049 (+0.012 to +0.085) |
| `engine` | 1 / 1 | 1 / 0 | 33 | 10.2 dB | 6.9 / 37.6 dB | -0.2 / -0.6 dB | -0.010 (-0.042 to +0.024) |
| `nothing-key800` | 0 / 0 | 0 / 0 | 0 | 0.0 dB | 0.0 / 0.0 dB | 0.0 / 0.0 dB | - |
| `rnnoise-key800` | 17 / 0 | 4 / 0 | 148 | 24.1 dB | 10.2 / 29.5 dB | -0.2 / -0.6 dB | -0.005 (-0.035 to +0.025) |
| `rnnoise-24-key800` | 15 / 0 | 4 / 0 | 69 | 18.9 dB | 9.5 / 21.4 dB | -0.2 / -0.6 dB | -0.004 (-0.033 to +0.026) |
| `nothing-key20` | 0 / 0 | 0 / 0 | - | - | - | 0.0 / 0.0 dB | - |
| `rnnoise-key20` | 94 / 1 | 87 / 0 | - | - | - | -0.2 / -0.7 dB | -0.043 (-0.077 to -0.013) |
| `rnnoise-24-key20` | 79 / 1 | 73 / 0 | - | - | - | -0.2 / -0.6 dB | -0.041 (-0.074 to -0.011) |
| `webrtc-veryhigh-key800` | 6 / 1 | 6 / 1 | 0 | 4.9 dB | 13.1 / 20.4 dB | -0.9 / -1.8 dB | -0.183 (-0.269 to -0.098) |
| `webrtc-veryhigh-key20` | 16 / 14 | 3 / 5 | - | - | - | -0.8 / -1.6 dB | -0.413 (-0.486 to -0.340) |
| `engine-key800` | 1 / 1 | 1 / 0 | 33 | 10.2 dB | 6.9 / 37.6 dB | -0.2 / -0.6 dB | -0.010 (-0.042 to +0.024) |
| `engine-key20` | 1 / 1 | 1 / 0 | - | - | - | -0.2 / -0.6 dB | -0.011 (-0.042 to +0.023) |

**What this says:**

- **Noise suppression is for steady noise. It does not take out clicks.** The best that keeps the speech takes out 33 of 200, and half of the clicks get less than about 10 dB weaker. The suppressor of WebRTC takes out none: a click 35 to 45 dB above the room gets 2 dB weaker, one of 15 to 25 dB 7 dB. So no setting for noise suppression may promise anything about a mouse or keys. By the rule above nothing is chosen.
- **Against steady noise both keep the speech**, as long as they hear everything. RNNoise takes out the most of a loud noise, WebRTC of a soft one. With noise only 5 dB below the voice, which has no limit, `webrtc-veryhigh` cuts 33 of the 600 starts and `rnnoise` none.
- **A suppressor that only hears what may leave is out**, RNNoise and WebRTC both. If the key goes down 20 ms before the sentence, they cut 94 and 16 of 600 starts in the quiet room, and WebRTC also 14 ends. 6 are allowed. If it goes down 800 ms before, RNNoise cuts 17. WebRTC cuts 6, which is just enough, but there it damages the speech: ViSQOL gives -0.183, and -0.413 with the key 20 ms before. RNNoise takes out more clicks there (148), but only because it takes everything away for about a second after the opening, starts of words too. That is no way to remove clicks.
- **The engine does not have this problem**, because its network hears everything and only its filter waits for the key. It cuts 1 start and 1 end in the quiet room, with the key 20 and 800 ms before and without a key. With the gains of the mix on the speech alone that is 2 starts and 1 end. With noise at 15 dB it is 1 start and no end in both ways.
- **ViSQOL does not notice cut starts.** In the 200 sentences that it judged, `rnnoise-key20` cuts 15 starts, counted without noise as ViSQOL hears them. It still passes, with -0.043. That is why they are counted.

**Trials outside this repository**, with a changed copy of `nnnoiseless` [measured]. They were counted before the speech was measured by itself. In the table above that changed the 2 starts of `rnnoise` to 1, and the 101 of `rnnoise-key20` to 94:

| Trial | Result |
|---|---|
| Split: the network hears everything, and its gains work on a second copy of the filter that only gets what may leave | Cuts 2 starts and 1 end, with the key 800 and 20 ms before. Clicks and noise as `rnnoise` |
| The network hears everything, and empty frames push the sound out of its memory when the gate opens | Cuts 89 starts with the key 20 ms before. So it is not only that it does not know the room: the sudden sound out of silence closes it |
| It hears everything, and the first 36 ms after the opening are the sound itself | Cuts 1 start. But after those 36 ms the sound still depends on speech from before the opening: by up to -63 dBFS above 100 Hz, with speech at -26 dBFS, and the limit was -90. The filter against rumble in the crate keeps something of it. Without that filter the bits are equal after 34 ms |
| Gains that may fall at once, and not by 4.4 dB per 10 ms | 41 clicks gone instead of 34 |
| 5 s more silence before each sentence | 15 clicks gone |

### Against the noise suppression of Mumble: no comparison

**There is no comparison with default Mumble, and nobody may use the numbers here as one.** The question was whether ours takes away as much as that of official Mumble 1.5.939, and cuts no more. For that a model did what Mumble does to the microphone, with the C code of Speex that Mumble builds. It had to prove itself first, against recordings of the real client. It did not, so no score was made.

**The rule, fixed before the first recording was opened.** The model gets the microphone of a recording that the rig made before, and Opus comes behind it. The result has to be as loud as what the other client played: in each of ten recordings, one per calibration speaker, 90% of the pieces of 10 ms are at most 1 dB off, and at most 2 dB where the microphone is below -60 dBFS. Pieces where it is at -90 dBFS or below are left out. And the same comparison with no suppression in the model, and with RNNoise, must be outside these limits. If one recording fails, there is no comparison. The limits come from the model against itself with the last bit of one in ten samples changed, which gives at most 0.5 and 1.4 dB. [measured]

**The outcome: 9 of 10.** [measured, on ten recordings that were not opened before] "Loud" and "soft" say how far 90% of those pieces are off at most, here and in the text below. The other 10% are further off.

| Speaker | Loud, dB | Soft, dB | Frames before the recording: found, by the log | Within the rule |
|---|---|---|---|---|
| p240 | 0.14 | 1.82 | 105, 100 | yes |
| p247 | 0.18 | 1.93 | 233, 231 | yes |
| p256 | 0.22 | 1.96 | 257, 252 | yes |
| p308 | 0.20 | 1.56 | 49, 47 | yes |
| p314 | 0.12 | 1.27 | 303, 298 | yes |
| p326 | 0.23 | 1.85 | 59, 53 | yes |
| p329 | 0.16 | 1.04 | 88, 83 | yes |
| p339 | 0.07 | 1.50 | 223, 215 | yes |
| p347 | 0.21 | **2.27** | 156, 151 | **no** |
| p374 | 0.13 | 0.80 | 280, 276 | yes |

- **What the model does:** of the loud pieces 90% are at most 0.23 dB off in each of these ten. For soft pieces that number is 12 to 33 dB for a model without suppression, and 20 to 30 dB for one with RNNoise.
- **What it does not do:** give the soft pieces exactly. Three others are only just inside, at 1.85 to 1.96 dB, so p347 does not stand alone. Something small in soft sound is different in the real client, and nobody knows what. Soft sound is where the suppression does the most.
- **The limits stay as they were.** Making them wider after this result would say nothing.
- **Ten other recordings of the same speakers pass, all ten, but they decide nothing.** The faults in the search below were found on them. There 90% of the pieces are at most 0.29 and 1.94 dB off. [measured]
- **It may not be only the suppression.** The same model for recordings of Mumble with its suppression off is within the limits in 16 of 20. In the worst, 90% of the soft pieces are at most 3.7 dB off. [measured] There the delay may follow the recording, because the small jitter buffer of those settings changes it during the call.

**The limits never changed, but which recordings decide did, and the search was repaired three times.** First text 0 of each speaker decided. Two of the first six were outside the limits, so by the rule that was already a no. After the third repair text 1 decided, ten recordings that were not opened before. Before that run the expectation was written down that all ten would pass, and that did not come true. For text 0 nothing was written down beforehand.

The search is there because a recording does not say what its delay is, where the frames of Mumble begin, and how long the client was open.

1. The search lined up on the chirp at the start of each recording, and was 20 ms wrong. In the first recording 90% of the pieces were at most 16 dB off.
2. It judged how long the client was open on the first 8 s. There, a start that is one round of Speex off looks the same. This was found on recordings that the model made itself.
3. It looked for the place where the frames begin, and did not always find it. That was after this result on text 0. The run was stopped after six of the ten: [measured]

| Speaker | Loud, dB | Soft, dB | Place found | Frames before the recording: found, by the log | Within the rule |
|---|---|---|---|---|---|
| p240 | 0.13 | 0.90 | 0 | 83, 80 | yes |
| p326 | 0.15 | 1.17 | 0 | 199, 195 | yes |
| p374 | 0.15 | 1.80 | 0 | 73, 70 | yes |
| p256 | 0.45 | 0.96 | 3 | 20, 163 | yes |
| p247 | 0.63 | 2.10 | 9 | 286, 279 | **no** |
| p308 | 0.76 | 2.41 | 12 | 132, 128 | **no** |

The place follows from the rig: the recorder and Mumble both begin with a block of the sound device, and default Mumble made those 10 ms, so it is 0. After that it was no longer searched, and how long the client was open only from the number in the logs to 10 frames more. With that, 30 of 30 recordings that the model made itself were judged right: ten with Speex passed, and twenty with another suppression failed. Then the ten above were opened.

**The model, the files of Speex and the scripts are not here,** because nothing uses them. They are in commit 2f50ff4, with the notices. Whoever repeats it needs recordings from before 2026-12-27 (538d6c5). Since then the rig makes the blocks 0.5 ms for everybody, so the frames can begin at any of 20 places.

**The rules of a comparison** were fixed before any score, and stay for another way to do it. It is ours minus the default of Mumble. Each side is measured against its own chain without suppression. The intervals are 95%, over speakers and not over sentences.

| Measure | Good enough |
|---|---|
| Noise that is taken away, at 40 and at 15 dB below the voice, before a sentence and just after it | The lower end is at most 1 dB below that of Mumble. The 1 dB is that of the choice above |
| Starts and ends that are cut, at the same two levels | The upper end is at most 1% of the sentences more than Mumble, and ours stays within the limit above. **This 1% is new, and a proposal: the owner has not decided about it** |
| ViSQOL of clean speech | The lower end is above -0.10, as above |

- **Every line gets its own answer.** There is no average over them.
- How much noise is left, in dB of full scale, stands next to it without a rule. 30 dB less of something that nobody hears says little. But it cannot make up for a line that fails.
- Noise 5 dB below the voice, clicks and 8 to 16 kHz are only reported. So are the other modes of Mumble. Its RNNoise has the network of ours: all 87,503 numbers are the same. [measured]

## Echo cancellation: is it as good as Mumble's

**[Ours did not pass](#the-verdict-not-passed), so nothing of this is in the engine.** **What is compared, on which rooms and by which rule is in [`echo/rule.md`](echo/rule.md).** It was written before there was any script for it or any number, and changed three times, on 2026-12-29: after the first numbers of Mumble and before any of ours; once more before the canceller that is now held against Mumble made any sound; and after ours had passed on the rooms for choosing, when only the planted fault of row 1 changed. It says what changed and why.

| SHA-256 | |
|---|---|
| `2f481603f5ec3b87f76a32f058a4864b1f6f0052fd648b8c50bac26a8bf3996a` | until 2026-12-29 |
| `089c79cf70a5d4329f787a6113a4c8f4f9f31ed85600ec7724253c9122bc46a9` | with the two rows that changed |
| `343a6d7d4620c1be1c8b50ba70c010a4846ea4a740f2ecc3a3be6a57cb32ba1e` | only said more exactly |
| `6f93d84e69e8650069f047ff431e461e1301296d3f4ba79a187f9a0822522fbd` | with pieces turned down that are louder than a microphone can record |
| `96d15bcc0413e3f711e46c2b3732494d79fe249b92d761c26c2d1f06fa643b7b` | with how the things are made that are only shown |
| `e9b0decc36db0c3532ac382db5e5b2a49249a8f4eeae5c4532629dbcb0349056` | now, with another planted fault for row 1 |

That is of the file with line ends of one character, as in the repository. If it is another one now, the rule was changed again.

### What Mumble does, on the rooms for choosing

These numbers are the bar, and they show whether the measure works. Measured with the model of Mumble that decides, on 10 speakers and 6 rooms. Echo in dB of the echo at the microphone, so lower is better.

| # | First sound of the echo after | 20 ms | 80 ms | 200 ms |
|---|---|---|---|---|
| 1 | Echo left in the first 2 s | -5.76 | -3.30 | -0.79 |
| 2 | Echo left after 5 s | -18.06 | -10.96 | -0.85 |
| 3 | Near voice weaker above 150 Hz, 10 dB louder than the echo | 1.42 | 1.51 | 1.65 |
| 4 | The same, equally loud | 1.04 | 1.49 | 1.77 |
| 5 | The same, 10 dB softer | 0.99 | 1.78 | 1.88 |
| 3 to 5 | *Shown:* over all frequencies | 3.84, 3.38, 3.24 | 3.99, 3.96, 4.19 | 4.17, 4.33, 4.44 |
| 6 | Echo left while both talk, the worst of the three | -15.85 | -9.09 | -0.56 |

| # | | |
|---|---|---|
| 7 | Time after a jump from 80 to 20 ms, and from 20 to 80 ms | 3.27 s, 8.74 s |
| 8 | Headset: ViSQOL, without noise at the microphone | -1.06 (-1.16 to -0.96) |
| 8 | Headset: level, 8-16 kHz, 16-20 kHz | -1.37 dB, -0.55 dB, -1.74 dB |
| 9 | Headset: game sound against the noise of the microphone | -28.29 dB |

- **Its filter reaches 120 ms, 20 ms of which go to its own queue.** So with 200 ms, as a slow output or Bluetooth has, it takes nothing away that counts, and still makes the near voice weaker.
- **With a headset it does harm**, although there is no echo: the voice gets 1.4 dB weaker and loses a point of ViSQOL. By itself it would not pass row 8.
- **In echo it makes little difference which of its versions decides.** The defaults leave at most 0.5 dB less echo, and make the near voice 0.6 to 0.9 dB weaker still. The filter alone leaves 5.4 dB more after 5 s.

### The verdict: not passed

**Our canceller fails two rows, so it does not go into the engine.** The rooms for the verdict were opened once, on 2026-12-29, with commit bf6c125. The rule allows no second try on them, and no setting is changed to pass them. [`echo/verdict.md`](echo/verdict.md) has the settings, and the same table for all versions of Mumble. [measured]

- **Row 1 fails at 20 ms: too much echo is left in the first 2 s.** Ours takes 6.42 dB away in the mean, but the bad end of the interval is 5.25 and the rule asks for 6. At 80 and 200 ms the row passes.
- **Row 7 fails from 80 to 20 ms: after that jump it may take too long until the echo is gone again.** In the mean ours is 0.06 s slower than Mumble (2.62 and 2.57 s), which the rule allows. The row fails because of the interval: its bad end is 0.83 s slower, and 0.5 is allowed. The other way around it passes, 5.33 s faster.
- Rows 2 to 6, 8 and 9 pass.

| # | | Ours | Mumble | Held against the limit (95%) | Limit | |
|---|---|---|---|---|---|---|
| 1 | echo left in the first 2 s, 20 ms | -6.42 | -5.06 | -6.42 (-7.63 to -5.25), ours alone | -6.00 | **fails** |
| 1 | echo left in the first 2 s, 80 ms | -6.40 | -3.29 | +0.02 (-0.48 to +0.49), ours at 20 ms | 3.00 | passes |
| 1 | echo left in the first 2 s, 200 ms | -6.87 | -0.83 | -0.46 (-0.91 to +0.07), ours at 20 ms | 3.00 | passes |
| 2 | echo left after 5 s, 20 ms | -16.90 | -15.87 | -1.03 (-1.59 to -0.46), Mumble | 1.00 | passes |
| 2 | echo left after 5 s, 80 ms | -16.65 | -9.68 | -6.98 (-7.45 to -6.44), Mumble | 1.00 | passes |
| 2 | echo left after 5 s, 200 ms | -16.69 | -0.93 | +0.22 (+0.01 to +0.47), ours at 20 ms | 3.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 20 ms | 0.38 | 1.86 | -1.48 (-1.70 to -1.21), Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 80 ms | 0.36 | 2.16 | -1.81 (-2.12 to -1.50), Mumble | 1.00 | passes |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 200 ms | 0.35 | 1.91 | -1.56 (-2.07 to -1.10), Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 20 ms | 0.61 | 1.33 | -0.72 (-0.90 to -0.57), Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 80 ms | 0.59 | 1.91 | -1.32 (-1.55 to -1.06), Mumble | 1.00 | passes |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 200 ms | 0.57 | 1.72 | -1.15 (-1.72 to -0.59), Mumble | 1.00 | passes |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 20 ms | 1.15 | 1.35 | -0.20 (-0.39 to -0.02), Mumble | 1.00 | passes |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 80 ms | 1.11 | 2.26 | -1.15 (-1.36 to -0.92), Mumble | 1.00 | passes |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 200 ms | 1.10 | 1.56 | -0.47 (-1.02 to +0.07), Mumble | 1.00 | passes |
| 6 | echo left while both talk, -10 dB, 20 ms | -16.20 | -14.11 | -2.09 (-3.09 to -0.62), Mumble | 3.00 | passes |
| 6 | echo left while both talk, -10 dB, 80 ms | -16.65 | -9.06 | -7.58 (-8.31 to -6.72), Mumble | 3.00 | passes |
| 6 | echo left while both talk, -10 dB, 200 ms | -15.37 | -0.61 | +0.83 (-0.36 to +2.73), ours at 20 ms | 3.00 | passes |
| 6 | echo left while both talk, +0 dB, 20 ms | -15.83 | -14.45 | -1.38 (-2.17 to -0.57), Mumble | 3.00 | passes |
| 6 | echo left while both talk, +0 dB, 80 ms | -14.56 | -8.81 | -5.75 (-7.12 to -4.36), Mumble | 3.00 | passes |
| 6 | echo left while both talk, +0 dB, 200 ms | -15.07 | -0.70 | +0.76 (-0.44 to +2.35), ours at 20 ms | 3.00 | passes |
| 6 | echo left while both talk, +10 dB, 20 ms | -12.07 | -13.23 | +1.16 (-0.09 to +2.34), Mumble | 3.00 | passes |
| 6 | echo left while both talk, +10 dB, 80 ms | -10.69 | -8.38 | -2.31 (-4.62 to +0.03), Mumble | 3.00 | passes |
| 6 | echo left while both talk, +10 dB, 200 ms | -12.88 | -0.66 | -0.81 (-1.63 to +0.03), ours at 20 ms | 3.00 | passes |
| 7 | seconds after a jump from 80 to 20 ms | 2.62 | 2.57 | +0.06 (-0.60 to +0.83), Mumble | 0.50 | **fails** |
| 7 | seconds after a jump from 20 to 80 ms | 2.44 | 7.76 | -5.33 (-6.74 to -3.92), Mumble | 0.50 | passes |
| 8 | headset, ViSQOL against no canceller | 0.00 | -1.10 | 0.00 (0.00 to 0.00), no canceller | -0.10 | passes |
| 8 | headset, level of the voice | 0.00 | -1.43 | 0.00 (0.00 to 0.00), no canceller | ±0.50 | passes |
| 8 | headset, 8 to 16 kHz of the voice | 0.00 | -0.75 | 0.00 (0.00 to 0.00), no canceller | ±1.00 | passes |
| 8 | headset, 16 to 20 kHz of the voice | 0.00 | -1.66 | 0.00 (0.00 to 0.00), no canceller | ±1.00 | passes |
| 9 | headset, game sound against the noise | -230.00 | -28.28 | -230.00 (-230.01 to -230.00), noise | -10.00 | passes |

**Where ours is worse than Mumble:**

- While both talk, with the voice 10 dB louder than the echo, at 20 ms: 12.07 dB of the echo is gone, and with Mumble 13.23. That is within the limit.
- After the jump from 80 to 20 ms, by 0.06 s in the mean. That row fails because of its interval.
- In what is only shown, [on the rooms for choosing](#ours-on-the-rooms-for-choosing): after the room changes it takes 7.14 s and not 4.86, and with clocks 300 ppm apart it leaves more echo while both talk (-3.20 and -3.92 dB).

**What to know about it:**

- **Ours lost more than Mumble on these rooms and sentences.** In row 1 at 20 ms ours went from -9.45 on the rooms for choosing to -6.42, and Mumble from -5.76 to -5.06. After the jump from 80 to 20 ms ours went from 2.11 to 2.62 s, and Mumble from 3.27 to 2.57. So the outcome on the rooms for choosing looked too good. That the choices made there fit those rooms too well is likely, but not shown.
- **Mumble would not pass row 1 at 20 ms either:** it takes 5.06 dB away there. Because it is below 6 dB it is no bar, and then the rule asks 6 dB of ours alone.
- **The planted fault of row 1 is coarse:** a filter that learns nothing in those 2 s. So the row shows whether enough echo is gone, and not how well the filter learns.
- **Row 10 is not measured.** It needs the engine, and the canceller is not in it.

**What it does not say:** anything about real loudspeakers, laptops or Bluetooth, or about devices that each have their own clock. The rooms are calculated, the speech is read aloud, and the Mumble here is a model with its own C code. Whether anybody hears the difference is not measured either.

### Ours on the rooms for choosing

**Every row passes there. That is no verdict:** the settings were chosen on these rooms, and on the rooms for the verdict two rows [fail](#the-verdict-not-passed). The same 680 pieces, commit f694b96. After the repairs of a review, commit 385c94c, every number and every sound for ViSQOL was the same to the last bit. "Bad end" is the worse end of the 95% interval, and that is what counts. Where Mumble takes less than 6 dB away it is no bar, and then the rule asks something of ours alone. [measured]

| # | | Ours | Mumble | Held against the limit | Bad end | Limit |
|---|---|---|---|---|---|---|
| 1 | echo left in the first 2 s, 20 ms | -9.45 | -5.76 | -9.45, ours alone | -7.92 | -6.00 |
| 1 | echo left in the first 2 s, 80 ms | -8.19 | -3.30 | +1.26, ours at 20 ms | +1.90 | 3.00 |
| 1 | echo left in the first 2 s, 200 ms | -9.56 | -0.79 | -0.11, ours at 20 ms | +0.83 | 3.00 |
| 2 | echo left after 5 s, 20 ms | -18.81 | -18.06 | -0.75, Mumble | +0.21 | 1.00 |
| 2 | echo left after 5 s, 80 ms | -18.86 | -10.96 | -7.90, Mumble | -7.22 | 1.00 |
| 2 | echo left after 5 s, 200 ms | -18.48 | -0.85 | +0.33, ours at 20 ms | +0.74 | 3.00 |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 20 ms | 0.31 | 1.42 | -1.10, Mumble | -0.81 | 1.00 |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 80 ms | 0.30 | 1.51 | -1.21, Mumble | -0.92 | 1.00 |
| 3 | near voice weaker above 150 Hz, +10 dB to the echo, 200 ms | 0.33 | 1.65 | -1.33, Mumble | -0.96 | 1.00 |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 20 ms | 0.48 | 1.04 | -0.56, Mumble | -0.29 | 1.00 |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 80 ms | 0.45 | 1.49 | -1.04, Mumble | -0.73 | 1.00 |
| 4 | near voice weaker above 150 Hz, +0 dB to the echo, 200 ms | 0.48 | 1.77 | -1.30, Mumble | -0.80 | 1.00 |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 20 ms | 0.81 | 1.00 | -0.19, Mumble | 0.00 | 1.00 |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 80 ms | 0.80 | 1.79 | -0.98, Mumble | -0.74 | 1.00 |
| 5 | near voice weaker above 150 Hz, -10 dB to the echo, 200 ms | 0.79 | 1.90 | -1.10, Mumble | -0.47 | 1.00 |
| 6 | echo left while both talk, -10 dB, 20 ms | -18.51 | -15.85 | -2.66, Mumble | -1.66 | 3.00 |
| 6 | echo left while both talk, -10 dB, 80 ms | -19.15 | -9.92 | -9.24, Mumble | -8.75 | 3.00 |
| 6 | echo left while both talk, -10 dB, 200 ms | -18.68 | -0.76 | -0.16, ours at 20 ms | +0.38 | 3.00 |
| 6 | echo left while both talk, +0 dB, 20 ms | -18.42 | -16.39 | -2.03, Mumble | -0.76 | 3.00 |
| 6 | echo left while both talk, +0 dB, 80 ms | -18.09 | -9.87 | -8.23, Mumble | -6.65 | 3.00 |
| 6 | echo left while both talk, +0 dB, 200 ms | -17.86 | -0.66 | +0.56, ours at 20 ms | +1.60 | 3.00 |
| 6 | echo left while both talk, +10 dB, 20 ms | -16.37 | -16.12 | -0.25, Mumble | +1.20 | 3.00 |
| 6 | echo left while both talk, +10 dB, 80 ms | -16.38 | -9.09 | -7.29, Mumble | -6.07 | 3.00 |
| 6 | echo left while both talk, +10 dB, 200 ms | -15.88 | -0.56 | +0.49, ours at 20 ms | +2.20 | 3.00 |
| 7 | seconds after a jump from 80 to 20 ms | 2.11 | 3.27 | -1.17, Mumble | -0.52 | 0.50 |
| 7 | seconds after a jump from 20 to 80 ms | 2.28 | 8.74 | -6.45, Mumble | -5.51 | 0.50 |
| 8 | headset, ViSQOL against no canceller | 0.00 | -1.06 | 0.00, no canceller | 0.00 | -0.10 |
| 8 | headset, level of the voice | 0.00 | -1.37 | 0.00, no canceller | 0.00 | ±0.50 |
| 8 | headset, 8 to 16 kHz of the voice | 0.00 | -0.55 | 0.00, no canceller | 0.00 | ±1.00 |
| 8 | headset, 16 to 20 kHz of the voice | 0.00 | -1.74 | 0.00, no canceller | 0.00 | ±1.00 |
| 9 | headset, game sound against the noise | -230.00 | -28.29 | -230.00, noise | -230.00 | -10.00 |

- **The near voice loses less than in Mumble:** at most 0.8 dB, against 1.0 to 1.9. With a headset nothing at all happened to it in these ten pieces.
- **In 400 other pieces with a headset** an echo was found twice that is not there, for 2 and 3 s. The voice got at most 0.05 dB weaker in its worst second.
- **The planted fault of row 1 fails it:** if the filter learns nothing in the first 2 s, 0.00 dB is taken away at 20 ms, and the row asks for 6. At 80 and 200 ms it passes, because there ours is only held against itself at 20 ms. This is a coarse fault: the suppressor waits for the filter, so in those 2 s the canceller does nothing at all.
- **The fault that was planted before does not fail it**, and is only shown now. With a quarter of the learning ours still takes 8.51 dB away at 20 ms (bad end -7.27), instead of 9.45. The suppressor makes up for it: without it the fault costs 2.5 dB (5.54 and 3.02). So row 1 shows that enough echo is gone, but not that the filter learns as it should.

**Shown, and not deciding.** At 80 ms, with voice and echo equally loud. Ours, and Mumble in brackets:

| | Echo left in the first 2 s | After 5 s | Near voice weaker | Echo left while both talk |
|---|---|---|---|---|
| Clocks 20 ppm apart | -8.59 (-3.31) | -17.68 (-10.82) | 0.73 (1.87) | -15.03 (-9.82) |
| 100 ppm | -7.76 (-3.09) | -12.03 (-7.89) | 0.86 (2.32) | -7.14 (-6.90) |
| 300 ppm | -7.60 (-2.87) | -4.73 (-4.29) | 0.72 (2.61) | -3.20 (-3.92) |
| Sound on one of eight channels | -3.44 (-0.39) | -13.82 (-8.00) | 0.78 (1.53) | -16.34 (-9.55) |

When the room changes, the echo is as well gone as before after 7.14 s, and in Mumble after 4.86 s (ours less Mumble: +2.28 (+1.58 to +2.99)).

**Two of these are worse than with Mumble:** the time after the room changed, and the echo that is left while both talk with clocks 300 ppm apart. With 100 ppm and more, both programs lose much of what they take away.

### What moved since the first measurement

Everything was measured again on 2026-12-29, after two rows had changed and some mistakes in the script were gone: the seed of the noise with a headset, images in the last 32 samples of a room, and a median of an even number that took the upper one of the middle two. Before and after, for the version that decides:

| | Before | Now |
|---|---|---|
| Rows 1 to 6 and 9, all delays | | nothing moved by more than 0.01 |
| 7, from 20 to 80 ms | 8.67 s | 8.74 s, because of the median |
| 7, from 80 to 20 ms | 3.28 s | 3.27 s |
| 8, level, 8-16 kHz, 16-20 kHz | -1.38, -0.55, -1.75 dB | -1.37, -0.55, -1.74 dB |
| 8, ViSQOL | +0.05 (-0.10 to +0.21), with noise | -1.06 (-1.16 to -0.96), without noise |

Only ViSQOL moved by more than its interval, also in the other versions. That is another measure now: with noise, a canceller got points for taking noise away. The defaults of Mumble went from +0.49 to -1.14 and the filter alone from -0.02 to -0.89.

Then the rule for pieces that are louder than a microphone can record came, and Mumble was measured once more, before ours made any sound. 144 of the 2,140 numbers of the version that decides moved, most in rows 5 and 6 with the voice 10 dB softer than the echo. No mean moved by more than 0.02. The tables above are from before that. [measured]

### Does the measure see a fault

Each fault that the rule names fails its rows, on real speech and in `tests/echo.rs` on speech that is made. That of row 1 is planted in ours and the others in Mumble or in no canceller. In every run the parts add up to what came out, within the limit of the rule. What to know about it:

- **Row 1 is weak on real speech.** Mumble takes 5.8 dB away in the first 2 s at 20 ms. That is less than the 6 dB that make it a bar, so there it fails with and without a fault. That is why the fault of row 1 is planted in ours. Of the one from before, "learns four times slower", Mumble fails the row on made-up speech.
- **Rows 3 to 5 see "twice as strong" only just**, above 150 Hz as well as over all frequencies. Twice the suppression costs what Mumble's suppression costs by itself, and that is about as much as the margin of 1 dB:

  | More than Mumble, in dB (95%) | 20 ms | 80 ms | 200 ms |
  |---|---|---|---|
  | Row 3 | +0.83 (+0.67 to +1.00) | **+0.93 (+0.78 to +1.09)** | **+0.98 (+0.83 to +1.15)** |
  | Row 4 | +0.58 (+0.41 to +0.76) | **+0.90 (+0.73 to +1.10)** | **+1.02 (+0.86 to +1.19)** |
  | Row 5 | +0.53 (+0.40 to +0.67) | **+1.06 (+0.89 to +1.23)** | **+1.07 (+0.90 to +1.25)** |

  Bold fails. At 20 ms it passes all three. On speech that is made, row 4 only fails at 200 ms.
- **Row 7 is easy one way.** From 20 to 80 ms Mumble often is not back within the 10 s at which the clock stops.
- **ViSQOL can be judged now.** For a canceller that is nearly the same as none its interval is ±0.02 wide, for the filter of Mumble alone ±0.14, and the margin is 0.10. It does not see that everything above 16 kHz is gone (+0.01). The row for the treble does. Small things that nobody hears cost no points: 16-bit steps, the high-pass of Speex, or noise at -94 and -84 dBFS, each by itself on five voices without Opus.

### Repeating it

```text
uv run --project harness --extra metrics python crates/brmble-testkit/suppression/score.py prepare SPEECH
cargo run --release -p brmble-testkit --example echo -- run SPEECH OUT
uv run --project harness --extra metrics python crates/brmble-testkit/echo/score.py OUT
cargo run --release -p brmble-testkit --example echo -- table OUT
```

It takes one thread, about half an hour for the runs and ten minutes for ViSQOL. `OUT` has to be empty. The rooms for the verdict cannot be run with it: they have a program of their own, `examples/echo_verdict.rs`, that runs once.

## brmble-sim: compare jitter buffers on the same packets

```bash
cargo run --release -p brmble-testkit --bin brmble-sim -- --speech speech.wav --voice-activity --lead-ms 5 traces/*.json
```

`speech.wav` is one channel at 48 kHz. `--help` shows all options. `--out DIR` writes the sound of every call (left what was said, right what was heard) and its log.

| Receiver | What it is |
|---|---|
| `brmble` | `brmble-engine`, called as the client will call it, with packets of 10 ms |
| `brmble-20` | The same with packets of 20 ms |
| `brmble-deep` | `brmble` with deep concealment, as it was until 2026-12-28 |
| `mumble-tuned` | A **model** of official Mumble 1.5.939 with packets of 10 ms |
| `mumble-default` | The same with packets of 20 ms, which is Mumble's default |
| `neteq` | WebRTC's jitter buffer with packets of 10 ms, as ported to Rust in the crate [`neteq`](https://crates.io/crates/neteq), with its default settings and its own concealment |

**Compare receivers with packets of the same length.** Those meet exactly the same packets at the same times: `brmble`, `mumble-tuned` and `neteq`, and on the other side `brmble-20` and `mumble-default`. Packets of 20 ms are other packets, and half as many. All receivers decode with the same libopus.

**The model of Mumble is not Mumble.** Its jitter buffer is the C code that Mumble uses, compiled from `vendor/speexdsp`. The code around it is a port of `AudioOutputSpeech.cpp`. Threads and sound card are missing, so the numbers say how the two buffers compare and not how fast either client is. The rig decides that. In particular:

- Mumble's setting "output delay" is not in these numbers. It is the largest difference between the default (5) and the tuned client (1).
- So the model of the default client differs from the tuned one only in the length of its packets. Both use the same jitter buffer setting.

### What the numbers mean

- **Delay:** from the moment a sample was said to the moment the device takes it. It includes the length of the packet, the network and the wait for the next callback. It does not include the buffers of the devices, nor the look-ahead of the encoder: `codec_ms`, here 6.5 ms for everybody. For our engine it includes `--lead-ms`: Mumble decodes in the callback of the device and we on a thread before it.
- **Missing:** speech that was not played from what was sent, whether something was made up for it or not.
- **Jumps:** changes of the delay by 4 ms or more within speech. That is where the detector of the harness starts to count.
- **Cut out, repeated:** time stretching. A pitch period that is taken out is not missing, but it is speech that nobody hears.
- **Extra concealment:** made up on top of the speech, so the delay grows.

All of it is counted when a sample goes to the mixer, in the same way for every receiver. NetEq's own counters and the sound itself confirm it, see `tests/receivers.rs`.

### Results

**Exploratory: simulator and model, not the gate of [document 03](../../docs/research/03-automated-audio-testing.md).**

[measured, 2026-12-26] An hour of each trace in 5 calls with different phases, one talker, 40 kb/s, callbacks of 10 ms, `--lead-ms 5`. The speech is the evaluation part of the corpus; the settings of our engine were chosen on the calibration part. Our engine still had deep concealment then, so `brmble` is what is `brmble-deep` now. Delay and missing speech do not depend on that, the scores on lossy traces do. "In pieces" is with voice activity: 42% of that hour is pauses. "All the time" is without, or with a push-to-talk key held down.

Delay without codec, p50 / p95 in ms, and missing speech in %:

| Trace | Sends | `brmble` | `mumble-tuned` | `brmble-20` | `mumble-default` | `neteq` |
|---|---|---|---|---|---|---|
| N0 | in pieces | 22 / 26, 0.00 | 31 / 39, 1.27 | 32 / 36, 0.00 | 39 / 57, 1.26 | 36 / 41, 0.00 |
| N0 | all the time | 22 / 26, 0.00 | 35 / 39, 0.00 | 32 / 36, 0.00 | 63 / 69, 0.01 | 36 / 40, 0.00 |
| N1 | in pieces | 34 / 38, 0.00 | 41 / 49, 1.27 | 44 / 48, 0.00 | 49 / 67, 1.26 | 46 / 51, 0.00 |
| N1 | all the time | 34 / 38, 0.00 | 45 / 49, 0.00 | 44 / 48, 0.00 | 73 / 79, 0.01 | 46 / 50, 0.00 |
| N2 | in pieces | 50 / 54, 1.21 | 63 / 77, 1.93 | 60 / 64, 1.20 | 77 / 97, 2.36 | 96 / 116, 0.50 |
| N2 | all the time | 50 / 54, 1.21 | 63 / 67, 1.13 | 60 / 64, 1.21 | 95 / 113, 0.87 | 99 / 116, 0.51 |
| N3-2 | in pieces | 22 / 26, 2.05 | 33 / 39, 3.31 | 32 / 36, 2.05 | 49 / 59, 3.29 | 36 / 43, 2.05 |
| N3-2 | all the time | 22 / 26, 2.05 | 35 / 39, 2.05 | 32 / 36, 2.05 | 57 / 67, 2.05 | 35 / 44, 2.05 |
| N3-5 | in pieces | 22 / 26, 4.96 | 33 / 39, 6.19 | 32 / 36, 4.96 | 53 / 59, 6.16 | 36 / 44, 4.96 |
| N3-5 | all the time | 22 / 26, 5.00 | 35 / 39, 5.00 | 32 / 36, 5.00 | 57 / 69, 5.01 | 35 / 44, 5.00 |
| N3-10 | in pieces | 22 / 26, 9.98 | 35 / 39, 11.17 | 32 / 36, 9.97 | 53 / 59, 11.12 | 36 / 44, 9.98 |
| N3-10 | all the time | 22 / 26, 9.95 | 35 / 39, 9.95 | 32 / 36, 9.95 | 55 / 67, 9.96 | 36 / 44, 9.95 |
| N4 | in pieces | 22 / 26, 6.24 | 33 / 39, 7.69 | 32 / 36, 6.25 | 45 / 59, 7.60 | 36 / 43, 6.24 |
| N4 | all the time | 22 / 26, 6.34 | 35 / 39, 6.55 | 32 / 36, 6.34 | 55 / 59, 6.45 | 35 / 43, 6.34 |
| N8 | in pieces | 22 / 26, 2.08 | 35 / 63, 3.06 | 32 / 36, 2.08 | 55 / 85, 2.77 | 58 / 82, 0.48 |
| N8 | all the time | 22 / 26, 2.04 | 35 / 47, 2.03 | 32 / 36, 2.04 | 87 / 115, 0.67 | 60 / 81, 0.47 |

Per minute: gaps / jumps of the delay / ms cut out / ms repeated / ms of extra concealment:

| Trace | Sends | `brmble` | `mumble-tuned` | `brmble-20` | `mumble-default` | `neteq` |
|---|---|---|---|---|---|---|
| N0 | in pieces | 0 / 1 / 4 / 0 / 0 | 75 / 76 / 0 / 0 / 721 | 0 / 1 / 6 / 0 / 0 | 37 / 101 / 0 / 0 / 988 | 0 / 3 / 10 / 8 / 0 |
| N0 | all the time | 0 / 0 / 1 / 0 / 0 | 0 / 0 / 0 / 0 / 2 | 0 / 0 / 1 / 0 / 0 | 0 / 1 / 0 / 0 / 5 | 0 / 0 / 0 / 2 / 0 |
| N1 | in pieces | 0 / 1 / 4 / 0 / 0 | 75 / 76 / 0 / 0 / 719 | 0 / 1 / 6 / 0 / 0 | 37 / 101 / 0 / 0 / 988 | 0 / 3 / 10 / 8 / 0 |
| N1 | all the time | 0 / 0 / 1 / 0 / 0 | 0 / 0 / 0 / 0 / 2 | 0 / 0 / 1 / 0 / 0 | 0 / 1 / 0 / 0 / 5 | 0 / 0 / 0 / 2 / 0 |
| N2 | in pieces | 21 / 2 / 17 / 0 / 0 | 68 / 29 / 0 / 0 / 192 | 21 / 3 / 18 / 2 / 0 | 61 / 87 / 0 / 0 / 861 | 15 / 24 / 120 / 21 / 158 |
| N2 | all the time | 21 / 0 / 0 / 0 / 0 | 21 / 0 / 0 / 0 / 3 | 21 / 0 / 0 / 0 / 0 | 21 / 5 / 0 / 0 / 32 | 15 / 22 / 137 / 19 / 146 |
| N3-2 | in pieces | 61 / 1 / 4 / 0 / 0 | 134 / 76 / 0 / 0 / 725 | 60 / 1 / 6 / 0 / 0 | 96 / 107 / 0 / 0 / 1041 | 61 / 20 / 30 / 8 / 123 |
| N3-2 | all the time | 60 / 0 / 1 / 0 / 0 | 60 / 0 / 0 / 0 / 2 | 60 / 0 / 1 / 0 / 0 | 60 / 3 / 0 / 0 / 19 | 60 / 16 / 18 / 2 / 88 |
| N3-5 | in pieces | 142 / 1 / 4 / 0 / 0 | 213 / 76 / 0 / 0 / 727 | 141 / 1 / 5 / 0 / 0 | 175 / 109 / 0 / 0 / 1060 | 142 / 40 / 56 / 8 / 249 |
| N3-5 | all the time | 142 / 0 / 1 / 0 / 0 | 142 / 0 / 0 / 0 / 2 | 142 / 0 / 1 / 0 / 0 | 142 / 6 / 0 / 0 / 31 | 142 / 35 / 42 / 2 / 204 |
| N3-10 | in pieces | 272 / 1 / 3 / 0 / 0 | 337 / 77 / 0 / 0 / 732 | 270 / 1 / 5 / 0 / 0 | 300 / 111 / 0 / 0 / 1070 | 272 / 74 / 92 / 7 / 437 |
| N3-10 | all the time | 269 / 0 / 1 / 0 / 0 | 269 / 0 / 0 / 0 / 2 | 269 / 0 / 1 / 0 / 0 | 269 / 7 / 0 / 0 / 35 | 269 / 67 / 86 / 1 / 384 |
| N4 | in pieces | 59 / 1 / 4 / 0 / 0 | 139 / 101 / 0 / 0 / 897 | 58 / 1 / 5 / 0 / 0 | 92 / 138 / 0 / 0 / 1270 | 59 / 19 / 26 / 7 / 113 |
| N4 | all the time | 57 / 0 / 1 / 0 / 0 | 66 / 27 / 0 / 0 / 190 | 57 / 0 / 1 / 0 / 0 | 57 / 39 / 0 / 0 / 295 | 57 / 14 / 15 / 1 / 80 |
| N8 | in pieces | 62 / 1 / 5 / 1 / 1 | 119 / 62 / 0 / 0 / 533 | 61 / 2 / 8 / 1 / 1 | 80 / 90 / 0 / 0 / 869 | 14 / 65 / 326 / 37 / 374 |
| N8 | all the time | 60 / 1 / 5 / 5 / 0 | 60 / 2 / 0 / 0 / 12 | 60 / 1 / 5 / 5 / 0 | 18 / 14 / 0 / 0 / 103 | 14 / 52 / 294 / 20 / 305 |

PLCMOS, mean of 196 clips each, and the difference with its interval:

| Trace | `brmble`, `mumble-tuned` | `brmble-20`, `mumble-default` | `brmble`, `neteq` |
|---|---|---|---|
| N1 | 3.97, 3.98: -0.02 [-0.04, +0.01] | 4.01, 3.99: +0.03 [-0.00, +0.06] | 3.97, 4.03: -0.06 [-0.10, -0.03] |
| N2 | 3.92, 3.90: +0.02 [-0.01, +0.04] | 3.97, 3.92: +0.05 [+0.02, +0.09] | 3.92, 3.99: -0.08 [-0.12, -0.03] |
| N3-2 | 3.90, 3.89: +0.01 [-0.01, +0.04] | 3.94, 3.87: +0.08 [+0.05, +0.11] | 3.90, 3.92: -0.02 [-0.06, +0.01] |
| N3-5 | 3.80, 3.76: +0.04 [+0.01, +0.07] | 3.83, 3.72: +0.11 [+0.07, +0.15] | 3.80, 3.76: +0.04 [-0.01, +0.08] |
| N3-10 | 3.59, 3.52: +0.07 [+0.03, +0.12] | 3.64, 3.44: +0.19 [+0.15, +0.24] | 3.59, 3.45: +0.15 [+0.09, +0.20] |
| N4 | 3.68, 3.70: -0.02 [-0.06, +0.02] | 3.73, 3.66: +0.07 [+0.03, +0.12] | 3.68, 3.61: +0.06 [-0.00, +0.14] |
| N8 | 3.91, 3.88: +0.03 [-0.00, +0.06] | 3.94, 3.91: +0.04 [+0.01, +0.07] | 3.91, 3.99: -0.08 [-0.12, -0.04] |

ViSQOL, mean of 196 clips each, and the difference with its interval:

| Trace | `brmble`, `mumble-tuned` | `brmble-20`, `mumble-default` | `brmble`, `neteq` |
|---|---|---|---|
| N1 | 4.29, 4.22: +0.07 [+0.05, +0.09] | 4.30, 4.25: +0.05 [+0.03, +0.07] | 4.29, 4.29: +0.00 [-0.01, +0.01] |

Missing of the first and of the second 10 ms of a piece of speech in %, and the lowest and highest of the second for one phase:

| Callback | `brmble` | `mumble-tuned` | `brmble-20` | `mumble-default` | `neteq` |
|---|---|---|---|---|---|
| 2.7 ms | 0, 0 (0-0) | 0, 18 (13-26) | 0, 0 (0-0) | 0, 0 (0-0) | 0, 0 (0-0) |
| 5.0 ms | 0, 0 (0-0) | 0, 100 (100-100) | 0, 0 (0-0) | 0, 0 (0-0) | 0, 0 (0-0) |
| 10.0 ms | 0, 0 (0-0) | 0, 100 (100-100) | 0, 0 (0-0) | 0, 0 (0-0) | 0, 0 (0-0) |
| 10.7 ms | 0, 0 (0-0) | 2, 1 (1-3) | 0, 0 (0-0) | 1, 1 (1-1) | 0, 0 (0-0) |
| 20.0 ms | 0, 0 (0-0) | 3, 3 (3-3) | 0, 0 (0-0) | 1, 1 (1-1) | 0, 0 (0-0) |

The same calls on N0: delay p50 / p95 in ms, and missing speech in %:

| Callback | `brmble` | `mumble-tuned` | `brmble-20` | `mumble-default` | `neteq` |
|---|---|---|---|---|---|
| 2.7 ms | 20 / 20, 0.00 | 31 / 32, 0.72 | 30 / 30, 0.00 | 32 / 52, 1.22 | 41 / 45, 0.00 |
| 5.0 ms | 20 / 22, 0.00 | 30 / 34, 1.31 | 30 / 32, 0.00 | 34 / 54, 1.31 | 33 / 38, 0.00 |
| 10.0 ms | 23 / 27, 0.00 | 30 / 40, 1.31 | 33 / 37, 0.00 | 40 / 58, 1.31 | 36 / 41, 0.00 |
| 10.7 ms | 28 / 28, 0.00 | 36 / 40, 0.38 | 38 / 38, 0.00 | 40 / 57, 0.97 | 42 / 49, 0.00 |
| 20.0 ms | 33 / 37, 0.00 | 44 / 50, 0.73 | 43 / 47, 0.00 | 40 / 58, 0.79 | 46 / 51, 0.00 |

### What this says

**Better than the model of tuned Mumble: delay.** 7 to 13 ms less at the median and 11 to 37 ms at p95, on every trace, with and without voice activity. Mumble keeps one packet as margin and decodes another one ahead (`INTERAURAL_DELAY`).

**Missing speech is a draw, except at the edges of a piece of speech.** Without voice activity the two miss the same, within 0.1 percentage points; only on N4 we miss 0.2 less. With voice activity tuned Mumble misses 0.7 to 1.4 points more, but read that with care:

- **Half of it is the end.** Mumble decodes the last packet ahead and then throws it away: 0.62% of the speech on N0. Voice activity holds for 200 ms, so that packet is mostly silence. Only somebody who lets go of a push-to-talk key too early would hear it.
- **The other half is the second 10 ms of a piece,** which Mumble conceals although its packet is there. That depends on the size of the callback and, with short ones, on when packets arrive. With 5 and 10 ms it happens every time, with 2.7 ms in 13 to 26% of the pieces, and with 10.7 and 20 ms in 1 to 3%. Our measurement of Mumble on Windows had callbacks of 10 ms, so the main table shows this at its worst. With 10.7 ms tuned Mumble misses 0.4% on N0 instead of 1.3%.

**Packets of 20 ms.** `brmble-20` against `mumble-default` gives the same picture: 5 to 23 ms less delay at the median with voice activity and 23 to 55 ms without. There is one exception: with callbacks of 20 ms default Mumble is 3 to 4 ms faster at the median (40 against 43 ms), and we are 10 ms faster at p95.

**Where we are worse:**

- **Reordered packets (N8).** We do not wait for them, so 2.1% is missing. Default Mumble misses 0.7% without voice activity and NetEq 0.5%, for 38 to 65 ms more delay than `brmble`. With voice activity default Mumble misses 2.8%, but 1.2 points of that are the last packets. Within the speech it still misses less than we do, here and on N2. [inferred: the share of the last packets taken off] Tuned Mumble misses as much as we do without voice activity: 0.01 points less, which changes sign between calls.
- **Wi-Fi (N2) without voice activity.** Tuned Mumble misses 0.08 points less, in all five calls, at 13 ms more delay. Default Mumble misses 0.34 points less than `brmble-20` at 35 ms more.
- **NetEq misses less on N2 and N8:** 0.7 and 1.6 points, at 36 to 49 ms more delay at the median. It also changes more: per minute it cuts out 0.1 to 0.3 s of speech there, and adds 0.1 to 0.4 s of concealment.
- **PLCMOS against NetEq:** 0.06 to 0.08 lower on N1, N2 and N8. We are 0.15 higher on N3-10, and the intervals of the other three include zero.

**PLCMOS against tuned Mumble is mostly a draw.** We are 0.04 and 0.07 higher on N3-5 and N3-10; on the other five the interval includes zero. The lowest end of an interval is -0.06, and the margin of the gates is 0.10. With packets of 20 ms we are 0.04 to 0.19 higher than default Mumble on every trace but N1. ViSQOL is only here for N1, because it does not judge concealment well.

### Waiting for reordered packets

Our engine can wait longer for late packets only while packets overtake each other: `reorder_cost` in `DelayConfig`, or `--set reorder-cost=MS`. It is the price of one lost packet in ms of delay. The default is 10 ms, the same as `loss_cost`, so it does nothing.

Our buffer with another `reorder_cost`: delay p50 / p95 in ms, and missing speech in %:

| Trace | Sends | 10 ms | 20 ms | 30 ms | 40 ms |
|---|---|---|---|---|---|
| N0 | in pieces | 22 / 26, 0.00 | 22 / 26, 0.00 | 22 / 26, 0.00 | 22 / 26, 0.00 |
| N0 | all the time | 22 / 26, 0.00 | 22 / 26, 0.00 | 22 / 26, 0.00 | 22 / 26, 0.00 |
| N1 | in pieces | 34 / 38, 0.00 | 34 / 38, 0.00 | 34 / 38, 0.00 | 34 / 38, 0.00 |
| N1 | all the time | 34 / 38, 0.00 | 34 / 38, 0.00 | 34 / 38, 0.00 | 34 / 38, 0.00 |
| N2 | in pieces | 50 / 54, 1.21 | 50 / 54, 1.21 | 50 / 54, 1.21 | 50 / 54, 1.21 |
| N2 | all the time | 50 / 54, 1.21 | 50 / 54, 1.21 | 50 / 54, 1.21 | 50 / 54, 1.21 |
| N3-2 | in pieces | 22 / 26, 2.05 | 22 / 26, 2.05 | 22 / 26, 2.05 | 22 / 26, 2.05 |
| N3-2 | all the time | 22 / 26, 2.05 | 22 / 26, 2.05 | 22 / 26, 2.05 | 22 / 26, 2.05 |
| N3-5 | in pieces | 22 / 26, 4.96 | 22 / 26, 4.96 | 22 / 26, 4.96 | 22 / 26, 4.96 |
| N3-5 | all the time | 22 / 26, 5.00 | 22 / 26, 5.00 | 22 / 26, 5.00 | 22 / 26, 5.00 |
| N3-10 | in pieces | 22 / 26, 9.98 | 22 / 26, 9.98 | 22 / 26, 9.98 | 22 / 26, 9.98 |
| N3-10 | all the time | 22 / 26, 9.95 | 22 / 26, 9.95 | 22 / 26, 9.95 | 22 / 26, 9.95 |
| N4 | in pieces | 22 / 26, 6.24 | 22 / 26, 6.24 | 22 / 26, 6.24 | 22 / 26, 6.24 |
| N4 | all the time | 22 / 26, 6.34 | 22 / 26, 6.34 | 22 / 26, 6.34 | 22 / 26, 6.34 |
| N8 | in pieces | 22 / 26, 2.08 | 24 / 91, 1.79 | 29 / 100, 1.28 | 80 / 102, 0.72 |
| N8 | all the time | 22 / 26, 2.04 | 23 / 88, 1.80 | 27 / 100, 1.30 | 80 / 102, 0.73 |

**It does not improve N8 cheaply, so the default stays.** At 20 ms it saves 0.2 to 0.3 points, and p95 goes from 26 to about 90 ms. At 40 ms it saves 1.3 to 1.4 points for 58 ms more at the median. With voice activity each percentage point costs about 35 ms of mean delay, whichever step you take. The delay then also jumps more than 75 times per minute, against once now, because the buffer keeps changing its mind.

The other traces do not change at all, because nothing is overtaken there. That also means that no trace shows what it costs on a path with only a little reordering.

### Sending more when packets are lost

Which way to send helps most when packets are lost, tried before anything of it was built. **A copy of the packet from two places back wins.** The speech coder with FEC does not. The rules were fixed before any score was seen, except for one that came later and holds 43 kb/s to more. They are with everything else in [`compare/`](compare/README.md#the-trial-with-lost-packets).

Copies that fit inside the present 72 kb/s, and DRED, were tried later and [did not pass](compare/README.md#copies-inside-the-present-rate-and-dred).

| PLCMOS, mean difference [95% interval] | N1 | N4 | N5 | N6 |
|---|---|---|---|---|
| 72 kb/s with a copy, against tuned Mumble at 72. At least 0.15 is needed on N4 to N6 | +0.01 [-0.02, 0.03] | +0.24 [0.16, 0.33] | +0.45 [0.37, 0.53] | +0.56 [0.48, 0.64] |
| 43 kb/s with a copy, against the same | +0.03 [0.01, 0.05] | +0.27 [0.20, 0.34] | +0.47 [0.39, 0.55] | +0.58 [0.50, 0.66] |
| 72 with a copy, against us at 72 without it | 0.00 | +0.11 [0.09, 0.13] | +0.38 [0.33, 0.42] | +0.45 [0.41, 0.50] |
| 43 with a copy, against us at 72 without it | +0.02 [0.02, 0.03] | +0.14 [0.12, 0.15] | +0.40 [0.37, 0.44] | +0.47 [0.43, 0.52] |
| 43 with a copy, against 72 with a copy | +0.02 [0.01, 0.03] | +0.03 [0.01, 0.04] | +0.02 [0.01, 0.04] | +0.02 [0.01, 0.03] |
| Us at 72 without it, against tuned Mumble | +0.00 [-0.02, 0.03] | +0.14 [0.06, 0.20] | +0.07 [0.02, 0.13] | +0.11 [0.05, 0.16] |

[measured in the simulator: 190 clips of ten calibration speakers, each clip twice. The intervals draw whole speakers]

- **Our side had deep concealment here, which is no longer the sound of the program.** Since 2026-12-28 it has [plain concealment](../brmble-engine/README.md#lost-packets), as Mumble has. The scores above, also those of FEC, are not measured again. They say how the ways to send compare with each other.
- **These are the second runs.** The first had faults, among them intervals that were too narrow and a listener that knew too much. No mean score moved by more than 0.01 after the repair. Old and new are [next to each other](compare/README.md#repaired-after-a-review).
- **It costs bits and time, only while packets are lost.** For each talker, with everything around the sound: 102 kb/s as now, 179 with a copy at 72, and 120 with a copy at 43. [computed] On N4 the median delay is 15 ms longer than without it, and 5.6 ms longer than that of tuned Mumble. On N1 and N2 the median and p95 do not change.
- **It is worth it from 5% loss on.** With a copy at 43 the gain over 72 without one is 0.06 at 2% loss, 0.29 at 5% and 0.55 at 10%.
- **On a line that is full it does harm**, and much less so at 43 kb/s. The losses of a trace do not react to what we send. With the option `--line-kbps` they do. Without copies, with one at 72, and with one at 43:

| Line, as a multiple of what the talkers need | 0.8 | 1.0 | 1.2 | 1.5 | 2.0 |
|---|---|---|---|---|---|
| One talker, missing speech | 15.6%, 42.8%, 0.4% | 0%, 26.6%, 0.1% | 0%, 0.4%, 0% | 0%, 0.2%, 0% | 0% |
| The same, median delay in ms | 151, 181, 171 | 51, 176, 166 | 46, 171, 51 | 46, 167, 46 | 46 |
| Four talkers, missing speech | 3.7%, 25.1%, 6.2% | 0%, 13.8%, 1.6% | 0%, 6.1%, 0% | 0%, 1.6%, 0% | 0% |
| The same, median delay in ms | 136, 161, 156 | 46, 156, 151 | 41, 156, 41 | 41, 151, 41 | 41 |

- **So a copy at 43 kb/s is the one to build.** It passes all rules by itself. Both were candidates before the trial. The choice between them was made after the scores were seen: they are equal within 0.03 where packets are lost, and 43 costs far less and does less harm. ViSQOL on N1 is 0.017 lower. While copies are on, listeners with official Mumble get 43 kb/s as well; for the model of it that made no difference (N1 +0.02, N4 +0.01).
- **The copies were always sent here.** A real sender hears of loss up to 5 s late. With that the gain over tuned Mumble is +0.21, +0.39 and +0.53 on N4, N5 and N6.
- **They are off.** `brmble talk --copies loss` sends them [while the server misses much](compare/README.md#the-switch-in-the-client), at 33.6 kb/s, so that no packet gets larger. A guard that should stop them on a line that is full was tried, and [it failed](compare/README.md#a-guard-that-failed): it stops them too often where they help, and not where four people share a full line.
- **The trial had no packets with a copy yet.** The simulator lets a lost packet come in together with the one that would carry it. `tests/copies.rs` proves that this and the narrow line do what they say, and `tests/live.rs` that real packets do the same.
- "Tuned Mumble" is the model described above: our own libopus on our own packets. Its listeners get nothing from a copy.
- **FEC** reaches 0.15 as well (+0.19, +0.35, +0.57), but scores 0.10 lower on a clean network, with an interval down to -0.14 where the limit is -0.10. The speech coder itself is no help: without FEC it scores 0.14 to 0.31 lower than the low-delay coder on every trace. It would help listeners with official Mumble: +0.20 on N4, +0.21 on N5 and +0.33 on N6 against what we send now, for 0.03 less on N1 and 4 ms. That is an open possibility.

### Repeating it

Everything is in [`compare/`](compare): `run.sh` does all steps, `tables.py` makes the tables above. It needs the Python environment and the corpus of the audio harness (branch `feat/m0-harness`), which checks the hashes of the corpus files and of the PLCMOS and ViSQOL models.

| File in `compare/results` | What it holds |
|---|---|
| `calls.jsonl` | Every number of every call, with its phase and its place in the trace, and of the calls together (`run` is null) |
| `clips.csv` | The scores of every clip for every receiver, in pairs by `trace`, `call` and `clip` |
| `starts.jsonl` | As `calls.jsonl`, for callbacks of several sizes and 10 phases |
| `reorder.jsonl` | As `calls.jsonl`, for several values of `reorder_cost` |
| `speech.json` | Which sentences of the corpus the clips are, where they are, and their hashes. The sound itself is not here |
| `trial.csv`, `trial.jsonl`, `reach.json`, `line.jsonl` | The trial with lost packets: scores by clip, reports, what a copy can bring back, and the narrow line |
| `guard.jsonl` | The guard that failed: reports of each call, when each talker sent copies, and what the server said that they lost |
| `cases.jsonl` | Who shares which line: what was missing, the delay, what the server said, and the pings of each report with 5% loss or more |

The simulation gives the same numbers every time on the same computer. With another processor a few numbers move a little: the mean delay of a call by less than 0.01 ms, and in 48 minutes with lost packets one gap of 1158 and one jump of the delay of 233. The most so far is 13 gaps of 2829, with four talkers on a line that is full.
