"""Does the harness see what it must see, and stay quiet otherwise? docs/research/03, section 8.2, items 1 and 2.

Every codec setting and every variant of Mumble is a profile, and every profile is judged on its own. Two of them
decide, with everything that is checked in them. The others are measured and published in the same way. The speakers of
the "proof" split are used nowhere else.
"""

import time
from collections import Counter

import numpy as np

from . import analysis, calibrate, closed, corpus, faults, metrics, opus, stats, trials
from .config import limits
from .pool import run_all
from .rig import RigError

# A fault counts as found when at least this share is proven with 95% confidence, and seen (section 7.1).
MIN_FOUND = 0.95
MIN_TRIALS = 59  # so many trials without a miss prove 95%, when they are independent
# ViSQOL and PLCMOS must drop by this much for the faults they revealed in the first trial (section 8.1).
MIN_DROP = {"visqol": 0.1, "plcmos": 0.05}
METRIC_FAULTS = ("bad_resampler", "noise_minus_50dbfs")
# Clipping is scored for information. Only the detector decides about it: owner decision of 2026-12-26.
SCORED = (*METRIC_FAULTS, "clipping")
# A fault may find no suitable place in a piece. If that happens often, nothing was proven.
MAX_SKIPPED = 0.25
# Per speaker, as many as four or three recordings of each hold. For the proof that is 512 in all: with the same
# demand, a good self-test then passes more often than with 128 (docs/research/03, section 8.4).
# A rehearsal has 120 pieces and 60 mixes: of ten speakers, and of 30 since 2026-12-29. That changed the form after a
# failure, and the owner agreed to it (section 8.4, H).
PIECES = {
    "proof": 8,
    "rehearsal": 12,
    "evaluation": 6,
    "calibration": 6,
    "check": 12,
    closed.CHECK: 12,
} | dict.fromkeys(closed.NEXT, 4)
# {all speech of a new collection: the lists that are drawn from it}. There is none yet. The condition for one: its
# check and its rehearsals get their number in PIECES and their names here, before the filter runs. The filter, the draw
# and the check all take the number from there. Until then `harness sieve` refuses it.
DRAWN_FROM = {}
# Behind a codec every speaker is the first of so many mixes, each with other sentences. Ten speakers with one mix each
# would say too little about somebody who is missing.
MIXES = {"rehearsal": 6} | dict.fromkeys(closed.NEXT, 2)


# What the verdict about Brmble needs (docs/research/03, section 8.4, G): the Mumble that it is compared with, and the
# way in which it sends. This was proposed after a rehearsal with all five had failed, and it makes passing easier.
DECIDING = ("rig-tuned", "codec-40k-10ms")


def profiles(with_rig):
    return [*trials.OFFLINE, *(f"rig-{v}" for v in trials.VARIANTS)] if with_rig else list(trials.OFFLINE)


# Document 03, section 8.4, question A: in recordings of default Mumble ViSQOL is reported for this fault, and does not
# decide. Our own detector and PLCMOS do.
REPORTED_ONLY = {("visqol", "rig-default", "bad_resampler")}


# In recordings of Mumble, about all pieces together: {gate: what of trials.level_of_all() it asks for}. The second one
# proves the first, with the same loss planted in every piece of both variants.
LEVEL_GATES = {"median": "ok", "median_sees_4db": "softer_is_seen"}


def expected(with_rig):
    """[(id, sort, profile, what)]: every gate of this mode, also those of the profiles that do not decide.

    One without a result fails, so none can vanish.
    """
    out = []
    for p in profiles(with_rig):
        for f in (*faults.FAULTS, *trials.TALKERS):
            if f not in trials.INFORMATION:
                out.append((f"{'quiet' if f in trials.CONTROLS else 'found'}.{p}.{f}", "fault", p, f))
        if p in trials.OFFLINE:
            out += [(f"false_alarms.{p}.{k}", "alarms", p, k) for k in calibrate.KINDS]
        else:
            out += [(f"level.{p}.{what}", "level", p, what) for what in LEVEL_GATES]
        asked = [(m, f) for f in METRIC_FAULTS for m in MIN_DROP if (m, p, f) not in REPORTED_ONLY]
        out += [(f"{m}.drops_for.{p}.{f}", "drop", p, (m, f)) for m, f in asked]
    return out


def cases(split, speakers=None):
    """[(speaker, piece)]. Fewer speakers are for trying things out: they cannot prove enough to pass."""
    return [(s, n) for n in range(PIECES[split]) for s in corpus.speakers(split)[:speakers]]


# --- jobs ----------------------------------------------------------------------------------------------


def _offline_trials(split, codec, speaker, piece, names):
    lim = limits()
    case = trials.offline_case(split, speaker, piece, codec)
    m = trials.clean(case, lim["detectors"])
    who, key = {"profile": codec, "unit": speaker}, (codec, speaker, piece)
    beside = trials.level_once_more(case) if trials.NEED_THE_SAME_SPEECH & set(names) else None
    context = lim["detectors"], lim["ranges"][codec], m, beside
    rows = [who | trials.fault_trial(case, n, key, *context) for n in names]
    return rows, clean_row(codec, m)


def recorded_parts(recordings):
    """[(folder, run, part)]: the same speech once per variant, however often it was played.

    The first run in the order of the session counts, so no result plays a part in the choice.
    """
    seen, out = set(), []
    for folder, run in recordings:
        for k in range(trials.parts(run)):
            what = (run["variant"], *(name for c in trials.part_clips(run, k) for name in c["files"]))
            if what not in seen:
                seen.add(what)
                out.append((folder, run, k))
    return out


def _rig_trials(folder, run, part, other, names):
    """`other` is the recording with the same speech, as trials.same_speech() gives it."""
    lim, profile = limits(), f"rig-{run['variant']}"
    case = trials.rig_case(folder, run, part)
    m = trials.clean(case, lim["detectors"])
    speakers = {c["speaker"] for c in trials.part_clips(run, part)}
    if len(speakers) != 1:
        raise RigError(f"{folder}, part {part}: a trial counts for one speaker, but this part has {sorted(speakers)}")
    who = {"profile": profile, "unit": speakers.pop(), "piece": trials.piece_name(run, part)}
    key = (folder.parent.name, part)
    beside = trials.recorded_level(*other) if other and trials.NEED_THE_SAME_SPEECH & set(names) else None
    context = lim["detectors"], lim["ranges"][profile], m, beside
    rows = [who | trials.fault_trial(case, n, key, *context) for n in names]
    return rows, clean_row(profile, m)


def clean_row(profile, m):
    """What the detectors say about audio without any fault."""
    counts = m["counts"] | {"clip": m["clip_runs"], "cut_off": len(m["cut_off_peaks"])}
    return {
        "profile": profile,
        "hours": m["seconds_judged"] / 3600,
        "counts": counts,
        "events": m["events"] + m["clip_all"],
        **{k: m[k] for k in ("mismatch_second_only",) if k in m},
    }


def _offline_talkers(split, codec, speakers, number, piece=0):
    mixed = [trials.offline_case(split, s, piece, codec) for s in speakers]
    got = trials.talker_trial(trials.talker_pairs(mixed), (codec, "mix", number), limits()["detectors"])
    return trials.talker_rows(got, codec)


def _rig_talkers(group, key):
    mixed, lim = [trials.rig_case(f, r, 0) for f, r in group], limits()["detectors"]
    heard = all(trials.has_output(analysis.analyse(c.ref, c.deg, lim)[1]) for c in mixed)
    got = trials.talker_trial(trials.talker_pairs(mixed), key, lim, heard)
    return trials.talker_rows(got, f"rig-{key[0]}")


def _drops(profile, case, key):
    """Both perceptual scores of the first clip, clean and with the faults they are asked about."""
    a = analysis.detect.prepare(case.ref, case.deg)
    s, e = case.clips[0]
    lag = analysis.detect._delay_at(a.segs, s + 1)
    out = {"profile": profile, "key": key}
    if not np.isfinite(case.voice_dbfs):  # no output: the lowest scores, whatever is done to it
        return out | {name: dict.fromkeys(MIN_DROP, metrics.WORST) for name in ("none", *SCORED)}
    for name in ("none", *SCORED):
        case.rng = trials.rng_for("metric", name, *key)
        y, _ = faults.FAULTS[name](case)
        out[name] = metrics.score_clip(*metrics.cut_clip(case.ref, y, s - lag / 1000, e - lag / 1000, lag))
    return out


def _offline_drops(split, codec, speaker):
    return _drops(codec, trials.offline_case(split, speaker, 0, codec), (codec, speaker, 0))


def _rig_drops(folder, run):
    return _drops(f"rig-{run['variant']}", trials.rig_case(folder, run, 0), (folder.parent.name, 0))


# --- results ------------------------------------------------------------------------------------------


def tabulate(results, final=False):
    """{(profile, fault): counts, what they prove, and the first misses}"""
    table = {}
    for r in results:
        new = {"found": 0, "trials": 0, "skipped": 0, "units": {}, "each": [0, 0], "ways": {}, "apart": 0, "misses": []}
        t = table.setdefault((r["profile"], r["fault"]), new)
        if "skipped" in r:
            t["skipped"] += 1
            continue
        t["trials"] += 1
        t["found"] += bool(r["found"])
        right = r["found"] != (r["fault"] in trials.CONTROLS)
        hits, n = t["units"].get(r["unit"], (0, 0))
        t["units"][r["unit"]] = (hits + right, n + 1)
        if isinstance(r["evidence"], dict) and "of" in r["evidence"]:
            t["each"] = [t["each"][0] + r["evidence"]["found"], t["each"][1] + r["evidence"]["of"]]
        if isinstance(r["evidence"], dict):
            for way, seen in r["evidence"].get("ways", {}).items():
                t["ways"][way] = t["ways"].get(way, 0) + seen
            t["apart"] += r["evidence"].get("apart", False)
        if not right and len(t["misses"]) < 5:
            t["misses"].append({k: r[k] for k in ("key", "marks", "evidence")})
    for (_, fault), t in table.items():
        units = list(t.pop("units").values())
        t["speakers"] = len(units)
        # Mixes share their speakers, so their trials are not independent and an interval would be wrong.
        t["proven"] = None if fault in trials.TALKERS else round(stats.lower_limit(units), 4)
        t["enough"] = t["trials"] >= MIN_TRIALS if fault in trials.TALKERS else stats.proven(units, MIN_FOUND)
        # Whether so many speakers could prove it at all, if every trial were right.
        t["provable"] = (
            t["trials"] >= MIN_TRIALS if fault in trials.TALKERS else stats.proven([(n, n) for _, n in units])
        )
        right = sum(h for h, _ in units)
        t["share_ok"] = stats.at_least(right, t["trials"], MIN_FOUND)
        t["skipped_ok"] = stats.at_least(t["trials"], t["trials"] + t["skipped"], 1 - MAX_SKIPPED)
        good = t["share_ok"] and t["skipped_ok"]
        t["state"] = (
            "passed" if good and t["enough"] else "failed" if final or t["provable"] or not good else "unproven"
        )
        t["label"] = None if t["state"] != "failed" else LOUD if fault in trials.CONTROLS else BLIND
    return table


# What the published table says about a row that does not pass, also where no gate asks for it. Its limit is that of the
# gates, so there is only one. No verdict about Brmble may rest on such a row, in that profile.
BLIND = "this instrument does not see this reliably"
LOUD = "gives false alarms here"


def _missing(gate):
    return gate | {"pass": False, "value": "no result", "limit": "a result"}


FEW = "not enough speakers to prove"


def status(judged):
    """Of the gates that decide. The others are published, and change nothing here."""
    states = {g["state"] for g in judged if g["decides"]}
    return "fail" if "failed" in states else FEW if "unproven" in states else "pass"


def _fault_gate(gate, t, fault, repro):
    if not t or not t["trials"]:
        return _missing(gate)
    value = f"{t['found']}/{t['trials']}"
    state = t["state"]
    if state == "unproven":
        value += f" ({t['found'] / t['trials']:.0%}), {FEW}"
    elif t["proven"] is not None:
        value += f", {t['proven']:.1%} right is proven"
    if not t["skipped_ok"]:
        value += f", {t['skipped']} more found no place"
    return gate | {
        "state": state,
        "pass": state == "passed",
        "value": value,
        "limit": f"{MIN_FOUND:.0%}" + (f" of {MIN_TRIALS} or more" if t["proven"] is None else " proven"),
        "evidence": t["misses"],
        "repro": [repro(gate["profile"], fault, m["key"]) for m in t["misses"][:2] if fault in faults.FAULTS],
    }


def _alarm_gate(gate, heard, kind, frozen):
    """The frozen limit is a rate per hour. This audio may use its share of it, exceeded by chance in 1%."""
    from scipy.stats import poisson

    if not heard:
        return _missing(gate)
    hours, count = sum(c["hours"] for c in heard), sum(c["counts"][kind] for c in heard)
    allowed = int(poisson.ppf(0.99, frozen["kinds"][kind]["upper_95_per_hour"] * hours))
    events = [e for c in heard for e in c["events"] if e["kind"] == kind]
    return gate | {"pass": count <= allowed, "value": count, "limit": allowed, "hours": hours, "evidence": events[:5]}


def _drop_gate(gate, scores, metric, fault):
    if not scores:
        return _missing(gate)
    drop = float(np.mean([d["none"][metric] - d[fault][metric] for d in scores]))
    return gate | {"pass": drop >= MIN_DROP[metric], "value": round(drop, 3), "limit": MIN_DROP[metric]}


def levels(results):
    """{profile: what trials.level_of_all() says}, for the recordings of Mumble."""
    found = {}
    for r in results:
        if r["profile"] not in trials.OFFLINE and r["fault"] in ("none", trials.LOSS_EVERYWHERE):
            db = r["evidence"]["level_db"] if isinstance(r.get("evidence"), dict) else None
            found.setdefault(r["profile"], {}).setdefault(r["fault"], []).append((r["piece"], db))
    ranges = limits()["ranges"]
    return {
        p: trials.level_of_all(*(trials.by_piece(x.get(f, ())) for f in ("none", trials.LOSS_EVERYWHERE)), ranges[p])
        for p, x in found.items()
    }


def _level_gate(gate, level, what):
    if not level:
        return _missing(gate)
    value = level["median_db" if what == "median" else "softer_median_db"]
    limit = f"{level['low']} to {level['high']} dB" if what == "median" else f"under {level['low']} dB"
    return gate | {"pass": level[LEVEL_GATES[what]], "value": value, "limit": limit, "outside": level["outside"]}


def gates(results, clean, drops, with_rig, repro=lambda *a: "", final=False):
    """Every gate, with its state: passed, failed, or unproven when too few speakers were there to prove it.

    In the `final` proof the last one does not exist: what is not proven has failed.
    """
    table, frozen, out = tabulate(results, final), limits()["false_alarms"]["codecs"], []
    level = levels(results)
    for name, sort, profile, what in expected(with_rig):
        gate = {"id": name, "profile": profile, "decides": profile in DECIDING, "evidence": [], "repro": []}
        if sort == "fault":
            out.append(_fault_gate(gate, table.get((profile, what)), what, repro))
        elif sort == "alarms":
            out.append(_alarm_gate(gate, [c for c in clean if c["profile"] == profile], what, frozen[profile]))
        elif sort == "level":
            out.append(_level_gate(gate, level.get(profile), what))
        else:
            out.append(_drop_gate(gate, [d for d in drops if d["profile"] == profile], *what))
    return [{"state": "passed" if g["pass"] else "failed"} | g for g in out]


def clean_table(rows):
    """Events in audio without a fault. Those in recordings of Mumble may be real, so no gate uses them."""
    out = {}
    for r in rows:
        t = out.setdefault(r["profile"], {"hours": 0.0, "counts": dict.fromkeys(calibrate.KINDS, 0)})
        t["hours"] += r["hours"]
        for k in t["counts"]:
            t["counts"][k] += r["counts"][k]
        if "mismatch_second_only" in r:
            t["mismatch_second_only"] = t.get("mismatch_second_only", 0) + r["mismatch_second_only"]
    return out


CUT = ((1, 5), (6, 10), (11, 20), (21, 50), (51, None))


def clipping_ladder(results):
    """How often clipping of one word is found, by the number of samples that it cut."""
    out = {}
    for r in results:
        if r["fault"].startswith("clipping_word") and r.get("marks"):
            n = r["marks"][0]["samples"]
            i = next(i for i, (_, high) in enumerate(CUT) if high is None or n <= high)
            row = out.setdefault(r["profile"], [[0, 0] for _ in CUT])[i]
            row[0] += bool(r["found"])
            row[1] += 1
    return out


def versions():
    """The models and the codec. Raises when they are not the pinned ones."""
    if opus.version() != opus.EXPECTED_VERSION:
        raise RuntimeError(f"{opus.version()} instead of {opus.EXPECTED_VERSION}")
    return {"models": metrics.check_models(), "libopus": opus.version()}


def run(recordings, split, speakers=None, workers=None):
    """All gates. `recordings` are (folder, run.json) pairs; without them only the offline gates apply."""
    start, used = time.time(), versions()
    names = list(faults.FAULTS)
    # Few faults per job keeps all processors busy until the end. The clean counts come with the first.
    parts = [names[i::4] for i in range(4)]
    todo, who = cases(split, speakers), corpus.speakers(split)[:speakers]
    jobs = [(split, c, s, n, p) for s, n in todo for c in trials.OFFLINE for p in parts]
    done = run_all(_offline_trials, jobs, workers, "offline faults")
    mixes = [[who[(i + k) % len(who)] for k in range(4)] for i in range(len(who))] if len(who) >= 4 else []
    jobs = [
        (split, c, m, n * len(mixes) + i, n)
        for n in range(MIXES.get(split, 1)) for i, m in enumerate(mixes) for c in trials.OFFLINE
    ]  # fmt: skip
    talk = run_all(_offline_talkers, jobs, workers, "talkers")
    drops = run_all(_offline_drops, [(split, c, s) for s in who for c in trials.OFFLINE], workers, "perceptual scores")
    if recordings:
        pieces = recorded_parts(recordings)
        same = trials.same_speech(recordings)
        jobs = [(f, r, k, same[f, k], p) for f, r, k in pieces for p in parts]
        done += run_all(_rig_trials, jobs, workers, "faults in recordings")
        talk += run_all(_rig_talkers, calibrate.talker_groups(recordings), workers, "talkers in recordings")
        firsts = [(f, r) for f, r, k in pieces if k == 0]
        drops += run_all(_rig_drops, firsts, workers, "perceptual scores of recordings")
    results = [r for rows, _ in done for r in rows] + [r for rows in talk for r in rows]
    clean = [c for i, (_, c) in enumerate(done) if i % len(parts) == 0]
    folder = recordings[0][0].parents[1] if recordings else None

    def repro(profile, fault, key):
        where = f"--recordings {folder.as_posix()}" if profile.startswith("rig-") else f"--split {split}"
        return f"uv run harness trial {fault} {'/'.join(map(str, key))} {where}"

    final = split == "proof"
    judged = gates(results, clean, drops, bool(recordings), repro, final)
    return {
        "status": status(judged),
        "mode": "offline and recordings" if recordings else "offline only",
        "split": split,
        "speakers": len(who),
        "seconds": round(time.time() - start, 1),
        "versions": used,
        "recordings": [f.parent.name for f, _ in recordings],
        "gates": judged,
        "faults": [{"profile": p, "fault": f, **t} for (p, f), t in tabulate(results, final).items()],
        "levels": levels(results),
        "not_covered": faults.NOT_COVERED,
        "clean": clean_table(clean),
        "clipping_ladder": {"samples": CUT, "found_of": clipping_ladder(results)},
        "perceptual": _metric_table(drops),
        "scored": dict(Counter(d["profile"] for d in drops)),
    }


def _metric_table(drops):
    """{profile: {fault: mean score}}"""
    out = {}
    for p in dict.fromkeys(d["profile"] for d in drops):
        mine = [d for d in drops if d["profile"] == p]
        out[p] = {
            f: {m: round(float(np.mean([d[f][m] for d in mine])), 3) for m in MIN_DROP} for f in ("none", *SCORED)
        }
    return out
