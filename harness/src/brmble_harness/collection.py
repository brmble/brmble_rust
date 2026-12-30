"""`harness collection`: whether speech of another collection has something that would disturb a measure.

The ranges for a whole piece come from VCTK, with one microphone. Before a rehearsal uses SLR83, some of its speakers
that are in no other list are looked at (docs/research/03, section 8.4, H). It says nothing about any client.

The limits are in config/collection.json. They come from the calibration speakers of VCTK by a fixed rule, and were
written there before one file of SLR83 was measured. One was added after the first check had failed: how loud hum has to
be. This is the second check, with five other speakers, and there is no third.

Hum, holes, clipping and noise are looked at in every piece, and only published. Since the second check failed on one
clipped event, `harness sieve` leaves such files out before the draw, so that one bad file cannot spend a collection.
How a collection was stored shows in the median of all pieces only: speakers differ too much for a limit on one piece.
The same goes for the level of a recording of Mumble, which has a volume control of its own.
"""

import hashlib
import json
import time

import numpy as np
from scipy.signal import butter, resample_poly, sosfiltfilt

from . import closed, config, corpus, detect, material, proof, report, rig, selftest, trials
from .pool import run_all
from .signals import SR, active_level, db, frame_power, no_rumble, undb

PATH = config.PATH.with_name("collection.json")
SPLIT = closed.CHECK
OUTSIDE = 1  # so many of the 60 may be outside the frozen ranges, in each profile
WINDOW = SR // 50  # 20 ms
LOUD = QUIET = 0.1  # the share of the windows that counts as voice, and as pause
EDGES = (8000, 11000, 16000)  # of speech that was stored at 16, 22.05 or 32 kHz, or as a small mp3
HOLE_DB = 20.0
HOLES = (17000, 20000)  # not from 16 kHz: what a filter leaves at its edge would fill the hole
HUM_WINDOW = SR // 2
TONE = 20 * np.log10(HUM_WINDOW / 4) + 10 * np.log10(2)  # of a sine of 0 dBFS (rms) in a spectrum with a Hann window

# measure: how much more than the worst calibration piece a piece may have
MARGIN = {"hum_db": 3.0, "holes_percent": 2.0, "clips": 0}


def _below(x, hz):
    return sosfiltfilt(butter(12, hz, fs=SR, output="sos"), x)


def _was_16k(x):
    faint = 1e-4 * np.random.default_rng(16).normal(0, 1, len(x))  # -80 dBFS: something is always there
    return resample_poly(resample_poly(x, 1, 3), 3, 1)[: len(x)] + faint


# measure: the damage it is for. The limit for the median of all pieces lies halfway between good and damaged speech.
STORED = {
    "follows_db": _was_16k,
    "edge_8000_db": _was_16k,
    "edge_11000_db": lambda x: _below(x, 10800),
    "edge_16000_db": lambda x: _below(x, 15800),
}


def _spectra(x, size, hop):
    start = np.arange(0, len(x) - size + 1, hop)
    return np.abs(np.fft.rfft(x[start[:, None] + np.arange(size)] * np.hanning(size), axis=1)) ** 2


def equal(x):
    return x * undb(material.SPEECH_DBFS - active_level(x)[0])


def sound(x):
    """The measures of one piece of speech as it is stored. Only the volume is made equal."""
    stored, x = x, equal(x)
    level = frame_power(x, WINDOW, WINDOW)
    p, f = _spectra(x, WINDOW, WINDOW), np.fft.rfftfreq(WINDOW, 1 / SR)
    loud, quiet = level >= np.quantile(level, 1 - LOUD), level <= np.quantile(level, QUIET)

    def band(lo, hi):
        return db(p[:, (f >= lo) & (f < hi)].mean(1))

    high, top = band(8000, 20000), band(*HOLES)[loud]
    out = {"follows_db": float(np.median(high[loud]) - np.median(high[quiet]))}
    mean = p[loud].mean(0)
    for e in EDGES:
        below, above = (db(mean[(f >= lo) & (f < lo + 1000)].mean()) for lo in (e - 1000, e))
        out[f"edge_{e}_db"] = float(below - above)
    out["hum_lines"] = _hum(x)
    out["hum_db"] = max(above for _, above, _ in out["hum_lines"])
    # Not as in the self-test: there the pauses are digital silence, whatever the files have. Rumble does not count.
    out["noise_dbfs"] = float(np.percentile(db(frame_power(no_rumble(x), WINDOW, WINDOW)), 5))
    out["holes_percent"] = float(100 * np.mean(top < np.median(top) - HOLE_DB))
    out["clips"] = clips(stored)
    return out


def clips(x):
    """How often speech is clipped, as it is stored. It has three equal samples by chance, so this is the rule of the
    detector, with silence as the input.
    """
    silence = np.zeros(len(x))
    return len(detect.clipping(detect.Aligned(silence, x, [], [], [], [], near=silence)))


def _hum(x):
    """[(Hz, dB above what lies around it, dBFS)] of every line of the mains. The voice comes and goes, and hum stays:
    so for every frequency the tenth part of the windows that has the least of it.
    """
    f = np.fft.rfftfreq(HUM_WINDOW, 1 / SR)
    low = db(np.quantile(_spectra(x, HUM_WINDOW, SR // 10)[:, f < 500], 0.1, axis=0))
    f, lines = f[f < 500], sorted({n * mains for mains in (50, 60) for n in range(1, 9) if n * mains <= 400})
    out = []
    for at in lines:
        level, around = low[abs(f - at) <= 2].max(), np.median(low[(abs(f - at) > 4) & (abs(f - at) <= 20)])
        out.append((at, float(level - around), float(level - TONE)))
    return out


def _damaged(speaker, piece):
    """The four measures of STORED on a calibration piece, each with the damage that it is for."""
    groups = material.speaker_piece("calibration", speaker, piece)
    x = equal(np.concatenate([corpus.load_vctk(e) for group in groups for e in group]))
    return {k: sound(damage(x))[k] for k, damage in STORED.items()}


def _sound(split, speaker, piece):
    groups = material.speaker_piece(split, speaker, piece)
    x = np.concatenate([corpus.load_vctk(e) for group in groups for e in group])
    return {"piece": f"{speaker}/{piece}", **sound(x)}


def _outside(profile, name, case, same_speech_db):
    """The ranges that an untouched piece is held against in the self-test, all of them, and by the same way.

    In recordings the level by itself is for all pieces together, as there, also with a loss that is planted.
    """
    lim = config.limits()
    m = trials.clean(case, lim["detectors"])
    known = trials.has_output(m) and None not in (m["level_change_db"], same_speech_db)
    m["level_beside_db"] = m["level_change_db"] - same_speech_db if known else None
    out, kind = {"profile": profile, "piece": name}, lim["ranges"][profile]
    alarms = trials.run_alarms(m, kind)
    if kind["events_may_be_real"]:
        softer = trials.inject(case, trials.LOSS_EVERYWHERE, (name,), m["events"], lim["detectors"])[2]
        out |= {"level_db": m["level_change_db"], "softer_db": softer["level_change_db"]}
        if out["level_db"] is not None:
            alarms.pop("level_change_db", None)
    return out | {"outside": sorted(alarms)}


def _offline(speaker, piece, codec):
    case = trials.offline_case(SPLIT, speaker, piece, codec)
    return _outside(codec, f"{speaker}/{piece}", case, trials.level_once_more(case))


def _recorded(folder, run, part, other):
    """`other` is the recording with the same speech, as trials.same_speech() gives it."""
    beside = trials.recorded_level(*other) if other else None
    case = trials.rig_case(folder, run, part)
    return _outside(f"rig-{run['variant']}", trials.piece_name(run, part), case, beside)


def limits():
    return json.loads(PATH.read_text(encoding="utf-8"))["limits"]


def limits_sha256(lim):
    return hashlib.sha256(json.dumps(lim, sort_keys=True).encode()).hexdigest()


def limits_from(rows, damaged):
    """The limits by the rule. Without a damage that a measure can tell from good speech there is no limit."""
    out = {k: 0 if k == "clips" else round(float(max(r[k] for r in rows)) + m, 1) for k, m in MARGIN.items()}
    for k in STORED:
        good, bad = (float(np.median([r[k] for r in x])) for x in (rows, damaged))
        if (good > bad) != (k == "follows_db"):
            raise ValueError(f"{k} does not tell damaged speech from good speech: {good:.1f} and {bad:.1f} dB")
        out[k] = round((good + bad) / 2, 1)
    return out


def beyond(row, lim):
    """The measures of one piece that are not within the limits. A measure without a value is not.

    A line of the mains is hum when it stands out and is loud enough to matter, both of them.
    """

    def over(v, k):
        return v is None or not v <= lim[k]

    lines = row["hum_lines"] or [(None, None, None)]
    hum = any(over(above, "hum_db") and over(level, "hum_dbfs") for _, above, level in lines)
    return ["hum_db"] * hum + [k for k in (*MARGIN, "noise_dbfs") if k != "hum_db" and over(row[k], k)]


def levels(ranges):
    """{profile: what trials.level_of_all() says} for the recordings of Mumble."""
    out = {}
    for p, kind in config.limits()["ranges"].items():
        if kind["events_may_be_real"]:
            mine = [r for r in ranges if r["profile"] == p]
            untouched, softer = (trials.by_piece((r["piece"], r[k]) for r in mine) for k in ("level_db", "softer_db"))
            out[p] = trials.level_of_all(untouched, softer, kind)
            if out[p]["pieces"] != (planned := len(selftest.cases(SPLIT))):
                raise closed.ProofError(f"{p} has {out[p]['pieces']} pieces, and {planned} are planned")
    return out


def stored_otherwise(rows, lim):
    """The measures whose median says that this was once stored with less than 48 kHz, or as an mp3."""
    middle = {k: float(np.median([r[k] for r in rows])) for k in STORED}
    return [k for k, v in middle.items() if not (v >= lim[k] if k == "follows_db" else v <= lim[k])], middle


def calibration(workers=None):
    """What the new speakers are held against, from speech that is used up. (limits, rows)"""
    jobs = [("calibration", *who) for who in selftest.cases("calibration")]
    rows = run_all(_sound, jobs, workers, "sound of the calibration speakers")
    damaged = run_all(_damaged, selftest.cases("calibration"), workers, "the same with damage")
    return limits_from(rows, damaged), rows


def check(root, workers=None):
    """The second check, once. `root` has the recordings of every speaker with both variants of Mumble.

    Its start is in config/check-2.json before any sound is opened, and every verdict closes it, also a pass. After a
    stop without a verdict it only goes on with the same recordings and the same instrument.
    """
    with closed.locked(SPLIT):
        d = closed.declared(SPLIT)
        if known := next((a["result"] for a in d["attempts"] if a["result"]), None):
            raise closed.ProofError(
                f"this check was given already: {known}. There is one, and no other. "
                + ("" if known == "pass" else proof.DROPPED)
            )
        lim = limits()
        if not lim or set(lim) != {*MARGIN, *STORED, "noise_dbfs", "hum_dbfs"}:
            raise closed.ProofError(f"{PATH.name} has no limits yet. They come before the first measurement")
        if (now := limits_sha256(lim)) != (then := closed.next_list()["collection_limits_sha256"]):
            raise closed.ProofError(f"the limits in {PATH.name} are {now}, and the freeze declares {then}")
        closed.allow(SPLIT)
        found, _ = rig.listed(root, SPLIT)
        proof.require_planned(found, SPLIT)
        same = {"instrument": closed.instrument(), "limits_sha256": now}
        a = _attempt(d, same | {"recordings_sha256": proof.recordings_sha256(found)})
        try:
            found, _ = rig.session(root, SPLIT, workers)
            proof.check_recordings(found, SPLIT)
            r = report.rounded(_measured(found, lim, workers))
            if (closed.instrument(), proof.recordings_sha256(found)) != (a["instrument"], a["recordings_sha256"]):
                raise closed.ProofError("the harness or the recordings were changed during the check")
        except BaseException as e:
            closed.log(d, a, f"stopped without a verdict, {type(e).__name__}: {e}")
            raise
        a |= {k: r[k] for k in ("result", "outside", "beyond", "stored_otherwise", "medians", "level")}
        closed.log(d, a, "ended")  # before anybody sees it
        return r | {k: a[k] for k in ("commit", *same, "recordings_sha256")} | {"limits": lim}


def _attempt(d, what):
    """The attempt that was stopped without a verdict, or a new one. It is written at once."""
    if not d["attempts"]:
        a = {"attempt": 1, "result": None, "on": time.strftime("%Y-%m-%d"), "commit": proof.commit(), **what, "log": []}
        d["attempts"].append(a)
        closed.log(d, a, f"started with {a['commit']}")
        return a
    a = d["attempts"][-1]
    if other := [k for k in what if a[k] != what[k]]:
        raise closed.ProofError(
            f"a check was started and has no verdict yet. It only goes on as it began, and these are others now: "
            f"{', '.join(other)}. Put them back"
        )
    closed.log(d, a, f"continued with {proof.commit()}")
    return a


def _measured(recordings, lim, workers):
    who, same = selftest.cases(SPLIT), trials.same_speech(recordings)
    halves = [(f, r, part, same[f, part]) for f, r in recordings for part in range(trials.parts(r))]
    sounds = run_all(_sound, [(SPLIT, *w) for w in who], workers, "sound of the new speakers")
    ranges = run_all(_offline, [(*w, c) for c in trials.OFFLINE for w in who], workers, "ranges behind Opus")
    ranges += run_all(_recorded, halves, workers, "ranges in recordings")
    bad = {r["piece"]: b for r in sounds if (b := beyond(r, lim))}
    outside = {p: sum(bool(r["outside"]) for r in ranges if r["profile"] == p) for p in config.limits()["ranges"]}
    (stored, middle), level = stored_otherwise(sounds, lim), levels(ranges)
    heard = all(x["ok"] and x["softer_is_seen"] for x in level.values())
    good = not stored and max(outside.values()) <= OUTSIDE and heard  # `bad` is for the filter, and published here
    return {"result": "pass" if good else "fail", "beyond": bad, "outside": outside, "stored_otherwise": stored,
            "medians": middle, "level": level, "sound": sounds, "ranges": ranges}  # fmt: skip
