"""Test inputs: speech clips of 5 to 10 seconds with a chirp in the digital silence between them."""

import random
from dataclasses import asdict, dataclass

import numpy as np

from . import corpus
from .signals import SR, active_level, chirp_template, fade, undb

SPEECH_DBFS = -26.0  # active speech level, the nominal level of ITU-T P.56
CHIRP_PEAK = 0.5
GAP = 0.25  # silence before and after each chirp
PAUSE = 0.3  # silence between two sentences of one clip


@dataclass
class Clip:
    start: float  # seconds
    end: float
    speaker: str
    files: list


@dataclass
class Material:
    audio: np.ndarray
    chirps: list  # start times in seconds
    clips: list

    def meta(self):
        return {
            "seconds": len(self.audio) / SR,
            "chirps": self.chirps,
            "clips": [asdict(c) for c in self.clips],
        }


def make_clip(entries, level=SPEECH_DBFS):
    """Join sentences of one speaker and bring them to one active speech level."""
    parts = []
    for e in entries:
        parts += [fade(corpus.load_vctk(e)), np.zeros(int(PAUSE * SR))]
    x = np.concatenate(parts[:-1])
    x = x * undb(level - active_level(x)[0])
    peak = np.abs(x).max()
    return x if peak < 0.95 else x * 0.95 / peak


def clips(split, seed=0):
    """Endless clips of 5 to 10 seconds. Speakers alternate, and no sentence repeats before all are used."""
    rng = random.Random(f"{split}/{seed}")
    while True:
        pools = {s: rng.sample(u := corpus.utterances(split, s), len(u)) for s in corpus.speakers(split)}
        order = []
        while pools:
            for s in rng.sample(list(pools), len(pools)):
                group, seconds = [], 0.0
                while pools[s] and seconds < 5:
                    e = pools[s].pop()
                    group.append(e)
                    seconds += len(corpus.load_vctk(e)) / SR + PAUSE
                if not pools[s]:
                    del pools[s]
                if seconds - PAUSE >= 4 and seconds < 12:
                    order.append(group)
        yield from order


def build(split, seconds, seed=0, level=SPEECH_DBFS):
    """[silence, chirp, silence, clip] repeated until at least `seconds` long, closed by one more chirp."""
    chirp = CHIRP_PEAK * chirp_template()
    gap = np.zeros(int(GAP * SR))
    parts, chirps, found, n = [], [], [], 0

    def add(x):
        nonlocal n
        parts.append(x)
        n += len(x)

    def add_chirp():
        add(gap)
        chirps.append(n / SR)
        add(chirp)
        add(gap)

    source = clips(split, seed)
    while n < seconds * SR:
        add_chirp()
        group = next(source)
        x = make_clip(group, level)
        speaker = group[0]["name"].split("_")[0]
        found.append(Clip(n / SR, (n + len(x)) / SR, speaker, [e["name"] for e in group]))
        add(x)
    add_chirp()
    return Material(np.concatenate(parts), chirps, found)
