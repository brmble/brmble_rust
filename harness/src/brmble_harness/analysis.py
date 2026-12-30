"""One recording in, one JSON-ready report out."""

import numpy as np

from . import delay, detect, swaps
from .config import limits
from .signals import SR


def analyse(ref, deg, lim=None, codec=None, places=detect.PLACES, second=False):
    """All signal measures of one output against its input, both 48 kHz and on one clock.

    With `codec`, (bitrate, frame_ms) and maybe the mode of Opus, `mismatch` leaves out what Opus codes otherwise
    because of our chirps. `places` is where its packets may begin: known behind our own codec, and not in a recording.
    With `second` the detector in swaps.py counts too, beside the first one. It needs the codec.
    """
    lim = lim or limits()["detectors"]
    a = detect.follow_clicks(detect.prepare(ref, deg, lim["jump_cost"]), lim)
    if codec:
        a.other_mode = detect.other_mode(a, *codec)
        a.alone = detect.opus_alone(a, *codec, places=places)
    return a, measures(a, lim, codec if second else None)


def measures(a, lim, second=None):
    deficit, speech = detect.gap_scores(a, lim["gap_active_db"])
    events = (
        detect.gaps(a, deficit, speech, lim["gap_db"])
        + detect.discontinuities(a, lim)
        + detect.mismatches(a, lim)
        + jump_events(a, lim)
        + recovery_events(a, lim)
    )
    clips = detect.clipping(a)
    lost = [o for o in detect.onsets(a) if o["lost_ms"] > lim["onset_lost_ms"]]
    events += [{"kind": "onset_lost", "at_s": o["at_s"], "ms": o["lost_ms"]} for o in lost]
    if second:
        more = swaps.more_mismatches(a, second, lim[swaps.LIMIT], [e for e in events if e["kind"] == "mismatch"])
        events += more
    events.sort(key=lambda e: e["at_s"])
    ppm, evidence = delay.drift_ppm(a.ref16, a.deg16, a.segs)
    kinds = {
        k: sum(e["kind"] == k for e in events)
        for k in ("gap", "discontinuity", "delay_jump", "mismatch", "delay_stays", "onset_lost")
    }
    minutes = a.seconds / 60
    return {
        "seconds_judged": a.seconds,
        "delay_ms": {
            "chirps": _spread([d for _, d in a.chirps if d is not None]),
            "chirps_sent": len(a.chirps),
            "chirps_unclear": sum(d is None for _, d in a.chirps),
            "speech": speech_delay(a),
            "per_chirp": [[t, d] for t, d in a.chirps],
            "over_time": [[t, d, c] for t, d, c in a.sliding],
        },
        "drift_ppm": ppm,
        "drift_evidence_s": float(evidence),
        "counts": kinds,
        # Of the mismatches in there: those that the first detector does not see. Only where the second one runs.
        **({"mismatch_second_only": len(more)} if second else {}),
        # The two ways to count, see the README. Neither is an event of its own.
        "mismatch_not_followed": [e["at_s"] for e in detect.mismatches(a, lim, follow=False)],
        "cut_or_slide": [[t, n] for t, n in a.small_moves(lim["jump_ms"])[1] if not detect._ignored(a, t)],
        "events_per_minute": (kinds["gap"] + kinds["discontinuity"] + kinds["delay_jump"]) / minutes
        if minutes
        else None,
        # One long dropout is one event, so its length is reported too.
        "speech_ms": int(np.count_nonzero(speech)),
        "speech_without_mismatch_ms": int(
            np.count_nonzero(
                np.any([v[: len(speech)] < lim[f"match_{k}"] for k, v in a.alone.items()], axis=0) & speech
            )
        )
        if a.alone
        else 0,
        "gap_ms": sum(e["ms"] for e in events if e["kind"] == "gap"),
        "clip_runs": len(clips),
        "clip_all": clips,
        **detect.levels(a),
        "events": events,
    }


def speech_delay(a):
    """What is judged, and what the limits come from: {"median": ms, ...}, or None if no speech came out."""
    return _spread(_path_delays(a.segs, a.sliding))


def _path_delays(segs, sliding=None):
    """The speech delay every 10 ms of input time, so long stretches weigh more than short ones.

    With `sliding`, only the times where the speech itself was found in the output.
    """
    sizes = [max(1, int((s.end - s.start) * 100)) for s in segs]
    if not sizes:
        return []
    ms = np.concatenate([np.linspace(s.first_ms, s.last_ms, n) for s, n in zip(segs, sizes, strict=True)])
    if sliding is None:
        return ms
    t = np.concatenate([np.linspace(s.start, s.end, n) for s, n in zip(segs, sizes, strict=True)])
    heard = np.zeros(len(t), bool)
    for middle, _, c in sliding:
        if c > delay.SPEECH_FOUND:
            heard |= abs(t - middle) <= delay.WINDOW / 2
    return ms[heard]


def _spread(v):
    if not len(v):
        return None
    q = np.percentile(v, [50, 5, 95])
    return {k: float(x) for k, x in zip(("median", "p5", "p95", "max"), [*q, np.max(v)], strict=True)}


def jump_events(a, lim):
    """The delay cannot be followed in a pause, or where the client left soft speech out. So a jump there has a time
    between two moments: the last with the old delay, and the first with the new one."""
    out = []
    for (t, ms), p, q in zip(a.jumps, a.segs[:-1], a.segs[1:], strict=True):
        if abs(ms) >= lim["jump_ms"]:
            last, first = p.heard[1] if p.heard else p.end, q.heard[0] if q.heard else q.start
            ends = sorted((last + p.last_ms / 1000, first + q.first_ms / 1000))
            between = [float(e) for e in ends]
            out.append({"kind": "delay_jump", "at_s": float(t), "ms": float(ms), "between_s": between})
    return out


def recovery_events(a, lim):
    """Delay that went up and is not back within 10 ms of normal after 5 s (document 03, section 7.2).

    Normal is the median before the jump, from at least 2 s of speech. A jump with less than 5 s of
    speech after it is not judged.
    """
    out = []
    for i in range(1, len(a.segs)):
        s, before = a.segs[i], _path_delays(a.segs[:i])
        rise = s.first_ms - a.segs[i - 1].last_ms
        if rise < lim["stall_ms"] or len(before) < 200:  # 2 s of speech must show what normal is
            continue
        normal = float(np.median(before))
        later = [q for q in a.segs[i:] if q.end > s.start + 5]
        if later and max(_at(q, max(q.start, s.start + 5)) for q in later[:1]) > normal + 10:
            extra = _at(later[0], max(later[0].start, s.start + 5)) - normal
            out.append({"kind": "delay_stays", "at_s": s.start + s.first_ms / 1000, "ms": extra})
            break  # the rest of the recording is judged against a delay that is already wrong
    return out


def _at(s, t):
    f = min(1.0, max(0.0, (t - s.start) / max(1e-6, s.end - s.start)))
    return s.first_ms + f * (s.last_ms - s.first_ms)


def split(recording):
    """The two sides of a rig recording: input left, output right."""
    if recording.ndim != 2 or recording.shape[1] != 2:
        raise ValueError("a rig recording has two channels")
    return recording[:, 0], recording[:, 1]


def input_offset(ref, meta):
    """Seconds between the start of the recording and the start of its input, from the chirps."""
    found, sent = [t for t, _ in delay.chirp_delays(ref, ref)], meta["chirps"]
    if not found or not sent:
        raise ValueError("no chirp found in the input channel")
    # The first chirp found belongs to the first one sent, unless playback started before the recording.
    offsets = [f - s for f in found[:3] for s in sent[:3]]

    def agree(o):
        return sum(min(abs(f - s - o) for f in found) < 0.002 for s in sent)

    best = max(offsets, key=agree)
    # One chirp fits any material. Their distances only fit the material that was sent.
    if agree(best) < max(3, 0.8 * len(sent)):
        raise ValueError(f"only {agree(best)} of {len(sent)} chirps are where they were sent")
    return float(best)


__all__ = ["SR", "analyse", "input_offset", "measures", "split"]
