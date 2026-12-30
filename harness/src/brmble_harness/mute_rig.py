"""Make the recordings that mute.py judges: the app without its window talks to official Mumble, and mutes.

What a recording is, comes from three words: its kind (mute, key or changes), its route (udp or tunnel) and its
number. See harness/mute/README.md.
"""

import functools
import hashlib
import json
import os
import random
import re
import time
import uuid
from pathlib import Path

import numpy as np
import soundfile as sf

from . import corpus, rig
from .config import limits
from .material import SPEECH_DBFS
from .mute import LOUD, Click, R, Recording, _likeness, find_clicks
from .packets import utterances
from .signals import SR, active_level, db, fade, frame_power, runs, to_16k, undb

FOLDER = rig.ROOT / "mute"
ENCODER = "libencoder.so"  # next to the programs: the encoder that is in them, see mute_check.py
KINDS = ("mute", "key", "changes")
ROUTES = ("udp", "tunnel")
EVENTS = {"mute": 8, "key": 8, "changes": 2}  # mutes, or holds of the talk key, in one recording
RECORDINGS = {"mute": 10, "key": 10, "changes": 5}  # on each route
# A session with a changed judge needs other moments: what it was changed for says nothing about it. A kind first gets
# the sentences that it did not have in an earlier session. Those are not enough, only a third is fit for a command. In
# one that it had before, every command is at least so many seconds from the earlier one.
ELSEWHERE = 0.2
SESSIONS = 2
LISTENER = "tuned"
# The evaluation speakers stay unused until the owner decides about them (docs/research/03, section 8.4).
SPLIT = "calibration"

LEAD = 1.0  # seconds before the speech. The first sample is a sound, so that the talker knows when it begins
SPOT = 0.6  # somebody speaks without a pause for this long around a command: 0.1 s before it and 0.4 s after it
BEFORE, AFTER = 0.13, 0.45
# In the first moments of an utterance the buffer of official Mumble often moves by whole frames of 10 ms.
SETTLED = 0.5  # seconds before a mute, in which somebody speaks for at least half of the time
DISTINCT = 0.8  # an unmute comes where the voice is less like itself than this, so that it has one place only
# An unmute comes where somebody spoke this long before it as well. If the program sent old sound then, that would be
# speech. In a pause every place is like every other, and nobody could say where it is from.
AGO = 1.0  # seconds
APART = 2.0  # seconds between two commands
LONG = 24.0  # seconds of a mute in which everything else changes
FORGOTTEN = 3.0  # seconds at the end, in which what was said before can still come


def make(kind, number):
    """(speech, plan of the commands as [(seconds, command)]). No sentence is in two recordings of one kind."""
    if not 0 <= number < RECORDINGS[kind]:
        raise ValueError(f"there are {RECORDINGS[kind]} recordings of the kind {kind}")
    names, plan = _plans(kind)[number]
    x = np.concatenate([np.zeros(int(LEAD * SR)), *(_sentence(corpus.entry(name)) for name in names)])
    x[0] = 0.01
    if kind == "changes":
        plan = sorted(plan + _changes(plan))
    return x, [*plan, (len(x) / SR, "end")]


@functools.cache
def _plans(kind):
    """(names of the sentences, commands) of every recording of this kind."""
    return _sessions(kind)[-1]


@functools.cache
def _sessions(kind):
    """The plans of every session until now. The last one is the one that is made."""
    new, said, sessions, had = [entry["name"] for entry in corpus.utterances(SPLIT)], [], [], {}
    for session in range(1, SESSIONS + 1):
        rng = random.Random(f"mute/{kind}" + (f"/{session}" if session > 1 else ""))
        names = rng.sample(new, len(new)) + rng.sample(said, len(said))
        sessions.append([_plan(kind, names, rng, had) for _ in range(RECORDINGS[kind])])
        for sentences, commands in sessions[-1]:
            now = LEAD
            for name in sentences:
                until = now + _moments(name)[0]
                had.setdefault(name, []).extend(at - now for at, _ in commands if now <= at < until)
                now = until
        said += [name for sentences, _ in sessions[-1] for name in sentences if name in new]
        new = [name for name in new if name not in said]
    return sessions


def _plan(kind, names, rng, had):
    """Takes the sentences that it needs out of the names: every time the first one in which the next command fits.
    `had` has the moments that a sentence had before."""
    closes, opens = ("key-up", "key-down") if kind == "key" else ("mute", "unmute")
    # With a talk key nobody hears anything until the first hold.
    commands = ([opens, closes] if kind == "key" else [closes, opens]) * EVENTS[kind]
    taken, plan, now = [], [], LEAD
    voice = np.zeros(round(100 * LEAD), bool)  # where somebody speaks, in steps of 10 ms

    def fitting(name):
        """The commands that come in this sentence if it is the next one."""
        new, last = [], plan[-1][0] if plan else LEAD
        _, places, loud = _moments(name)
        with_this = np.concatenate([voice, loud])

        def spoken(at):
            """Whether somebody spoke a while before this moment as well."""
            begin = round(100 * (at - AGO)) - 5
            return begin >= 0 and with_this[begin : begin + 10].all()

        for to_close, to_open in places:
            command = next(iter(commands[len(plan) + len(new) :]), None)
            wait = LONG if kind == "changes" and command == opens else APART
            fit = [now + at for at in (to_open if command == opens else to_close) if now + at - last >= wait]
            fit = [at for at in fit if command != opens or spoken(at)]
            fit = [at for at in fit if all(abs(at - now - before) >= ELSEWHERE for before in had.get(name, ()))]
            if command and fit:
                last = rng.choice(fit)
                new.append((last, command))
        return new

    while len(plan) < len(commands) or now < plan[-1][0] + FORGOTTEN:
        if not names:
            raise corpus.CorpusError(f"there is too little speech for the recordings {kind}")
        name, new = next(((name, new) for name in names if (new := fitting(name))), (None, []))
        if not new:
            # The next command is not yet due, or there is none. This needs no sentence that is fit for one.
            name = min(names, key=lambda name: len(_moments(name)[1]))
        names.remove(name)
        taken.append(name)
        plan += new
        now += _moments(name)[0]
        voice = np.concatenate([voice, _moments(name)[2]])
    return taken, plan


def _sentence(entry):
    """At the usual level, and without the silence around it."""
    x = corpus.load_vctk(entry)
    loud = np.flatnonzero(_loud(x))
    x = x[max(0, loud[0] - 5) * SR // 100 : (loud[-1] + 7) * SR // 100]
    x = x * undb(SPEECH_DBFS - active_level(x)[0])
    return fade(x * min(1, 0.95 / np.abs(x).max()))


def _loud(x):
    # A little stricter than the judge, for whom the level is that of the whole recording.
    return db(frame_power(x, SR // 50, SR // 100)) > active_level(x)[0] - LOUD + 1


@functools.cache
def _moments(name):
    """The seconds of a sentence, for every place where somebody speaks long enough the moments that are fit to close
    the microphone and those to open it, and where somebody speaks, in steps of 10 ms."""
    x = _sentence(corpus.entry(name))
    loud, x16, found = _loud(x), to_16k(x), []
    for a, b in runs(loud):
        if b - a < 100 * SPOT:
            continue
        moments = np.arange(a / 100 + BEFORE, b / 100 - AFTER, 0.01)
        ends = [round(100 * at) for at in moments]
        half = round(100 * SETTLED)
        to_close = [
            at for at, end in zip(moments, ends, strict=True) if end >= half and loud[end - half : end].mean() >= 0.5
        ]
        found.append((to_close, [at for at in moments if _alike(x16, at) < DISTINCT]))
    # The last frames have too little sound after them for a value.
    return len(x) / SR, found, np.pad(loud, (0, round(100 * len(x) / SR) - len(loud)))


def _alike(x16, at):
    """How much the 25 ms from here are like the sound 3 to 35 ms earlier or later. 1 is a pure repetition."""
    a, n, near, far = (round(s * R) for s in (at, 0.025, 0.003, 0.035))
    first = max(0, a - far)
    like = _likeness(x16[a : a + n], x16[first : a + n + far])
    like[max(0, a - first - near) : a - first + near] = 0
    return like.max()


# While somebody is muted, everything else changes that also opens or closes the microphone. In seconds after the mute.
CHANGES = ((2.0, "key"), (4.0, "voice"), (6.0, "deafen"), (8.0, "undeafen"), (10.0, "leave"), (11.0, "again"))
RECONNECT = 13.0  # the network changes then, and the program needs some seconds to come back


def _changes(plan):
    return [(at + after, what) for at, command in plan if command == "mute" for after, what in CHANGES]


def trace(route, plan):
    """What the network does. Its time runs from a little over a second before the sound."""
    period = {"start_ms": 0, "duration_ms": 600_000, "loss": 1.0, "before_start": True}
    periods = [period] if route == "tunnel" else []
    mutes = [at for at, what in plan if what == "mute"] if any(what == "deafen" for _, what in plan) else []
    for at in mutes:
        start = 20 * round((at + RECONNECT + 1.1) * 50)
        moved = {"start_ms": start, "duration_ms": 20, "new_source": "address"}
        if route == "tunnel":
            before = periods.pop()
            end = before["start_ms"] + before["duration_ms"]
            moved |= {"loss": 1.0}
            after = {"start_ms": start + 20, "duration_ms": end - start - 20, "loss": 1.0}
            periods += [before | {"duration_ms": start - before["start_ms"]}, moved, after]
        else:
            periods.append(moved)
    return {
        "format": "brmble-net-trace",
        "version": 1,
        "name": f"mute-{route}",
        "description": "For harness/mute",
        "seed": 1,
        "slot_ms": 20,
        "duration_ms": 600_000,
        "keep_order": True,
        "periods": periods,
    }


def tool():
    """A hash of all that chooses the moments and judges them. Every recording of a verdict has to have the same."""
    package = rig.ROOT / "src" / "brmble_harness"
    files = [
        package / f"{name}.py"
        for name in ("mute", "mute_begins", "mute_rig", "packets", "delay", "signals", "opus", "corpus", "material")
    ]
    # The same on every system, whatever git does with line ends there.
    parts = [path.read_text(encoding="utf-8").encode() for path in (*files, FOLDER / "limits.json")]
    return hashlib.sha256(b"\0".join(parts)).hexdigest()


def ensure_image():
    """The image of the rig with our two scripts on top. Its name has a hash of all that is in it."""
    base = rig.ensure_image()
    files = [FOLDER / name for name in ("Dockerfile", "pulse.sh", "run.sh")]
    made = hashlib.sha256(base.encode() + b"".join(p.read_bytes() for p in files)).hexdigest()
    name = f"brmble-mute:{made[:12]}"
    if rig.docker("image", "inspect", name).returncode:
        r = rig.docker("build", "-t", name, "--build-arg", f"RIG={base}", str(FOLDER))
        if r.returncode:
            raise rig.RigError("the image for mutes does not build:\n" + r.stderr[-2000:])
    return name


def build(commit):
    """The programs as one commit has them, see rig.build_brmble()."""
    return rig.build_brmble(commit, FOLDER / "brmble.Dockerfile", "mute", "mute-talker")


def write_given(out, route, audio, plan):
    """What the talker gets: the sound, the commands and the network."""
    sf.write(out / "in.wav", audio, SR, subtype="PCM_16")
    text = "".join(f"{at:.6f} {what}\n" for at, what in plan)
    (out / "plan.txt").write_text(text, newline="\n")
    (out / "trace.json").write_text(json.dumps(trace(route, plan)), newline="\n")


def record(out, kind, route, number, built, trial, warm=None, made_by=None):
    """One recording with everything that is needed to judge it. Returns what is in run.json.

    `trial` says why it does not count, or is None if it does. `made_by` is the hash of a plan that was fixed before,
    see mute_session.py. Then the version of the judge says nothing about the recording.
    """
    out = Path(out).resolve()
    out.mkdir(parents=True)
    audio, plan = make(kind, number)
    write_given(out, route, audio, plan)
    warm = warm or round(random.uniform(2, 5), 3)
    image, name = ensure_image(), f"brmble-app-mute-{os.getpid()}-{uuid.uuid4().hex[:8]}"
    build_, programs = built
    cmd = ["run", "--rm", "--name", name, "--network", "none", "-v", f"{out}:/out", "-v", f"{programs}:/brmble:ro"]
    values = {"TALK": "key" if kind == "key" else "voice", "LISTENER": rig.settings(LISTENER), "WARM": warm}
    values["LENGTH"] = round(len(audio) / SR, 3)
    for k, v in values.items():
        cmd += ["-e", f"{k}={v}"]
    started = time.strftime("%Y-%m-%dT%H:%M:%S")
    with rig.HostLoad() as load:
        try:
            r = rig.docker(*cmd, image, timeout=len(audio) / SR + 120)
        except rig.subprocess.TimeoutExpired as e:
            rig.docker("rm", "-f", name)
            raise rig.RigError(f"{out.name} hung") from e
    stall = out / "stall.json"
    run = {
        "kind": kind,
        "route": route,
        "number": number,
        "trial": trial,
        "tool": made_by or tool(),
        "brmble": build_,
        "encoder": hashlib.sha256((programs / ENCODER).read_bytes()).hexdigest(),
        "image": image,
        "started": started,
        "warm": warm,
        "exit_code": r.returncode,
        "host_cpu": load.summary(),
        "stall": json.loads(stall.read_text()) if stall.exists() else None,
        "block_ms": rig._read_blocks(out),
    }
    run["invalid"] = invalid_reasons(run, out)
    (out / "run.json").write_text(json.dumps(run, indent=1))
    return run


def packets(out):
    """What the second listener wrote down, by the kind of record."""
    path, found = out / "packets.jsonl", {}
    for line in path.read_text(encoding="utf-8").splitlines() if path.exists() else []:
        record = json.loads(line)
        found.setdefault(record["type"], []).append(record)
    return found


CLICK = re.compile(r"^click (.+) ([\d.]+) ([\d.]+)$", re.M)


def read(out, route=None):
    """A recording, with the name of every click from what the talker says. The route is in its run.json, if that is
    there already."""
    route = route or json.loads((out / "run.json").read_text())["route"]
    x, _ = sf.read(out / "rec.wav", always_2d=True)
    said = [(name, float(at), float(late)) for name, at, late in CLICK.findall((out / "talker.log").read_text())]
    found = find_clicks(x[:, 2])
    if len(found) != len(said):
        raise rig.RigError(f"{out.name}: {len(found)} clicks are in the recording, and the talker played {len(said)}")
    begin = np.flatnonzero(x[:, 0])[0] / SR
    for at, (name, told, late) in zip(found, said, strict=True):
        # The talker heard the first sound a little later than it was.
        if not -1 <= 1000 * (at - begin - told) <= late + 10:
            raise rig.RigError(f"{out.name}: the click for {name} is at {at - begin:.4f} s, and not at {told:.4f} s")
    clicks = [Click(name, at, late) for at, (name, _, late) in zip(found, said, strict=True)]
    return Recording(x[:, 0], x[:, 1], clicks, utterances(packets(out).get("received", []), route))


VOICE_BYTES = 60  # a ping is shorter, and a packet of speech at the lowest bit rate that we use is longer


def by_udp(out):
    """Seconds of speech that went to the server by UDP, from the log of the proxy."""
    lines = (out / "proxy-packets.csv").read_text().splitlines()
    names = lines[0].split(",")
    rows = [dict(zip(names, line.split(","), strict=True)) for line in lines[1:]]
    times = [float(r["time_ms"]) for r in rows
             if r["direction"] == "up" and r["fate"] == "sent" and int(r["bytes"]) > VOICE_BYTES]  # fmt: skip
    if len(times) < 2:
        return 0.0
    return len(times) * round(float(np.median(np.diff(times))) / 10) / 100


def invalid_reasons(run, out):
    """Causes outside of the program only, as for the other recordings of the rig (docs/research/03, section 7.1).
    A bad result is never a reason."""
    lim, why = limits()["run_validity"], []
    if run["exit_code"]:
        error = out / "rig-error.txt"
        why.append(f"rig exit code {run['exit_code']}: {error.read_text().strip() if error.exists() else ''}")
    if not (out / "rec.wav").exists():
        return [*why, "no recording"]
    if set(run["block_ms"].values()) != {rig.BLOCK_MS}:
        why.append(f"the virtual devices made blocks of {run['block_ms']} ms, not {rig.BLOCK_MS}")
    if run["host_cpu"]["mean"] > lim["host_cpu_mean"]:
        why.append(f"host CPU {run['host_cpu']['mean']:.1%} on average, limit {lim['host_cpu_mean']:.0%}")
    if run["stall"] is None or run["stall"]["late_ms_max"] > lim["stall_ms"]:
        why.append(f"machine stalled: {run['stall']}, limit {lim['stall_ms']} ms")
    problems = json.loads((out / "proxy-stats.json").read_text())["problems"]
    if run["kind"] == "changes":
        # The talker leaves there and comes back.
        problems = [problem for problem in problems if problem != "a client was gone for a while"]
    why += [f"proxy: {problem}" for problem in problems]
    end = packets(out).get("end")
    # Its UDP is blocked, so no packet gets lost on the way to it. One that it drops itself, like the last one of a
    # talker who left, makes a hole, and then the packets cannot be made again.
    if end is None or end[0]["udp"]:
        why.append(f"the second listener did not get everything through the tunnel: {end}")
    return why + wrong_route(run, out)


def wrong_route(run, out):
    """The speech has to go the way that the recording is about."""
    try:
        heard = np.count_nonzero(read(out, run["route"]).ear) / SR
    except rig.RigError as e:
        return [str(e)]
    udp = by_udp(out)
    if run["route"] == "tunnel" and udp:
        return [f"{udp:.1f} s of speech went by UDP, which is blocked"]
    if run["route"] == "udp" and udp < 0.9 * heard:
        return [f"only {udp:.1f} s of {heard:.1f} s of speech went by UDP"]
    return []
