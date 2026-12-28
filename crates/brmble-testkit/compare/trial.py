"""The tables of the trial with lost packets, from what trial.sh wrote.

    python trial.py WORK/results

Needs only numpy. The intervals are those of tables.py."""

import csv
import sys
from collections import defaultdict
from pathlib import Path

import numpy as np
from tables import interval, lines, missing, table

TRACES = ["N1", "N2", "N3-2", "N3-5", "N3-10", "N4", "N5", "N6"]
CELLS = ["A72", "E72", "B72", "S72", "L72", "E72w", "M72", "MB72", "A43", "E43", "B43", "S43", "M43", "MB43"]
PAIRS = [
    ("E72", "M72"), ("B72", "M72"), ("E43", "M43"), ("B43", "M43"), ("E43", "M72"), ("A72", "M72"), ("L72", "M72"),
    ("E72", "A72"), ("B72", "A72"), ("S72", "A72"), ("B72", "S72"), ("E43", "A43"), ("B43", "A43"), ("L72", "A72"),
    ("MB72", "M72"), ("MB43", "M43"),
]


def scores(path):
    """For each metric and trace: the score of each call of each clip."""
    found = {"plcmos": defaultdict(dict), "visqol": defaultdict(dict)}
    with open(path, encoding="utf-8") as file:
        for row in csv.DictReader(file):
            for metric, cells in found.items():
                if row[metric]:
                    cells[row["trace"]][row["clip"], row["call"]] = float(row[metric])
    return found


def difference(a, b):
    by_clip = defaultdict(list)
    for key in a:
        by_clip[key[0]].append(a[key] - b[key])
    low, high = interval(list(by_clip.values()), np.random.default_rng(1))
    return np.mean([a[key] - b[key] for key in a]), low, high


def load(results):
    """The reports by cell and trace, and the scores by cell."""
    reports = {}
    for cell in CELLS:
        path = results / f"{cell}.jsonl"
        if path.exists():
            for line in lines(path):
                if line["run"] is None:
                    reports[cell, line["trace"]] = line["report"]
    return reports, {cell: scores(results / f"{cell}.csv") for cell in CELLS if (results / f"{cell}.csv").exists()}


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
