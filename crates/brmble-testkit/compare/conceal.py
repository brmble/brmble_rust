"""Judges plain concealment by the rules in README.md, "Concealment that is too loud". They were fixed before any score.

    python conceal.py pack SPEECH.json WORK conceal.csv    # from the results of trial.sh and loud.py below WORK
    python conceal.py conceal.csv loud.json                # rules 1 to 4

`pack` takes A72, A72-deep and M72, also if every trace was scored apart. Rules 5 and 6 are the benchmark `playout` and
the test `concealment_has_no_edges`."""

import csv
import json
import sys
from collections import defaultdict
from pathlib import Path

import loud
from tables import lines, missing
from trial import TRACES, difference

CELLS = ["A72", "A72-deep", "M72"]
LOUD = ["N3-5", "N3-10", "N4", "N5", "N6"]
MARGIN = 0.10


def pack(speech, work, out):
    """One line for each score, and next to it the reports of the simulator and the sound without loss."""
    clips = json.loads(speech.read_text(encoding="utf-8"))["clips"]
    scores, reports, hashes = defaultdict(dict), {}, {}
    for cell in CELLS:
        for path in sorted(work.rglob(f"{cell}.csv")):
            with open(path, encoding="utf-8") as file:
                for row in csv.DictReader(file):
                    for metric in ("plcmos", "visqol"):
                        key = row["trace"], metric, clips[int(row["clip"])]["speaker"], row["clip"], row["call"]
                        scores[key][cell] = row[metric]
        for path in sorted(work.rglob(f"{cell}.jsonl")):
            for line in lines(path):
                if line["run"] is None:
                    reports.setdefault(line["trace"], {})[cell] = line["report"]
        for path in sorted(work.rglob(f"{cell}.N1.sha256")):
            hashes[cell] = path.read_text(encoding="utf-8").split()[0]
    with open(out, "w", encoding="utf-8", newline="\n") as file:
        table = csv.writer(file, lineterminator="\n")
        table.writerow(["trace", "metric", "speaker", "clip", "call", *CELLS])
        for key, found in scores.items():
            table.writerow([*key, *(found.get(cell, "") for cell in CELLS)])
    text = json.dumps({"without_loss": hashes, "reports": reports}, indent=1)
    out.with_suffix(".json").write_text(text + "\n", encoding="utf-8", newline="\n")


def load(path):
    found = defaultdict(dict)
    with open(path, encoding="utf-8") as file:
        for row in csv.DictReader(file):
            for cell in CELLS:
                key = row["speaker"], row["clip"], row["call"]
                found[cell, row["metric"], row["trace"]][key] = float(row[cell])
    return found


def main():
    if sys.argv[1] == "pack":
        pack(*map(Path, sys.argv[2:]))
        return
    path, frames = Path(sys.argv[1]), json.loads(Path(sys.argv[2]).read_text(encoding="utf-8"))
    scores, about = load(path), json.loads(path.with_suffix(".json").read_text(encoding="utf-8"))
    passed = True

    def rule(number, text, ok):
        nonlocal passed
        passed &= bool(ok)
        print(f"{number}. {'yes' if ok else 'NO '} {text}")

    for limit in loud.LIMITS:
        for trace in LOUD:
            ours, before, mumble = (frames[trace][cell] for cell in CELLS)
            own, low, high = loud.difference(ours, before, limit)
            other, below, above = loud.difference(ours, mumble, limit)
            rate = loud.rate(mumble, limit)
            text = (
                f"{trace}, above {limit} dB: {loud.rate(ours, limit):.1f} per minute, "
                f"{own:+.1f} [{low:+.1f}, {high:+.1f}] against A72-deep, "
                f"{other:+.1f} [{below:+.1f}, {above:+.1f}] against M72 with {rate:.1f}"
            )
            rule(1, text, high < 0 and other <= 0.1 * rate and above <= max(0.5, 0.1 * rate))
    for metric in ("plcmos", "visqol"):
        for trace in TRACES:
            ours, before, mumble = (scores[cell, metric, trace] for cell in CELLS)
            mean, low, high = difference(ours, mumble)
            own = "{:+.3f} [{:+.3f}, {:+.3f}]".format(*difference(ours, before))
            text = f"{trace}, {metric}: {mean:+.3f} [{low:+.3f}, {high:+.3f}] against M72 ({own} against A72-deep)"
            rule(2, text, low >= -MARGIN)
    hashes = [about["without_loss"][cell] for cell in CELLS[:2]]
    rule(3, f"N1: the sound is {'equal' if hashes[0] == hashes[1] else 'not equal'}", hashes[0] == hashes[1])
    for trace in TRACES:
        now, before = (about["reports"][trace][cell] for cell in CELLS[:2])
        lost = missing(now) - missing(before)
        delays = [now["delay_without_codec"][name] - before["delay_without_codec"][name] for name in ("p50", "p95")]
        events = sum(now[name] - before[name] for name in ("gaps", "jumps")) * 60000 / now["speech_ms"]
        text = (
            f"{trace}: missing speech {lost:+.3f} points, delay {delays[0]:+.1f} and {delays[1]:+.1f} ms, "
            f"{events:+.2f} gaps and jumps per minute"
        )
        rule(4, text, abs(lost) <= 0.1 and max(map(abs, delays)) <= 1 and abs(events) <= 0.5)
    print("passes rules 1 to 4" if passed else "does not pass")


if __name__ == "__main__":
    main()
