# brmble-line

Measures which packets a real line loses. A client at somebody's home sends a packet as large as our voice every 10 ms, for an hour if nothing breaks. A small server answers each one. The client writes down which packets arrived, in both directions, and how late.

**Why:** Brmble can send copies of packets when a line loses a lot of them. The simulator says that this helps. Whether real lines lose packets in the way that the simulator does is not known, and this finds out.

**What it cannot say:** how often bad lines happen. A few lines for an hour each are a few examples. And it measures the way to one server, and not the way to the one that somebody talks on.

It is not a part of Brmble. Nothing depends on this crate.

## The packets

Every packet, of every kind and in both directions, is 104 bytes in UDP. A session sends 100 probes a second, and at most 110 packets with all else. An hour is about 48 MB in each direction.

| | |
|---|---|
| **Signed** | Each packet has an HMAC-SHA256 with the code of that client as key. Without a valid code there is no answer at all, also no error |
| **No larger** | One answer at most for each good packet, and exactly as large |
| **Proved** | Nothing but a proof of the address goes to an address that has not proved itself |
| **Copied packets do nothing** | A probe and a question about probes count once. Of two proofs only the newer one can change anything |
| **Limits** | 8 codes, 3 clients at the same time. A code is good for 75 minutes from its first use and for 400,000 answers. 110 packets a second of every kind for each code, of which 2 can be hellos, and 1,000 for all |
| **An end** | The server stops by itself after `--hours`, 6 if not given and 24 at most, also when somebody still measures |

At most 1,000 packets of one client may come at once, and 3,000 of all. That is on purpose: Wi-Fi and phones hold packets back and let them go together, and those are the seconds that say most.

Whoever sends nothing for 330 s gives the place to somebody else, and has to begin again. So there are never four.

What comes in is checked in this order: size, code, signature, form, proof or address, number, and then the limits. So packets without a valid code cannot use up a limit. Somebody who listens on the line can copy a hello without a proof and use up the hellos of that client, two a second. The other 108 are more than it needs, so that takes nothing from what is measured.

## A measurement

```console
$ line-server new-codes 8 > codes.txt
$ line-server --port PORT --codes codes.txt
```

With the image it is this. Without `--log-driver none` Docker writes the codes to its log as well:

```console
$ docker run --rm --network none --log-driver none brmble-line:COMMIT new-codes 8 > codes.txt
```

In the container the file with the codes belongs to the server alone. Root does this once for each new file:

```console
# install -o 65532 -g 65532 -m 0400 codes.txt /WHERE/LINE_CODES/POINTS
```

Each client gets a `line.txt` beside the program, with the server and one line of `codes.txt`:

```text
server NAME:PORT
code 3 0123456789abcdef0123456789abcdef
```

`line-test.exe` then asks one question, how the computer is connected, and measures. A break is made up for at the end, apart from the rest of the 100 packets in which it began: after it the next line of the file begins. 75 minutes after its first packet it ends in any case. It writes `line-test-3.txt` beside itself and sends that nowhere.

- **Codes are secrets.** They go to somebody as a file and never into a message, a log or the repository. The same goes for the name, the address and the port of the server.
- **Every start of the server needs new codes,** because it keeps nothing. After a restart all of them are good again.
- **Give away only the program that GitHub built** (workflow [Line test](../../.github/workflows/line.yml)). One that is built at home has the paths of that computer in it. It is not signed, so Windows warns that the publisher is unknown.
- It keeps Windows awake while it measures, and only then. That is the only platform code in this crate, see [`src/awake.rs`](src/awake.rs).

## The file

Text, about 1.5 MB for an hour. After four lines at the top there is one line for each 100 packets:

```text
#    at why late up-base down-base up down
   0.00 ok 0.4 0.12 -0.03 0001000003..0200... 00000100--00...
```

| Word | |
|---|---|
| `at` | When the first of them was sent, in seconds from the beginning |
| `why` | `ok`, or what was wrong here and not on the line, see below |
| `late` | How much too late the client sent at most, in ms |
| `up-base`, `down-base` | The lowest delay of those packets in each direction, in ms. The clocks of the two are not the same, so only the changes mean something |
| `up`, `down` | Two characters for each packet: how many ms above that lowest delay, in base 36, 1,295 at most. `..` was lost. `++` arrived, but when is not known. `--` could not get an answer, because it did not arrive. `??` is not known. `__` was not sent |

`break AT LENGTH` says that there was no connection. The numbers stand still in it, so it is not counted as loss.

| `why` | What it means | Does the loss count? |
|---|---|---|
| `server-drop` | The server did not read packets in time | No |
| `server-limit` | There were more probes than its limits allow | No |
| `client-stopped` | The client stood still for a second, for example because the computer slept | No |
| `not-checked` | It ended before the server could say which packets arrived, or what it lost itself | No |
| `server-late`, `client-late` | One of them stood still for more than 20 ms | Yes, but the delays do not |

**When in doubt, a line does not count.** The server only knows that it lost something, and not what. So all lines are marked that could be about it, some 13 for each time. A line goes into the file when an answer came to something that was asked 12 s after its last packet: then nothing of it can still be under way. So the last 15 seconds are missing if somebody closes the window, and more if the answers to its questions got lost for longer than that. The percentages at the end of the file are of the lines that count, and what was left out stands next to them.

**What a filter in front of the server takes away looks like loss of the line,** and neither end can see it. Whoever runs the filter keeps its count for each minute, and a minute in which it went up does not count, whatever is in the file.

**The way back is only measured for what arrived.** The server never sends more than it gets. So the numbers for the way back are not complete, and those for the way to the server are.

**Not in the file:** addresses, the code, the name of the server, of the computer or of the user, and the date.

## The outcome

```console
$ cargo run --release -p brmble-line --example outcome -- line-test-3.txt --beside line-test-4.txt \
      --suspect 19:43 --traces FOLDER
```

`--suspect` is a minute (UTC) in which the counter of the filter at the server went up, once for each. **Without it there is no outcome:** what a filter takes away looks like loss of the line. If the counter never went up, it is `--suspect none`.

It computes what was fixed before the first file was there, for each direction:

- how many packets got lost, and how many came too late to be heard: more than 31 ms above the lowest delay of the last 10 s;
- how many losses come in a row;
- of the lost packets, for how many the one two places later was there, at most 11 ms late. That is the most that copies can bring back. The same for one, three and four places, as if our buffer waited that much longer or shorter;
- how often and for how long our own rule would send copies, given an answer of the server every 5 s. The rule itself is used, from `brmble-proto`. The server only counts what never comes, so what comes too late is not in this;
- the delay in the 200 ms before a loss, next to the usual one.

With fewer than 50 separate pieces of loss there are numbers and no percentages. What the table above says does not count is left out, and so are the minutes after `--suspect` with the 12 s before them, because a packet can be held back for 10 s. Next to the loss that counts stands the loss in what was left out, so that everybody can see whether leaving it out makes the line look better.

**If more than 5% of the seconds are left out, there is no outcome,** only how many and why, and there are no traces. That line has to be measured again. The same goes for the delays apart from the losses: if those of more than 5% do not count, there is nothing about what came too late, and no trace with delays.

**That limit was 1%, and 5% is less strict.** It was changed on 2026-12-28, when no line of anybody had been measured yet. The 1% is from when a fault took one second out. Now each one takes 13 seconds, because everything that it could be about is left out, and one minute of the filter takes 72, which is 2% of an hour. So nearly every good hour would have had to be measured again.

**The file can have been changed on its way,** so numbers that no measurement can have are refused. Of its last line only the reason for the end is used, if it is one that the client can write. All totals are computed again from what counts.

`--beside` takes the file of a client on another line that ran at the same time. Loss on both at the same moment is on the side of the server.

`--traces` writes traces for the simulator, with only the losses and with the delays too. **They are not to be published,** and neither are the files.

## The server in a container

[`compose.yml`](compose.yml) runs it without root, with nothing to write to, with half a processor and 128 MB. The port, the commit and the place of the codes come from outside.

A bridge of Docker does not lock a container in, and Docker opens a port past a firewall such as `ufw`. So the host needs rules, in a table of its own in which every chain has the policy `accept`, so that they touch nothing else:

| Where | Only for | What |
|---|---|---|
| `prerouting`, before connection tracking | UDP to our port that comes in at the public network card. Without that last part it also catches what goes to the same port over a VPN of the host | Drops and counts every packet that is not 104 bytes (112 with the header of UDP), that comes from outside the country, or that is over 600 a second. **With room for 3,000 at once,** 1,000 for each client, or it takes away what comes after a stall |
| `forward`, to the outside | What comes in from the bridge `br-line` | Lets answers pass and drops the rest |
| `input`, to the host itself | What comes in from the bridge `br-line` | The same. Otherwise the container reaches whatever listens on the host |

**Never load the two files in `container/` on a host.** They are for the test, which sets them inside the network of the container. One drops everything that is not for our port and the other everything that leaves, so they would cut a host off.

The workflow [Line test](../../.github/workflows/line.yml), started by hand on `main`, tests the image and keeps it. `docker load` puts it on another machine, with the commit as its tag. The same commit always gives the same program, so anybody can build it and compare:

```console
$ docker build --platform linux/amd64 -f crates/brmble-line/Dockerfile -t brmble-line:COMMIT .
$ docker cp $(docker create brmble-line:COMMIT):/line-server - | tar -xO | sha256sum
```

## Tests

`cargo test -p brmble-line` has a line with known losses, delays, stalls and breaks, and compares every character of the file with them. It also sends the server anything that a stranger, somebody with a code or somebody on the line could send.

The tests of the outcome have lines of which every number is known. `container/test.sh` runs the container with all its limits, and with rules like those of the host: three clients at once, three stalls that end together, packets of another size, too many packets, junk that fills the filter, a server that stands still, and junk as fast as it comes. It needs Docker and nothing else.
