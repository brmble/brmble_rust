"""Speech that is kept for one command, and what is written down before it is used.

These splits are kept: "proof" and every rehearsal are used once, and "false_alarms" gives totals only. Each has a file
in config/ with the log of every attempt. `corpus.load_vctk` asks `may_be_heard` for every sentence that it opens, and
`trials.rig_case` for every sentence in a recording. So it does not matter which program asks, or what it calls its
split: without an attempt that was written down first, this speech stays closed.
"""

import ast
import functools
import hashlib
import json
import os
import time
from contextlib import contextmanager
from pathlib import Path

from . import config, corpus

# The second rehearsal, and the three lists for after it. They are used in this order (docs/research/03, section 8.4,
# H).
NEXT = ("rehearsal-3", "rehearsal-4", "rehearsal-5")
REHEARSALS = ("rehearsal", *NEXT)
ONCE = ("proof", *REHEARSALS)  # splits that are used once, each by one command
COUNTED = "false_alarms"  # the split of that count. It starts with other sentences of the evaluation speakers
# Speakers of SLR83 to look at that collection with. They open after the freeze and the count. What came out is in
# config/check.json and config/check-2.json. The first check failed. The owner agreed to a second one on 2026-12-30,
# once, with speakers that were not used.
CHECK = "check-2"
CHECKS = ("check", CHECK)
COMMANDS = {"proof": "harness proof", COUNTED: "harness false-alarms", CHECK: "harness collection"} | dict.fromkeys(
    REHEARSALS, "harness rehearsal"
)
COUNT = "false_alarms_now"  # in limits.json: the count that is held against the frozen `false_alarms`
NOT_PASSED = "not passed"  # only a rehearsal can end like this: the owner chooses
VERDICTS = ("pass", "fail", NOT_PASSED)
OPENED = "BRMBLE_HARNESS_OPENED"  # the processes that a command starts have it too


class ProofError(RuntimeError):
    """Speech that is kept would be used in another way than declared."""


# --- the log -------------------------------------------------------------------------------------------


def path(split):
    return config.PATH.with_name(f"{split.replace('_', '-')}.json")


def declared(split="proof"):
    return json.loads(path(split).read_text(encoding="utf-8")) | {"split": split}


def save(d):
    path(d["split"]).write_text(json.dumps(d, indent=1) + "\n", encoding="utf-8", newline="\n")


def log(d, attempt, what):
    attempt["log"].append({"at": time.strftime("%Y-%m-%dT%H:%M:%S%z"), "what": what})
    save(d)


def judged(d):
    """The attempt that gave a verdict. None before that."""
    return next((a for a in d["attempts"] if a["result"] in VERDICTS), None)


def verdict(d):
    return (judged(d) or {}).get("result")


def rehearsed():
    """The last rehearsal with a verdict: (its split, that attempt), or None."""
    done = [(s, a) for s in REHEARSALS if (a := judged(declared(s)))]
    return done[-1] if done else None


# --- the lock ------------------------------------------------------------------------------------------


@contextmanager
def locked(split):
    """Only one at a time, from reading the declaration until its result is written. The lock lies beside the speech."""
    file = corpus.data_dir() / f"{split}.lock"
    file.parent.mkdir(parents=True, exist_ok=True)
    try:
        with file.open("x", encoding="utf-8") as f:
            f.write(f"process {os.getpid()} since {time.strftime('%Y-%m-%d %H:%M:%S')}")
    except FileExistsError:
        raise ProofError(
            f"`{COMMANDS[split]}` runs already: {file.read_text(encoding='utf-8')}. "
            f"If there is no such process any more, it crashed. Then delete {file}"
        ) from None
    try:
        yield
    finally:
        file.unlink()


@contextmanager
def opened(split):
    """Lets this process and those that it starts hear the split, while its log has an attempt without a result."""
    before = os.environ.get(OPENED)
    os.environ[OPENED] = split
    try:
        yield
    finally:
        os.environ.pop(OPENED) if before is None else os.environ.__setitem__(OPENED, before)


# --- who may hear what --------------------------------------------------------------------------------


@functools.cache
def _lists():
    return {s: {e["name"] for e in corpus.only_in(s)} for s in (*ONCE, COUNTED)}


def limits_sha256():
    """Hash of the content, so line endings and spaces do not matter."""
    return hashlib.sha256(json.dumps(json.loads(config.PATH.read_text()), sort_keys=True).encode()).hexdigest()


def next_list():
    """The declaration of the next rehearsal: the first without a verdict. The last one when all have one."""
    lists = [declared(s) for s in NEXT]
    return next((d for d in lists if not verdict(d)), lists[-1])


def _need_the_freeze():
    """The order of docs/research/03, section 8.4, H: review, freeze, count, this check, rehearsal."""
    from . import collection, proof  # they use this module

    lim, name = json.loads(config.PATH.read_text()), f"the speakers of `{CHECK}` are looked at after the freeze"
    if COUNT not in lim or next_list()["limits_sha256"] != limits_sha256():
        raise ProofError(f"{name} and the count, not before")
    try:
        proof.require_count(lim)
    except ProofError as e:
        raise ProofError(f"{name} and a count that holds: {e}") from None
    d = next_list()
    same_limits = d["collection_limits_sha256"] == collection.limits_sha256(collection.limits())
    if not same_limits or d["plan"] != proof.plan(d["split"]):
        raise ProofError(f"{name}, and that declares the limits of the check and the plan of the rehearsal")


def _open_now(split):
    attempts = declared(split)["attempts"] if os.environ.get(OPENED) == split else []
    return bool(attempts) and attempts[-1]["result"] is None


def may_be_heard(names):
    """Raise when one of these sentences is kept for a command that is not running."""
    for name in names:
        lists = [s for s, those in _lists().items() if name in those]
        speaker = name.split("_")[0]
        if any(speaker in corpus.speakers(s) for s in CHECKS):
            _need_the_freeze()
        # A sentence that no list has is closed as well when its speaker is kept.
        lists = lists or [s for s in ONCE if speaker in corpus.speakers(s)]
        if lists and not any(_open_now(s) or (s in ONCE and verdict(declared(s))) for s in lists):
            raise ProofError(f"{name} is kept for `{COMMANDS[lists[0]]}`, and nothing else may open it")


def allow(split, speakers=()):
    """Raise when a command would use speech that is kept for another one. This is before any work is done.

    The proof speakers are for `harness proof`, until there is a verdict, and those of the rehearsal in the same way for
    `harness rehearsal`. The speech of the count of false alarms is for `harness false-alarms`, which gives totals. Four
    of its speakers are in the rehearsal too, and nobody may see how one of them does.
    """
    if split == COUNTED:
        raise ProofError(f"this speech is only for the count of false alarms: by `{COMMANDS[COUNTED]}`")
    if split in CHECKS or any(set(speakers) & set(corpus.speakers(s)) for s in CHECKS):
        _need_the_freeze()
    for kept in ONCE:
        if (split == kept or set(speakers) & set(corpus.speakers(kept))) and not verdict(declared(kept)):
            raise ProofError(
                f"the {kept} speakers are still unused, and can be used once: by `{COMMANDS[kept]}`. "
                "Use --split calibration"
            )


# --- the instrument ------------------------------------------------------------------------------------


def instrument():
    """Hash of everything that makes a result: all code of the harness, comments aside, the rig, the versions of what it
    uses, and the limits. The proof has to be made with the instrument that was rehearsed.
    """
    here, root = Path(__file__).parent, Path(__file__).resolve().parents[2]
    h = hashlib.sha256()
    for p in sorted(here.glob("*.py")):
        h.update(f"{p.name}\n{ast.dump(ast.parse(p.read_text(encoding='utf-8')))}\n".encode())
    rig = (p for p in (root / "rig").rglob("*") if p.is_file() and "__pycache__" not in p.parts)
    for p in (*sorted(rig), root / "uv.lock"):
        # The ends of lines are not the same in every checkout.
        h.update(p.relative_to(root).as_posix().encode() + b"\n" + p.read_bytes().replace(b"\r\n", b"\n"))
    h.update(json.dumps(json.loads(config.PATH.read_text()), sort_keys=True).encode())
    return h.hexdigest()
