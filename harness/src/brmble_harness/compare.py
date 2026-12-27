"""Brmble in the place of official Mumble: the same speech with all four combinations of talker and listener.

The rules are those of docs/research/03, section 3.4. Every combination uses the same rig, detectors and proposed
limits. The limits are not frozen, so this gives no verdict, only numbers and what they would mean.
"""

import json
import random
import re

from . import baseline, rig
from .config import limits
from .pool import run_all

# Why a measure is outside its range without being a surprise. Only on that side of the range.
EXPECTED = {
    ("gain_db", "low"): "Brmble leaves the level alone until milestone 6, and Mumble always makes speech louder",
}


def combinations(mumble, brmble):
    """Talker and listener. The first is what the others are compared with."""
    return [f"{talker}+{listener}" for talker in (mumble, brmble) for listener in (mumble, brmble)]


def plan(variants, split, texts, seed):
    """`texts` recordings of every speaker, each with every combination in turn.

    The texts and the combinations within a text come in random order, so nothing that changes slowly on this
    machine can favour one of them. `seed` makes the order known.
    """
    rng = random.Random(seed)
    same_text = list(zip(*(rig.speaker_plan(v, split, texts) for v in variants), strict=True))
    rng.shuffle(same_text)
    return [run for group in same_text for run in rng.sample(group, len(group))]


def range_name(variants):
    """Tuned Mumble at 40 kb/s is the only strong opponent that has a range."""
    name = f"rig-{rig.clients(variants[0])[0]}"
    return name if name in limits()["ranges"] else None


DEVICE = re.compile(r"^(Microphone|Loudspeaker): (.*)$", re.M)


def own_words(folder):
    """What Brmble says about its devices. PulseAudio stands between them and the recording."""
    out = {}
    for side in rig.DEVICES:
        log = folder / f"{side}.log"
        text = log.read_text(encoding="utf-8", errors="replace") if log.exists() else ""
        if rig.SENT.search(text):
            out[side] = dict(DEVICE.findall(text))
    return out


def analyse_run(folder, run, kind):
    row = baseline.analyse_run(folder, run, kind=kind)
    cpu, stall = run["host_cpu"], run["stall"]
    return row | {
        "session": folder.parents[1].name,
        "trace": network(run),
        "client_error": run["client_error"],
        "parallel": run["parallel"],
        "brmble": run["brmble"],
        "own_words": own_words(folder),
        "load": {"cpu": cpu["mean"], "cpu_1s": cpu["max_1s"], "stall_ms": stall["late_ms_max"]},
        "refused": refused(folder),
    }


def network(run):
    """Everything that decides about the network: netem and the proxy. Empty for a good one."""
    env = [f"{k}={v}" for k, v in sorted(run["env"].items())]
    return "; ".join(([f"netem {run['netem']}"] if run["netem"] else []) + env)


def _load(rows):
    """How busy the computer was. A series of one at a time is much calmer than one with recordings beside each
    other, so the two are never put together."""
    if not rows:
        return None
    return {
        "recorded": len(rows),
        "at_once": sorted({r["parallel"] for r in rows}),
        "refused": sum(r["refused"] for r in rows),
        "cpu": baseline._summary([r["load"]["cpu"] for r in rows]),
        "cpu_1s": max(r["load"]["cpu_1s"] for r in rows),
        "stall_ms": baseline._summary([r["load"]["stall_ms"] for r in rows]),
    }


def refused(folder):
    """How often this recording was made again because of the machine. The limits are the same for everybody."""
    return sum(bool(json.loads(p.read_text())["invalid"]) for p in folder.parent.glob("try*/run.json"))


def report(found, workers=None):
    variants = _variants([r for _, r in found])
    _require_one_rig([r for _, r in found])
    kind = range_name(variants)
    rows = run_all(analyse_run, [(f, r, kind) for f, r in found], workers, "recordings")
    return summary(rows, variants, kind)


def _variants(runs):
    """The four combinations, the one of Mumble alone first."""
    seen = {r["variant"] for r in runs}
    names = {n for v in seen for n in rig.clients(v)}
    mumble, own = ([n for n in sorted(names) if rig.is_brmble(n) == mine] for mine in (False, True))
    if len(mumble) != 1 or len(own) != 1 or seen != set(combinations(mumble[0], own[0])):
        raise rig.RigError(f"a comparison needs the four combinations of one Mumble and one Brmble, not {sorted(seen)}")
    builds = {str(r["brmble"]) for r in runs if r["brmble"]}
    if len(builds) != 1:
        raise rig.RigError(f"these recordings are of {len(builds)} different builds of Brmble")
    return combinations(mumble[0], own[0])


def _require_one_rig(runs):
    for what in ("versions", "image_id"):
        if len(kinds := {json.dumps(r.get(what), sort_keys=True) for r in runs}) != 1 or kinds == {"null"}:
            raise rig.RigError(f"these recordings were made with {len(kinds)} different or unknown {what}")


def _text(row):
    """The same speech, over the same network, in the same session. Another session is another moment."""
    return row["session"], row["seed"], row["repeat"], row["trace"]


def complete(rows, variants):
    """(the rows of every text that has all combinations, what the other texts miss).

    Means and differences are about the same texts, or a combination could look good because its hard texts are
    not there.
    """
    texts = {}
    for r in rows:
        texts.setdefault(_text(r), set()).add(r["variant"])
    missing = {t: [v for v in variants if v not in have] for t, have in sorted(texts.items())}
    told = [{"text": " ".join(filter(None, map(str, t))), "missing": m} for t, m in missing.items() if m]
    return [r for r in rows if not missing[_text(r)]], told


def summary(every, variants, kind):
    """`every` row as analyse_run() makes them. Scores, events, level and delay come from the complete texts. What
    went wrong, and how busy the computer was, comes from all."""
    rows, missing = complete(every, variants)
    if not rows:
        raise rig.RigError("no text was recorded with all four combinations")
    first = variants[0]
    # A series with recordings beside each other says little about delay, and one without them is for that. The
    # series counts and not the moment: the last recording of the first kind has nothing beside it either.
    alone = [r for r in rows if r["parallel"] == 1]
    beside = [r for r in rows if r["parallel"] > 1]
    judged = beside or alone
    whole = baseline.by_variant(judged)
    out = {}
    for v in variants:
        mine = [r for r in judged if r["variant"] == v]
        all_mine = [r for r in every if r["variant"] == v]
        out[v] = {
            **{k: x for k, x in whole[v].items() if k != "against_itself"},
            "recorded": len(all_mine),
            "without_output": [r["run"] for r in all_mine if not r["delay_ms"]["speech"]],
            "client_failed": [{"run": r["run"], "why": r["client_error"]} for r in all_mine if r["client_error"]],
            "alarms": _alarms(mine, v) if kind else None,
            "difference": _difference(judged, first, v) if v != first else {},
            "load_alone": _load([r for r in all_mine if r["parallel"] == 1]),
            "load_beside": _load([r for r in all_mine if r["parallel"] > 1]),
            "delay_alone": _delay(alone, first, v),
            "delay_beside": _delay(beside, first, v),
            "level_change_db": baseline._summary([x for r in mine if (x := r["level_change_db"]) is not None]),
            "own_dropouts": sum("DROPOUTS" in x for r in all_mine for w in r["own_words"].values() for x in w.values()),
        }
    failed = any(x["without_output"] or x["client_failed"] for x in out.values())
    return {
        "status": "fail" if failed else "pass",
        "limits": kind,
        "not_final": limits()["not_final"],
        "run_validity": limits()["run_validity"],
        "brmble": next(r["brmble"] for r in rows if r["brmble"]),
        "networks": sorted({r["trace"] for r in rows}),
        "incomplete": missing,
        "variants": out,
        "runs": every,
    }


def _alarms(rows, variant):
    """How many runs were outside the proposed range of each measure, and why that was to be expected."""
    talker = rig.clients(variant)[0]
    out = {}
    for r in rows:
        for measure, a in r["alarms"].items():
            side = "none" if a["value"] is None else "low" if a["low"] is not None and a["value"] < a["low"] else "high"
            x = out.setdefault(f"{measure} {side}", {"runs": 0, "of": len(rows), "worst": None, "limit": None})
            x["runs"] += 1
            if side != "none":
                x["limit"] = a[side]
                worse = min if side == "low" else max
                x["worst"] = a["value"] if x["worst"] is None else worse(x["worst"], a["value"])
            why = EXPECTED.get((measure, side)) if rig.is_brmble(talker) else None
            x["expected"] = why
    return dict(sorted(out.items()))


def _pairs(rows, first, variant):
    """[(run of this combination, run of the first one)] of every text."""
    by = {(r["variant"], *_text(r)): r for r in rows}
    if len(by) != len(rows):
        raise rig.RigError("two recordings of one text and combination in one session")
    return [(r, by[first, *key]) for (v, *key), r in by.items() if v == variant and (first, *key) in by]


def _difference(rows, first, variant):
    """How much better than the first combination, per clip of the same speech. Above 0 is better."""
    pairs, out = _pairs(rows, first, variant), {}
    for metric in ("visqol", "plcmos"):
        if found := baseline._interval(*baseline._clip_pairs(pairs, metric)):
            out[metric] = found
    return out


def _delay(rows, first, variant):
    mine = [r for r in rows if r["variant"] == variant and r["delay_ms"]["speech"]]
    if not mine:
        return None
    both = [(a, b) for a, b in _pairs(rows, first, variant) if a["delay_ms"]["speech"] and b["delay_ms"]["speech"]]
    d = [a["delay_ms"]["speech"]["median"] - b["delay_ms"]["speech"]["median"] for a, b in both]
    factors = {
        "speaker": [a["seed"].split(".")[0] for a, _ in both],
        "trace": [a["trace"] for a, _ in both],
    }
    return {
        "medians": baseline._summary([r["delay_ms"]["speech"]["median"] for r in mine]),
        "each": sorted(r["delay_ms"]["speech"]["median"] for r in mine),
        "p95_worst_run": max(r["delay_ms"]["speech"]["p95"] for r in mine),
        "difference": baseline._interval(d, factors) if variant != first else None,
    }
