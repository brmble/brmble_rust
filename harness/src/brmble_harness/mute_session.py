"""The second session of mute recordings, by a plan that was fixed before the first of them. See harness/mute/README.md.

The recordings are made before the judge and the account are final. So this only records, looks at the signs that say
whether the machine spoilt a recording, writes down the hash of every file, and shows nothing of what is in them. The
judge and the account refuse the folder until it is opened, and that needs their frozen versions.
"""

import hashlib
import json
import random
import shutil
import stat
import sys
import tempfile
from pathlib import Path

from . import mute_account, mute_report, mute_rig, mute_young, rig
from .config import limits
from .signals import SR

PLAN = mute_rig.FOLDER / "session2.json"
# The hash of every file that was recorded. It is committed right after the last recording, before the tools are final.
FILES = mute_rig.FOLDER / "session2-files.json"
# The versions of the plan, the judge and the account that may open it. Made after the recordings.
FROZEN = mute_rig.FOLDER / "session2-frozen.json"
SEALED, OPENED = "sealed.json", "opened.json"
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
ABOUT = "The recordings of the second session, in this order. Fixed before the first one. See README.md."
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
    # The same on every system, whatever git does with line ends there.
    return _hash(PLAN.read_text(encoding="utf-8").encode())


def plan():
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
        warm = round(random.Random(f"mute session 2/{folder}").uniform(2, 5), 3)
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
    valid: a reason can have an amount in it, and that is for the report."""
    root, fixed, made_by = Path(root).resolve(), check_plan(), plan_hash()
    note = root / SEALED
    sealed = json.loads(note.read_text()) if note.exists() else {"plan": made_by, "tries": []}
    if sealed["plan"] != made_by:
        raise rig.RigError(f"{root} was made by another plan. Use another folder")
    if (root / OPENED).exists():
        raise rig.RigError(f"{root} was opened. Nothing may be added to it any more")
    for i, one in enumerate(fixed["recordings"]):
        while True:
            tries = [t for t in sealed["tries"] if t["folder"] == one["folder"]]
            if (tries and tries[-1]["valid"]) or len(tries) >= fixed["invalid"]["tries"]:
                break
            rig.wait_for_quiet()
            out = root / one["folder"] / f"try{len(tries) + 1}"
            if out.exists():  # left by a session that was stopped
                shutil.rmtree(out)
            valid = not _record(out, one, fixed, made_by)["invalid"]
            sealed["tries"].append({"folder": one["folder"], "try": out.name, "valid": valid, "files": _seal(out)})
            _write(note, sealed)
            left = len(fixed["recordings"]) - i - 1
            print(f"{one['folder']}: {'ok' if valid else 'invalid'}, {left} to go", file=sys.stderr, flush=True)
    return _write(FILES, sealed)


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


def tools():
    return {"plan": plan_hash(), "judge": mute_rig.tool(), "account": mute_account.tool()}


def open_sealed(root):
    """From here on the judge and the account may look at the recordings, with the versions in FROZEN and no other."""
    root = Path(root).resolve()
    if not FROZEN.exists() or json.loads(FROZEN.read_text(encoding="utf-8")) != tools():
        raise rig.RigError(f"the judge, the account and the plan have to be those of {FROZEN.name}")
    sealed = json.loads((root / SEALED).read_text())
    if sealed != json.loads(FILES.read_text(encoding="utf-8")) or sealed["plan"] != plan_hash():
        raise rig.RigError(f"{root} is not the session of {FILES.name}")
    for one in sealed["tries"]:
        if _hashes(root / one["folder"] / one["try"]) != one["files"]:
            raise rig.RigError(f"{one['folder']}/{one['try']} is not as it was recorded")
    _write(root / OPENED, tools())


def refuse_sealed(folder):
    """Raises if this folder is in, or has, a session that these versions of the tools may not look at."""
    folder = Path(folder).resolve()
    for note in [*(parent / SEALED for parent in (folder, *folder.parents)), *folder.glob(f"**/{SEALED}")]:
        opened = note.with_name(OPENED)
        if note.exists() and (not opened.exists() or json.loads(opened.read_text()) != tools()):
            raise rig.RigError(f"{note.parent} is sealed. It opens only for the frozen versions of the tools")
