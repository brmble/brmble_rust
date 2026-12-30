"""A session of mute recordings, by a plan that was fixed before the first of them. See harness/mute/README.md.

The recordings are made before the judge and the account are final. So this only records, looks at the signs that say
whether the machine spoilt a recording, writes down the hash of every file, and shows nothing of what is in them. The
judge and the account refuse the folder until it is opened, and that needs their frozen versions.
"""

import hashlib
import json
import os
import random
import stat
import sys
import tempfile
import time
import uuid
from pathlib import Path

from . import mute_account, mute_report, mute_rig, mute_young, rig
from .config import PATH as LIMITS
from .config import limits
from .signals import SR

# This is the third. What the second one was judged by is in the history of this file, and cannot open it any more.
NUMBER, NAME = 3, "third"
PLAN = mute_rig.FOLDER / f"session{NUMBER}.json"
# The hash of every file that was recorded. It is committed right after the last recording, before the tools are final.
FILES = mute_rig.FOLDER / f"session{NUMBER}-files.json"
# The versions of the plan, the judge and the account that may open it. Made after the recordings.
FROZEN = mute_rig.FOLDER / f"session{NUMBER}-frozen.json"
SEALED, OPENED, BROKE_OFF = "sealed.json", "opened.json", "broke-off.txt"
# Which recording each fault gets, as in the README. Two for 3 and 8: the machine spoilt those in the first session.
FAULTS = {
    1: [("mute", "udp", 0)],
    2: [("mute", "tunnel", 1)],
    3: [("mute", "udp", 2), ("mute", "tunnel", 2)],
    4: [("key", "udp", 0)],
    5: [("changes", "udp", 0)],
    6: [("mute", "udp", 3)],
    7: [("mute", "tunnel", 3)],
    8: [("mute", "udp", 4), ("mute", "tunnel", 4)],
}
GIVEN = {"in.wav": "sound", "plan.txt": "commands", "trace.json": "network"}
ABOUT = (
    f"The recordings of the {NAME} session, in this order. Fixed before the first one. See README.md. The sentences "
    "and the moments are those of the second session, because there is too little speech for others. The good program "
    "is 4d19102 of main. Its code is that of the release v0.1.0-test.37 (6b766bd): only one line in CLAUDE.md is "
    "between them."
)
RULE = (
    "A recording is invalid only by a sign about the machine: the load, a stall, blocks of another size, a "
    "program that stopped, a click or a file that is not there, a problem in the proxy, a listener that missed "
    "packets, or speech that went by the wrong route. Then it is made again at once, until there are as many "
    "tries as `tries` says. After that it counts as missing. Every try stays in the report with its reason. What "
    "was heard is never a reason."
)


def _hash(data):
    return hashlib.sha256(data).hexdigest()


def plan_hash():
    """None before the plan is fixed."""
    # The same on every system, whatever git does with line ends there.
    return _hash(PLAN.read_text(encoding="utf-8").encode()) if PLAN.exists() else None


def plan():
    if not PLAN.exists():
        raise rig.RigError(f"the {NAME} session has no plan yet: there is no {PLAN.name}")
    return json.loads(PLAN.read_text(encoding="utf-8"))


def _signs():
    return {**limits()["run_validity"], "block_ms": rig.BLOCK_MS, "tries": rig.MAX_TRIES, "rule": RULE}


def _given(kind, route, number):
    """The hashes of what the talker gets: the sound, the commands and the network."""
    source = mute_young.make(number) if kind == mute_young.KIND else mute_rig.make(kind, number)
    with tempfile.TemporaryDirectory() as folder:
        mute_rig.write_given(Path(folder), route, *source)
        hashes = {what: _hash((Path(folder) / name).read_bytes()) for name, what in GIVEN.items()}
    return hashes | {"seconds": round(len(source[0]) / SR, 3)}


def _program(commit):
    build, programs = mute_rig.build(commit)
    return build | {"encoder": _hash((programs / mute_rig.ENCODER).read_bytes())}


def _image():
    name = mute_rig.ensure_image()
    return {"name": name, "id": rig.docker("image", "inspect", "--format", "{{.Id}}", name).stdout.strip()}


def write_plan(good, faults):
    """`good` is the commit of the program, and `faults` are those of the broken ones, 1 to 8 in this order."""
    programs = {"good": good} | {f"fault {n}": commit for n, commit in zip(FAULTS, faults, strict=True)}
    runs = [("good", run) for run in mute_report.plan() + mute_report.young_plan()]
    runs += [(f"fault {n}", run) for n, some in FAULTS.items() for run in some]
    recordings = []
    for program, (kind, route, number) in runs:
        folder = f"{program.replace(' ', '-')}/{kind}-{route}-{number}"
        warm = round(random.Random(f"mute session {NUMBER}/{folder}").uniform(2, 5), 3)
        about = {"folder": folder, "program": program, "kind": kind, "route": route, "number": number, "warm": warm}
        recordings.append(about | _given(kind, route, number))
    made = {
        "about": ABOUT,
        "programs": {name: _program(commit) for name, commit in programs.items()},
        "image": _image(),
        "invalid": _signs(),
        "recordings": recordings,
    }
    PLAN.write_text(json.dumps(made, indent=1) + "\n", encoding="utf-8", newline="\n")
    return plan_hash()


def check_plan():
    """Is everything here still as the plan says? Raises if not, before anything is recorded."""
    fixed = plan()
    for name, program in fixed["programs"].items():
        if _program(program["commit"]) != program:
            raise rig.RigError(f"the program {name} is not the one in the plan")
    for what, now in (("image", _image()), ("invalid", _signs())):
        if fixed[what] != now:
            raise rig.RigError(f"{what} is {now}, and not {fixed[what]} as in the plan")
    for one in fixed["recordings"]:
        given = _given(one["kind"], one["route"], one["number"])
        if other := [what for what, value in given.items() if one[what] != value]:
            raise rig.RigError(f"{one['folder']} would get another {', '.join(other)} than in the plan")
    return fixed


def record(root):
    """Makes every recording of the plan that is not there yet, and seals it. Says no more about one than whether it is
    valid: a reason can have an amount in it, and that is for the report.

    The folder is sealed before the first one, and a try is written down before it begins. So one that breaks off, or
    during which this program is stopped, counts as a try and stays, with what it left."""
    root, fixed, made_by = Path(root).resolve(), check_plan(), plan_hash()
    note = root / SEALED
    sealed = json.loads(note.read_text()) if note.exists() else {"plan": made_by, "tries": []}
    if sealed["plan"] != made_by:
        raise rig.RigError(f"{root} was made by another plan. Use another folder")
    if (root / OPENED).exists():
        raise rig.RigError(f"{root} was opened. Nothing may be added to it any more")
    _write(note, sealed)
    if stopped := [t for t in sealed["tries"] if "files" not in t]:
        _wait_for_containers()
        for t in stopped:
            _broke_off(root, t, "the session ended during this try")
        _write(note, sealed)
    in_a_row = 0
    for i, one in enumerate(fixed["recordings"]):
        while True:
            tries = [t for t in sealed["tries"] if t["folder"] == one["folder"]]
            if (tries and tries[-1]["valid"]) or len(tries) >= fixed["invalid"]["tries"]:
                break
            rig.wait_for_quiet()
            this = {"folder": one["folder"], "try": f"try{len(tries) + 1}", "valid": False}
            out = root / this["folder"] / this["try"]
            if out.exists():
                raise rig.RigError(f"{out} is there, and nobody wrote down that it was made")
            sealed["tries"].append(this)
            _write(note, sealed)
            try:
                this["valid"] = not _record(out, one, fixed, made_by)["invalid"]
                this["files"], in_a_row = _seal(out), 0
            except Exception as error:  # noqa: BLE001 - whatever it is, the try was made and counts
                _broke_off(root, this, f"{type(error).__name__}: {error}")
                in_a_row += 1
            _write(note, sealed)
            left = len(fixed["recordings"]) - i - 1
            said = "ok" if this["valid"] else "invalid"
            print(f"{one['folder']}: {said}, {left} to go", file=sys.stderr, flush=True)
            if in_a_row > 1:
                # Something is wrong with the machine, and it would only use up the tries of all the others.
                raise rig.RigError(f"two tries in a row broke off. {BROKE_OFF} in their folders says why")
    return _write(FILES, sealed)


def _broke_off(root, this, why):
    """Writes down a try that has no outcome, and keeps what it left. Its run.json gets another name, if there is one,
    so that nothing takes it for a recording."""
    out = root / this["folder"] / this["try"]
    out.mkdir(parents=True, exist_ok=True)
    if (out / "run.json").exists():
        (out / "run.json").rename(out / "run-broke-off.json")
    if not (out / BROKE_OFF).exists():
        (out / BROKE_OFF).write_text(why + "\n", encoding="utf-8", newline="\n")
    this |= {"valid": False, "why": "broke off", "files": _seal(out)}


def _wait_for_containers():
    """After a stop the container goes on until its recording ends, and writes in the folder until then."""
    for _ in range(60):
        if not rig.docker("ps", "--filter", "name=brmble-app-mute-", "--format", "{{.Names}}").stdout.strip():
            return
        time.sleep(10)
    raise rig.RigError("a container of the session that was stopped is still running")


def _record(out, one, fixed, made_by):
    build = fixed["programs"][one["program"]]
    built = {k: build[k] for k in ("commit", "sha256")}, mute_rig.build(build["commit"])[1]
    trial = None if one["program"] == "good" else f"{one['program']} on purpose"
    how = {"warm": one["warm"], "made_by": made_by}
    if one["kind"] == mute_young.KIND:
        run = mute_young.record(out, one["number"], one["route"], built, trial, **how)
    else:
        run = mute_rig.record(out, one["kind"], one["route"], one["number"], built, trial, **how)
    for name, what in GIVEN.items():
        if _hash((out / name).read_bytes()) != one[what]:
            raise rig.RigError(f"{one['folder']} got another {what} than in the plan")
    return run


def _seal(out):
    """The hash of every file in the folder. Nobody can write in them by accident any more."""
    hashes = _hashes(out)
    for name in hashes:
        (out / name).chmod(stat.S_IREAD | stat.S_IRGRP | stat.S_IROTH)
    return hashes


def _hashes(out):
    return {p.relative_to(out).as_posix(): _hash(p.read_bytes()) for p in sorted(out.rglob("*")) if p.is_file()}


def _write(path, what):
    """Returns the hash of the file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(what, indent=1) + "\n"
    path.write_text(text, encoding="utf-8", newline="\n")
    return _hash(text.encode())


def instrument():
    """The hash of all that has a part in a verdict: all code of the harness, its limits, the images and the versions of
    what it uses. The hashes of the judge and of the account only say which of the two changed."""
    package, root = Path(__file__).parent, rig.ROOT
    files = [*sorted(package.glob("*.py")), LIMITS, root / "pyproject.toml", root / "uv.lock"]
    files += sorted(path for path in mute_rig.FOLDER.iterdir() if path.suffix not in (".md", ".json"))
    files += [mute_rig.FOLDER / name for name in ("limits.json", "young.json")]
    parts = []
    # The same on every system, whatever git does with line ends there. Paths themselves have another order on Windows,
    # where capitals do not count, and the judge runs in a container.
    for name, path in sorted((path.relative_to(root).as_posix(), path) for path in files):
        parts += [name, path.read_text(encoding="utf-8")]
    return _hash("\0".join(parts).encode())


def tools():
    return {
        "plan": plan_hash(),
        "judge": mute_rig.tool(),
        "account": mute_account.tool(),
        "harness": instrument(),
    }


def list_hash(path):
    """Of a list of files, the same on every system, whatever git does with line ends there."""
    return _hash(path.read_text(encoding="utf-8").encode())


def as_opened(root):
    """What an opening writes down: the versions of the tools, and the list of files that was checked."""
    return tools() | {"files": list_hash(root / SEALED)}


def open_sealed(root):
    """From here on the judge and the account may look at the recordings, with the versions in FROZEN and no other. This
    can be done once."""
    root = Path(root).resolve()
    twice = f"{root} was opened already, and it opens only once"
    if (root / OPENED).exists():
        raise rig.RigError(twice)
    if not FROZEN.exists() or json.loads(FROZEN.read_text(encoding="utf-8")) != tools():
        raise rig.RigError(f"the judge, the account and the plan have to be those of {FROZEN.name}")
    opened, sealed = as_opened(root), json.loads((root / SEALED).read_text(encoding="utf-8"))
    if opened["files"] != list_hash(FILES) or sealed["plan"] != plan_hash():
        raise rig.RigError(f"{root} is not the session of {FILES.name}")
    for one in sealed["tries"]:
        if _hashes(root / one["folder"] / one["try"]) != one["files"]:
            raise rig.RigError(f"{one['folder']}/{one['try']} is not as it was recorded")
    # Whole or not at all, and only one of two that come at the same time: a link fails if the name is there already.
    new = root / f"{OPENED}.{uuid.uuid4().hex}"
    try:
        _write(new, opened)
        os.link(new, root / OPENED)
    except FileExistsError:
        raise rig.RigError(twice) from None
    finally:
        new.unlink(missing_ok=True)


def session_of(folder):
    """The folder of the session in which this folder is, or None."""
    folder = Path(folder).resolve()
    return next((parent for parent in (folder, *folder.parents) if (parent / SEALED).exists()), None)


def refuse_sealed(folder):
    """Raises if this folder is in, or has, a session that these versions of the tools may not look at, or a recording
    of it that is not as it was recorded. For right before each look at the recordings."""
    folder, known = Path(folder).resolve(), set()
    notes = [session_of(folder), *(note.parent for note in folder.glob(f"**/{SEALED}"))]
    for root in dict.fromkeys(filter(None, notes)):
        opened = json.loads((root / OPENED).read_text(encoding="utf-8")) if (root / OPENED).exists() else {}
        files = opened.pop("files", None)
        if opened != tools():
            raise rig.RigError(f"{root} is sealed. It opens only for the frozen versions of the tools")
        if files != list_hash(root / SEALED):
            raise rig.RigError(f"{root / SEALED} is not the list of files with which it was opened")
        for one in json.loads((root / SEALED).read_text(encoding="utf-8"))["tries"]:
            path = root / one["folder"] / one["try"]
            if folder in (path, *path.parents) or path in folder.parents:
                known.add(path)
                if _hashes(path) != one["files"]:
                    raise rig.RigError(f"{one['folder']}/{one['try']} is not as it was recorded")
    if plan_hash() is None:
        return
    for path in folder.glob("**/run.json"):
        if path.parent not in known and json.loads(path.read_text()).get("tool") == plan_hash():
            raise rig.RigError(f"{path.parent} is by the plan of the session, and not in its folder")
