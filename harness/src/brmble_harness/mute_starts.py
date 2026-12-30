"""Does the search for the start of an utterance find every one of them? See harness/mute/README.md.

One start that the search misses makes the account of all packets say "unknown", and nobody can see in a recording where
the start really was. So this makes scenes of which that is known: the sending side of the program itself runs over them
on a virtual clock and says where the sound of every packet is from (examples/sent.rs of brmble-testkit). Then all
packets are searched as in a recording, and compared with that.

The hard starts are made on purpose:

- `calm`: voice activation, only speech and pauses. Very soft first packets and cuts in a row come by themselves.
- `soon`: an unmute close to the moment at which somebody begins to speak, and mutes 5 to 600 ms after it.
- `key`: a talk key, with short presses, also in pauses.
- `tiny`: a talk key without its lead that is down for less than 35 ms and then cut off, as by a mute. So an utterance
  has two packets or a few, and the first one can be silent.
- `one`: a talk key without its lead and without its tail that is down for less than 12 ms. The app never sets it like
  this. It was made for utterances of one packet, but the engine never sends those: the shortest one has two.

Half of the scenes have only speech that was in none of the recordings with which the search was made, those of the
first session. Many have a gain, a hum or a steady noise, and many have digital silence between the sentences.

Two things are planted, because the account did not know them once and nothing noticed it before a real session:

- **What is before and after the sound in a packet** decides which bit the encryption of UDP changes in a silent one. So
  two thirds of the scenes go through that encryption, to the server and on to the listener, in both formats, with
  numbers of one to four bytes and sessions of one and two.
- **An utterance that breaks off,** because the talker leaves. Its last packet is like all others then. One in four
  loses what comes after one of its packets. An utterance that is not over when the scene is has no end either.
"""

import json
import random
import subprocess
import time
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np

from . import corpus, mute_account, mute_rig, mute_young, opus
from .packets import FADE_OUT, FRAME, Came, Utterance, _left_out, _piece
from .report import _table
from .signals import SR, db, undb

KINDS = ("calm", "soon", "soon", "key", "tiny", "one")
SECONDS = 38  # of speech and pauses in a scene
SOFT = -60  # dB: a first packet below this is very soft

# How the packets of a scene travel: the format of UDP, or None for the tunnel. All of them, always.
ROUTES = ("new", "old", None)
# The number of the first packet that a scene can have. The size of a number in a packet changes at 128, 16,384 and
# 2,097,152, so the first one has a scene of 38 seconds go over one of these.
NUMBERS = (0, 15_000, 2_096_000)
SESSIONS = (1, 200)  # of one byte and of two
BROKEN = 4  # one utterance in so many breaks off
LEFT = (1, 2, 3, 5, 8, 13, 25, 60)  # after so many packets. Early, because the program leaves something out there


def _sounds(rng, names, noise):
    """Sentences with pauses, and what is under them. (sound, seconds at which each sentence begins, about it)"""
    parts, begins, now = [np.zeros(int(rng.uniform(0.3, 1.2) * SR))], [], 0
    now = len(parts[0])
    while now < SECONDS * SR:
        x = mute_rig._sentence(corpus.entry(rng.choice(names)))
        begins.append(now / SR)
        gap = np.zeros(int(rng.choice([0.05, 0.4, 0.7, 1.2, 2.0]) * rng.uniform(0.8, 1.2) * SR))
        parts += [x, gap]
        now += len(x) + len(gap)
    gain, under = rng.choice([0, 0, -6, -12, -20]), rng.choice(["nothing", "nothing", "hum", "noise", "hum and noise"])
    x = np.concatenate(parts) * undb(gain)
    if "hum" in under:
        turn = 2 * np.pi * 50 * np.arange(len(x)) / SR
        hum = np.sin(turn) + 0.5 * np.sin(3 * turn + 1) + 0.2 * np.sin(5 * turn + 2)
        x += undb(rng.uniform(-75, -55)) * hum
    if "noise" in under:
        x += undb(rng.uniform(-80, -60)) * noise.standard_normal(len(x))
    # As a microphone gives it, in whole steps, and not in step with the blocks of the program.
    x = np.round(np.clip(x[rng.randrange(FRAME) :], -0.99, 0.99) * 32768) / 32768
    return x, begins, {"gain_db": gain, "under": under}


def _commands(kind, rng, begins):
    """(seconds, what) for examples/sent.rs."""
    plan, at = [], 1.0
    if kind == "soon":
        for begin in begins[1:]:
            opens = begin + rng.uniform(-0.10, 0.12)
            if opens - at > 0.8:
                closes = opens + rng.choice([0.005, 0.02, 0.06, 0.15, 0.3, 0.6]) * rng.uniform(0.8, 1.3) + 0.03
                plan += [(at + 0.3, "mute"), (opens, "unmute"), (closes, "mute"), (opens + 0.95, "unmute")]
                at = opens + 1.0
    elif kind == "key":
        plan.append((0.1, "key"))
        while at < SECONDS - 1:
            down = rng.choice([0.003, 0.02, 0.1, 0.4, 1.5]) * rng.uniform(0.7, 1.4)
            plan += [(at, "press"), (at + down, "release")]
            at += down + rng.uniform(0.35, 1.0)
    elif kind == "tiny":
        plan += [(0.1, "key"), (0.2, "no lead")]
        while at < SECONDS - 1:
            down = rng.uniform(0.0005, 0.035)
            plan += [(at, "press"), (at + down, "cut")]
            at += down + rng.uniform(0.15, 0.4)
    elif kind == "one":
        plan += [(0.1, "key"), (0.2, "no lead and no tail")]
        while at < SECONDS - 1:
            down = rng.uniform(0.0005, 0.012)
            plan += [(at, "press"), (at + down, "release")]
            at += down + rng.uniform(0.15, 0.4)
    return sorted(plan)


def recorded():
    """The sentences of the first session."""
    names = {name for kind in mute_rig.KINDS for names, _ in mute_rig._sessions(kind)[0] for name in names}
    young = [plan for name, plan in mute_young.plans().items() if name != mute_young.FINAL]
    return names | {name for plan in young for name in plan["sentences"]}


def make(folder, count, seed):
    """So many scenes, as NAME.f32 and NAME.plan. Returns what is known about each one."""
    folder, rng = Path(folder), random.Random(f"mute starts/{seed}")
    folder.mkdir(parents=True, exist_ok=True)
    used = sorted(recorded())
    other = sorted({entry["name"] for entry in corpus.utterances(mute_rig.SPLIT)} - set(used))
    scenes = []
    for k in range(count):
        kind, new = KINDS[k % len(KINDS)], k // len(KINDS) % 2 == 0
        x, begins, about = _sounds(rng, other if new else used, np.random.default_rng([seed, k]))
        name = f"{kind}-{seed}-{k:03d}"
        x.astype("<f4").tofile(folder / f"{name}.f32")
        plan = "".join(f"{at:.6f} {what}\n" for at, what in _commands(kind, rng, begins))
        udp, dice = ROUTES[k // (2 * len(KINDS)) % len(ROUTES)], random.Random(f"packets of {name}")
        number, session = dice.choice(NUMBERS), dice.choice(SESSIONS)
        head = f"{udp or 'tunnel'} {number} {session}\n"
        (folder / f"{name}.plan").write_text(head + plan, newline="\n")
        scenes.append({"scene": name, "kind": kind, "other_speech": new, "udp": udp, "number": number, **about})
    return scenes


def sent(base):
    """The microphone, and (utterance, the true place of every packet after its cut) for all that left in a scene."""
    # In a recording there is something before it as well. The program heard this silence too.
    mic = np.concatenate([np.zeros(SR), np.fromfile(f"{base}.f32", "<f4").astype(float)])
    groups, dice, breaks = [[]], random.Random(Path(base).name), random.Random(f"{Path(base).name} breaks off")
    route, _, session = Path(f"{base}.plan").read_text().splitlines()[0].split()
    for line in Path(f"{base}.sent").read_text().splitlines():
        left, number, last, recorded, packet = line.split()
        packet = bytes.fromhex(packet)
        packet = Came.as_it_is(packet, int(number), int(session), last == "1", hops=0 if route == "tunnel" else 2)
        groups[-1].append((int(left) + SR, int(recorded) + SR, packet))
        over = last == "1"
        if last == "1":
            groups.append([])
    found = []
    groups = [group for group in groups if group]
    for group in groups:
        # Only the program says that an utterance is over. The scene can be over before that.
        ended = over or group is not groups[-1]
        # A single packet has nothing that can come off.
        if broken := len(group) > 1 and breaks.randrange(BROKEN) == 0:
            group = group[: min(breaks.choice(LEFT), len(group) - 1)]
        utterance = Utterance([packet for *_, packet in group], group[0][0] / SR, ended=ended and not broken)
        # In a recording nobody knows it better than this.
        utterance.sent = group[0][0] + dice.randint(-300, 600)
        found.append((utterance, [place for _, place, _ in group], broken))
    return mic, found


# A packet at a wrong place fails the proof only if a listener hears something of it that is louder than this: its
# highest sample against full scale. The owner decided that on 2026-12-29, after the 22 of before were seen, of which
# the loudest was at -62 dB. See README.md.
LIMIT_DB = -60
OVERLAP = SR // 400  # so much of a packet comes out together with the next one


def heard(sound, n):
    """The highest sample of what a listener hears of packet n, in all that comes out of its utterance."""
    return float(np.max(np.abs(sound[n * FRAME : (n + 1) * FRAME + OVERLAP])))


def too_loud(peak):
    return bool(peak > undb(LIMIT_DB))


def elsewhere(piece, place, mic):
    """Is a packet from another place than the program says? None, "wrong", or why nobody can tell the two apart: every
    byte is the same at both. `place` is that of the packet after its cut.

    "zeros": the microphone gives nothing else between them, so only the zeros that were left out are more or fewer.
    "repeats": the sound is the very same, because a hum without noise is that one period later. Only the sound that is
    in the packet counts. What the account does with such a packet is in mute_account.py.

    Neither says that the packets were made from the very same samples: see `same_input`."""
    off = piece.until - place - FRAME
    if not off:
        return None
    low, high = sorted((piece.until, place + FRAME))
    first = max(piece.first, piece.until - FRAME)
    if not np.any(mic[low:high]):
        return "zeros"
    return "repeats" if np.array_equal(mic[first : piece.until], mic[first - off : place + FRAME]) else "wrong"


def same_input(trace, n, places, mic):
    """Did packet n get the very same samples as in the program, with the fade after a cut and the end of the packet
    before it? None for the first two packets: the program does not say with how much silence it began."""
    if n < 2:
        return None
    before, frame = trace.known[n]
    at = places[n - 1] + FRAME
    true = _left_out(_piece(mic, at, places[n] + FRAME - at), places[n] - at)
    return np.array_equal(frame, true) and np.array_equal(before, _piece(mic, at - FADE_OUT, FADE_OUT))


def search(base):
    """One row for each utterance of a scene."""
    (mic, found), rows = sent(base), []
    for number, (utterance, places, broken) in enumerate(found):
        began = time.perf_counter()
        trace = mute_account.Trace(utterance, mic)
        pieces = trace.run()
        took = time.perf_counter() - began
        missed = [n for n, piece in enumerate(pieces) if piece.how != "same"]
        # The last packet has an end somewhere in it, and nobody else knows where. Without an end it is like all others.
        other, wrong = Counter(), []
        for n, (piece, place) in enumerate(zip(pieces[: utterance.last], places, strict=False)):
            if piece.how == "same" and piece.sounds:
                kind = elsewhere(piece, place, mic)
                # Every byte is the same, and still something else went in.
                changed = kind != "wrong" and trace.known[n] and same_input(trace, n, places, mic) is False
                other["changed" if changed else kind] += 1
                if kind == "wrong":
                    peak = heard(utterance.sound, n)
                    level = round(float(db(peak**2)), 1) if peak else None
                    wrong.append({"packet": n, "peak": round(peak * 32768, 1), "db": level})
                    other["loud"] += too_loud(peak)

        cuts = [b - a - FRAME for a, b in zip(places, places[1:], strict=False)]
        start = trace.start
        rows.append(
            {
                "scene": Path(base).name,
                "number": number,
                "packets": len(pieces),
                "ended": utterance.ended,
                "broken": broken,
                "bits": sum(bool(getattr(packet, "made", ())) for packet in utterance.packets),
                "missed": len(missed),
                "wrong": other["wrong"],
                "loud": other["loud"],
                "wrong_packets": wrong,
                "zeros": other["zeros"],
                "repeats": other["repeats"],
                "changed": other["changed"],
                "gave_up": int(utterance.gave_up),
                "level_db": round(float(db(np.mean(utterance.sound[:FRAME] ** 2) + 1e-12))),
                "cut_at_the_end": bool(not utterance.ended and cuts and cuts[-1]),
                "cuts_in_a_row": next((n for n, cut in enumerate(cuts) if not cut), len(cuts)),
                "tried": start.tried if start else 0,
                "followed": start.followed if start else 0,
                "seconds": round(took, 2),
            }
        )
    return rows


def run(folder, program, scenes, jobs=1):
    """Lets the program send the scenes, and searches all packets."""
    bases = [str(Path(folder) / scene["scene"]) for scene in scenes]
    subprocess.run([str(program), *bases], check=True)
    with ProcessPoolExecutor(jobs) as pool:
        rows = [row for part in pool.map(search, bases) for row in part]
    return summary(scenes, rows)


# Any of these in one utterance, and the proof failed.
BAD = ("missed", "loud", "gave_up")
ALIKE = ("zeros", "repeats", "changed")


def summary(scenes, rows, empty=()):
    """`empty` are scenes that are known to be without packets, also if there are rows with the same name."""
    about = {scene["scene"]: scene for scene in scenes}
    # A scene of which nothing is known would be missed without a word.
    empty = sorted(set(empty) | set(about) - {row["scene"] for row in rows})

    def counts(rows):
        return {
            "utterances": len(rows),
            "packets": sum(r["packets"] for r in rows),
            **{what: sum(r[what] > 0 for r in rows) for what in ("wrong", *BAD, *ALIKE)},
            "tried": max((r["tried"] for r in rows), default=0),
            "followed": max((r["followed"] for r in rows), default=0),
            "seconds": max((r["seconds"] for r in rows), default=0),
        }

    groups = {kind: [r for r in rows if about[r["scene"]]["kind"] == kind] for kind in dict.fromkeys(KINDS)}
    groups |= {
        "speech that was in no recording": [r for r in rows if about[r["scene"]]["other_speech"]],
        "by UDP, in the format of Mumble 1.5": [r for r in rows if about[r["scene"]]["udp"] == "new"],
        "by UDP, in the format of before": [r for r in rows if about[r["scene"]]["udp"] == "old"],
        "with a bit that the encryption changed": [r for r in rows if r["bits"]],
        "broken off, as if the talker left": [r for r in rows if r["broken"]],
        "cut off by the end of the scene": [r for r in rows if not (r["ended"] or r["broken"])],
        "one of these two, with something left out before the last packet": [r for r in rows if r["cut_at_the_end"]],
        "one packet": [r for r in rows if r["packets"] == 1],
        "two to four packets": [r for r in rows if 1 < r["packets"] < 5],
        "a first packet without any sound": [r for r in rows if r["level_db"] <= -115],
        f"another first packet below {SOFT} dB": [r for r in rows if -115 < r["level_db"] < SOFT],
        "two cuts in a row after the first packet": [r for r in rows if r["cuts_in_a_row"] == 2],
        "three or more": [r for r in rows if r["cuts_in_a_row"] > 2],
    }
    bad = [r for r in rows if any(r[what] for what in BAD)]
    return {
        "status": "all found" if rows and not bad and not empty else "NOT all found",
        "empty": empty,
        "tool": mute_account.tool(),
        "encoder": opus.encoder_hash(),
        "scenes": dict(Counter(scene["kind"] for scene in scenes)),
        "all": counts(rows),
        "groups": {name: counts(group) for name, group in groups.items()},
        "bad": [r | about[r["scene"]] for r in bad],
        "wrong": [r | about[r["scene"]] for r in rows if r["wrong"]],
        "alike": [r | about[r["scene"]] for r in rows if any(r[what] for what in ALIKE)],
        "rows": rows,
    }


def merged(results):
    """The outcome of several of these together."""
    rows, scenes = [row for r in results for row in r["rows"]], [scene for r in results for scene in r["about"]]
    if len({(r["tool"], r["encoder"]) for r in results}) != 1:
        raise ValueError("these are of more than one version")
    # What was empty in one of them stays empty, whatever another one has under that name.
    empty = [scene for r in results for scene in r["empty"]]
    return summary(scenes, rows, empty) | {k: results[0][k] for k in ("tool", "encoder")} | {"about": scenes}


def _wrong(rows):
    """Every packet at a wrong place, whether it fails the proof or not."""
    head = ("Utterance", "Packets", "Which", "Highest sample of 32,768", "Level, dB", f"Louder than {LIMIT_DB} dB")
    packets = [
        (
            f"{r['scene']}:{r['number']}",
            r["packets"],
            wrong["packet"],
            wrong["peak"],
            "nothing" if wrong["db"] is None else wrong["db"],
            "**yes**" if too_loud(wrong["peak"] / 32768) else "no",
        )
        for r in rows
        for wrong in r["wrong_packets"]
    ]
    said = f"All {len(packets)} packets at a wrong place, with what a listener hears of them:"
    return f"{said}\n\n{_table(head, packets)}"


def markdown(r):
    columns = {
        "utterances": "Utterances",
        "packets": "Packets",
        "missed": "Not found",
        "wrong": "Wrong place",
        "loud": f"Of those, louder than {LIMIT_DB} dB",
        "gave_up": "Search broken off",
        "zeros": "Another place, only zeros between",
        "repeats": "Another place, the very same sound",
        "changed": "Other samples, the same bytes",
        "tried": "Deepest in the list",
        "followed": "Followed",
        "seconds": "Seconds",
    }
    rows = [(name, *(part[k] for k in columns)) for name, part in [("**all**", r["all"]), *r["groups"].items()]]
    parts = [
        f"# The search for the start: {r['status']}",
        f"{sum(r['scenes'].values())} scenes. Tool: {r['tool'][:12]}. Encoder: {r['encoder'][:12]}.",
        r["empty"] and f"**Scenes without any packet:** {', '.join(r['empty'])}.",
        _table(("What", *columns.values()), rows),
        "\n".join(f"- {json.dumps(row)}" for row in r["bad"][:50]),
        r["wrong"] and _wrong(r["wrong"]),
        r["alike"] and "Another place with the very same packets, which counts as found:",
        "\n".join(f"- {json.dumps(row)}" for row in r["alike"][:50]),
    ]
    return "\n\n".join(filter(None, parts)) + "\n"
