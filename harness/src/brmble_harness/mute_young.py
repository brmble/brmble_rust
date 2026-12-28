"""Recordings in which every mute comes right after somebody began to speak, see harness/mute/README.md.

The program still catches up then, and has old sound that the mute must throw away. The recordings of mute_rig.py have
few such mutes. These have ten each, at moments that are written down in harness/mute/young.json. They were chosen
before anything was recorded, by the program's own rule for when an utterance begins: its sending side ran over the
sound, without a microphone and without a network.

mute_rig.py stays as it is, because its hash says which judge a recording had. This plan has a hash of its own.
"""

import functools
import hashlib
import json
from pathlib import Path
from unittest import mock

import numpy as np

from . import corpus, mute_rig
from .signals import SR, active_level, fade, undb

FILE = mute_rig.FOLDER / "young.json"
KIND = "young"
FINAL = "second"  # the recording that is in a session, on both routes. The one of the first session was `final`
BEFORE, AFTER = 0.95, 0.6  # seconds of its own silence that a sentence keeps at most


@functools.cache
def plans():
    """{name of the recording: the sentences, the commands, and how old each utterance is expected to be then}."""
    return json.loads(FILE.read_text(encoding="utf-8"))["recordings"]


def tool():
    """A hash of the moments and of the way in which the sound is made."""
    parts = [path.read_text(encoding="utf-8").encode() for path in (Path(__file__), FILE)]
    return hashlib.sha256(b"\0".join(parts)).hexdigest()


def sentence(name):
    """At the usual level, with some of the silence of the room around it. (sound, start and end of the speech in s)."""
    x = corpus.load_vctk(corpus.entry(name))
    loud = np.flatnonzero(mute_rig._loud(x))
    begin = max(0, round(loud[0] * SR / 100) - round(BEFORE * SR))
    end = min(len(x), round((loud[-1] + 2) * SR / 100) + round(AFTER * SR))
    y = x[begin:end] * undb(mute_rig.SPEECH_DBFS - active_level(x)[0])
    y = fade(y * min(1, 0.95 / np.abs(y).max()))
    return y, loud[0] / 100 - begin / SR, (loud[-1] + 2) / 100 - begin / SR


def sound(names):
    x = np.concatenate([np.zeros(int(mute_rig.LEAD * SR)), *(sentence(name)[0] for name in names)])
    x[0] = 0.01  # so that the talker knows when it begins
    return x


def make(name):
    """The same as mute_rig.make()."""
    x = sound(plans()[name]["sentences"])
    return x, [*((at, what) for at, what in plans()[name]["commands"]), (len(x) / SR, "end")]


def record(out, name, route, built, trial, **how):
    """One recording, as mute_rig.record() makes it."""
    with mock.patch.object(mute_rig, "make", lambda kind, number: make(number)):
        run = mute_rig.record(out, KIND, route, name, built, trial, **how)
    run["young"] = tool()
    (Path(out) / "run.json").write_text(json.dumps(run, indent=1), newline="\n")
    return run
