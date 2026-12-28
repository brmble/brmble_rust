"""The tables of the trial with lost packets, from what pack.py wrote.

    python trial.py results

Needs only numpy. The clips of one speaker are not independent, so the intervals draw whole speakers, each with all
clips and calls."""

import csv
import sys
from collections import defaultdict
from pathlib import Path

import numpy as np
from pack import CELLS
from tables import interval, lines, missing, table

TRACES = ["N1", "N2", "N3-2", "N3-5", "N3-10", "N4", "N5", "N6"]
PAIRS = [
    ("E72", "M72"), ("B72", "M72"), ("E43", "M43"), ("B43", "M43"), ("E43", "M72"), ("A72", "M72"), ("L72", "M72"),
    ("E72", "A72"), ("B72", "A72"), ("S72", "A72"), ("B72", "S72"), ("E43", "A43"), ("B43", "A43"), ("L72", "A72"),
    ("MB72", "M72"), ("MB43", "M43"), ("E43", "A72"), ("E43", "E72"), ("M43", "M72"),
    ("G43", "M72"), ("G43", "A72"), ("G43", "E43"), ("U43", "M72"), ("U43", "A72"), ("U43", "E43"),
]


def load(directory):
    """The reports by cell and trace. And by cell, metric and trace the score of each call of each clip."""
    reports = {(line["cell"], line["trace"]): line["report"] for line in lines(directory / "trial.jsonl")}
    found = {}
    with open(directory / "trial.csv", encoding="utf-8") as file:
        for row in csv.DictReader(file):
            for cell in CELLS:
                if row.get(cell):
                    metrics = found.setdefault(cell, {"plcmos": defaultdict(dict), "visqol": defaultdict(dict)})
                    key = row["speaker"], row["clip"], row["call"]
                    metrics[row["metric"]][row["trace"]][key] = float(row[cell])
    return reports, found


def speakers(a, b):
    """The differences of each speaker."""
    by_speaker = defaultdict(list)
    for key in a:
        by_speaker[key[0]].append(a[key] - b[key])
    return list(by_speaker.values())


def difference(a, b):
    """The mean, and its 95% interval."""
    found = speakers(a, b)
    low, high = interval(found, np.random.default_rng(1))
    return np.mean(np.concatenate(found)), low, high


def difference_t(a, b):
    """The same with a t-interval over the means of the ten speakers, which are few to draw from."""
    means = np.array([np.mean(found) for found in speakers(a, b)])
    if len(means) != 10:
        raise ValueError("the factor is for ten speakers")
    half = 2.262 * means.std(ddof=1) / np.sqrt(10)
    return means.mean(), means.mean() - half, means.mean() + half


def main():
    reports, found = load(Path(sys.argv[1]))
    cells = [cell for cell in CELLS if (cell, "N4") in reports]

    def show(title, value):
        print(f"\n{title}")
        table(["Trace", *cells], [[trace] + [value(reports[cell, trace]) for cell in cells] for trace in TRACES])

    def whole(report):
        delay = report["delay_without_codec"]
        return f"{delay['p50'] + report['codec_ms']:.1f} / {delay['p95'] + report['codec_ms']:.1f}"

    show("Delay with the codec, p50 / p95 in ms:", whole)
    show("Missing speech, %:", lambda r: f"{missing(r):.2f}")
    show("Speech from FEC, %:", lambda r: f"{100 * r['fec_ms'] / r['speech_ms']:.2f}")
    show("Gaps and jumps of the delay per minute:",
         lambda r: " + ".join(f"{r[name] * 60000 / r['speech_ms']:.1f}" for name in ("gaps", "jumps")))
    for metric in ("plcmos", "visqol"):
        rows = []
        for trace in TRACES:
            if all(trace in found[cell][metric] for cell in cells if cell in found):
                values = [found[cell][metric][trace].values() if cell in found else [] for cell in cells]
                rows.append([trace] + [f"{np.mean(list(v)):.2f}" if v else "-" for v in values])
        print(f"\n{metric}, mean:")
        table(["Trace", *cells], rows)
        print(f"\n{metric}, difference with its 95% interval:")
        rows = []
        for a, b in PAIRS:
            if a in found and b in found:
                row = [f"{a} - {b}"]
                for trace in TRACES:
                    if trace in found[a][metric]:
                        row.append("{:+.2f} [{:+.2f}, {:+.2f}]".format(
                            *difference(found[a][metric][trace], found[b][metric][trace])))
                rows.append(row)
        if rows:
            table(["Pair", *TRACES][: len(rows[0])], rows)
    print("\nPart of the missing speech that the copy brought back, always waiting, %:")
    if ("E72w", "N4") in reports:
        table(["Trace", "Brought back"], [
            [trace, f"{100 - 100 * missing(reports['E72w', trace]) / missing(reports['A72', trace]):.1f}"]
            for trace in TRACES if missing(reports["A72", trace]) > 0
        ])


if __name__ == "__main__":
    main()
