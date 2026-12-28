"""Traces N5 and N6 from the real losses of the PLC Challenge: calls in Microsoft Teams, in slots of 20 ms.

    python -I teams.py LOSSY_SIGNALS OUT even|odd [SEED]

LOSSY_SIGNALS is the directory with the files NUMBER_is_lost.txt of the blind set of 2022, from
https://github.com/microsoft/PLC-Challenge. They are not in this repository. N5 has the calls whose longest burst is
at most 120 ms, N6 those from there to 320 ms, put behind each other in a random order until an hour is full.

Settings are chosen on the calls with an even NUMBER. The odd ones are for the gate."""

import json
import random
import re
import sys
from pathlib import Path

SLOT = 20
HOUR = 3_600_000
SETS = {"N5": (0, 120), "N6": (120, 320)}


def calls(directory, parity):
    """For each call: the slots that were lost, and the length of the longest burst in ms."""
    for path in sorted(directory.glob("*_is_lost.txt")):
        if int(path.name.split("_")[0]) % 2 != parity:
            continue
        lost = [value.startswith("1") for value in path.read_text(encoding="ascii")[:1_000_000].split()]
        bursts = re.findall("1+", "".join("01"[slot] for slot in lost))
        yield lost, max(map(len, bursts), default=0) * SLOT


def periods(slots):
    start = None
    for n, lost in enumerate([*slots, False]):
        if lost and start is None:
            start = n
        elif not lost and start is not None:
            yield {"start_ms": start * SLOT, "duration_ms": (n - start) * SLOT, "loss": 1.0}
            start = None


def main():
    source, out, half = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
    seed = int(sys.argv[4]) if len(sys.argv) > 4 else 1
    found = list(calls(source, ["even", "odd"].index(half)))
    out.mkdir(parents=True, exist_ok=True)
    for name, (above, most) in SETS.items():
        chosen = [lost for lost, longest in found if above < longest <= most]
        draw, slots = random.Random(f"{name}-{seed}"), []
        while len(slots) < HOUR // SLOT:
            slots += draw.choice(chosen)
        slots = slots[: HOUR // SLOT]
        trace = {
            "format": "brmble-net-trace",
            "version": 1,
            "name": name,
            "description": f"Losses of {len(chosen)} calls in Teams, those with an {half} number.",
            "seed": seed,
            "slot_ms": SLOT,
            "duration_ms": HOUR,
            "periods": list(periods(slots)),
        }
        (out / f"{name}.json").write_text(json.dumps(trace) + "\n", encoding="utf-8", newline="\n")
        print(f"{name}: {len(chosen)} calls, {sum(slots) / len(slots):.1%} lost")


if __name__ == "__main__":
    main()
