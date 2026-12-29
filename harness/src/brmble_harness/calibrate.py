"""Set the detector limits, and count false alarms. Two steps on two separate groups of speakers.

calibrate      A limit is the worst score that good audio reached, plus a margin that is fixed in this file. The
               limits for single moments come from the "calibration" speakers only. What a whole piece may look
               like comes from the "evaluation" speakers as well.
false_alarms   "false_alarms" speakers only, with the limits already fixed. It counts single moments, and those
               limits never saw these speakers.

Good by construction means: the test material through libopus without loss, with Mumble's encoder settings.
"""

import ast
import hashlib
import itertools
import json
import math
import time
from pathlib import Path

import numpy as np

from . import (
    analysis,
    closed,
    config,
    corpus,
    delay,
    detect,
    faults,
    material,
    opus,
    rig,
    signals,
    stats,
    swaps,
    trials,
)
from .pool import run_all
from .rig import RigError

# Whose pieces and recordings say what a good piece looks like. The "evaluation" speakers were used up by a rehearsal
# that failed, and came to this on 2026-12-28 (docs/research/03, section 8.4, G). They can never prove anything again.
WHOLE_PIECES = ("calibration", "evaluation")

# Fixed by the specification or chosen before any evaluation. Not derived from data.
FIXED = {
    # A change of delay must explain the audio better for about 0.1 s. A lost first syllable can look like one for
    # as long as it lasts.
    "jump_cost": 6.0,
    "jump_ms": 4.0,  # Mumble moves in steps of 10 ms
    "stall_ms": 15.0,
    "gap_db": 30.0,  # docs/research/03, section 2
    "gap_active_db": 30.0,
    "residual_floor_dbfs": -75.0,
    "stopband_floor_dbfs": -95.0,
}
# Frozen on 2026-12-27 and kept when the "evaluation" speakers came in, because the rule breaks down on their mixes.
# Default Mumble changes its delay by 10 ms within some clips there. Such a talker is there, but his peak is lower than
# that of a talker who is not, so nothing lies between them: talker_step_db finds him instead. The same step would
# double the allowed difference between talkers, for every profile.
# The limit of the second detector for swapped packets comes from `second_limit` below, with other speech than the rest.
KEPT = {"talker_peak_db": 8.1, "talker_spread_ms": 10.1, swaps.LIMIT: 4.9}

MARGIN = {
    "residual_db": 5.0,
    "stopband_db": 5.0,
    "onset_lost_ms": 10.0,
    "delay_offline_ms": 2.0,
    # Tuned Mumble settles in one of two states 10 ms apart (docs/research/03, section 3.3). The limit is the
    # lower state plus that step plus half a step, so both states are normal and 20 ms more is not.
    "delay_rig_ms": 15.0,
    "drift_ppm": 20.0,
    "stopband_level_db": 6.0,
    "treble_db": 2.0,
    "clips_per_minute": 2.0,
    "level_db": 1.0,
    # Document 03, section 8.4, question B: people hear level and treble best, so recordings get less room there.
    # Not for "too loud", because that would call good recordings bad.
    "level_low_rig_db": 0.5,
    "treble_rig_db": 0.5,
    # Beside the same speech. In recordings that is the other variant of Mumble (document 03, section 8.4, G).
    "level_beside_db": 0.5,
    "noise_db": 6.0,
}
# The waveform match has rare low outliers on good audio, so it gets a budget instead of a margin: this many mismatches
# per hour, both bands together, in the setting of Opus that has the most.
MISMATCH_PER_HOUR = 1.0
MATCH_PIECES = 150  # per setting, of 60 s. They repeat the calibration sentences, each time between other ones
MATCH_LIMITS = np.arange(96) / 100
NOISE_IRRELEVANT_DBFS = -80.0  # a floor below this is never an alarm


def scores(ref, deg):
    """The most suspicious score of every detector on one piece of audio, outside the chirps."""
    a = detect.prepare(ref, deg, FIXED["jump_cost"])
    skip = np.zeros(len(deg) // detect.MS + 1, bool)
    for s, e in a.ignore:
        skip[max(0, int(s * 1000)) : int(e * 1000) + 1] = True

    def worst(x, pick):
        return float(pick(x[~skip[: len(x)]]))

    deficit, active = detect.gap_scores(a, FIXED["gap_active_db"])
    clicks = detect.click_scores(a)
    match = detect.match_scores(a)
    lv = detect.levels(a)
    return {
        "gap_db": worst(np.where(active, deficit, -200), np.max),
        **{f"{k}_db": worst(v[0], np.max) for k, v in clicks.items()},
        **{f"match_{k}": worst(v, np.min) for k, v in match.items()},
        "onset_lost_ms": max([o["lost_ms"] for o in detect.onsets(a)], default=0),
        "jumps": len(a.jumps),
        "chirp_error_ms": max(_chirp_errors(a), default=0.0),
        "seconds": a.seconds,
        **run_values(a, lv),
    }


def _chirp_errors(a):
    """How far each chirp is from the delay of the speech around it."""
    for t, d in a.chirps:
        near = [x for s, x, c in a.sliding if abs(s - t) < 3 and c > 0.5]
        if d is not None and near:
            yield abs(d - float(np.median(near)))


def run_values(a, lv):
    ppm, _ = delay.drift_ppm(a.ref16, a.deg16, a.segs)
    heard = analysis.speech_delay(a)
    return {
        "delay_ms": heard["median"] if heard else None,
        "drift_ppm": ppm,
        "stopband_level_db": lv["stopband_beside_peaks_db"],
        "treble_db": lv["treble_change_db"],
        "level_db": lv["level_change_db"],
        "noise_dbfs": lv["noise_floor_dbfs"],
        "clips_per_minute": len(detect.clipping(a)) / (a.seconds / 60),
        "cut_off_per_minute": len(lv["cut_off_peaks"]) / (a.seconds / 60),
    }


def _offline(seed, codec, seconds):
    rate, frame = trials.OFFLINE[codec]
    m = material.build("calibration", seconds, seed)
    return scores(m.audio, opus.roundtrip(m.audio, rate, frame))


def _piece(split, speaker, piece, codec):
    case = trials.offline_case(split, speaker, piece, codec)
    return scores(case.ref, case.deg)


def speaker_pieces(split):
    """[(speaker, piece)]: every piece that the speakers of a split have, as long as those of the self-test."""
    out = []
    for s in corpus.speakers(split):
        for n in itertools.count():
            try:
                material.speaker_piece(split, s, n)
            except corpus.CorpusError:
                break
            out.append((s, n))
    return out


def _whole_pieces():
    """[(split, speaker, piece, codec)]: every piece behind every codec, for the ranges."""
    return [
        (split, s, n, codec) for codec in trials.OFFLINE for split in WHOLE_PIECES for s, n in speaker_pieces(split)
    ]


def _recording(folder, run, part):
    case = trials.rig_case(folder, run, part)
    return scores(case.ref, case.deg)


def _talkers(number, codec):
    who = corpus.speakers("calibration")
    # Another piece on every round, so no mix is made twice.
    mixed = [
        trials.offline_case("calibration", who[(number + i) % len(who)], number // len(who), codec) for i in range(4)
    ]
    return _mix(trials.talker_pairs(mixed), ("calibration", codec, number))


def _mix(pairs, key):
    """The trial of one mix, and what every talker looks like when it is him who is not there."""
    refs, deg = faults.mix(pairs)
    gone = [detect.talkers([r], deg - own[: len(deg)])[0] for r, (_, own) in zip(refs, pairs, strict=True)]
    return trials.talker_trial(pairs, key, None) | {"without": gone}


def _between(present, absent):
    return round((min(present) + max(absent)) / 2, 1)


def _rig_talkers(found, key):
    cases = [trials.rig_case(f, r) for f, r in found]
    return _mix(trials.talker_pairs(cases), key)


def talker_groups(recordings):
    """[(recordings to mix, key)]: three or four of one variant, each with other speech."""
    out = []
    for v in sorted({r["variant"] for _, r in recordings}):
        # Runs of one seed carry the same speech, so a mix takes one run per seed.
        by_source = {r["seed"]: (f, r) for f, r in recordings if r["variant"] == v}
        # "speaker.number" in the order of the number, so neighbours are different speakers.
        mine = [by_source[s] for s in sorted(by_source, key=lambda s: str(s).split(".")[::-1])]
        n = min(4, len(mine))
        if n >= 3:
            out += [([mine[(i + k) % len(mine)] for k in range(n)], (v, i)) for i in range(len(mine))]
    return out


def _stretches(a, band, score, limit):
    """How many mismatches detect.mismatches() finds in one band with this limit."""
    wrong = detect.runs(detect.wrong_waveform(a, {band: score}, {band: limit}))
    starts = [(s + detect.MATCH_MS / 2) / 1000 for s, _ in detect._merge(wrong, detect.MATCH_MS)]
    return sum(not detect._ignored(a, t) for t in starts)


def _mismatches(seed, codec, seconds):
    """How many mismatches good audio has at each of MATCH_LIMITS, for each band apart.

    As when judging: small changes of the delay are followed, and what our chirp disturbs is left out. The steps that
    the detector finds as well do not depend on these limits, so they are not in the budget.
    """
    rate, frame = trials.OFFLINE[codec]
    m = material.build("calibration", seconds, seed)
    a = detect.prepare(m.audio, opus.roundtrip(m.audio, rate, frame), FIXED["jump_cost"])
    a.other_mode = detect.other_mode(a, rate, frame)
    a.alone = detect.opus_alone(a, rate, frame, places=detect.KNOWN_PLACE)
    bands = {k: [_stretches(a, k, v, x) for x in MATCH_LIMITS] for k, v in detect.match_scores(a).items()}
    return {"codec": codec, "hours": a.seconds / 3600, "bands": bands}


def match_limits(rows):
    """{"match_<band>": the highest limit that keeps good audio within the budget in every setting}.

    Every band gets the same share of the budget, so together they stay within it.
    """
    out = {}
    for band in rows[0]["bands"]:
        too_many = np.zeros(len(MATCH_LIMITS), bool)
        for codec in {r["codec"] for r in rows}:
            mine = [r for r in rows if r["codec"] == codec]
            per_hour = np.sum([r["bands"][band] for r in mine], axis=0) / sum(r["hours"] for r in mine)
            too_many |= per_hour > MISMATCH_PER_HOUR / len(rows[0]["bands"])
        # The first limit with too many ends it: above that, stretches grow together and are fewer again.
        within = int(np.argmax(too_many)) if too_many.any() else len(MATCH_LIMITS)
        if within == 0:
            raise RigError(f"no limit for the {band} band keeps good audio within the budget")
        out[f"match_{band}"] = float(MATCH_LIMITS[within - 1])
    return out


def ranges(rows, delay_margin, events_may_be_real, click_db=math.inf):
    """What runs of one sort may look like: the range calibration showed, widened by the fixed margins.

    A click is loud in the band above 20.4 kHz too, and the detector for clicks finds it. So a piece with one, above
    `click_db`, does not say what that band looks like. Otherwise one click would hide a bad resampler everywhere.
    """
    without_a_click = [r for r in rows if r["stopband_db"] <= click_db] or rows
    v = {k: [r[k] for r in rows if r[k] is not None] for k in rows[0]}
    softer = MARGIN["level_low_rig_db" if events_may_be_real else "level_db"]
    duller = MARGIN["treble_rig_db" if events_may_be_real else "treble_db"]
    return {
        "runs": len(rows),
        "events_may_be_real": events_may_be_real,
        "delay_max_ms": round((min if events_may_be_real else max)(v["delay_ms"]) + delay_margin, 1),
        "drift_ppm": round(max(map(abs, v["drift_ppm"])) + MARGIN["drift_ppm"], 1),
        "stopband_max_db": round(max(r["stopband_level_db"] for r in without_a_click) + MARGIN["stopband_level_db"], 1),
        "treble_min_db": round(min(v["treble_db"]) - duller, 1),
        "clips_per_minute": round(max(v["clips_per_minute"]) + MARGIN["clips_per_minute"], 1),
        "cut_off_per_minute": round(max(v["cut_off_per_minute"]) + MARGIN["clips_per_minute"], 1),
        "level_min_db": round(min(v["level_db"]) - softer, 1),
        "level_max_db": round(max(v["level_db"]) + MARGIN["level_db"], 1),
        "noise_max_dbfs": round(max(max(v["noise_dbfs"]) + MARGIN["noise_db"], NOISE_IRRELEVANT_DBFS), 1),
    }


def _once_more(split, speaker, piece, codec):
    case = trials.offline_case(split, speaker, piece, codec)
    return trials.speech_level(case.ref, case.deg) - trials.level_once_more(case)


def level_beside(found, workers=None):
    """{profile: how far the level of a good piece may be from that of the same speech}: the largest difference between
    two good ones, and the margin. All recordings of one text count, each of tuned Mumble with each of default Mumble.
    """
    keys = _whole_pieces()
    far = {codec: [] for codec in trials.OFFLINE}
    for (*_, codec), d in zip(keys, run_all(_once_more, keys, workers, "levels behind the codec"), strict=True):
        far[codec].append(d)
    pieces = [(f, r, k) for f, r in found for k in range(trials.parts(r))]
    by = {}
    for (_, r, k), db in zip(pieces, run_all(trials.recorded_level, pieces, workers, "levels"), strict=True):
        text = tuple(name for c in trials.part_clips(r, k) for name in c["files"])
        by.setdefault(text, {}).setdefault(r["variant"], []).append(db)
    tuned, default = trials.VARIANTS
    both = [a - b for x in by.values() for a in x.get(tuned, ()) for b in x.get(default, ())]
    far |= {f"rig-{v}": both for v in trials.VARIANTS}
    return {name: round(max(map(abs, d)) + MARGIN["level_beside_db"], 1) for name, d in far.items()}


# The rule for the limit of the second detector, agreed on 2026-12-29 (docs/research/03, section 8.4, H): the lowest
# one with which it adds no event to those of the first, on untouched pieces of all speakers that are used up, and 1 dB
# on top.
SECOND_SPLITS = ("calibration", "evaluation", "rehearsal")
SECOND_PLACES_MS = (0, 2.5, 5, 7.5)  # where the packets begin
SECOND_LIMITS = np.arange(200) / 10
SECOND_MARGIN_DB = 1.0


def second_pieces():
    from .selftest import cases

    return [(s, *c) for s in SECOND_SPLITS for c in (speaker_pieces(s) if s == "calibration" else cases(s))]


def _added(split, speaker, piece):
    """How many events the second detector adds to one untouched piece, at each of SECOND_LIMITS."""
    rate, frame, mode = swaps.USED_FOR
    case = trials.offline_case(split, speaker, piece, next(c for c, v in trials.OFFLINE.items() if v == (rate, frame)))
    lim, out = config.limits()["detectors"], np.zeros(len(SECOND_LIMITS), int)
    for ms in SECOND_PLACES_MS:
        k = round(ms * detect.MS)
        y = np.concatenate([np.zeros(k), opus.roundtrip(case.ref[k:], rate, frame, mode)])
        a, m = analysis.analyse(case.ref, y, lim, case.codec, case.places)
        known = [e for e in m["events"] if e["kind"] == "mismatch"]
        over = swaps.excess(a, case.codec)
        out += [len(swaps.events(over, x, known)) for x in SECOND_LIMITS]
    return out


def second_limit(workers=None):
    """(the limit by that rule, how many events are added at each of SECOND_LIMITS, pieces)"""
    pieces = second_pieces()
    for split in SECOND_SPLITS:
        closed.allow(split)
    added = np.sum(run_all(_added, pieces, workers, "limit of the second detector"), axis=0)
    return round(float(SECOND_LIMITS[int(np.argmax(added == 0))]) + SECOND_MARGIN_DB, 1), added.tolist(), len(pieces)


def calibrate(found, workers=None, hours=3.0):
    """Everything config/limits.json holds about detectors. `found` are calibration recordings."""
    if strange := sorted({r["variant"] for _, r in found} - set(rig.variants())):
        raise RigError(f"{', '.join(strange)} is no reference, so it sets no limit")
    mixes = talker_groups(found)
    if lacking := [v for v in trials.VARIANTS if not any(key[0] == v for _, key in mixes)]:
        raise RigError(f"no mix of talkers can be made from the recordings of {', '.join(lacking)}")
    per = 60
    count = math.ceil(hours * 3600 / per / len(trials.OFFLINE))
    keys = [(seed, codec, per) for codec in trials.OFFLINE for seed in range(count)]
    rows = run_all(_offline, keys, workers, "offline calibration")
    keys = [(seed, codec, per) for codec in trials.OFFLINE for seed in range(MATCH_PIECES)]
    good = run_all(_mismatches, keys, workers, "limits for mismatches")
    # Ranges come from pieces like those of the self-test: a short piece of one voice varies more.
    keys = _whole_pieces()
    short = run_all(_piece, keys, workers, "pieces of one speaker")
    talk = run_all(_talkers, [(n, c) for n in range(30) for c in trials.OFFLINE], workers, "talkers")
    variants = sorted({r["variant"] for _, r in found})
    pieces = [(f, r, k) for f, r in found for k in range(trials.parts(r))]
    recorded = list(zip(pieces, run_all(_recording, pieces, workers, "recordings"), strict=True))
    if silent := sorted({f.parent.name for (f, _, _), r in recorded if r["delay_ms"] is None}):
        raise RigError(f"no limits can come from recordings without output: {', '.join(silent)}")
    talk_rig = run_all(_rig_talkers, mixes, workers, "talkers in recordings")

    heard = sum(r["seconds"] for r in rows) / 3600
    worst = {
        k: max(r[k] for r in rows)
        for k in ("gap_db", "residual_db", "stopband_db", "onset_lost_ms", "jumps", "chirp_error_ms")
    }
    worst |= {k: min(r[k] for r in rows) for k in ("match_low", "match_mid")}
    present, absent = (
        {k: [t[k] for x in talk + talk_rig for t in who(x)] for k in ("peak_ratio_db", "step_ratio_db")}
        for who in (lambda x: x["good"], lambda x: x["without"])
    )
    spread = [trials._spread(x["good"]) for x in talk + talk_rig]
    detectors = (
        FIXED
        | {
            "residual_db": math.ceil(worst["residual_db"] + MARGIN["residual_db"]),
            "stopband_db": math.ceil(worst["stopband_db"] + MARGIN["stopband_db"]),
            **match_limits(good),
            "onset_lost_ms": worst["onset_lost_ms"] + MARGIN["onset_lost_ms"],
            "talker_step_db": _between(present["step_ratio_db"], absent["step_ratio_db"]),
        }
        | KEPT
    )
    kinds = {c: ranges([r for r, k in zip(short, keys, strict=True) if k[-1] == c], MARGIN["delay_offline_ms"], False)
             for c in trials.OFFLINE}  # fmt: skip
    for v in variants:
        mine = [x for (_, r, _), x in recorded if r["variant"] == v]
        kinds[f"rig-{v}"] = ranges(mine, MARGIN["delay_rig_ms"], True, detectors["stopband_db"])
    for name, limit in level_beside(found, workers).items():
        kinds[name]["level_beside_db"] = limit
    return {
        "detectors": detectors,
        "ranges": kinds,
        "calibration": {
            "date": time.strftime("%Y-%m-%d"),
            "speakers": f"corpus/vctk-subset.json: {' and '.join(WHOLE_PIECES)} for whole pieces and talkers in "
            "recordings, calibration for everything else",
            "offline_hours": round(heard, 2),
            "mismatch_hours": {c: round(sum(r["hours"] for r in good if r["codec"] == c), 2) for c in trials.OFFLINE},
            "worst_scores": {k: round(float(v), 2) for k, v in worst.items()},
            **{
                limit: {"lowest_present": min(present[k]), "highest_absent": max(absent[k])}
                for limit, k in (("talker_peak_db", "peak_ratio_db"), ("talker_step_db", "step_ratio_db"))
            },
            "talker_spread_ms_max": max(spread),
            "recordings": {v: sum(r["variant"] == v for _, r in found) for v in variants},
        },
    }


# --- false alarms --------------------------------------------------------------------------------------

KINDS = ("gap", "discontinuity", "delay_jump", "mismatch", "delay_stays", "onset_lost", "clip")


def good_audio(number, codec, lim):
    """Every event found here is false. Counted per speaker, for the spread.

    Only counts leave this function, and no event with its place or its sound: four of these speakers are in no other
    list, and are kept for a rehearsal (docs/research/03, section 8.4, G).
    """
    rate, frame = trials.OFFLINE[codec]
    m = material.assemble(material.pieces("false_alarms")[number])
    second = swaps.used((rate, frame), live=False)
    out = opus.roundtrip(m.audio, rate, frame)
    _, got = analysis.analyse(m.audio, out, lim, (rate, frame), detect.KNOWN_PLACE, second)
    events = got["events"] + got["clip_all"]
    share = got["seconds_judged"] / sum(c.end - c.start for c in m.clips)
    speakers = {}
    for c in m.clips:
        who = speakers.setdefault(c.speaker, {"hours": 0.0, "counts": dict.fromkeys(KINDS, 0)})
        who["hours"] += (c.end - c.start) * share / 3600
    for e in events:
        near = min(m.clips, key=lambda c: max(c.start - e["at_s"], e["at_s"] - c.end))
        speakers[near.speaker]["counts"][e["kind"]] += 1
    unsure = {k: len(got[k]) for k in ("mismatch_not_followed", "cut_or_slide")}
    unsure |= {k: got[k] for k in ("mismatch_second_only",) if k in got}
    return {"codec": codec, "speakers": speakers, **unsure}


def detectors_sha256(detectors):
    """What a count of false alarms belongs to: the settings of the detectors and their code, comments aside.

    The settings about several talkers are not used in that count.
    """
    used = {k: v for k, v in detectors.items() if not k.startswith("talker_")}
    code = [Path(m.__file__).read_text(encoding="utf-8") for m in (analysis, delay, detect, opus, signals, swaps)]
    what = [json.dumps(used, sort_keys=True), *(ast.dump(ast.parse(c)) for c in code)]
    return hashlib.sha256("\n".join(what).encode()).hexdigest()


def false_alarms(lim, workers=None, pieces=None):
    """The rates per codec, and the settings they belong to.

    All speech of the "false_alarms" split goes once through each codec, and no sentence comes twice. The codecs carry
    the same speech, so their counts are never added up.
    """
    before = detectors_sha256(lim)
    count = len(material.pieces("false_alarms")[:pieces])
    rows = run_all(good_audio, [(n, c, lim) for n in range(count) for c in trials.OFFLINE], workers, "false alarms")
    codecs = {c: rates([r for r in rows if r["codec"] == c]) for c in trials.OFFLINE}
    if detectors_sha256(lim) != before:
        raise RigError("the detectors were changed while they were counted, so nobody knows whose count this is")
    return {"detectors_sha256": before, "codecs": codecs}


def rates(rows):
    names = sorted({s for r in rows for s in r["speakers"]})
    mine = {n: [r["speakers"][n] for r in rows if n in r["speakers"]] for n in names}
    hours = [sum(x["hours"] for x in mine[n]) for n in names]
    out = {"hours": round(sum(hours), 2), "speakers": len(names), "kinds": {}}
    for k in KINDS:
        counts = [sum(x["counts"][k] for x in mine[n]) for n in names]
        upper, dispersion = stats.grouped_rate_upper(counts, hours)
        out["kinds"][k] = {
            "count": sum(counts),
            "per_hour": round(sum(counts) / sum(hours), 3),
            "speakers_with_one": sum(c > 0 for c in counts),
            "dispersion": round(dispersion, 2),
            "upper_95_per_hour": round(upper, 3),
            "allowed_in_one_hour": stats.allowance(0, 1, upper),
        }
    # For comparison only: no gate looks at these. The last one is a part of the mismatches above.
    for k in ("mismatch_not_followed", "cut_or_slide", "mismatch_second_only"):
        if k not in rows[0]:
            continue
        count = sum(r[k] for r in rows)
        out[k] = {"count": count, "per_hour": round(count / sum(hours), 3)}
    return out
