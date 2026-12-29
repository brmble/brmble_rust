"""Report over repeated runs, Mumble against Mumble.

Runs that share a seed carry the same speech. Their clips form pairs: the difference within a pair is what the
rig and the client add by themselves, so no comparison can be finer than that.
"""

import re

import numpy as np

from . import analysis, delay, detect, metrics, opus, stats, trials
from .config import limits
from .pool import run_all

MARGIN = 0.10  # docs/research/03, section 7.2


def clip_row(number, clip, found, score):
    """Speech that is not that of the input gets the lowest score, however good it sounds."""
    judged = score if found else dict.fromkeys(score, metrics.WORST)
    return {"clip": number, "speaker": clip["speaker"], "found": found, **judged, "raw": score}


def analyse_run(folder, run, scored=True, kind=None, instead=None):
    """`kind` names the range of limits.json that the measures of a whole run are compared with.

    `instead` is a codec, as `rig.codec` gives it. Its output takes the place of what was recorded.
    """
    lim = limits()
    case = trials.rig_case(folder, run)
    if instead:
        case.deg = opus.roundtrip(case.ref, *instead)
    places = detect.KNOWN_PLACE if instead else case.places
    a, m = analysis.analyse(case.ref, case.deg, lim["detectors"], instead or case.codec, places)
    offset = analysis.input_offset(case.ref, run["material"])
    clips = []
    for i, c in enumerate(run["material"]["clips"]):
        s, e = c["start"] + offset, c["end"] + offset
        inside = [d for t, d, r in a.sliding if s <= t <= e and r > delay.SPEECH_FOUND]
        if not scored:
            continue
        # Each clip is aligned by its own delay, so a delay change between clips is not damage. The raw score of
        # a clip in which the input cannot be found again is taken at the delay of the run.
        lag = float(np.median(inside)) if inside else (m["delay_ms"]["speech"] or {"median": 0.0})["median"]
        cut = metrics.cut_clip(case.ref, case.deg, s, e, lag)
        clips.append(clip_row(i, c, bool(inside), metrics.score_clip(*cut)))
    return {
        "run": folder.parent.name,
        "variant": run["variant"],
        "split": run["split"],
        "seed": run["seed"],
        "repeat": run["repeat"],
        "trace": run["netem"] or "",
        "warm": run["warm"],
        "host_cpu": run["host_cpu"]["mean"],
        "stall_ms_max": run["stall"]["late_ms_max"],
        "buffers": pulse_buffers(folder),
        "alarms": trials.run_alarms(m, lim["ranges"][kind]) if kind else None,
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
        if 'application.name = "Mumble"' in block or 'application.name = "Brmble"' in block:
            m = re.search(r"Buffer Latency: (\d+) usec", block)
            found.append(int(m[1]) if m else None)
    return found


def device_latency(folder):
    """The largest latency, in ms, that the device of microphone and loudspeaker had in the snapshot after the run.

    It lies somewhere between 0 and one block, so many runs together show how long the block is.
    """
    f = folder / "sink-inputs.txt"
    text = f.read_text(errors="replace") if f.exists() else ""
    # Number 1 is the other device, for what nobody listens to: the second one that pulse.sh loads.
    found = re.findall(r"^\s+Sink: (\d+)$.*?Sink Latency: (\d+) usec", text, re.M | re.S)
    return max((int(late) / 1000 for sink, late in found if sink != "1"), default=None)


def _summary(values):
    if not len(values):
        return None
    v = np.asarray(values, float)
    return {
        "mean": round(float(v.mean()), 3),
        "sd": round(float(v.std(ddof=1)), 3) if len(v) > 1 else None,
        "min": round(float(v.min()), 3),
        "max": round(float(v.max()), 3),
        "n": len(v),
    }


def _run_pairs(runs):
    """[(first run, second run)] of every input that was played twice."""
    by_input = {}
    for r in runs:
        by_input.setdefault((r["seed"], r.get("trace", "")), {})[r["repeat"]] = r
    return [(x[1], x[2]) for x in by_input.values() if 1 in x and 2 in x]


def _clip_pairs(pairs, metric):
    """The differences per clip, and the speaker, trace and pair of runs that each belongs to."""
    diff, factors = [], {"speaker": [], "trace": [], "run": []}
    for i, (a, b) in enumerate(pairs):
        other = {c["clip"]: c for c in b["clips"]}
        for c in a["clips"]:
            if c["clip"] in other:
                diff.append(c[metric] - other[c["clip"]][metric])
                for k, v in (("speaker", c["speaker"]), ("trace", a.get("trace", "")), ("run", i)):
                    factors[k].append(v)
    return diff, factors


def _interval(diff, factors):
    """The interval, or None when there are too few independent runs or speakers for one."""
    try:
        return stats.paired_interval(diff, factors)
    except ValueError:
        return None


def against_itself(runs):
    pairs, out = _run_pairs(runs), {}
    for metric in ("visqol", "plcmos"):
        if r := _interval(*_clip_pairs(pairs, metric)):
            r["not_worse"] = r["low"] > -MARGIN
            r["not_worse_reversed"] = -r["high"] > -MARGIN
            r["pairs_needed"] = stats.pairs_needed(r["sd"], MARGIN)
            out[metric] = r
    # Every measure takes the pairs that have it. Silence has no delay, but it does have missing speech.
    values = {
        "delay_ms": lambda r: r["delay_ms"]["speech"] and r["delay_ms"]["speech"]["median"],
        "events_per_minute": lambda r: r["events_per_minute"],
        "gap_ms": lambda r: r["gap_ms"],
    }
    for name, value in values.items():
        both = [(value(a), value(b), i, a.get("trace", "")) for i, (a, b) in enumerate(pairs)]
        both = [x for x in both if x[0] is not None and x[1] is not None]
        factors = {"trace": [x[3] for x in both], "run": [x[2] for x in both]}
        if r := _interval([x[0] - x[1] for x in both], factors):
            out[name] = r
    return {m: {k: round(v, 3) if isinstance(v, float) else v for k, v in r.items()} for m, r in out.items()}


def report(found, workers=None):
    rows = run_all(analyse_run, found, workers, "recordings")
    variants = by_variant(rows)
    # A run without output is a failure of the client, whatever the other runs did.
    failed = any(v["without_output"] for v in variants.values())
    return {"status": "fail" if failed else "pass", "variants": variants, "runs": rows}


def by_variant(rows):
    """A run without output is a result of the client. It keeps its scores and gaps, and has no delay."""
    variants = {}
    for v in sorted({r["variant"] for r in rows}):
        runs = [r for r in rows if r["variant"] == v]
        heard = [r for r in runs if r["delay_ms"]["speech"]]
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
            "delay_p95_worst_run": max((r["delay_ms"]["speech"]["p95"] for r in heard), default=None),
            "visqol": _summary([c["visqol"] for c in scored]),
            "plcmos": _summary([c["plcmos"] for c in scored]),
            "gain_db": _summary([r["gain_db"] for r in heard]),
            "events_per_minute": round(
                sum(r["counts"][k] for r in runs for k in ("gap", "discontinuity", "delay_jump")) / minutes, 3
            ),
            "counts": {k: sum(r["counts"][k] for r in runs) for k in runs[0]["counts"]},
            "clip_runs": sum(r["clip_runs"] for r in runs),
            "cut_off_peaks": sum(len(r["cut_off_peaks"]) for r in runs),
            "gap_ms": sum(r["gap_ms"] for r in runs),
            "clips_not_found": sum(not c["found"] for c in scored),
            "chirps_unclear": sum(r["delay_ms"]["chirps_unclear"] for r in runs),
            "chirps_sent": sum(r["delay_ms"]["chirps_sent"] for r in runs),
            "jump_sizes_ms": sorted({e["ms"] for r in runs for e in r["events"] if e["kind"] == "delay_jump"}),
            "listener_buffer_us": sorted({b for r in runs for b in r["buffers"] if b is not None}),
            "against_itself": against_itself(runs),
        }
    return variants
