"""The tables in the README of brmble-testkit, from the numbers in a results directory.

    python tables.py results

Needs only numpy. An interval is the middle 95% of the mean over 4000 random draws of the speakers. A speaker is drawn
with all clips and calls, because what one speaker says is not independent."""

import csv
import json
import re
import sys
from collections import defaultdict
from pathlib import Path

import numpy as np

ORDER = ["brmble", "mumble-tuned", "brmble-20", "mumble-default", "neteq"]
PAIRS = [("brmble", "mumble-tuned"), ("brmble-20", "mumble-default"), ("brmble", "neteq")]


def natural(name):
    return [int(part) if part.isdigit() else part for part in re.split(r"(\d+)", name)]


def table(head, rows):
    print("\n| " + " | ".join(head) + " |")
    print("|---" * len(head) + "|")
    for row in rows:
        print("| " + " | ".join(row) + " |")


def lines(path):
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def missing(report):
    return 100 * (report["silent_ms"] + report["plain_ms"] + report["deep_ms"]) / report["speech_ms"]


def delay(report):
    return "{p50:.0f} / {p95:.0f}".format(**report["delay_without_codec"])


def calls(path):
    """All calls of a receiver on a trace together."""
    whole = [line for line in lines(path) if line["run"] is None]
    cells = {(line["trace"], line["voice_activity"], line["receiver"]): line["report"] for line in whole}
    rows = sorted({key[:2] for key in cells}, key=lambda key: (natural(key[0]), not key[1]))
    names = [name for name in ORDER if any(key[2] == name for key in cells)]
    speech = {True: "in pieces", False: "all the time"}

    def show(title, value):
        print(f"\n{title}")
        head = ["Trace", "Sends"] + [f"`{name}`" for name in names]
        table(head, [[t, speech[v]] + [value(cells[t, v, name]) for name in names] for t, v in rows])

    show("Delay without codec, p50 / p95 in ms, and missing speech in %:",
         lambda r: f"{delay(r)}, {missing(r):.2f}")

    def per_minute(report, *names):
        return " / ".join(f"{report[name] * 60000 / report['speech_ms']:.0f}" for name in names)

    show("Per minute: gaps / jumps of the delay / ms cut out / ms repeated / ms of extra concealment:",
         lambda r: per_minute(r, "gaps", "jumps", "cut_ms", "repeated_ms", "extra_ms"))


def interval(differences, rng):
    """`differences` has one list for each speaker."""
    sums = np.array([sum(d) for d in differences])
    counts = np.array([len(d) for d in differences])
    drawn = rng.integers(len(sums), size=(4000, len(sums)))
    means = sums[drawn].sum(axis=1) / counts[drawn].sum(axis=1)
    return np.percentile(means, [2.5, 97.5])


def clips(path):
    speech = json.loads((path.parent / "speech.json").read_text(encoding="utf-8"))
    speakers = [clip["speaker"] for clip in speech["clips"]]
    scores = {"plcmos": defaultdict(dict), "visqol": defaultdict(dict)}
    with open(path, encoding="utf-8") as file:
        for row in csv.DictReader(file):
            for metric, found in scores.items():
                if row[metric]:
                    found[row["trace"], row["receiver"]][int(row["clip"]), row["call"]] = float(row[metric])
    for metric, found in scores.items():
        rng = np.random.default_rng(1)
        rows = []
        for trace in sorted({key[0] for key in found}, key=natural):
            row = [trace]
            for ours, other in PAIRS:
                a, b = found[trace, ours], found[trace, other]
                by_speaker = defaultdict(list)
                for key in a:
                    by_speaker[speakers[key[0]]].append(a[key] - b[key])
                low, high = interval(list(by_speaker.values()), rng)
                mean = np.mean([a[key] - b[key] for key in a])
                row.append(f"{np.mean(list(a.values())):.2f}, {np.mean(list(b.values())):.2f}: "
                           f"{mean:+.2f} [{low:+.2f}, {high:+.2f}]")
            rows.append(row)
        count = max((len(found[key]) for key in found), default=0)
        print(f"\n{metric}, mean of {count} clips each, and the difference with its interval:")
        table(["Trace"] + [f"`{a}`, `{b}`" for a, b in PAIRS], rows)


def starts(path):
    whole = [line for line in lines(path) if line["run"] is None]
    cells = {(line["block"], line["receiver"]): line["report"] for line in whole}
    calls = defaultdict(list)
    for line in lines(path):
        if line["run"] is not None:
            calls[line["block"], line["receiver"]].append(line["report"])
    names = [name for name in ORDER if any(key[1] == name for key in cells)]
    print("\nMissing of the first and of the second 10 ms of a piece of speech in %, and the lowest and highest "
          "of the second for one phase:")

    def share(report, name):
        return 10 * report[name] / report["spurts"]

    def cell(block, name):
        second = [share(report, "second_ms") for report in calls[block, name]]
        both = cells[block, name]
        return f"{share(both, 'first_ms'):.0f}, {share(both, 'second_ms'):.0f} ({min(second):.0f}-{max(second):.0f})"

    blocks = sorted({key[0] for key in cells})
    table(["Callback"] + [f"`{name}`" for name in names],
          [[f"{block / 48:.1f} ms"] + [cell(block, name) for name in names] for block in blocks])
    print("\nThe same calls on N0: delay p50 / p95 in ms, and missing speech in %:")
    table(["Callback"] + [f"`{name}`" for name in names],
          [[f"{block / 48:.1f} ms"] + [f"{delay(cells[block, name])}, {missing(cells[block, name]):.2f}"
                                       for name in names] for block in blocks])


def reorder(path):
    print("\nOur buffer with another `reorder_cost`: delay p50 / p95 in ms, and missing speech in %:")
    whole = [line for line in lines(path) if line["run"] is None]
    cells = {(line["trace"], line["voice_activity"], line["reorder_cost_ms"]): line["report"] for line in whole}
    costs = sorted({key[2] for key in cells})
    rows = sorted({key[:2] for key in cells}, key=lambda key: (natural(key[0]), not key[1]))
    speech = {True: "in pieces", False: "all the time"}
    table(["Trace", "Sends"] + [f"{cost} ms" for cost in costs],
          [[t, speech[v]] + [f"{delay(cells[t, v, c])}, {missing(cells[t, v, c]):.2f}" for c in costs]
           for t, v in rows])


def main():
    results = Path(sys.argv[1])
    for name, show in [("calls.jsonl", calls), ("clips.csv", clips), ("starts.jsonl", starts),
                       ("reorder.jsonl", reorder)]:
        if (results / name).exists():
            show(results / name)


if __name__ == "__main__":
    main()
