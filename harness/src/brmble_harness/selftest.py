"""Does the harness see what it must see, and stay quiet otherwise? docs/research/03, section 8.2, items 1 and 2.

Offline audio and rig recordings come from the "evaluation" speakers, which no limit was made from.
"""

import time

import numpy as np

from . import analysis, calibrate, faults, material, metrics, opus, stats, trials
from .config import limits
from .pool import run_all

# A fault that is found less often than this is not "found" (one-off misses are listed in the report).
MIN_FOUND = 0.95
# ViSQOL and PLCMOS must drop by this much for the faults they revealed in the first trial (section 8.1).
MIN_DROP = {"visqol": 0.1, "plcmos": 0.05}
METRIC_FAULTS = ("bad_resampler", "clipping", "noise_minus_50dbfs")
# A fault may find no suitable place in a recording. If that happens often, nothing was proven.
MAX_SKIPPED = 0.25
MATERIAL_SEED = 100  # evaluation material of the self-test starts here; false-alarm material starts at 0


def _offline_trials(codec, seed, names):
    lim = limits()
    case = trials.offline_case("evaluation", MATERIAL_SEED + seed, codec)
    base = analysis.analyse(case.ref, case.deg, lim["detectors"])[1]["events"]
    return [
        trials.fault_trial(case, n, (codec, seed), lim["detectors"], lim["ranges"][codec], base) | {"where": "offline"}
        for n in names
    ]


def _rig_trials(folder, run, repeat, names):
    lim = limits()
    case = trials.rig_case(folder, run, repeat % trials.parts(run))
    base = analysis.analyse(case.ref, case.deg, lim["detectors"])[1]["events"]
    kind = lim["ranges"][f"rig-{run['variant']}"]
    key = (folder.parent.name, repeat)
    return [trials.fault_trial(case, n, key, lim["detectors"], kind, base) | {"where": "rig"} for n in names]


def _offline_talkers(codec, seed):
    cases = [trials.offline_case("evaluation", 5000 + 4 * seed + i, codec, 8) for i in range(4)]
    return trials.talker_trial(trials.talker_pairs(cases), (codec, seed), limits()["detectors"]) | {"where": "offline"}


def _rig_talkers(group, key):
    cases = [trials.rig_case(f, r) for f, r in group]
    return trials.talker_trial(trials.talker_pairs(cases), key, limits()["detectors"]) | {"where": "rig"}


def _metric_drop(seed):
    """Both perceptual scores of one evaluation clip, clean and with the faults they must notice."""
    m = material.build("evaluation", 8, MATERIAL_SEED + 500 + seed)
    rate = 40000
    deg = opus.roundtrip(m.audio, rate)
    c = m.clips[0]
    lag = 1000 * opus.lookahead(rate) / trials.SR
    case = faults.Case(m.audio, deg, [(c.start, c.end)], None)
    out = {}
    for name in ("none", *METRIC_FAULTS):
        case.rng = trials.rng_for("metric", name, seed)
        y, _ = faults.FAULTS[name](case)
        out[name] = metrics.score_clip(*metrics.cut_clip(m.audio, y, c.start, c.end, lag))
    return out


def _clean_counts(folder, run):
    case = trials.rig_case(folder, run)
    m = analysis.analyse(case.ref, case.deg, limits()["detectors"])[1]
    return run["variant"], m["seconds_judged"] / 3600, m["counts"] | {"clip": m["clip_runs"]}


def clean_mumble(rows):
    """Events per hour in the untouched recordings. They may be real, so no gate depends on them."""
    out = {}
    for variant, hours, counts in rows:
        t = out.setdefault(variant, {"hours": 0.0, "counts": dict.fromkeys(calibrate.KINDS, 0)})
        t["hours"] = round(t["hours"] + hours, 3)
        for k in t["counts"]:
            t["counts"][k] += counts[k]
    return out


def tabulate(results):
    """{(where, fault): {found, trials, rate, interval, misses}}"""
    table = {}
    for r in results:
        t = table.setdefault(
            (r["where"], r["fault"]), {"found": 0, "trials": 0, "skipped": 0, "misses": [], "each": [0, 0]}
        )
        if "skipped" in r:
            t["skipped"] += 1
            continue
        t["trials"] += 1
        t["found"] += r["found"]
        if isinstance(r["evidence"], dict) and "of" in r["evidence"]:
            t["each"][0] += r["evidence"]["found"]
            t["each"][1] += r["evidence"]["of"]
        if r["found"] == (r["fault"] in trials.CONTROLS) and len(t["misses"]) < 5:
            t["misses"].append({k: r[k] for k in ("key", "marks", "evidence")})
    for t in table.values():
        t["rate"] = round(t["found"] / t["trials"], 3) if t["trials"] else None
        t["interval_95"] = [round(x, 3) for x in stats.share_interval(t["found"], t["trials"])]
    return table


def talker_rows(rows):
    return [
        {"where": r["where"], "fault": name, "key": r["key"], "marks": [], **r[kind]}
        for r in rows
        for name, kind in (*((n, n) for n in trials.TALKER_FAULTS), ("none", "control"))
    ]


def run(recordings=(), offline_seeds=4, rig_repeats=3, hours=0.5, workers=None):
    """All gates of the self-test. `recordings` are (folder, run.json) pairs of evaluation recordings."""
    start, lim = time.time(), limits()
    versions = {"models": metrics.check_models(), "libopus": opus.version()}
    if opus.version() != opus.EXPECTED_VERSION:
        raise RuntimeError(f"{opus.version()} instead of {opus.EXPECTED_VERSION}")
    names = list(faults.FAULTS)
    # Few faults per job keeps all processors busy until the end.
    parts = [names[i::4] for i in range(4)]
    jobs = [(c, s, p) for s in range(offline_seeds) for c in trials.OFFLINE for p in parts]
    results = [r for x in run_all(_offline_trials, jobs, workers, "offline faults") for r in x]
    talk = run_all(_offline_talkers, [(c, s) for s in range(offline_seeds) for c in trials.OFFLINE], workers, "talkers")
    if recordings:
        jobs = [(f, r, k, p) for f, r in recordings for k in range(rig_repeats) for p in parts]
        results += [r for x in run_all(_rig_trials, jobs, workers, "faults in recordings") for r in x]
        talk += run_all(_rig_talkers, calibrate.talker_groups(recordings), workers, "talkers in recordings")
    clean = run_all(_clean_counts, recordings, workers, "clean recordings") if recordings else []
    results += talker_rows(talk)
    table = tabulate(results)
    heard = calibrate.false_alarms(lim["detectors"], hours, workers, first_seed=MATERIAL_SEED + 1000)
    drops = run_all(_metric_drop, [(s,) for s in range(max(4, offline_seeds // 2))], workers, "perceptual scores")
    folder = recordings[0][0].parents[1] if recordings else None
    gates = [*_fault_gates(table, folder), *_false_alarm_gates(heard, lim), *_metric_gates(drops)]
    return {
        "status": "pass" if all(g["pass"] for g in gates) else "fail",
        "seconds": round(time.time() - start, 1),
        "versions": versions,
        "recordings": [f.parent.name for f, _ in recordings],
        "gates": gates,
        "faults": [{"where": w, "fault": f, **t} for (w, f), t in table.items()],
        "not_covered": faults.NOT_COVERED,
        "false_alarms": heard,
        "clean_mumble": clean_mumble(clean),
        "perceptual": _metric_table(drops),
    }


def _fault_gates(table, folder=None):
    gates = []
    for (where, name), t in table.items():
        if name in trials.INFORMATION:
            continue
        skipped = t["skipped"] / (t["skipped"] + t["trials"])
        if skipped > MAX_SKIPPED:
            gates.append({"id": f"enough_trials.{where}.{name}", "pass": False, "value": round(skipped, 2),
                          "limit": MAX_SKIPPED, "evidence": [], "repro": []})  # fmt: skip
        if not t["trials"]:
            continue
        control = name in trials.CONTROLS
        gates.append(
            {
                "id": f"{'quiet' if control else 'found'}.{where}.{name}",
                "pass": t["rate"] <= 1 - MIN_FOUND if control else t["rate"] >= MIN_FOUND,
                "value": t["rate"],
                "limit": round(1 - MIN_FOUND, 2) if control else MIN_FOUND,
                "trials": t["trials"],
                "evidence": t["misses"],
                "repro": [repro(where, name, m["key"], folder) for m in t["misses"][:2] if name in faults.FAULTS],
            }
        )
    return gates


def repro(where, name, key, folder=None):
    """The command that repeats one case."""
    command = f"uv run harness trial {where} {name} {' '.join(map(str, key))}"
    return f"{command} --recordings {folder.as_posix()}" if where == "rig" and folder else command


def _false_alarm_gates(heard, lim):
    """The frozen allowance is per hour. A shorter check gets the share of the frozen upper rate it may use."""
    from scipy.stats import poisson

    gates = []
    for kind, got in heard["kinds"].items():
        frozen = lim["false_alarms"]["kinds"][kind]["upper_95_per_hour"]
        allowed = int(poisson.ppf(0.99, frozen * heard["hours"]))
        gates.append(
            {
                "id": f"false_alarms.{kind}",
                "pass": got["count"] <= allowed,
                "value": got["count"],
                "limit": allowed,
                "hours": heard["hours"],
                "evidence": [e for e in heard["events"] if e["kind"] == kind][:5],
                "repro": [],
            }
        )
    return gates


def _metric_table(drops):
    return {f: {m: round(float(np.mean([d[f][m] for d in drops])), 3) for m in ("visqol", "plcmos")} for f in drops[0]}


def _metric_gates(drops):
    gates = []
    for f in METRIC_FAULTS:
        for m, need in MIN_DROP.items():
            drop = float(np.mean([d["none"][m] - d[f][m] for d in drops]))
            gates.append(
                {
                    "id": f"{m}.drops_for.{f}",
                    "pass": drop >= need,
                    "value": round(drop, 3),
                    "limit": need,
                    "clips": len(drops),
                    "evidence": [],
                    "repro": [],
                }
            )
    return gates
