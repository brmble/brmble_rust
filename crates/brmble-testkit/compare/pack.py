"""Puts what trial.sh wrote into two small files, which trial.py and verdict.py read.

    python pack.py WORK results

trial.csv has one line for each clip, call and metric, with its speaker and a column for each cell. trial.jsonl has the
report of all calls together for each cell and trace. Our side had deep concealment in this trial, so those cells are
read from the files with `-deep` in their name. reach.json says for each trace which part of the lost speech a
copy from two places back can bring back, computed from the losses alone."""

import csv
import json
import sys
from pathlib import Path

from tables import lines

LOSSY = ["N4", "N5", "N6"]
CELLS = ["A72", "E72", "B72", "S72", "L72", "E72w", "M72", "MB72", "A43", "E43", "B43", "S43", "M43", "MB43", "G43",
         "U43", "E34", "M34"]


def slots(trace):
    """Whether each slot of 20 ms is lost, as a whole or not at all."""
    slot = trace["slot_ms"]
    lost = [False] * (trace["duration_ms"] // slot)
    for period in trace["periods"]:
        if period.get("loss", 0) not in (0, 1) or slot != 20:
            raise ValueError("only for whole slots of 20 ms")
        if not period.get("loss", 0):
            continue
        first = period["start_ms"] // slot
        lost[first : first + period["duration_ms"] // slot] = [True] * (period["duration_ms"] // slot)
    return lost


def reach(lost):
    """In %. The copies of the packets of a slot are in the next one."""
    return 100 * brought_back(lost) / sum(lost)


def brought_back(lost):
    return sum(now and not after for now, after in zip(lost, lost[1:], strict=False))


def written(cell):
    """How the files of a cell begin. The model of Mumble never had deep concealment."""
    return cell if cell.startswith("M") else f"{cell}-deep"


def main():
    work, out = Path(sys.argv[1]), Path(sys.argv[2])
    source = work / "results"
    clips = json.loads((work / "trial-speech.json").read_text(encoding="utf-8"))["clips"]
    computed = {
        name: round(reach(slots(json.loads((work / "traces" / f"{name}.json").read_text(encoding="utf-8")))), 2)
        for name in LOSSY
    }
    (out / "reach.json").write_text(json.dumps(computed) + "\n", encoding="utf-8", newline="\n")
    scores, columns = {}, []
    with open(out / "trial.jsonl", "w", encoding="utf-8", newline="\n") as file:
        for cell in CELLS:
            # These came later.
            if cell in ("G43", "U43", "E34", "M34") and not (source / f"{written(cell)}.jsonl").exists():
                continue
            for line in lines(source / f"{written(cell)}.jsonl"):
                if line["run"] is None:
                    about = {"cell": cell, "trace": line["trace"], "report": line["report"]}
                    file.write(json.dumps(about, separators=(",", ":")) + "\n")
            if not (source / f"{written(cell)}.csv").exists():
                continue
            columns.append(cell)
            with open(source / f"{written(cell)}.csv", encoding="utf-8") as table:
                for row in csv.DictReader(table):
                    for metric in ("plcmos", "visqol"):
                        if row[metric]:
                            key = metric, row["trace"], int(row["call"]), int(row["clip"])
                            scores.setdefault(key, {})[cell] = f"{float(row[metric]):.4f}"
    with open(out / "trial.csv", "w", encoding="utf-8", newline="\n") as file:
        table = csv.writer(file, lineterminator="\n")
        table.writerow(["metric", "trace", "call", "clip", "speaker", *columns])
        for key, found in scores.items():
            speaker = clips[key[3]]["speaker"]
            table.writerow([*key, speaker, *(found.get(cell, "") for cell in columns)])


if __name__ == "__main__":
    main()
