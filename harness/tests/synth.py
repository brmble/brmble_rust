"""Speech-like audio made from numbers only: voiced and noisy syllables with pauses, chirps in between."""

import numpy as np
from scipy.signal import lfilter

from brmble_harness.signals import SR, chirp_template, fade


def _resonator(x, freq, width):
    r = np.exp(-np.pi * width / SR)
    return lfilter([1 - r], [1, -2 * r * np.cos(2 * np.pi * freq / SR), r * r], x)


def syllable(rng, seconds, voiced):
    n = int(seconds * SR)
    if voiced:
        pitch = rng.uniform(90, 220) * (1 + 0.1 * np.sin(2 * np.pi * rng.uniform(2, 5) * np.arange(n) / SR))
        phase = np.cumsum(pitch) / SR
        source = np.diff(np.floor(phase), prepend=0) + rng.normal(0, 0.01, n)
        formants = [
            (rng.uniform(300, 800), 80),
            (rng.uniform(900, 2200), 120),
            (rng.uniform(2400, 3500), 200),
        ]
        x = sum(_resonator(source, f, w) for f, w in formants)
    else:
        x = _resonator(rng.normal(0, 1, n), rng.uniform(3000, 7000), 2000)
    return fade(x / np.sqrt(np.mean(x**2)), 15) * (0.08 if voiced else 0.03)


def speech(seconds, seed=0):
    rng, parts, n = np.random.default_rng(seed), [], 0
    while n < seconds * SR:
        for _ in range(int(rng.integers(2, 6))):
            parts.append(syllable(rng, rng.uniform(0.08, 0.3), rng.random() < 0.75))
        parts.append(np.zeros(int(rng.uniform(0.05, 0.6) * SR)))
        n = sum(map(len, parts))
    return np.concatenate(parts)[: int(seconds * SR)]


def recording(clips=2, clip_seconds=6, seed=0):
    """Chirp, clip, chirp, clip, chirp. Returns the audio and the clip times."""
    gap, tone = np.zeros(SR // 4), 0.5 * chirp_template()
    parts, times = [], []
    for i in range(clips):
        parts += [gap, tone, gap, fade(speech(clip_seconds, seed * 100 + i))]
        end = sum(map(len, parts)) / SR
        times.append((end - clip_seconds, end))
    parts += [gap, tone, gap]
    return np.concatenate(parts), times
