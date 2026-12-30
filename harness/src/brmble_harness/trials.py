"""One fault, one recording, one verdict. The rules below say in advance which measure must find a fault.

A fault that has a time only counts as found when the event is at that time. A fault without a time must
move a run measure outside the range that calibration recordings of the same kind showed.
"""

import math
import zlib

import numpy as np
import soundfile as sf

from . import analysis, closed, detect, faults, material, opus, rig
from .signals import SR

# Faults that must stay unnoticed. If one is found, the injector or a detector is wrong.
CONTROLS = {"none", "stall_delay_recovers", "plc_procedure_only", "talker_control"}
# Reported only. Whether correct concealment is audible depends on the speech, so there is no right answer.
# One swap in voiced speech can leave the wave as it was, when the pitch period fits into the packet.
# The two weakest clippings of one word lie around the limit of what the detector can see. They show where it is.
# The smaller losses of level show from where each of the two measures for it finds one.
INFORMATION = {
    "plc_correct", "swapped_packets_once", "clipping_word_1db", "clipping_word_half_db",
    "quiet_4db", "quiet_3db", "quiet_2db", "loud_2db", "loud_1db",
}  # fmt: skip
# These are judged beside the same speech as well, see `level_beside_db` in run_alarms().
LEVEL_FAULTS = ("quiet_6db", "quiet_4db", "quiet_3db", "quiet_2db", "loud_2db", "loud_1db")
NEED_THE_SAME_SPEECH = {"none", *LEVEL_FAULTS}
TALKER_FAULTS = ("talker_missing", "packets_buffered_by_count")
TALKERS = (*TALKER_FAULTS, "talker_control")
VARIANTS = ("tuned", "default")  # of official Mumble, in the rig
OFFLINE = {"codec-40k-10ms": (40000, 10), "codec-72k-10ms": (72000, 10), "codec-40k-20ms": (40000, 20)}


def rng_for(*key):
    """A generator that depends only on what is tested, so every trial can be repeated on its own."""
    return np.random.default_rng(zlib.crc32("/".join(map(str, key)).encode()))


# --- cases ---------------------------------------------------------------------------------------------


def offline_case(split, speaker, piece, codec):
    rate, frame = OFFLINE[codec]
    m = material.assemble(material.speaker_piece(split, speaker, piece))
    deg = opus.roundtrip(m.audio, rate, frame)
    lag = opus.lookahead(rate) / SR
    clips = [(c.start + lag, c.end + lag) for c in m.clips]
    return faults.Case(m.audio, deg, clips, None, rate, frame)


def parts(run):
    """How many separate pieces of about 14 s a recording holds, each with two clips and three chirps."""
    return len(run["material"]["clips"]) // material.CLIPS_PER_PIECE


def part_clips(run, part):
    n = material.CLIPS_PER_PIECE
    return run["material"]["clips"][n * part : n * (part + 1)]


def rig_case(folder, run, part=None):
    """A recording as a case for fault injection: all of it, or one of its parts."""
    closed.may_be_heard(name for c in run["material"]["clips"] for name in c["files"])
    rec, sr = sf.read(folder / "rec.wav")
    if sr != SR:
        raise ValueError("rig recordings are 48 kHz")
    ref, deg = analysis.split(rec)
    a = detect.prepare(ref, deg)
    offset = analysis.input_offset(ref, run["material"])
    clips = []
    for c in run["material"]["clips"]:
        shift = offset + detect._delay_at(a.segs, c["start"] + offset + 1) / 1000
        clips.append((c["start"] + shift, c["end"] + shift))
    rate, frame, mode = rig.codec(rig.clients(run["variant"])[0])
    if part is not None:
        i, n = material.CLIPS_PER_PIECE * part, material.CLIPS_PER_PIECE
        mine = part_clips(run, part)
        first = max(0.0, mine[0]["start"] + offset - 0.7)  # from just before the chirp in front
        last = mine[-1]["end"] + offset + 0.9  # to after the closing chirp, with its delay
        cut = slice(int(first * SR), int(last * SR))
        ref, deg = ref[cut], deg[cut]
        clips = [(s - first, e - first) for s, e in clips[i : i + n]]
    return faults.Case(ref, deg, clips, None, rate, frame, live=True, mode=mode)


def speech_level(ref, deg):
    """How much louder the speech comes out than it went in, in dB. None if this speech does not come out.

    Another voice that is just as loud is not this speech.
    """
    a = detect.prepare(ref, deg)
    return detect.levels(a)["level_change_db"] if analysis.speech_delay(a) else None


def level_once_more(case):
    """The level of the same speech through Opus again, with the packets half a packet later.

    A call cuts the speech into packets anywhere, so this is how far two sound calls can be apart.
    """
    n = case.frame_ms * SR // 2000
    again = opus.roundtrip(np.concatenate([np.zeros(n), case.ref]), case.bitrate, case.frame_ms, case.mode)
    return speech_level(case.ref, again[n:])


def recorded_level(folder, run, part):
    case = rig_case(folder, run, part)
    return speech_level(case.ref, case.deg)


def same_speech(recordings):
    """{(folder, part): (folder, run, part)}: for every piece, the first one with the same speech and the other variant.

    The first in the order of the session, so no result plays a part in the choice. None if there is none. Then the
    level beside it is not measured, and that is an alarm.
    """
    pieces = [
        (folder, run, k, tuple(name for c in part_clips(run, k) for name in c["files"]))
        for folder, run in recordings
        for k in range(parts(run))
    ]
    first = {}
    for folder, run, k, text in pieces:
        first.setdefault((run["variant"], text), (folder, run, k))
    out = {}
    for folder, run, k, text in pieces:
        out[folder, k] = next((first[v, text] for v in VARIANTS if v != run["variant"] and (v, text) in first), None)
    return out


# --- verdicts ------------------------------------------------------------------------------------------


def _near(m, kinds, at, before, after):
    return [e for e in m["events"] if e["kind"] in kinds and at - before <= e["at_s"] <= at + after]


def run_alarms(m, kind):
    """Run measures outside the range that calibration showed. A measure without a value is an alarm too."""
    minutes = max(1e-6, m["seconds_judged"] / 60)
    delay, ppm, noise = m["delay_ms"]["speech"], m["drift_ppm"], m["noise_floor_dbfs"]
    # A few cut-off peaks explain some energy above 20.4 kHz. With more of them than Mumble makes, nothing is explained.
    peaks = len(m["cut_off_peaks"]) / minutes
    few = peaks <= kind["cut_off_per_minute"]
    values = {
        "delay_ms": (delay["median"] if delay else None, None, kind["delay_max_ms"]),
        "drift_ppm": (ppm, -kind["drift_ppm"], kind["drift_ppm"]),
        "stopband_db": (
            m["stopband_beside_peaks_db"] if few else m["bands"]["20400-24000"]["output_db"],
            None,
            kind["stopband_max_db"],
        ),
        "treble_change_db": (m["treble_change_db"], kind["treble_min_db"], None),
        "clip_runs_per_minute": (m["clip_runs"] and m["clip_runs"] / minutes, None, kind["clips_per_minute"]),
        "cut_off_per_minute": (peaks, None, kind["cut_off_per_minute"]),
        "level_change_db": (m["level_change_db"], kind["level_min_db"], kind["level_max_db"]),
        "noise_floor_dbfs": (noise, None, kind["noise_max_dbfs"]),
    }
    if "level_beside_db" in m:  # only where the same speech is there without the fault, or with another client
        values["level_beside_db"] = (m["level_beside_db"], -kind["level_beside_db"], kind["level_beside_db"])
    out = {}
    for name, (v, low, high) in values.items():
        if v is None or (low is not None and v < low) or (high is not None and v > high):
            out[name] = {"value": v, "low": low, "high": high}
    return out


REAL = ("clip_runs_per_minute", "cut_off_per_minute")  # Mumble itself drives a voice to full scale

# Which run measure must notice a fault that has no time, and on which side of its range.
RUN_FAULTS = {
    "delay_20ms": ("delay_ms", "high"),
    "drift_plus_200ppm": ("drift_ppm", "high"),
    "drift_minus_200ppm": ("drift_ppm", "low"),
    "bad_resampler": ("stopband_db", "high"),
    "treble_lost": ("treble_change_db", "low"),
    "clipping": ("clip_runs_per_minute", "high"),
    "noise_minus_50dbfs": ("noise_floor_dbfs", "high"),
}
LEVEL_WAYS = {"by itself": "level_change_db", "beside the same speech": "level_beside_db"}
LOSS_EVERYWHERE = "quiet_4db"  # planted in every piece of both variants, it proves the median of level_of_all()
CLICK_S = 0.005  # a click this near to a skip belongs to it. The next packet is 10 ms away


def piece_name(run, part):
    """A piece of a recording by what was planned: two sessions may have folders with the same name."""
    return f"{run['variant']} {run['seed']} r{run['repeat']}/{part}"


def by_piece(rows):
    """{piece: dB} of [(piece, dB)]. A name that is there twice would hide a piece from the median."""
    rows = list(rows)
    if len(out := dict(rows)) != len(rows):
        raise rig.RigError(f"{len(rows)} pieces have only {len(out)} names, so nobody knows what their median says")
    return out


def level_of_all(untouched, softer, kind):
    """The level of all pieces of one profile together: their median has to be within the range of a piece.

    Mumble has a volume control of its own, so one piece outside the range says nothing (docs/research/03, section 8.4,
    H). But a loss that is the same in both recordings of a speech cannot be seen beside the same speech, and this sees
    it, unless it is in fewer than half of the pieces. `untouched` and `softer` are {piece: dB}, the second with
    LOSS_EVERYWHERE. Without a value a piece counts against us: as silent, and as a loss that nobody saw.
    """
    low, high = kind["level_min_db"], kind["level_max_db"]
    middle = float(np.median([-math.inf if v is None else v for v in untouched.values()])) if untouched else math.nan
    lost = float(np.median([math.inf if v is None else v for v in softer.values()])) if softer else math.nan
    return {
        "low": low,
        "high": high,
        "pieces": len(untouched),
        "median_db": middle if math.isfinite(middle) else None,
        "ok": low <= middle <= high,
        "softer_median_db": lost if math.isfinite(lost) else None,
        "softer_is_seen": len(softer) == len(untouched) and lost < low,
        "outside": {k: v for k, v in untouched.items() if v is None or not low <= v <= high},
    }


def judge(name, marks, m, kind, untouched_db=None):
    """(found, evidence). `kind` holds the run ranges for this sort of recording.

    `untouched_db` is the level of this piece before a fault of the level was planted in it.
    """
    if name == "none":
        # Events in a recording of Mumble may be real, so there only the run measures can be false.
        bad = [] if kind["events_may_be_real"] else [e for e in m["events"] if e["kind"] != "mismatch"]
        # One mismatch is within that detector's budget. Two would count as swapped packets.
        near = [e for e in m["events"] if e["kind"] == "mismatch"]
        bad += near if len(near) >= 2 and not kind["events_may_be_real"] else []
        alarms = run_alarms(m, kind)
        # Neither can its cut-off peaks. They are counted for each side, and outside recordings they are false.
        real = {k: alarms.pop(k) for k in REAL if k in alarms} if kind["events_may_be_real"] else {}
        # Nor can what its volume control does. It is published, and level_of_all() judges all pieces together.
        if kind["events_may_be_real"] and alarms.get("level_change_db", {}).get("value") is not None:
            real["level_change_db"] = alarms.pop("level_change_db")
        return bool(bad or alarms), {"events": bad[:3], "run": alarms, "real": real, "level_db": m["level_change_db"]}
    if name in RUN_FAULTS:
        measure, side = RUN_FAULTS[name]
        alarm = run_alarms(m, kind).get(measure)
        if not alarm or alarm["value"] is None:
            return False, alarm  # not measured is not the same as noticed
        return alarm["value"] > alarm["high"] if side == "high" else alarm["value"] < alarm["low"], alarm
    if name in LEVEL_FAULTS:
        alarms = {way: run_alarms(m, kind).get(measure) for way, measure in LEVEL_WAYS.items()}
        known = {way: a for way, a in alarms.items() if a and a["value"] is not None}
        loud = name.startswith("loud")
        ways = {
            way: way in known
            and (known[way]["value"] > known[way]["high"] if loud else known[way]["value"] < known[way]["low"])
            for way in LEVEL_WAYS
        }
        # A recording of Mumble that was outside the range before says nothing about the range. It is counted apart, and
        # there the other way has to find the loss. Behind a codec no piece may be outside, so nothing is apart there.
        inside = not kind["events_may_be_real"] or (
            untouched_db is not None and kind["level_min_db"] <= untouched_db <= kind["level_max_db"]
        )
        ways["by itself"] &= inside
        # Either warns for a real loss. At 6 dB both have to, because that is what proves each of them.
        found = all(ways.values()) if name == "quiet_6db" and inside else any(ways.values())
        return found, {"ways": ways, "run": alarms, "level_db": m["level_change_db"], "apart": not inside}
    if name in ("gap_10ms", "gap_10ms_x5"):
        hits = [[e for e in _near(m, ("gap",), k["at_s"], 0.012, 0.012) if 5 <= e["ms"] <= 20] for k in marks]
        return all(hits), {"found": sum(map(bool, hits)), "of": len(marks)}
    if name in ("dropout_2s", "dead_output"):
        # The pauses inside speech split a long dropout. All its pieces together must cover most of the speech.
        s, e = (marks[0]["at_s"], marks[0]["at_s"] + 2) if marks else (0.0, float("inf"))
        lost = sum(x["ms"] for x in m["events"] if x["kind"] == "gap" and s - 0.02 <= x["at_s"] <= e)
        speech = marks[0]["speech_ms"] if marks else m["speech_ms"]
        return lost > 0.7 * speech, {"gap_ms": lost, "speech_ms": speech}
    if name in ("skip_10ms", "step_20ms"):
        at, ms = marks[0]["at_s"], marks[0]["ms"]
        jumps = [e for e in m["events"] if e["kind"] == "delay_jump" and abs(e["ms"] - ms) <= 2.5]
        hits = [e for e in jumps if e["between_s"][0] - 0.25 <= at <= e["between_s"][1] + 0.25]
        if name == "step_20ms":
            return bool(hits), hits  # what stays is the delay, so only a jump shows that it is seen
        # A listener hears a tick, and no jump. So a click at the skip is enough.
        clicks = _near(m, ("discontinuity",), at, CLICK_S, CLICK_S)
        return bool(hits or clicks), {"ways": {"click": bool(clicks), "jump": bool(hits)}, "events": clicks + hits}
    if name.startswith("clipping_word"):
        s, e = marks[0]["at_s"], marks[0]["end_s"]
        hits = [c for c in m["clip_all"] if s - 0.001 <= c["at_s"] <= e + 0.001]
        return bool(hits), hits[:3]
    if name.startswith("swapped_packets"):
        hits = [
            bool(_near(m, ("mismatch", "discontinuity"), k["at_s"], 0.02, 0.02 + 2 * k["ms"] / 1000)) for k in marks
        ]
        return sum(hits) >= (1 if len(marks) == 1 else 2), {"found": sum(hits), "of": len(marks)}
    if name == "onset_60ms":
        # Soft speech before the loud part is lost too, and then the event starts there.
        hits = _near(m, ("onset_lost",), marks[0]["at_s"], 0.3, 0.1)
        return bool(hits), hits
    if name in ("stall_delay_stays", "stall_delay_recovers"):
        hits = _near(m, ("delay_stays",), marks[0]["at_s"], 0.3, 0.5)
        return bool(hits), hits
    if name == "callback_silence":
        want = [k for k in marks if k["level_db"] > -20]
        hits = [bool(_near(m, ("gap",), k["at_s"], 0.012, 0.012)) for k in want]
        return bool(want) and sum(hits) > len(want) / 2, {"found": sum(hits), "of": len(want)}
    if name in ("plc_restarts", "plc_correct", "plc_procedure_only"):
        hits = [bool(_near(m, ("discontinuity", "gap"), k["at_s"], 0.012, 0.07)) for k in marks]
        # Not every lost pair leaves a dip. A control may not have a single one.
        return sum(hits) >= (2 if name == "plc_restarts" else 1), {"found": sum(hits), "of": len(marks)}
    raise KeyError(name)


NO_OUTPUT = "the input cannot be recognised in this output"


def has_output(measures):
    return measures["delay_ms"]["speech"] is not None


def clean(case, lim):
    """The measures of a case without a fault. Faults are placed away from the events in here."""
    return analysis.analyse(case.ref, case.deg, lim, case.codec, case.places, case.second)[1]


def inject(case, name, key, base_events, lim):
    """(output with the fault, where it is, its measures)"""
    case.rng = rng_for(name, *key)
    y, marks = faults.FAULTS[name](case, avoid=[e["at_s"] for e in base_events])
    y = opus.to_float(opus.to_int16(y))  # recordings hold 16 bits
    return y, marks, analysis.analyse(case.ref, y, lim, case.codec, case.places, case.second)[1]


def fault_trial(case, name, key, lim, ranges, clean, same_speech_db=None):
    """Inject one fault and judge it. Trials are placed away from events the recording already had.

    `same_speech_db` is the level of the same speech without the fault, from another recording. Whoever leaves it out
    gets an alarm where it is needed, so it cannot be forgotten.

    `clean` are the measures of this piece without a fault. A fault cannot be put into silence. Without output there
    every trial is a failed measurement: a fault is not found, and a control is not quiet.
    """
    if not has_output(clean):
        return {"fault": name, "key": key, "found": name in CONTROLS, "marks": [], "evidence": NO_OUTPUT}
    try:
        _, marks, m = inject(case, name, key, clean["events"], lim)
    except ValueError as e:
        return {"fault": name, "key": key, "skipped": str(e)}
    if name in NEED_THE_SAME_SPEECH:
        known = has_output(m) and None not in (m["level_change_db"], same_speech_db)
        m["level_beside_db"] = m["level_change_db"] - same_speech_db if known else None
    found, evidence = judge(name, marks, m, ranges, clean["level_change_db"])
    return {"fault": name, "key": key, "found": bool(found), "marks": marks[:5], "evidence": evidence}


# --- several talkers ----------------------------------------------------------------------------------


def talker_pairs(cases, start_after=0.05, seconds=4.0):
    """The first clip of each case, cut so that no chirp is inside: every input has the same chirp.

    Each recording is another start of the clients and has a delay of its own. The talkers in one client do not
    differ like that. So what a recording has more than the one with the least is taken off. It is measured in each
    recording by itself, before there is a mix. What a fault adds to a talker in the mix comes later, and stays.
    """
    pairs = []
    for c in cases:
        lag = c.clips[0][0]
        a = detect.prepare(c.ref[: int(12 * SR)], c.deg[: int(12 * SR)])
        begin = lag - detect._delay_at(a.segs, lag + 1) / 1000 + start_after
        i, n = int(begin * SR), int(seconds * SR)
        ref = np.concatenate([c.ref[i : i + n], np.zeros(int(0.8 * SR))])
        deg = c.deg[i : i + n + int(0.8 * SR)].copy()
        # Cut what belongs to later input, so every talker ends with its own input.
        end = n + int(detect._delay_at(a.segs, lag + 1) * SR / 1000)
        deg[end:] = 0
        pairs.append((ref, deg))
    # Measured as in the mix: a recording can step to another delay within the clip, and then the longest part counts.
    own = [detect.talkers([ref], deg)[0]["delay_ms"] for ref, deg in pairs]
    more = [round((ms - min(own)) * SR / 1000) for ms in own]
    return [(ref, np.concatenate([deg[k:], np.zeros(k)])) for (ref, deg), k in zip(pairs, more, strict=True)]


def heard_in_mix(talker, lim):
    """Whether this talker is in the mix: his delay stays the same, or steps once."""
    return talker["peak_ratio_db"] >= lim["talker_peak_db"] or talker["step_ratio_db"] >= lim["talker_step_db"]


def talker_trial(pairs, key, lim, heard=True):
    """Both talker faults and their control on one mix. `heard`: every talker came out of the client."""
    if not heard:
        return {"key": key} | {n: {"found": n in CONTROLS, "evidence": NO_OUTPUT} for n in TALKERS}
    rng = rng_for("talkers", *key)
    refs, deg = faults.mix(pairs)
    good = detect.talkers(refs, deg)
    refs, less, gone = faults.talker_missing(pairs, rng)
    missing = detect.talkers(refs, less)
    refs, late = faults.packets_buffered_by_count(pairs)
    spread = detect.talkers(refs, late)
    out = {"key": key, "good": good, "gone": gone, "missing": missing, "late": spread}
    if lim:
        absent = [not heard_in_mix(t, lim) for t in missing]
        out["talker_missing"] = {
            "found": absent[gone] and sum(absent) == 1,
            "evidence": [[t["peak_ratio_db"], t["step_ratio_db"]] for t in missing],
        }
        out["packets_buffered_by_count"] = {
            "found": _spread(spread) > lim["talker_spread_ms"],
            "evidence": _spread(spread),
        }
        control = not all(heard_in_mix(t, lim) for t in good) or _spread(good) > lim["talker_spread_ms"]
        out["talker_control"] = {
            "found": control,
            "evidence": [[t["peak_ratio_db"], t["step_ratio_db"]] for t in good] + [_spread(good)],
        }
    return out


def talker_rows(got, profile):
    """The three verdicts about one mix, as rows like those of other faults."""
    who = {"profile": profile, "unit": "/".join(map(str, got["key"])), "key": got["key"], "marks": []}
    return [who | {"fault": name, **got[name]} for name in TALKERS]


def _spread(talkers):
    d = [t["delay_ms"] for t in talkers]
    return max(d) - min(d)
