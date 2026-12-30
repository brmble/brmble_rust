"""`harness sieve`: leave out what is wrong in the source, before anybody draws from a new collection.

Both checks of SLR83 failed on single pieces of the source, the second on one clipped event. A natural collection
always has a few of those. So the files are measured first, all of them, and what has a flaw is not drawn. It looks at
the source only, never at a recording, a client or a detector's verdict on one. The level is no reason: that shows only
after Mumble, so it would be choosing by the outcome (docs/research/03, section 8.4, I).

A file is out for a flaw of its own, and for hum, holes or noise that its speaker has as a whole. That was chosen on
used speech, before anything of a new collection was seen. Every file by itself takes 11 of 977, and in 7 of them the
voice is read as hum or holes: a short file has few pauses. Joined files do not make that mistake, but they hardly see a
flaw that half of the files have, because these measures look at the quietest tenth. The speaker as a whole is for what
is in all files and too weak in some of them.
"""

import collections
import json

import numpy as np

from . import closed, collection, corpus, material, selftest
from .pool import run_all

USED = ("calibration", *closed.CHECKS)  # speech to try it on. It says nothing about a new collection
FILES_OUT = 0.10  # more than this share of the files out, and the collection is refused
SPEAKERS_OUT = 0.25  # the same for the speakers of whom too little is left
STATUS = "The owner agreed on 2026-12-30 to the filter, to FILES_OUT and to SPEAKERS_OUT"


def asked(source, trial=None):
    """{list: the pieces that it asks of a speaker}, for every list that is drawn from this source.

    A trial on used speech has a number of its own: those lists only have the files that were drawn, and none to spare.
    """
    if (source in USED) != (trial is not None):
        raise closed.ProofError("a number of pieces is given by hand for a trial on used speech, and only for that")
    lists = selftest.DRAWN_FROM.get(source, ())
    out = {source: trial} if source in USED else {s: selftest.PIECES.get(s, 0) for s in lists}
    if not out or min(out.values()) < 1:
        raise closed.ProofError(f"nobody knows how many pieces are asked of a speaker of {source}: {out}")
    return out


def reasons(xs, lim):
    """({number of a file: [what is wrong]}, [what the speaker has as a whole]) for his files, as they are stored."""
    own = [collection.beyond(collection.sound(x), lim) for x in xs]
    # One clipped file is no reason to leave out the others.
    whole = [k for k in collection.beyond(collection.sound(np.concatenate(xs)), lim) if k != "clips"]
    out = {i: sorted({*why, *whole}) for i, why in enumerate(own)}
    return {i: why for i, why in out.items() if why}, whole


def _speaker(source, speaker, lists, lim):
    entries = corpus.utterances(source, speaker)
    bad, whole = reasons([corpus.load_vctk(e) for e in entries], lim)
    left = [e for i, e in enumerate(entries) if i not in bad]
    return {
        "speaker": speaker,
        "files": len(entries),
        "out": {entries[i]["name"]: why for i, why in bad.items()},
        "whole": whole,
        # The name of a list decides the order of its files, and so how many pieces they give.
        "pieces_left": {s: material.pieces_in(s, speaker, left) for s in lists},
    }


def verdict(rows, pieces):
    """What is left out, and why. `pieces` is from asked().

    A speaker is out only when too few files are left for his pieces. Nobody knows yet which list will draw him, so it
    has to be enough for each of them.
    """
    files, out = sum(r["files"] for r in rows), {n: why for r in rows for n, why in r["out"].items()}
    gone = [r["speaker"] for r in rows if any(r["pieces_left"][s] < n for s, n in pieces.items())]
    refused = [f"{len(out)} of {files} files"] * (len(out) > FILES_OUT * files)
    refused += [f"{len(gone)} of {len(rows)} speakers"] * (len(gone) > SPEAKERS_OUT * len(rows))
    return {
        "status": STATUS,
        "files": files,
        "files_out": out,
        "per_reason": dict(collections.Counter(k for why in out.values() for k in why)),
        "speakers": len(rows),
        "speakers_as_a_whole": {r["speaker"]: r["whole"] for r in rows if r["whole"]},
        "speakers_out": gone,
        "refused": refused,
    }


def run(source, trial=None, workers=None):
    closed.allow(source)
    pieces = asked(source, trial)
    lim = collection.limits()
    who = [(source, s, tuple(pieces), lim) for s in corpus.speakers(source)]
    r = verdict(run_all(_speaker, who, workers, "every file of the source"), pieces)
    return {"source": source, "trial": source in USED, "pieces": pieces, "limits": lim, **r}


def text(r):
    """For a person: how much is left out, for which reason, and which files."""
    lines = [
        f"{len(r['files_out'])} of {r['files']} files are left out, and "
        f"{len(r['speakers_out'])} of {r['speakers']} speakers",
        f"per reason: {json.dumps(r['per_reason'])}",
        *(f"  {n}: {', '.join(why)}" for n, why in r["files_out"].items()),
        *(f"  speaker {s} as a whole: {', '.join(why)}" for s, why in r["speakers_as_a_whole"].items()),
        *(f"  speaker {s}: too few files left for the pieces of {json.dumps(r['pieces'])}" for s in r["speakers_out"]),
        r["status"],
        "The collection is refused: " + " and ".join(r["refused"]) if r["refused"] else "The collection is not refused",
    ]
    return "\n".join(lines)
