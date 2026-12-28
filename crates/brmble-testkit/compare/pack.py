"""Puts what trial.sh wrote into two small files, which trial.py and verdict.py read.

    python pack.py WORK/results results

trial.csv has one line for each clip, call and metric, with a column for each cell. trial.jsonl has the report of all
calls together for each cell and trace."""

import csv
import json
import sys
from pathlib import Path

from tables import lines

CELLS = ["A72", "E72", "B72", "S72", "L72", "E72w", "M72", "MB72", "A43", "E43", "B43", "S43", "M43", "MB43"]


def main():
    source, out = Path(sys.argv[1]), Path(sys.argv[2])
    scores, columns = {}, []
    with open(out / "trial.jsonl", "w", encoding="utf-8", newline="\n") as file:
        for cell in CELLS:
            for line in lines(source / f"{cell}.jsonl"):
                if line["run"] is None:
                    about = {"cell": cell, "trace": line["trace"], "report": line["report"]}
                    file.write(json.dumps(about, separators=(",", ":")) + "\n")
            if not (source / f"{cell}.csv").exists():
                continue
            columns.append(cell)
            with open(source / f"{cell}.csv", encoding="utf-8") as table:
                for row in csv.DictReader(table):
                    for metric in ("plcmos", "visqol"):
                        if row[metric]:
                            key = metric, row["trace"], int(row["call"]), int(row["clip"])
                            scores.setdefault(key, {})[cell] = f"{float(row[metric]):.4f}"
    with open(out / "trial.csv", "w", encoding="utf-8", newline="\n") as file:
        table = csv.writer(file, lineterminator="\n")
        table.writerow(["metric", "trace", "call", "clip", *columns])
        for key in scores:
            table.writerow([*key, *(scores[key].get(cell, "") for cell in columns)])


if __name__ == "__main__":
    main()
