"""Test inputs: speech clips of 5 to 10 seconds with a chirp in the digital silence between them."""

import functools
import random
from dataclasses import asdict, dataclass

import numpy as np

from . import corpus
from .signals import SR, active_level, chirp_template, fade, undb

SPEECH_DBFS = -26.0  # active speech level, the nominal level of ITU-T P.56
CHIRP_PEAK = 0.5
GAP = 0.25  # silence before and after each chirp
PAUSE = 0.3  # silence between two sentences of one clip
CLIPS_PER_PIECE = 2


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


def _take_group(sentences):
    """The next sentences for one clip, taken from the end of the list. None if they make no usable clip."""
    group, seconds = [], 0.0
    while sentences and seconds < 5:
        e = sentences.pop()
        group.append(e)
        seconds += e["samples"] / SR + PAUSE
    return group if seconds - PAUSE >= 4 and seconds < 12 else None


def _one_round(split, rng):
    """Groups of sentences, one per clip. Speakers alternate and no sentence occurs twice."""
    pools = {s: rng.sample(u := corpus.utterances(split, s), len(u)) for s in corpus.speakers(split)}
    order = []
    while pools:
        for s in rng.sample(list(pools), len(pools)):
            group = _take_group(pools[s])
            if not pools[s]:
                del pools[s]
            if group:
                order.append(group)
    return order


def clips(split, seed=0):
    """Endless groups. No sentence repeats before all are used."""
    rng = random.Random(f"{split}/{seed}")
    while True:
        yield from _one_round(split, rng)


def assemble(groups, level=SPEECH_DBFS):
    """[silence, chirp, silence, clip] for every group, closed by one more chirp."""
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

    for group in groups:
        add_chirp()
        x = make_clip(group, level)
        speaker = group[0]["name"].split("_")[0]
        found.append(Clip(n / SR, (n + len(x)) / SR, speaker, [e["name"] for e in group]))
        add(x)
    add_chirp()
    return Material(np.concatenate(parts), chirps, found)


def _seconds(group):
    """What a clip adds to the material, chirp and silence included."""
    speech = sum(e["samples"] for e in group) + (len(group) - 1) * int(PAUSE * SR)
    return speech / SR + 2 * GAP + len(chirp_template()) / SR


def _until(source, seconds):
    groups, n = [], 0.0
    for group in source:
        groups.append(group)
        n += _seconds(group)
        if n >= seconds:
            return groups
    return None  # the source ran out


def build(split, seconds, seed=0, level=SPEECH_DBFS):
    """At least `seconds` of material with many speakers."""
    return assemble(_until(clips(split, seed), seconds), level)


def rebuild(meta, level=SPEECH_DBFS):
    """The same material again, from the file names in its description."""
    return assemble([[corpus.entry(name) for name in c["files"]] for c in meta["clips"]], level)


@functools.cache
def pieces(split, seconds=60):
    """The whole split once, cut into pieces: [groups]. No sentence is in two of them, or twice in one."""
    source, out = iter(_one_round(split, random.Random(f"{split}/pieces"))), []
    while groups := _until(source, seconds):
        out.append(groups)
    return out


def _speaker_groups(split, speaker, entries):
    sentences = random.Random(f"{split}/{speaker}").sample(entries, len(entries))
    groups = []
    while sentences:
        groups.append(_take_group(sentences))
    return [g for g in groups if g]


def pieces_in(split, speaker, entries):
    """How many pieces these sentences give. Only their lengths count."""
    return len(_speaker_groups(split, speaker, entries)) // CLIPS_PER_PIECE


def speaker_piece(split, speaker, number):
    """Two clips of one speaker. Pieces with another number have other sentences."""
    groups = _speaker_groups(split, speaker, corpus.utterances(split, speaker))
    groups = groups[number * CLIPS_PER_PIECE : (number + 1) * CLIPS_PER_PIECE]
    if len(groups) < CLIPS_PER_PIECE:
        raise corpus.CorpusError(f"{speaker} has no piece {number} in {split}")
    return groups
