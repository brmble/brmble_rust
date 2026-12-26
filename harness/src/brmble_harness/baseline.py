"""Report over repeated runs, Mumble against Mumble.

Runs that share a seed carry the same speech. Their clips form pairs: the difference within a pair is what the
rig and the client add by themselves, so no comparison can be finer than that.
"""

import re

import numpy as np

from . import analysis, metrics, stats, trials
from .config import limits
from .pool import run_all
from .rig import RigError

MARGIN = 0.10  # docs/research/03, section 7.2


def analyse_run(folder, run, scored=True):
    lim = limits()
    case = trials.rig_case(folder, run)
    a, m = analysis.analyse(case.ref, case.deg, lim["detectors"])
    offset = analysis.input_offset(case.ref, run["material"])
    clips = []
    for i, c in enumerate(run["material"]["clips"]):
        s, e = c["start"] + offset, c["end"] + offset
        inside = [d for t, d, r in a.sliding if s <= t <= e and r > 0.3]
        if not scored:
            continue
        # Each clip is aligned by its own delay, so a delay change between clips is not damage. A clip in which
        # the input cannot be found again is the worst sort, so it is scored too, at the delay of the run.
        lag = float(np.median(inside)) if inside else (m["delay_ms"]["speech"] or {"median": 0.0})["median"]
        cut = metrics.cut_clip(case.ref, case.deg, s, e, lag)
        clips.append({"clip": i, "speaker": c["speaker"], "found": bool(inside), **metrics.score_clip(*cut)})
    return {
        "run": folder.parent.name,
        "variant": run["variant"],
        "split": run["split"],
        "seed": run["seed"],
        "repeat": run["repeat"],
        "warm": run["warm"],
        "host_cpu": run["host_cpu"]["mean"],
        "stall_ms_max": run["stall"]["late_ms_max"],
        "buffers": pulse_buffers(folder),
        "clips": clips,
        **{k: v for k, v in m.items() if k not in ("bands",)},
    }


def pulse_buffers(folder):
    """What the listener's client asked PulseAudio for, in microseconds, as logged after the run."""
    f = folder / "sink-inputs.txt"
    if not f.exists():
        return []
    found = []
    for block in f.read_text(errors="replace").split("Sink Input #")[1:]:
        if "Mumble" in block:
            m = re.search(r"Buffer Latency: (\d+) usec", block)
            found.append(int(m[1]) if m else None)
    return found


def _summary(values):
    v = np.asarray(values, float)
    return {
        "mean": round(float(v.mean()), 3),
        "sd": round(float(v.std(ddof=1)), 3) if len(v) > 1 else None,
        "min": round(float(v.min()), 3),
        "max": round(float(v.max()), 3),
        "n": len(v),
    }


def _pairs(runs, metric):
    """Clip differences between the first and second run of every seed, and the seed each belongs to."""
    diff, group = [], []
    for seed in sorted({r["seed"] for r in runs}):
        two = {r["repeat"]: {c["clip"]: c[metric] for c in r["clips"]} for r in runs if r["seed"] == seed}
        if 1 in two and 2 in two:
            for clip in two[1].keys() & two[2].keys():
                diff.append(two[1][clip] - two[2][clip])
                group.append(seed)
    return diff, group


def against_itself(runs):
    out = {}
    for metric in ("visqol", "plcmos"):
        diff, group = _pairs(runs, metric)
        if len(set(group)) < 2:
            continue
        r = stats.paired_interval(diff, group)
        r["not_worse"] = r["low"] > -MARGIN
        r["not_worse_reversed"] = -r["high"] > -MARGIN
        r["pairs_needed"] = stats.pairs_needed(r["sd"], MARGIN)
        out[metric] = {k: round(v, 3) if isinstance(v, float) else v for k, v in r.items()}
    by_seed = {}
    for r in runs:
        by_seed.setdefault(r["seed"], {})[r["repeat"]] = r
    two = [(s, x[1], x[2]) for s, x in by_seed.items() if 1 in x and 2 in x]
    two = [t for t in two if t[1]["delay_ms"]["speech"] and t[2]["delay_ms"]["speech"]]
    if len(two) >= 2:
        delay = [a["delay_ms"]["speech"]["median"] - b["delay_ms"]["speech"]["median"] for _, a, b in two]
        events = [a["events_per_minute"] - b["events_per_minute"] for _, a, b in two]
        for name, d in (("delay_ms", delay), ("events_per_minute", events)):
            r = stats.paired_interval(d, [s for s, _, _ in two])
            out[name] = {k: round(v, 3) if isinstance(v, float) else v for k, v in r.items()}
    return out


def report(found, workers=None):
    rows = run_all(analyse_run, found, workers, "recordings")
    return {"variants": by_variant(rows), "runs": rows}


def by_variant(rows):
    """A run without output is a result of the client. It keeps its scores and gaps, and has no delay."""
    variants = {}
    for v in sorted({r["variant"] for r in rows}):
        runs = [r for r in rows if r["variant"] == v]
        heard = [r for r in runs if r["delay_ms"]["speech"]]
        if not heard:
            raise RigError(f"nothing of the input came out in any run of {v}")
        scored = [c for r in runs for c in r["clips"]]
        minutes = sum(r["seconds_judged"] for r in runs) / 60
        variants[v] = {
            "runs": len(runs),
            "without_output": [r["run"] for r in runs if not r["delay_ms"]["speech"]],
            "minutes": round(minutes, 1),
            "delay_median_per_run": sorted(r["delay_ms"]["speech"]["median"] for r in heard),
            "delay_of_run_medians": _summary([r["delay_ms"]["speech"]["median"] for r in heard]),
            "delay_chirp_median_per_run": sorted(
                r["delay_ms"]["chirps"]["median"] for r in runs if r["delay_ms"]["chirps"]
            ),
            "delay_p95_worst_run": max(r["delay_ms"]["speech"]["p95"] for r in heard),
            "visqol": _summary([c["visqol"] for c in scored]),
            "plcmos": _summary([c["plcmos"] for c in scored]),
            "gain_db": _summary([r["gain_db"] for r in heard]),
            "events_per_minute": round(
                sum(r["counts"][k] for r in runs for k in ("gap", "discontinuity", "delay_jump")) / minutes, 3
            ),
            "counts": {k: sum(r["counts"][k] for r in runs) for k in runs[0]["counts"]},
            "clip_runs": sum(r["clip_runs"] for r in runs),
            "gap_ms": sum(r["gap_ms"] for r in runs),
            "clips_not_found": sum(not c["found"] for c in scored),
            "chirps_unclear": sum(r["delay_ms"]["chirps_unclear"] for r in runs),
            "chirps_sent": sum(r["delay_ms"]["chirps_sent"] for r in runs),
            "jump_sizes_ms": sorted({e["ms"] for r in runs for e in r["events"] if e["kind"] == "delay_jump"}),
            "listener_buffer_us": sorted({b for r in runs for b in r["buffers"] if b is not None}),
            "against_itself": against_itself(runs),
        }
    return variants
