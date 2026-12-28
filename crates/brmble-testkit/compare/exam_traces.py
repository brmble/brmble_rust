"""The losses of the second exam, which no trial has heard.

    python -I exam_traces.py BRMBLE_NETPROXY VALIDATION BLIND OUT

VALIDATION is the folder `test_train/test/lossy_signals` of the PLC Challenge of 2022, BLIND that of its blind set, both
with only the files NAME_is_lost.txt. They are not in this repository, see README.md.

N1, N2, N3-5, N3-10 and N4 are those of the repository with other seeds. N3-4 is N3-5 with less loss. N5, N6 and N7 have
every piece of the validation set once, in a random order: N5 those whose longest burst is at most 120 ms, N6 those from
there to 320 ms, as in teams.py, and N7 the rest. A piece that is also in the blind set is left out, because trials and
the gate use that one.

N42 is only for the report: the losses of N4 with the delays of N2."""

import hashlib
import json
import random
import re
import subprocess
import sys
from pathlib import Path

SEEDS = range(101, 106)
SLOT = 20
SETS = {"N5": (0, 120), "N6": (120, 320), "N7": (320, 10**9)}
# Over the lines "name losses" of all files of a set, in the order of their names.
VALIDATION = "fbbfe8e6bc4575275194d7454d6d4505a33519a596497e3a6d10fcec30ff1e92"
BLIND = "4a8a1c38e7c233580cef72361a805df7951866feca83d7bda0f590787b2e70cd"
# Files in the validation set, those that are in the blind set too, others without any loss, and those for each name.
COUNTS = {"files": 966, "doubles": 14, "without loss": 4, "N5": 509, "N6": 296, "N7": 143}


def pieces(directory):
    for path in sorted(directory.glob("*_is_lost.txt")):
        found = path.read_text(encoding="ascii")[:1_000_000].split()
        if not found or any(value[:1] not in ("0", "1") for value in found):
            sys.exit(f"{path.name} has something else than losses")
        yield path.name, "".join(value[0] for value in found)


def write(out, trace):
    (out / f"{trace['name']}.json").write_text(json.dumps(trace) + "\n", encoding="utf-8", newline="\n")


def generated(program, out):
    """One trace for each seed. Those without a seed in what they judge get the first one only."""
    for profile, seeds in {"N1": SEEDS[:1], "N2": SEEDS[:1], "N3-5": SEEDS, "N3-10": SEEDS, "N4": SEEDS}.items():
        for seed in seeds:
            made = out / f"{profile}.json"
            subprocess.run([program, "generate", profile, "--seed", str(seed), "--dir", out],
                           check=True, stdout=subprocess.DEVNULL)
            trace = json.loads(made.read_text(encoding="utf-8"))
            made.unlink()
            write(out, trace | {"name": f"{profile}-{seed}"})
            if profile == "N3-5":
                period = trace["periods"][0] | {"loss": 0.04}
                about = {"name": f"N3-4-{seed}", "description": "Random loss of 4%.", "periods": [period]}
                write(out, trace | about)
            if profile == "N2":
                delays = trace["periods"]
            if profile == "N4":
                about = {"name": f"N42-{seed}", "description": "The losses of N4 with the delays of N2."}
                write(out, trace | about | {"periods": with_delays(trace["periods"], delays)})


def with_delays(losses, delays):
    """Periods in which everything is lost, put over periods with a delay. Both have the length of the call."""
    lost = {start for period in losses if period.get("loss")
            for start in range(period["start_ms"], end_of(period), SLOT)}
    periods = []
    for period in delays:
        for start in range(period["start_ms"], end_of(period), SLOT):
            if periods and end_of(periods[-1]) == start and start - SLOT >= period["start_ms"] \
                    and (periods[-1]["loss"] == 1) == (start in lost):
                periods[-1]["duration_ms"] += SLOT
            else:
                periods.append(period | {"start_ms": start, "duration_ms": SLOT, "loss": float(start in lost)})
    return periods


def end_of(period):
    return period["start_ms"] + period["duration_ms"]


def bursts(losses):
    for burst in re.finditer("1+", losses):
        yield {"start_ms": burst.start() * SLOT, "duration_ms": len(burst.group()) * SLOT, "loss": 1.0}


def digest(found):
    return hashlib.sha256("".join(f"{name} {losses}\n" for name, losses in found.items()).encode()).hexdigest()


def real(validation, blind, out):
    found, known = dict(pieces(validation)), dict(pieces(blind))
    if (digest(found), digest(known)) != (VALIDATION, BLIND):
        sys.exit("these are other losses")
    known = set(known.values())
    new = [losses for losses in found.values() if losses not in known]
    counts = {"files": len(found), "doubles": len(found) - len(new)}
    counts["without loss"] = sum("1" not in losses for losses in new)
    for name, (above, most) in SETS.items():
        chosen = [losses for losses in new if above < max(map(len, re.findall("1+", losses)), default=0) * SLOT <= most]
        counts[name] = len(chosen)
        random.Random(f"{name}-exam").shuffle(chosen)
        losses = "".join(chosen)
        write(out, {
            "format": "brmble-net-trace",
            "version": 1,
            "name": name,
            "description": f"Losses of {len(chosen)} pieces of calls in Teams, from the validation set of 2022.",
            "seed": 1,
            "slot_ms": SLOT,
            "duration_ms": len(losses) * SLOT,
            "periods": list(bursts(losses)),
        })
        print(f"{name}: {len(chosen)} pieces, {len(losses) * SLOT / 60000:.1f} minutes")
    if counts != COUNTS:
        sys.exit(f"other counts: {counts}")


def main():
    out = Path(sys.argv[4])
    out.mkdir(parents=True, exist_ok=True)
    generated(sys.argv[1], out)
    real(Path(sys.argv[2]), Path(sys.argv[3]), out)


if __name__ == "__main__":
    main()
