"""The table of line.sh: what copies do on a line of a fixed rate.

    python line.py WORK/results/line.jsonl"""

import sys
from pathlib import Path

from tables import lines, missing, table


def main():
    found = {(r["talkers"], r["share"], r["cell"]): r["report"] for r in lines(Path(sys.argv[1]))}
    cells = ["A72", "E72", "E43"]
    rows = []
    for talkers, share in dict.fromkeys(key[:2] for key in found):
        reports = [found[talkers, share, cell] for cell in cells]
        lost = [missing(report) for report in reports]
        delays = [report["delay_without_codec"]["p50"] + report["codec_ms"] for report in reports]
        worse = [lost[n] > lost[0] or round(delays[n] - delays[0], 2) > 20 for n in (1, 2)]
        rows.append([str(talkers), f"{share / 100:.1f}", str(102 * talkers * share // 100)]
                    + [f"{value:.2f}" for value in lost] + [f"{value:.1f}" for value in delays]
                    + ["yes" if value else "no" for value in worse])
    table(["Talkers", "Line / need", "kb/s"] + [f"Missing {cell}, %" for cell in cells]
          + [f"Delay {cell}, ms" for cell in cells] + [f"{cell} worse" for cell in cells[1:]], rows)


if __name__ == "__main__":
    main()
