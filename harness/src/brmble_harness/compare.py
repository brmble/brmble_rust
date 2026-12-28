"""Brmble in the place of official Mumble: the same speech with all four combinations of talker and listener.

The rules are those of docs/research/03, section 3.4. Every combination uses the same rig, detectors and
limits. The rules for a verdict on a client belong to a later milestone, so this gives only numbers. It fails when a
client fails or gives no output, when Brmble cuts off more voice peaks at full scale than Mumble, and when Brmble is
softer or louder than it should be.
"""

import functools
import json
import math
import random
import re
import statistics

import numpy as np
from scipy.stats import binomtest

from . import bare, baseline, opus, rig, trials
from .config import limits
from .pool import run_all

# Over all texts together Brmble may be this much softer or louder than what should come out, with the whole 95%
# interval (docs/research/03, section 8.4, G). It was set when it was known that Brmble passes, so it guards against a
# loss that comes later.
LEVEL_DB = 1.0
WORST = 5  # texts to show beside it, because a mean can hide a loss in a few of them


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


def explained(mumble):
    """Mumble that may not make speech louder as the talker, beside Mumble as it is. Only to explain a difference."""
    return [f"{mumble}+{mumble}", f"explain-no-agc-{mumble}+{mumble}"]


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


def levels(folder, run):
    """[{"db", "alone_db"}] of each piece of a recording: how much louder the speech came out than it went in, and what
    Opus alone makes of the same input. The last only if Brmble talks, because then nothing else may change the level.
    """
    talker, out = rig.clients(run["variant"])[0], []
    for k in range(trials.parts(run)):
        case = trials.rig_case(folder, run, k)
        alone = opus.roundtrip(case.ref, *rig.codec(talker)) if rig.is_brmble(talker) else None
        out.append(
            {
                "db": trials.speech_level(case.ref, case.deg),
                "alone_db": None if alone is None else trials.speech_level(case.ref, alone),
            }
        )
    return out


def analyse_run(folder, run, kind):
    row = baseline.analyse_run(folder, run, kind=kind)
    cpu, stall = run["host_cpu"], run["stall"]
    beside = None
    if bare.holds_for(run["variant"], network(run)):
        case = trials.rig_case(folder, run)
        beside = bare.compare(case.ref, case.deg, run["variant"])
    return row | {
        "session": folder.parents[1].name,
        "trace": network(run),
        "client_error": run["client_error"],
        "parallel": run["parallel"],
        "together": run.get("together"),  # older recordings do not say it
        "brmble": run["brmble"],
        "own_words": own_words(folder),
        "device_ms": baseline.device_latency(folder),
        "block_ms": (run.get("block_ms") or {}).get("bus"),  # older recordings did not measure it
        "load": {"cpu": cpu["mean"], "cpu_1s": cpu["max_1s"], "stall_ms": stall["late_ms_max"]},
        "refused": refused(folder),
        "bare": beside,
        "levels": levels(folder, run),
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
        "at_once": sorted({str(r["together"] or f"at most {r['parallel']}") for r in rows}),
        "refused": sum(r["refused"] for r in rows),
        "cpu": baseline._summary([r["load"]["cpu"] for r in rows]),
        "cpu_1s": max(r["load"]["cpu_1s"] for r in rows),
        "stall_ms": baseline._summary([r["load"]["stall_ms"] for r in rows]),
    }


# With fewer recordings the largest latency says too little about the block. Drawn from the 80 recordings with a block
# of 10 ms, 10 were 1 ms or more off in 38% of the draws, 20 in 12% and 40 in 1%.
ENOUGH_FOR_A_BLOCK = 40


def blocks(rows):
    """{listener: how long the blocks of the virtual device are with it, in ms}.

    New recordings measure it, and are refused unless it is rig.BLOCK_MS for everybody. For older ones it is inferred
    from the latency of the device after each recording.

    The device makes a block at once and gives it to the microphone before it sounds, so a delay in a recording is one
    block too short. The listener decides how long a block is, because microphone and loudspeaker share the device.
    If it is unknown for one listener, it is for all: with half a correction they cannot be compared.
    """
    if all(r.get("block_ms") for r in rows):
        return {name: max(r["block_ms"] for r in rows if rig.clients(r["variant"])[1] == name)
                for name in {rig.clients(r["variant"])[1] for r in rows}}  # fmt: skip
    seen = {}
    for r in rows:
        listener = rig.clients(r["variant"])[1]
        seen.setdefault(listener, []).append(r["device_ms"])
    if any(None in x or len(x) < ENOUGH_FOR_A_BLOCK for x in seen.values()):
        return dict.fromkeys(seen)
    return {name: math.ceil(max(x) * 2) / 2 for name, x in seen.items()}  # PulseAudio makes them of 0.5 ms or more


def refused(folder):
    """How often this recording was made again because of the machine. The limits are the same for everybody."""
    return sum(bool(json.loads(p.read_text())["invalid"]) for p in folder.parent.glob("try*/run.json"))


CODEC = {"mumble": "Opus alone, as Mumble sets it", "brmble": "Opus alone, as Brmble sets it"}


def codec_alone(folder, run, name, mumble, own):
    """What Opus alone makes of the microphone of this recording: no client and no rig. A row for _difference()."""
    client = mumble if name == CODEC["mumble"] else own
    row = baseline.analyse_run(folder, run, instead=rig.codec(client))
    return row | {"variant": name, "session": folder.parents[1].name, "trace": network(run)}


def report(found, workers=None):
    # A session that explains is judged apart: in it are no combinations.
    aside = {f.parents[1] for f, r in found if any(map(rig.explanation, rig.clients(r["variant"])))}
    extra = [(f, r) for f, r in found if f.parents[1] in aside]
    found = [(f, r) for f, r in found if f.parents[1] not in aside]
    variants = _variants([r for _, r in found])
    _require_one_rig([r for _, r in found + extra])
    if extra:
        _require_same_conditions([r for _, r in extra], [r for _, r in found], variants)
    kind = range_name(variants)
    rows = run_all(analyse_run, [(f, r, kind) for f, r in found], workers, "recordings")
    r = summary(rows, variants, kind)
    if any(r["networks"]):
        return r  # Opus alone says nothing about lost packets
    # The delay series has recordings with the same names, so the session belongs to it.
    judged = {(x["session"], x["run"]) for x in _judged(complete(rows, variants)[0])[0] if x["variant"] == variants[0]}
    mumble, own = rig.clients(variants[1])
    mine = [(f, x) for f, x in found if (f.parents[1].name, f.parent.name) in judged]
    jobs = [(f, x, n, mumble, own) for f, x in mine for n in CODEC.values()]
    changed = [(f, x) for f, x in extra if rig.explanation(rig.clients(x["variant"])[0])]
    jobs += [(f, x, CODEC["mumble"], mumble, own) for f, x in changed]
    codec = run_all(codec_alone, jobs, workers, "Opus alone")
    other = run_all(analyse_run, [(f, x, None) for f, x in extra], workers, "explanations")
    r["why"] = why(rows, codec, other, variants)
    if (x := r["why"]["explained"]) and (x["client_failed"] or x["without_output"]):
        r["status"] = "fail"
    return r


def _require_same_conditions(extra, found, variants):
    """The session that explains is about the Mumble and the network of the comparison, or it explains nothing."""
    want, got = set(explained(rig.clients(variants[0])[0])), {r["variant"] for r in extra}
    if got != want:
        raise rig.RigError(f"the session that explains needs {sorted(want)}, not {sorted(got)}")
    want, got = ({network(r) or "good" for r in runs} for runs in (found, extra))
    if got != want:
        raise rig.RigError(
            f"the session that explains has another network ({sorted(got)}) than the comparison ({sorted(want)})"
        )
    if got != {"good"}:
        raise rig.RigError("Opus alone says nothing about lost packets, so with this network nothing can be explained")


def _judged(rows):
    """(what the scores are about, the recordings that were made one at a time)."""
    alone = [r for r in rows if r["parallel"] == 1]
    return [r for r in rows if r["parallel"] > 1] or alone, alone


def why(rows, codec, other, variants):
    """Where the difference comes from between Brmble and Mumble as talkers, both heard by Mumble.

    Three steps from the one to the other, so they add up to it. `other` is the session that explains, if there is
    one: its difference is from Mumble as it is in the same session, and `left` is what still lies between it and Opus
    alone.
    """
    judged = _judged(complete(rows, variants)[0])[0]
    texts, sessions = {_text(r) for r in judged}, {r["session"] for r in other}
    beside = [r for r in codec if r["session"] in sessions]  # Opus alone with the speech of the session that explains
    codec = [r for r in codec if _text(r) in texts]
    everything = judged + codec
    same = len({(rig.bitrate(c), rig.frame_ms(c)) for c in rig.clients(variants[1])}) == 1
    steps = [
        ("What Mumble does to the voice, apart from Opus", variants[0], CODEC["mumble"]),
        ("The mode of Opus" if same else "The settings of Opus", CODEC["mumble"], CODEC["brmble"]),
        ("What Brmble does, apart from Opus", CODEC["brmble"], variants[2]),
        ("Together", variants[0], variants[2]),
    ]
    out = {"steps": {name: _difference(everything, a, b) for name, a, b in steps}, "scores": {}, "explained": None}
    for name in CODEC.values():
        clips = [c for r in codec if r["variant"] == name for c in r["clips"]]
        out["scores"][name] = {m: baseline._summary([c[m] for c in clips]) for m in ("visqol", "plcmos")}
    if other:
        first, changed = explained(rig.clients(variants[0])[0])
        pair, missing = complete(other, (first, changed))
        if not pair:
            raise rig.RigError("the session that explains has no text with both kinds of Mumble")
        out["explained"] = {
            "variant": changed,
            "runs": sum(r["variant"] == changed for r in pair),
            "incomplete": missing,
            # As in the comparison: a recording that went wrong counts, also if its text is left out.
            "client_failed": [{"run": r["run"], "why": r["client_error"]} for r in other if r["client_error"]],
            "without_output": [r["run"] for r in other if not r["delay_ms"]["speech"]],
            "difference": _difference(pair, first, changed),
            "left": _difference(pair + beside, changed, CODEC["mumble"]),
            # Silence has no gain. `n` says how many were heard.
            "gain_db": {v: baseline._summary([g for r in pair if r["variant"] == v and (g := r["gain_db"]) is not None])
                        for v in (first, changed)},
        }  # fmt: skip
    return out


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
    judged, alone = _judged(rows)
    beside = [r for r in rows if r["parallel"] > 1]
    hidden = blocks(every)
    whole = baseline.by_variant(judged)
    out = {}
    for v in variants:
        mine = [r for r in judged if r["variant"] == v]
        all_mine = [r for r in every if r["variant"] == v]
        out[v] = {
            **{k: x for k, x in whole[v].items() if k != "against_itself"},
            "recorded": len(all_mine),
            "mismatch_ways": {
                "followed": sum(r["counts"]["mismatch"] for r in mine),
                "not_followed": sum(len(r["mismatch_not_followed"]) for r in mine),
                "cut_or_slide": sum(len(r["cut_or_slide"]) for r in mine),
            },
            "hidden_ms": hidden[rig.clients(v)[1]],
            "without_output": [r["run"] for r in all_mine if not r["delay_ms"]["speech"]],
            "client_failed": [{"run": r["run"], "why": r["client_error"]} for r in all_mine if r["client_error"]],
            "alarms": _alarms(mine, v) if kind else None,
            "difference": _difference(judged, first, v) if v != first else {},
            "cut_off": _cut_off(judged, first, v) if v != first else None,
            "level": _level(judged, first, v, kind) if v != first else None,
            "load_alone": _load([r for r in all_mine if r["parallel"] == 1]),
            "load_beside": _load([r for r in all_mine if r["parallel"] > 1]),
            "delay_alone": _delay(alone, first, v),
            "delay_beside": _delay(beside, first, v),
            "level_change_db": baseline._summary(known := _levels(mine)),
            "level_unknown": len(mine) - len(known),
            "own_dropouts": sum("DROPOUTS" in x for r in all_mine for w in r["own_words"].values() for x in w.values()),
        }
    failed = any(
        x["without_output"]
        or x["client_failed"]
        or (x["cut_off"] and x["cut_off"]["too_many"])
        or (x["level"] and x["level"]["ok"] is False)
        for x in out.values()
    )
    # Not enough speakers, or nothing to hold the level of a text against. The demand is about all texts, so then
    # nobody knows, and that is no pass.
    against = [x["level"] for x in out.values() if x["level"]]
    unknown = any(x["ok"] is None for x in against)
    return {
        "status": "fail" if failed else "unknown" if unknown else "pass",
        "limits": kind,
        "block_measured": all(r.get("block_ms") for r in every),
        "not_final": limits()["not_final"],
        "run_validity": limits()["run_validity"],
        "brmble": next(r["brmble"] for r in rows if r["brmble"]),
        "networks": sorted({r["trace"] for r in rows}),
        "incomplete": missing,
        "variants": out,
        "runs": every,
    }


def _alarms(rows, variant):
    """How many runs were outside the range of each measure.

    The ranges are those of Mumble, and its volume control always makes speech louder. So they say nothing about the
    level when Brmble talks: _level() judges that.
    """
    own = {"level_change_db"} if rig.is_brmble(rig.clients(variant)[0]) else set()
    out = {}
    for r in rows:
        for measure, a in r["alarms"].items():
            if measure in own:
                continue
            side = "none" if a["value"] is None else "low" if a["low"] is not None and a["value"] < a["low"] else "high"
            x = out.setdefault(f"{measure} {side}", {"runs": 0, "of": len(rows), "worst": None, "limit": None})
            x["runs"] += 1
            if side != "none":
                x["limit"] = a[side]
                worse = min if side == "low" else max
                x["worst"] = a["value"] if x["worst"] is None else worse(x["worst"], a["value"])
    return dict(sorted(out.items()))


def _pairs(rows, first, variant):
    """[(run of this combination, run of the first one)] of every text."""
    by = {(r["variant"], *_text(r)): r for r in rows}
    if len(by) != len(rows):
        raise rig.RigError("two recordings of one text and combination in one session")
    return [(r, by[first, *key]) for (v, *key), r in by.items() if v == variant and (first, *key) in by]


def _cut_off(rows, first, variant):
    """Voice peaks cut off at full scale, against the first combination with the same speech.

    Brmble may not have more of them than Mumble. When Brmble talks, the sum over all texts decides, because without a
    volume control it should have none. When Mumble talks, its own volume control makes them, and not twice the same.
    Then it counts only if more texts have more of them than fewer, beyond what chance does in 1 of 20 series.
    """
    peaks = [(len(r["cut_off_peaks"]), len(b["cut_off_peaks"])) for r, b in _pairs(rows, first, variant)]
    here, there = sum(a for a, _ in peaks), sum(b for _, b in peaks)
    more, fewer = sum(a > b for a, b in peaks), sum(a < b for a, b in peaks)
    if rig.is_brmble(rig.clients(variant)[0]):
        too_many = here > there
    else:
        too_many = more > fewer and binomtest(more, more + fewer, alternative="greater").pvalue < 0.05
    return {
        "here": here,
        "first": there,
        "texts_more": more,
        "texts_fewer": fewer,
        "too_many": bool(too_many),
    }


def _levels(rows):
    """The level of every recording in which the speech was recognised. Another voice has a level too."""
    return [x for r in rows if r["delay_ms"]["speech"] and (x := r["level_change_db"]) is not None]


def _level(rows, first, variant, kind):
    """How much softer or louder Brmble is than what should come out, over all pieces of speech.

    When Mumble talks, that is what Mumble makes of the same speech for itself: its volume control works before the
    packets are sent. When Brmble talks, it is what Opus alone makes of the microphone. `ok` is None when nobody can
    say it: too few speakers for an interval, or speech with nothing to hold it against.
    """
    talker = rig.clients(variant)[0]
    own, ranges = rig.is_brmble(talker), limits()["ranges"]
    name = next((n for n, c in trials.OFFLINE.items() if c == rig.codec(talker)[:2]), None) if own else kind
    limit = ranges[name]["level_beside_db"] if name else None
    pieces, silent, alone, factors = [], [], [], {"speaker": [], "trace": [], "run": []}
    for i, (r, b) in enumerate(_pairs(rows, first, variant)):
        for k, (x, y) in enumerate(zip(r["levels"], b["levels"], strict=True)):
            should, text = x["alone_db"] if own else y["db"], f"{r['seed']}, piece {k + 1}"
            if None in (x["db"], should):
                (silent if x["db"] is None else alone).append(text)
                continue
            pieces.append({"text": text, "db": x["db"] - should})
            for f, value in (("speaker", r["seed"].split(".")[0]), ("trace", r["trace"]), ("run", i)):
                factors[f].append(value)
    all_of_them = baseline._interval([p["db"] for p in pieces], factors)
    ok = None if all_of_them is None else -LEVEL_DB <= all_of_them["low"] and all_of_them["high"] <= LEVEL_DB
    if ok and alone:
        ok = None  # Mumble gave no output there, so nobody knows what should come out
    worst = sorted(pieces, key=lambda p: -abs(p["db"]))
    return {
        "against": "Opus alone" if own else first,
        "difference": all_of_them,
        "ok": False if silent else ok,  # what cannot be measured is not fine
        "silent": silent,
        "nothing_beside_it": alone,
        "limit_of_a_piece": limit,
        "outside": [p for p in worst if limit is not None and abs(p["db"]) > limit],
        "worst": worst[:WORST],
    }


def _difference(rows, first, variant):
    """How much better than the first combination, per clip of the same speech. Above 0 is better."""
    pairs, out = _pairs(rows, first, variant), {}
    for metric in ("visqol", "plcmos"):
        if found := baseline._interval(*baseline._clip_pairs(pairs, metric)):
            out[metric] = found
    return out


STEP_MS = 10  # both clients of official Mumble work in steps of this length
ENOUGH_STARTS = 10  # with fewer, even delays that are all the same can look spread


def _uneven(phases):
    """Kuiper's statistic, for each row of phases from 0 to 1. On a circle it does not matter where 0 is."""
    x, n = np.sort(np.atleast_2d(phases), axis=1), np.shape(phases)[-1]
    return np.max(np.arange(1, n + 1) / n - x, axis=1) + np.max(x - np.arange(n) / n, axis=1)


@functools.cache
def _by_chance(n, draws=20000):
    """The same for `n` phases that are spread evenly, many times. The seed is fixed, so a report can be repeated."""
    return _uneven(np.random.default_rng(1).random((draws, n)))


def starts(delays):
    """Are the median delays of these recordings spread evenly over one step? {"sd", "chance"}, or None with too few.

    The delay of a call depends on how the steps of the two clients happen to lie. If that is by chance, the delays
    are spread evenly over one step, and `chance` is how often such delays look at least as uneven as these. A low one
    means that they lie together: the rig may start everybody in step, and then a median is one phase out of many. Or
    the program has no phases, and then it is a result. A delay that changes during a recording is not looked at here.
    """
    if len(delays) < ENOUGH_STARTS:
        return None
    seen = _uneven(np.mod(delays, STEP_MS) / STEP_MS)[0]
    more = int(np.sum(_by_chance(len(delays)) >= seen - 1e-9))
    return {"sd": statistics.stdev(delays), "chance": (more + 1) / (len(_by_chance(len(delays))) + 1)}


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
        "medians": baseline._summary([r["delay_ms"]["speech"]["median"] for r in mine])
        | {"median": statistics.median(r["delay_ms"]["speech"]["median"] for r in mine)},
        "each": (each := sorted(r["delay_ms"]["speech"]["median"] for r in mine)),
        "starts": starts(each),
        # None for older recordings, which only know how many were asked for.
        "beside_another": None if any(r["together"] is None for r in mine) else sum(r["together"] > 1 for r in mine),
        "p95_worst_run": max(r["delay_ms"]["speech"]["p95"] for r in mine),
        "difference": baseline._interval(d, factors) if variant != first else None,
    }
