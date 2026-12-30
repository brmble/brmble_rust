"""A second detector for swapped packets, beside `detect.mismatches`. `used` says where it runs.

It takes from the output what the input explains, and holds what is left against the worst that Opus alone leaves of
this very speech when its packets begin somewhere else. More than that plus one limit is a `mismatch`. So a moment that
Opus always codes badly is no fault, and a small damage at a moment that Opus codes well is one.

The owner agreed to it on 2026-12-29 as an exception (docs/research/03, section 8.4, H): it finds swaps much better,
and it gives more false events than the rule allowed that was written before it. It is not to be trusted after a change
of delay of more than `NEAR_MS` / 2, because Opus alone is laid beside the output with one delay.
"""

import functools

import numpy as np
from scipy.ndimage import maximum_filter1d
from scipy.signal import butter, resample_poly, sosfiltfilt

from . import delay, detect, opus
from .signals import SR, runs

LIMIT = "left_over_db"  # its name in limits.json: so many dB more than Opus alone leaves
BANDS = ((80, 1200), (1200, 3000))
DOWN = 4
MS = SR // DOWN // 1000  # samples in 1 ms
WINDOW_MS = 20
NEAR_MS = 21  # Opus alone may leave as much within 10 ms before or behind
SPEECH_DB = -20.0  # judged only where the input has this much of the level of the voice, in the same band
AFTER_CHIRP_S = 2.5  # from the start of a chirp. Opus goes back to its mode for speech, so only the other one counts
SAME_S = 0.06  # what both detectors see so near to each other is one event
# The place where the packets really begin is left out: behind our own codec that would be the answer itself.
OTHER_PLACES = detect.PLACES[1:]
# In the low band Opus leaves about -15 dB of its output unexplained (415 pieces: medians of -13 dB and lower). Near 0
# dB means that input and output were not laid beside each other at the right moment. Then this detector is blind, and
# nobody would notice. That happened once, with the look-ahead of another mode of Opus. Both bands lie beside each
# other in the same way.
BASELINE_DB = -6.0
# (bits per second, ms in a packet, mode of Opus) behind our own codec. Nothing else, and no recording: where Brmble
# talks it was not tried with the right look-ahead when the owner agreed (docs/research/03, section 8.4, H).
USED_FOR = (40000, 10, None)


def used(codec, live):
    return not live and (*codec, None)[:3] == USED_FOR


def _down(x):
    return resample_poly(x, 1, DOWN).astype(np.float32).astype(float)


def _total(x):
    c, n = np.concatenate([[0.0], np.cumsum(x)]), WINDOW_MS * MS
    start = np.arange(0, len(x) - n, MS)
    return c[start + n] - c[start]


def left_over(y, inputs):
    """([band, ms]: dB of the output that the best of the inputs does not explain, the power of the weakest input)."""
    left, power = [], []
    for band in BANDS:
        sos = butter(4, band, "bandpass", fs=SR // DOWN, output="sos")
        d, rs = sosfiltfilt(sos, y), sosfiltfilt(sos, inputs)
        ey, er = _total(d * d), [_total(r * r) for r in rs]
        match = np.max([_total(d * r) / np.sqrt(ey * e + 1e-12) for r, e in zip(rs, er, strict=True)], 0)
        left.append(10 * np.log10(1.00001 - np.clip(match, 0, 1) ** 2))
        power.append(10 * np.log10(np.min(er, 0) / (WINDOW_MS * MS) + 1e-12))
    return np.array(left), np.array(power)


@functools.lru_cache(maxsize=2)
def _baseline(ref, chirps, bitrate, frame_ms, mode, level):
    """[band, ms of the input + look-ahead]: the most that Opus alone leaves near that moment, at any of the places."""
    ref, look = np.frombuffer(ref), opus.lookahead(bitrate, mode)
    speech = delay.chirp_free(ref, chirps)
    near, worst = _down(np.concatenate([np.zeros(look), speech[:-look]])), -np.inf
    for ms in OTHER_PLACES:
        k = int(ms * SR // 1000)
        out = np.concatenate([np.zeros(k), opus.roundtrip(ref[k:], bitrate, frame_ms, mode)])
        left, power = left_over(_down(out), near[None])
        worst = np.maximum(worst, left)
    low = worst[0][power[0] - level > SPEECH_DB] if np.isfinite(level) else []
    if len(low) and np.median(low) > BASELINE_DB:
        raise RuntimeError(f"Opus alone leaves {np.median(low):.1f} dB of this speech: it is not laid beside its input")
    return maximum_filter1d(worst, NEAR_MS, axis=1)


def baseline(a, codec):
    """The same on the clock of the output, by the median delay of the chirps."""
    bitrate, frame_ms, mode = (*codec, None)[:3]
    v = _baseline(a.ref.tobytes(), tuple(t for t, _ in a.chirps), bitrate, frame_ms, mode, a.level)
    known = [d for _, d in a.chirps if d is not None]
    late = round(float(np.median(known)) - 1000 * opus.lookahead(bitrate, mode) / SR) if known else 0
    return v[:, np.clip(np.arange(v.shape[1]) - late, 0, v.shape[1] - 1)]


def excess(a, codec):
    """[band, ms]: dB more than Opus alone leaves, and -99 where this detector does not judge."""
    left, power = left_over(_down(a.deg), np.stack([_down(x) for x in a.followed]))
    n = left.shape[1]
    t, free = np.arange(n) / 1000, np.ones(n, bool)
    for s, e in (*a.ignore, *a.other_mode):
        free &= ~((t >= s - WINDOW_MS / 1000) & (t <= e))
    for s, _ in a.ignore:
        free[max(0, int((s - WINDOW_MS / 1000) * 1000)) : int((s + AFTER_CHIRP_S) * 1000)] = False
    return np.where(free & (power - a.level > SPEECH_DB), left - baseline(a, codec)[:, :n], -99.0)


def more_mismatches(a, codec, limit_db, known):
    """The events that only this detector sees. `known` are the mismatches of the other one."""
    return events(excess(a, codec), limit_db, known)


def events(over, limit_db, known):
    out = []
    for s, e in detect._merge(runs(np.any(over > limit_db, axis=0)), WINDOW_MS - 1):
        t = float(s + WINDOW_MS / 2) / 1000
        if not any(abs(t - k["at_s"]) < SAME_S for k in known):
            more = round(float(over[:, s:e].max()), 1)
            out.append({"kind": "mismatch", "at_s": t, "ms": int(e - s), "match": {}, "left_over_db": more})
    return out
