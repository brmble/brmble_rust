"""measure2.py SENT COUNT SEED OUT.json: the shape (cosine) of a start against that of the known one, and whether both give
the very same packet. Apart for starts that are nearly silent. Every pair with the same packet is kept."""
import json
import subprocess
import sys
import tempfile
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np

from brmble_harness import histories, mute_account, mute_starts, opus
from brmble_harness.packets import BEHIND, FADE_OUT, FRAME, LONGEST, Maker, Start, _left_out, _piece, is_from

LIKES = [-np.inf, -0.5, 0, 0.1, 0.2, 0.3, 0.5, 0.7, 0.9, 0.97, 1.03, 1.1, 1.3, 2, np.inf]
EDGES = [-1.01, 0, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.85, 0.9, 0.95, 0.98, 0.99, 0.999, 1.01]
HEARD = [0, 10, 20, 40, 80, 160, 1000]  # samples of sound in a first packet that begins with silence
PER_BIN, SOFT_ONES, PACKETS = 250, 3000, 12
CODED = histories._coded()


def cosine(known, other):
    power = np.sum(known**2), np.sum(other**2)
    return float(known @ other / np.sqrt(power[0] * power[1])) if min(power) > 0 else -1.0


def one(base):
    mic, found = mute_starts.sent(base)
    rng = np.random.default_rng(len(base) + sum(base.encode()))
    tried, same, there, pairs = Counter(), Counter(), Counter(), []

    def note(what, other, known, equal, weight, about):
        shape = cosine(known, other)
        k = int(np.searchsorted(EDGES, shape, "right")) - 1
        tried[what, k] += 1
        same[what, k] += equal
        there[what, k] += weight
        if equal and shape < 0.999:
            loud = [round(float(10 * np.log10(np.sum(x**2) / FRAME + 1e-30)), 1) for x in (known, other)]
            pairs.append([what, round(shape, 4), *loud, *about])

    utterances = 0
    for number, (u, _) in enumerate(found):
        trace = mute_account.Trace(u, mic)
        pieces = trace.run()
        if any(p is None for p in trace.known) or len(pieces) < 2 or trace.start is None:
            continue
        utterances += 1
        sift, make, name = histories.Sift(trace.known), Maker(u, mic), f"{Path(base).name}:{number}"
        if not make.zeros[0]:
            low = max(0, u.sent - BEHIND)
            count = u.sent + FRAME - low
            flat = sift.starts(_piece(mic, low, count + LONGEST + FRAME).astype(float), count).ravel()
            known = CODED @ np.concatenate(trace.known[0]).astype(float)
            chosen = []
            for a, b in zip(LIKES, LIKES[1:]):
                some = np.flatnonzero((flat >= a) & (flat < b))
                few = rng.choice(some, min(PER_BIN, len(some)), replace=False)
                chosen += [(at, len(some) / len(few)) for at in few.tolist()]
            soft = (LONGEST + FRAME - 40) * count  # from here on at most 40 samples are not silent
            chosen += [(at, 0) for at in rng.choice(np.arange(soft, len(flat)), SOFT_ONES, replace=False).tolist()]
            for at, weight in chosen:
                row, place = divmod(at, count)
                cut, silent = (row, 0) if row <= LONGEST else (0, row - LONGEST)
                start = Start(low + place + silent, silent, {0: cut} if cut else {})
                frame = start.samples(mic, 1)
                heard = FRAME - silent if silent else 999
                what = f"start, at most {HEARD[int(np.searchsorted(HEARD, heard))]} samples"
                other = CODED @ np.append(np.zeros(FADE_OUT), frame)
                note(what, other, known, is_from(u.packets[0], make.coder.would(frame)), weight, [name, row, place])
        last = len(pieces) - 1
        wanted = set(rng.choice(np.arange(1, last), min(PACKETS, last - 1), replace=False).tolist()) if last > 1 else set()
        for n, (before, frame) in enumerate(trace.known[:-1]):
            if n in wanted and not make.zeros[n] and pieces[n].first >= trace.start.sample + 480:
                tape = _piece(mic, pieces[n].first, LONGEST + FRAME)
                known = CODED @ np.append(before, frame).astype(float)
                for cut in range(LONGEST + 1):
                    other = _left_out(tape[: cut + FRAME].copy(), cut)
                    note("cut", CODED @ np.append(before, other).astype(float), known, make.is_same(n, other), 1, [name, n, cut])
            make.coder.step(frame)
    return Path(base).name, utterances, tried, same, there, pairs


if __name__ == "__main__":
    program, count, seed, out = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
    assert opus.own_encoder()
    folder = Path(tempfile.mkdtemp())
    scenes = mute_starts.make(folder, count, seed)
    for scene in scenes:
        subprocess.run([program, *(["--udp"] if scene["udp"] else []), str(folder / scene["scene"])], check=True)
    under = {scene["scene"]: scene["under"] for scene in scenes}
    tried, same, there, pairs, utterances = Counter(), Counter(), Counter(), [], 0
    with ProcessPoolExecutor(4) as pool:
        for name, some, t, s, h, p in pool.map(one, [str(folder / scene["scene"]) for scene in scenes]):
            utterances += some
            tried, same, there = tried + t, same + s, there + h
            pairs += [x + [under[name]] for x in p]
    print(utterances, "utterances")
    for what in sorted({what for what, _ in tried}):
        print(f"\n{what}: shape, tried, the very same packet, about so many per utterance")
        for k, (a, b) in enumerate(zip(EDGES, EDGES[1:])):
            print(f"  {a:5} to {b:5}: {tried[what, k]:9} {same[what, k]:7} {there[what, k] / utterances:12.1f}")
    pairs.sort(key=lambda x: x[1])
    print("\nthe least alike with the same packet (what, shape, dB of the known one, dB of the other, where):")
    shown = Counter()
    for x in pairs:
        shown[x[4]] += 1
        if shown[x[4]] <= 2 and sum(shown.values()) < 4000:
            print("  ", x)
    rows = {"pairs": pairs[:20000], "tried": [[*k, v] for k, v in tried.items()], "same": [[*k, v] for k, v in same.items()]}
    Path(out).write_text(json.dumps(rows | {"utterances": utterances, "there": [[*k, v] for k, v in there.items()]}))
