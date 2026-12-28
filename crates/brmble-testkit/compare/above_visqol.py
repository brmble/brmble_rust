"""ViSQOL for 48 kHz, the second witness of the page above-8-khz.md. It can only be against a pass.

Needs the virtual environment of the audio harness, see README.md in this directory."""

import functools
import hashlib
import importlib.metadata
import importlib.util
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np
from tables import interval

SR = 48000
VERSION = "3.8.0"
MODEL = "1e8246ed33bf36dc5c859351f7110f2cd31f98661989715c0fcf974ec48d3e2e"
LEVEL = -26.0
AROUND = 0.1
# The bottom of the scale, for a clip that is silent.
WORST = 1.0
ENOUGH = 0.10


@functools.cache
def api():
    """With proof that it is the version and the model that the page means."""
    model = Path(importlib.util.find_spec("visqol").origin).parent / "model" / "libsvm_nu_svr_model.txt"
    found = importlib.metadata.version("visqol-python"), hashlib.sha256(model.read_bytes()).hexdigest()
    if found != (VERSION, MODEL):
        raise RuntimeError(f"ViSQOL is another one: {found}")
    from visqol import VisqolApi

    made = VisqolApi()
    made.create(mode="audio")
    return made


def score(job):
    from brmble_harness.signals import active_level, set_active_level

    said, heard = job
    if not np.isfinite(active_level(heard, SR)[0]):
        return WORST
    said, heard = (np.clip(set_active_level(sound, LEVEL, SR), -1, 1) for sound in (said, heard))
    return float(api().measure_from_arrays(said, heard, SR).moslqo)


class Witness:
    def __init__(self, speech, workers):
        self.speech, self.pool = speech, ProcessPoolExecutor(workers)

    def scores(self, heard):
        """One for each clip of the speech."""
        said = self.speech.sound
        heard = np.pad(np.asarray(heard, float), (0, max(0, len(said) - len(heard))))
        parts = [slice(int((clip["start_s"] - AROUND) * SR), int((clip["end_s"] + AROUND) * SR))
                 for clip in self.speech.clips]
        return list(self.pool.map(score, [(said[part], heard[part]) for part in parts]))

    def close(self):
        self.pool.shutdown()


def more(a, b, clips):
    """A minus B: the mean over all clips of all draws, and its interval over whole speakers. A and B have a list of
    scores for each draw."""
    if [len(scores) for scores in a] != [len(scores) for scores in b]:
        raise ValueError("not the same draws")
    by_speaker = {clip["speaker"]: [] for clip in clips}
    for left, right in zip(a, b, strict=True):
        for clip, one, other in zip(clips, left, right, strict=True):
            by_speaker[clip["speaker"]].append(one - other)
    differences = [by_speaker[speaker] for speaker in sorted(by_speaker)]
    low, high = interval(differences, np.random.default_rng(1))
    return float(np.mean(sum(differences, []))), float(low), float(high)


def may_speak(steps, original, cut, clips):
    """`steps` are the scores without loss from the highest bitrate to the lowest, `original` those of the original next
    to itself, and `cut` those of the original that stops at 8 kHz."""
    whole, without_top = more([steps[0]], [steps[-1]], clips), more([original], [cut], clips)
    each = [more([higher], [lower], clips) for higher, lower in zip(steps, steps[1:], strict=False)]
    if not np.isfinite([whole, without_top, *each]).all():
        return False
    return whole[1] > 0 and all(high >= 0 for _, _, high in each) and without_top[0] >= ENOUGH


def against(sides, mumble, clips):
    """Where a listener is worse off than with M72, or where a score is no number, because then nobody knows. Both have
    lists of scores for each loss."""
    found = []
    for listener, losses in sides.items():
        for loss, scores in losses.items():
            than_mumble = more(scores, mumble[loss], clips)
            if not np.isfinite(than_mumble).all():
                found.append(f"{listener} on {loss} is no number")
            elif than_mumble[2] < -ENOUGH:
                found.append(f"{listener} on {loss}")
    return found
