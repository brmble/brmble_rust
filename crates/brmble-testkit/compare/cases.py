"""Who shares which line, what a sender sees of it, and what copies do there. There are no rules here, only numbers.

    python cases.py make WORK [THREADS]   # after trial.sh, into WORK/results/cases.jsonl
    python cases.py show results          # the tables

Every case is two calls of ten minutes, with talkers who are not in step. Copies go on when the server says that 5% or
more gets lost and off at 2.5%, without a guard. BIN is a directory with the programs if they are built already."""

import json
import os
import subprocess
import sys
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from tables import lines, missing, table

# What a talker needs without copies, in kb/s, with everything around the sound.
NEED = 102
BAD = ("N1", "N2", "N3-5", "N4", "N5", "N6", "N4w", "N5w", "N6w")
NAMES = {
    "own": "One talker, no narrow line",
    "narrow": "One talker, line for the voice only",
    "upload": "One talker, line with an upload",
    "shared": "Four talkers on one line to the server",
    "listener": "Line of the listener, for the voices only",
    "download": "Line of the listener with a download",
}
# A report counts from here on, with enough packets and enough of them lost.
WARM, PACKETS, LOST = 30, 100, 0.05
WINDOW = 120


def cases():
    """Name, trace, talkers, kb/s of the line, talkers with that trace, other options."""
    for trace in BAD:
        yield "own", trace, 1, 0, 1, []
    for share, trace in ((80, "N1"), (95, "N1"), (110, "N1"), (80, "N2"), (100, "N4w"), (120, "N4w")):
        yield "narrow", trace, 1, NEED * share // 100, 1, []
    for rate, trace in ((1000, "N1"), (2000, "N1"), (5000, "N1"), (10000, "N1"), (5000, "N2")):
        yield "upload", trace, 1, rate, 1, ["--upload"]
    for share, trace in ((80, "N1"), (95, "N1"), (110, "N1"), (100, "N4w"), (120, "N4w")):
        yield "shared", trace, 4, 4 * NEED * share // 100, 4, []
    for share in (80, 100, 120):
        for trace in ("N4", "N6"):
            for bad in (1, 4):
                yield "listener", trace, 4, 4 * NEED * share // 100, bad, ["--line-at", "listener"]
    for trace in ("N4", "N6"):
        yield "download", trace, 4, 5000, 1, ["--line-at", "listener", "--upload"]


def mix(folder, name):
    """The losses of a trace with the delay of N2: Wi-Fi with 20 ms, jitter of 8 ms, and 60 ms more now and then."""
    wifi, trace = (json.loads((folder / f"{n}.json").read_text(encoding="utf-8")) for n in ("N2", name))
    slot, count = trace["slot_ms"], trace["duration_ms"] // trace["slot_ms"]
    assert slot == wifi["slot_ms"]

    def slots(period):
        first = period["start_ms"] // slot
        return range(first, min(count, first + period["duration_ms"] // slot))

    lost, delays = [0.0] * count, [{} for _ in range(count)]
    for period in trace["periods"]:
        for n in slots(period):
            lost[n] = period.get("loss", 0.0)
    for period in wifi["periods"]:
        for n in slots(period):
            delays[n] = {key: value for key, value in period.items() if key not in ("start_ms", "duration_ms")}
    periods = []
    for n, about in enumerate(delays):
        # What Wi-Fi loses itself stays.
        about = {**about, "loss": max(about.get("loss", 0.0), lost[n])}
        if periods and periods[-1][1] == about:
            periods[-1][0]["duration_ms"] += slot
        else:
            periods.append(({"start_ms": n * slot, "duration_ms": slot}, about))
    text = f"The losses of {name} with the delay of N2."
    mixed = {**trace, "name": f"{name}w", "description": text, "periods": [time | about for time, about in periods]}
    (folder / f"{name}w.json").write_text(json.dumps(mixed), encoding="utf-8", newline="\n")


def small(row, sender):
    """Only what the tables need."""
    if row["run"] is None:
        delay = row["report"]["delay_without_codec"]
        return {"run": None, "missing": round(missing(row["report"]), 3), "p50": round(delay["p50"], 1)}
    pings = []
    for news in row["news"]:
        lowest = []
        for at, good, lost, middle, shortest, _ in news:
            if shortest is not None:
                lowest.append((at, shortest))
            lowest = [(then, ping) for then, ping in lowest if then > at - WINDOW]
            if at > WARM and good + lost >= PACKETS and lost >= LOST * (good + lost):
                pings.append(None if middle is None else [middle, min(ping for _, ping in lowest)])
    known = [one[4] for news in row["news"] for one in news if one[4] is not None]
    seconds = [round(sum(end - start for start, end in on), 1) for on in row["copies"]]
    lost, gone = ([round(one, 2) for one in row[key]] for key in ("lost", "missing"))
    kept = {"run": row["run"], "lost": lost, "missing": gone, "on": seconds, "shortest": min(known)}
    # What the pings tell about a line is asked before there are copies on it.
    return {**kept, "pings": pings} if sender == "never" else kept


def make(work, threads):
    program = Path(os.environ.get("BIN", Path(__file__).resolve().parents[3] / "target/release")) / "brmble-sim"
    traces = work / "traces"
    for name in ("N4", "N5", "N6"):
        mix(traces, name)

    def play(cell):
        (case, trace, talkers, rate, bad, more), pauses, sender = cell
        command = [program, "--speech", work / "trial-speech.wav", "--lead-ms", "5", "--threads", "1"]
        command += ["--minutes", "20", "--runs", "2", "--receivers", "brmble", "--coder", "low-delay", "--json"]
        command += ["--bitrate", "72000"]
        command += ["--talkers", str(talkers), "--sender", sender, "--own-clocks", *more]
        command += ["--line-kbps", str(rate)] if rate else []
        command += ["--voice-activity"] if pauses else []
        if case in ("listener", "download"):
            command += ["--bad", str(bad), "--good", traces / "N1.json", "--apart", "800"]
        out = subprocess.run([*command, traces / f"{trace}.json"], stdout=subprocess.PIPE, text=True, check=True).stdout
        about = {"case": case, "trace": trace, "kbps": rate, "bad": bad, "pauses": pauses, "sender": sender}
        return [json.dumps(about | small(json.loads(line), sender)) for line in out.splitlines()]

    cells = [(case, pauses, sender) for case in cases() for pauses in (True, False) for sender in ("never", "no-guard")]
    (work / "results").mkdir(exist_ok=True)
    part = work / "results/cases.part"
    with ThreadPoolExecutor(threads) as pool, part.open("w", encoding="utf-8", newline="\n") as file:
        for rows in pool.map(play, cells):
            file.write("".join(row + "\n" for row in rows))
    part.replace(work / "results/cases.jsonl")


def show(path):
    cells = defaultdict(lambda: defaultdict(list))
    empty = {}
    for row in lines(path):
        key = (row["case"], row["trace"], row["kbps"], row["bad"], row["pauses"])
        cells[key][row["sender"]].append(row)
        if row["run"] is not None and row["case"] not in ("listener", "download"):
            empty[row["trace"]] = min(empty.get(row["trace"], 1e9), row["shortest"])

    def mean(rows, key):
        """Of each talker over the calls."""
        calls = [row[key] for row in rows if row["run"] is not None]
        return [sum(values) / len(values) for values in zip(*calls, strict=True)]

    def few(values):
        return ", ".join(f"{value:.1f}" for value in values)

    found = defaultdict(list)
    for case, name in NAMES.items():
        rows = []
        for (_, trace, rate, bad, pauses), by in ((key, by) for key, by in cells.items() if key[0] == case):
            before, after = (next(r for r in by[s] if r["run"] is None) for s in ("never", "no-guard"))
            pings = [ping for r in by["never"] if r["run"] is not None for ping in r["pings"]]
            known = sorted(ping[0] - empty[trace] for ping in pings if ping) if case in list(NAMES)[:4] else []
            # Without room for the voices themselves, or just enough.
            kind = "full" if rate <= NEED * (4 if case == "shared" else 1) else "room"
            found[case if case in ("own", "upload") else f"{case}, {kind}"] += [
                (ping[0] - ping[1], ping[0] - empty[trace]) if ping else None for ping in pings if known]
            row = [trace, str(rate or "-"), "with pauses" if pauses else "nonstop", few(mean(by["never"], "lost"))]
            row += [f"+{known[len(known) // 2]:.0f}" if len(known) > 4 else "-"]
            row += [f"{before['missing']:.2f} to {after['missing']:.2f}"]
            row += [f"{before['p50']:.0f} to {after['p50']:.0f}"]
            if case in ("shared", "listener", "download"):
                row += [f"{few(mean(by['never'], 'missing'))} to {few(mean(by['no-guard'], 'missing'))}"]
            rows.append(row if case not in ("listener", "download") else [f"{bad} of 4", *row])
        head = ["Trace", "kb/s", "They talk", "Lost, says the server", "Ping", "Missing, %", "Delay p50, ms", "Of each"]
        print(f"\n{name}")
        table(["Bad", *head] if case in ("listener", "download") else head[: len(rows[0])], rows)

    print("\nReports with 5% lost or more. In some no ping came back at all. Of the others, how many have a median"
          "\nping of more than so many ms above the lowest: of the last two minutes, of the empty line")
    limits = (20, 30, 40, 50)

    def share(pings, limit, which):
        return f"{sum(ping[which] > limit for ping in pings) / len(pings):.0%}"

    rows = []
    for kind, pings in found.items():
        known = [ping for ping in pings if ping]
        if known:
            both = [f"{share(known, limit, 0)}, {share(known, limit, 1)}" for limit in limits]
            rows.append([kind, str(len(pings)), str(len(pings) - len(known)), *both])
    table(["Line", "Reports", "Without a ping back", *map(str, limits)], rows)


if sys.argv[1] == "make":
    make(Path(sys.argv[2]), int(sys.argv[3]) if len(sys.argv) > 3 else 2)
else:
    show(Path(sys.argv[2]) / "cases.jsonl")
