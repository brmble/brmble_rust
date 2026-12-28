"""Sound that is a little like speech, for tests of above_run.py. It is no speech, and says nothing about any.

    python made_up.py SPEECH.wav     # writes SPEECH.json too, like speech.py

Ten speakers, each with a clip of two pieces: tones below 4 kHz that swell four times a second, and noise up to 24 kHz
in bursts of their own colour. Below it all is a soft noise, and around the clips are exact zeros."""

import hashlib
import json
import sys
from pathlib import Path

import numpy as np

SR = 48000
GAP = 0.8


def smooth(rng, length, per_second):
    """Goes at random between 0 and 1."""
    points = rng.random(int(length / SR * per_second) + 2)
    return np.interp(np.arange(length) / SR * per_second, np.arange(len(points)), points)


def between(rng, length, low, high):
    """Noise with a mean power of 1."""
    spectrum = np.fft.rfft(rng.standard_normal(length))
    frequencies = np.fft.rfftfreq(length, 1 / SR)
    spectrum[(frequencies < low) | (frequencies >= high)] = 0
    noise = np.fft.irfft(spectrum, length)
    return noise / np.sqrt((noise**2).mean())


def piece(rng, seconds):
    length = int(seconds * SR)
    time = np.arange(length) / SR
    pitch = rng.uniform(100, 220)
    tones = sum(np.sin(2 * np.pi * pitch * n * time + rng.uniform(0, 6)) / n for n in range(1, int(4000 / pitch)))
    sound = 0.04 * tones * (0.15 + np.sin(np.pi * 2 * time) ** 2)
    for low in range(4000, 24000, 2000):
        sound += 0.006 * between(rng, length, low, low + 2000) * (0.3 + smooth(rng, length, 12))
    return sound


def sound(seconds=2.0):
    """The samples and the clips."""
    rng = np.random.default_rng(7)
    parts, clips, n = [np.zeros(int(GAP * SR))], [], int(GAP * SR)
    for speaker in range(10):
        pause = np.zeros(int(1.6 * SR))
        clip = np.concatenate([piece(rng, seconds), pause, piece(rng, seconds), pause[: SR // 10]])
        clip += 1.5e-3 * rng.standard_normal(len(clip))
        clips.append({"start_s": n / SR, "end_s": (n + len(clip)) / SR, "speaker": f"made-up-{speaker}"})
        parts += [clip, np.zeros(int(GAP * SR))]
        n += len(clip) + int(GAP * SR)
    return np.concatenate(parts).astype(np.float32), clips


def sent(samples):
    """The numbers of the frames that are sent, as `spurts` of the simulator has it."""
    frames = samples[: len(samples) // 480 * 480].reshape(-1, 480)
    loud = np.flatnonzero((frames.astype(float) ** 2).mean(axis=1) >= 3.2e-5)
    return np.unique(np.minimum(loud[:, None] + np.arange(21), len(frames) - 1))


def main():
    import soundfile as sf

    out = Path(sys.argv[1])
    samples, clips = sound()
    sf.write(out, samples, SR, subtype="FLOAT")
    about = {"corpus": "made up", "sha256": hashlib.sha256(samples.astype("<f4").tobytes()).hexdigest(), "clips": clips}
    out.with_suffix(".json").write_text(json.dumps(about, indent=1) + "\n", encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
