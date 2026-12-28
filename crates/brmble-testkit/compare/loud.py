"""Counts how many frames are too loud, from what the example `loud` wrote.

    python loud.py SPEECH.json FRAMES_DIR loud.json     # reads CELL.TRACE.json
    python loud.py loud.json                            # the table

loud.json has for each trace, cell and speaker how many frames are more than 6 and 12 dB too loud, and how many there
are. The coder's own faults count too, because a lower bitrate has more of them."""

import json
import sys
from pathlib import Path

import numpy as np
from tables import table

MINUTE = 6000
LIMITS = [6, 12]


def count(speech, directory):
    clips = json.loads(Path(speech).read_text(encoding="utf-8"))["clips"]
    found = {}
    for path in sorted(Path(directory).glob("*.json")):
        cell, trace = path.stem.split(".")
        rows = json.loads(path.read_text(encoding="utf-8"))
        number = np.array([row[0] for row in rows])
        over = np.array([row[3][0] for row in rows])
        speakers = found.setdefault(trace, {}).setdefault(cell, {})
        for clip in clips:
            inside = over[(number >= clip["start_s"] * 100) & (number <= clip["end_s"] * 100)]
            sums = speakers.setdefault(clip["speaker"], [0] * (len(LIMITS) + 1))
            for place, limit in enumerate(LIMITS):
                sums[place] += int((inside > limit).sum())
            sums[-1] += len(inside)
    return found


def rate(sums, limit):
    """Per minute of speech."""
    total = np.array(list(sums.values())).sum(axis=0)
    return total[LIMITS.index(limit)] / total[-1] * MINUTE


def difference(a, b, limit):
    """A minus B per minute of speech, and its 95% interval over 4000 draws of the speakers."""
    if list(a) != list(b) or any(a[speaker][-1] != b[speaker][-1] for speaker in a):
        sys.exit("not the same speech")
    place = LIMITS.index(limit)
    sums = np.array([[a[speaker][place] - b[speaker][place], a[speaker][-1]] for speaker in a])
    drawn = sums[np.random.default_rng(1).integers(0, len(sums), (4000, len(sums)))].sum(axis=1)
    low, high = np.percentile(drawn[:, 0] / drawn[:, 1] * MINUTE, [2.5, 97.5])
    return sums[:, 0].sum() / sums[:, 1].sum() * MINUTE, low, high


def main():
    if len(sys.argv) == 4:
        found = count(sys.argv[1], sys.argv[2])
        Path(sys.argv[3]).write_text(json.dumps(found, indent=1) + "\n", encoding="utf-8", newline="\n")
        return
    found = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    traces = sorted(found)
    for limit in LIMITS:
        print(f"\nFrames more than {limit} dB too loud, per minute of speech:")
        cells = list(found[traces[0]])
        table(["", *traces], [[cell, *(f"{rate(found[t][cell], limit):.1f}" for t in traces)] for cell in cells])


if __name__ == "__main__":
    main()
