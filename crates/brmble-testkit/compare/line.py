"""The table of line.sh: what copies do on a line of a fixed rate.

    python line.py WORK/results/line.jsonl"""

import sys
from pathlib import Path

from tables import lines, missing, table


def main():
    found = {(r["talkers"], r["share"], r["copies"]): r["report"] for r in lines(Path(sys.argv[1]))}
    rows = []
    for talkers, share in dict.fromkeys(key[:2] for key in found):
        without, with_copies = found[talkers, share, False], found[talkers, share, True]
        delays = [r["delay_without_codec"]["p50"] + r["codec_ms"] for r in (without, with_copies)]
        worse = missing(with_copies) > missing(without) or delays[1] > delays[0] + 20
        rows.append([
            str(talkers), f"{share / 100:.1f}", str(98 * talkers * share // 100),
            f"{missing(without):.2f}", f"{missing(with_copies):.2f}",
            f"{delays[0]:.1f}", f"{delays[1]:.1f}", "yes" if worse else "no",
        ])
    table(["Talkers", "Line / need", "kb/s", "Missing, %", "with copies", "Delay p50, ms", "with copies", "Worse"], rows)


if __name__ == "__main__":
    main()
