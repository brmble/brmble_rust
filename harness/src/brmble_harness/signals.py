"""Signal building blocks shared by the material, the detectors and the fault injector."""

import functools

import numpy as np
from scipy.signal import butter, chirp, lfilter, resample_poly, sosfiltfilt

SR = 48000
CHIRP_SECONDS = 0.04
EPS = 1e-20


@functools.cache
def chirp_template():
    """40 ms sweep, 300-8000 Hz, with a Hann window. Peak 1."""
    n = int(CHIRP_SECONDS * SR)
    return chirp(np.arange(n) / SR, 300, CHIRP_SECONDS, 8000) * np.hanning(n)


def db(power):
    return 10 * np.log10(np.asarray(power) + EPS)


def undb(level):
    return 10 ** (np.asarray(level) / 20)


def frame_power(x, size, hop):
    """Mean power of frames starting at 0, hop, 2 hop, ..."""
    c = np.concatenate([[0.0], np.cumsum(np.asarray(x, np.float64) ** 2)])
    start = np.arange(0, max(0, len(x) - size + 1), hop)
    return np.maximum(c[start + size] - c[start], 0) / size


def active_level(x, sr=SR):
    """Active speech level in dBFS and the active fraction, after ITU-T P.56 method B.

    Plain RMS depends on how much silence a clip holds; this does not.
    """
    x = np.asarray(x, np.float64)
    g = np.exp(-1 / (sr * 0.03))
    env = lfilter([1 - g], [1, -g], lfilter([1 - g], [1, -g], np.abs(x)))
    hang = int(0.2 * sr)
    energy = np.sum(x**2)
    if energy <= 0:
        return -np.inf, 0.0
    # Hangover: a sample is active if the envelope passed the threshold within the last 200 ms.
    step = 48
    blocks = np.maximum.reduceat(env, np.arange(0, len(env), step))
    k = max(1, hang // step)
    padded = np.concatenate([np.zeros(k), blocks])
    held = np.max(np.lib.stride_tricks.sliding_window_view(padded, k + 1), axis=1)
    margin, best = 15.9, None
    previous = None
    for threshold in range(-90, 1, 1):
        count = np.count_nonzero(held > undb(threshold)) * step
        if count == 0:
            break
        level = float(db(energy / count))
        gap = level - threshold - margin
        if gap <= 0:
            if previous is None:
                best = (level, count)
            else:
                f = previous[2] / (previous[2] - gap)
                best = (previous[0] + f * (level - previous[0]), previous[1] + f * (count - previous[1]))
            break
        previous = (level, count, gap)
    if best is None:
        best = previous[:2] if previous else (float(db(energy / len(x))), len(x))
    return float(best[0]), float(min(1.0, best[1] / len(x)))


def set_active_level(x, target_dbfs, sr=SR):
    level, _ = active_level(x, sr)
    return x * undb(target_dbfs - level) if np.isfinite(level) else np.array(x)


def no_rumble(x):
    """Without everything below 80 Hz. Microphones pick up rumble there that is louder than quiet speech."""
    return sosfiltfilt(butter(4, 80, "highpass", fs=SR, output="sos"), x)


def to_16k(x):
    return resample_poly(x, 1, 3)


def fade(x, ms=10, sr=SR):
    """Fade both ends, so joining a clip to digital silence makes no click."""
    n = min(len(x) // 2, int(ms * sr / 1000))
    ramp = 0.5 - 0.5 * np.cos(np.pi * (np.arange(n) + 0.5) / n)
    y = np.array(x, np.float64)
    y[:n] *= ramp
    y[-n:] *= ramp[::-1]
    return y


def runs(mask):
    """Start and end (exclusive) of every run of True."""
    m = np.concatenate([[False], np.asarray(mask, bool), [False]])
    edges = np.flatnonzero(m[1:] != m[:-1])
    return edges.reshape(-1, 2)
