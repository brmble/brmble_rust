"""Many recordings of mutes: make them, and say what they show. See harness/mute/README.md."""

import json
import shutil
import sys
from collections import defaultdict
from concurrent.futures import ProcessPoolExecutor
from contextlib import nullcontext
from dataclasses import replace
from pathlib import Path
from textwrap import shorten

from . import mute, mute_rig, mute_young, rig
from .mute import GUARD, LIMITS, ROWS, YOUNG, judge, summary
from .report import _table

YOUNG_KIND = mute_young.KIND
NAMES = {
    "mute": ("mute", "unmute"),
    "changes": ("mute", "unmute"),
    "key": ("key down", "key up"),
    # Its unmutes come in a silence, so nobody can judge them. One that is over a limit is red all the same.
    YOUNG_KIND: ("mute",),
}
TITLES = {
    "mute": "Mute while speaking",
    "key": "Hold the talk key",
    "changes": "Everything else changes during a mute",
    YOUNG_KIND: "Mute right after somebody began to speak",
}


def young_plan(routes=mute_rig.ROUTES):
    """The recordings of mute_young.py that are in a session."""
    return [(YOUNG_KIND, route, mute_young.FINAL) for route in routes]


def plan(kinds=mute_rig.KINDS, routes=mute_rig.ROUTES, recordings=None):
    """(kind, route, number), so that a busy time of the machine does not hit one combination only."""
    return [
        (kind, route, number)
        for number in range(max(mute_rig.RECORDINGS.values()))
        for kind in kinds
        for route in routes
        if number < min(mute_rig.RECORDINGS[kind], recordings or number + 1)
    ]


def record_plan(root, runs, built, trial=None):
    """Makes every recording once. One that the machine spoilt is made again, a bad result never is.

    `trial` says why these recordings count for nothing. They are not made again, whatever happens.
    """
    root = Path(root)
    for i, (kind, route, number) in enumerate(runs):
        folder = root / f"{kind}-{route}-{number}"
        tries = [run for _, run in _runs(folder)]
        same = {"trial": trial, "tool": mute_rig.tool(), "brmble": built[0]}
        for run in tries:
            if other := [k for k, v in same.items() if run[k] != v]:
                raise rig.RigError(f"{folder} was made with another {', '.join(other)}. Use another folder")
        while not tries or (tries[-1]["invalid"] and not trial):
            if len(tries) >= rig.MAX_TRIES:
                raise rig.SpoiltSession(f"{folder.name} was invalid {len(tries)} times: the machine is too busy")
            rig.wait_for_quiet()
            out = folder / f"try{len(tries) + 1}"
            if out.exists():  # left by a session that was stopped
                shutil.rmtree(out)
            if kind == YOUNG_KIND:
                run = mute_young.record(out, number, route, built, trial)
            else:
                run = mute_rig.record(out, kind, route, number, built, trial)
            tries.append(run)
            state = "INVALID: " + "; ".join(run["invalid"]) if run["invalid"] else "valid"
            cpu = run["host_cpu"]["mean"]
            print(f"{folder.name}: {state}, CPU {cpu:.0%}, {len(runs) - i - 1} to go", file=sys.stderr, flush=True)


def _runs(root):
    """Every try that was finished, as (run.json, what is in it)."""
    return [(path, json.loads(path.read_text())) for path in sorted(Path(root).glob("**/try*/run.json"))]


def _events(folder):
    return judge(mute_rig.read(folder))


def report(root, jobs=1):
    from . import mute_session

    mute_session.refuse_sealed(root)
    found = _runs(root)
    if not found:
        raise ValueError(f"there are no recordings in {root}")
    combinations, bad, late, refused, judged = defaultdict(list), [], [], [], []
    for path, run in found:
        folder = path.parent
        name = f"{folder.parent.name}/{folder.name}"
        if run["invalid"]:
            refused.append({"recording": name, "why": run["invalid"]})
            # In a trial it is still of use to see what the judge says about it.
            if not run["trial"] or not _readable(folder):
                continue
        judged.append((name, run, folder))
    folders = [folder for *_, folder in judged]
    with ProcessPoolExecutor(jobs) if jobs > 1 else nullcontext() as pool:
        results = list(pool.map(_events, folders) if pool else map(_events, folders))
    for (name, run, _), events in zip(judged, results, strict=True):
        if run["kind"] == YOUNG_KIND:
            events = [_only_young(event) for event in events]
        combinations[run["kind"], run["route"]] += events
        bad += [
            {"recording": name, "event": e.name, "at": e.at, "over": e.over, "values": e.values, "notes": e.notes}
            for e in events
            if e.over and not e.not_judged
        ]
        late += [
            {
                "recording": name,
                "at": e.at,
                "lost": e.begins_late[0],
                "rule": e.begins_late[1],
                "on_top": e.on_top,
                "judged": not e.not_judged,
                "excused": e.is_excused,
            }
            for e in events
            if e.begins_late
        ]
    parts = {}
    for (kind, route), events in sorted(combinations.items()):
        if kind == YOUNG_KIND:
            planned = {"mute": sum(what == "mute" for _, what in mute_young.plans()[mute_young.FINAL]["commands"])}
        else:
            planned = dict.fromkeys(NAMES[kind], mute_rig.RECORDINGS[kind] * mute_rig.EVENTS[kind])
        parts[f"{kind} {route}"] = {"kind": kind, "route": route} | summary(events, planned)
    share = rig.invalid_share(found)
    # Every one of them, because 9 of 10 recordings can have enough events for a verdict.
    planned = {f"{kind}-{route}-{number}" for kind, route, number in plan() + young_plan()}
    there = [path.parent.parent.name for path, run in found if not run["invalid"]]
    missing, more = (
        sorted(planned - set(there)),
        sorted(name for name in there if name not in planned or there.count(name) > 1),
    )
    trials = sorted({run["trial"] for _, run in found if run["trial"]})
    tools, builds = {run.get("tool") for _, run in found}, {json.dumps(run["brmble"]) for _, run in found}
    why = []
    if trials:
        why.append(f"these recordings test the tool and count for nothing ({', '.join(trials)})")
    # What was recorded by a plan of before does not depend on the judge. The seal says which one may look at it.
    # Without a plan nothing was, also not what does not say by what it was made.
    by_plan = tools == {mute_session.plan_hash()} and tools != {None}
    if tools != {mute_rig.tool()} and not by_plan:
        why.append("they were made with another version of the judge or of the plan")
    if not by_plan and {run.get("young") for _, run in found if run["kind"] == YOUNG_KIND} - {mute_young.tool()}:
        why.append("the mutes right after somebody began to speak were made with another plan")
    if len(builds) > 1:
        why.append("they are of more than one build of Brmble")
    if not share["fit_for_a_verdict"] and not trials:
        why.append(f"the machine spoilt {share['invalid']} of {share['runs']} recordings")
    verdicts = {part["verdict"] for part in parts.values()}
    if missing:
        why.append(
            shorten(f"{len(missing)} of the {len(planned)} planned recordings are not there: {', '.join(missing)}", 200)
        )
    if more:
        why.append(shorten(f"{len(more)} recordings are not in the plan, or there twice: {', '.join(more)}", 200))
    if "none" in verdicts:
        why.append("too few events could be judged")
    return {
        # What is red stays red, also if other things are missing.
        "status": "no verdict" if trials else "red" if "red" in verdicts else "no verdict" if why else "green",
        "no_verdict_because": why,
        "limits": LIMITS["status"],
        "judge": mute_rig.tool(),
        "tool": sorted(tools, key=str),
        "brmble": [json.loads(build) for build in sorted(builds)],
        "sessions": share,
        "combinations": parts,
        "young": summary([e for events in combinations.values() for e in events], {})["young"],
        "over": bad,
        "begins_late": late,
        "refused": refused,
    }


def _only_young(event):
    """A mute that came later than planned says nothing about mutes right after somebody began to speak. If it is over a
    limit, that stays."""
    if event.name != "mute" or event.not_judged or event.over or (event.age is not None and event.age < YOUNG):
        return event
    return replace(event, not_judged="somebody spoke for longer already")


def _young(young):
    worst = ", ".join(f"{ROWS[row]['what']}: {value:.1f}" for row, value in young["worst"].items())
    return (
        f"{young['events']} of these, somebody had begun to speak less than {1000 * YOUNG:.0f} ms before. "
        f"Judged: {young['judged']}, over a limit: {young['red']}. The worst of them: {worst or 'nothing'}."
    )


def _begins_late(late):
    """At the top of the report, because nothing else says that more was lost there than the limit."""
    longest = max(x["on_top"] for x in late)
    rows = [
        (
            x["recording"],
            f"{x['at']:.2f}",
            f"**{x['lost']:.1f}**",
            f"{x['rule']:.1f}",
            f"**{x['on_top']:.2f}**",
            "yes" if x["judged"] else "**no**",
            "no" if x["excused"] else "**yes**",
        )
        for x in sorted(late, key=lambda x: -x["on_top"])
    ]
    excused, most = sum(x["excused"] for x in late), mute.MOST_ON_TOP
    limit = "There is no limit for these." if most is None else f"More than {most} ms on top of that is red."
    return (
        f"## {excused} times more speech was lost after an unmute than the limit, and it does not count\n\n"
        "Somebody spoke on through the mute, and softly right after it. As it was made, the program then begins late. "
        f"The owner decided that it stays so, with such a case known. **{limit}** The most that "
        f"was lost on top of what the program is made for: **{longest:.2f} ms**.\n\n"
        + _table(
            ("Recording", "Unmute, in s", "Lost, in ms", "As it was made", "On top of that", "Judged otherwise", "Red"),
            rows,
        )
    )


def _readable(folder):
    try:
        return bool(mute_rig.read(folder))
    except (rig.RigError, OSError, RuntimeError, IndexError):
        return False


def markdown(r):
    builds = ", ".join(build["commit"][:12] for build in r["brmble"])
    parts = [
        f"# Mute and the talk key: {r['status']}",
        f"Brmble {builds} talks to official Mumble. Judge: {r['judge'][:12]}. "
        f"Recorded by: {', '.join(tool[:12] if tool else 'no version' for tool in r['tool'])}. "
        f"Limits: {r['limits']}.",
    ]
    if r["no_verdict_because"]:
        parts.append("There is no full verdict:\n\n" + "\n".join(f"- {why}" for why in r["no_verdict_because"]))
    if r["begins_late"]:
        parts.append(_begins_late(r["begins_late"]))
    for part in r["combinations"].values():
        head = ("In ms, unless it says otherwise", "Limit", "Median", "Worst", "Over the limit")
        rows = [
            (
                ROWS[row]["what"],
                ROWS[row]["limit"],
                f"{v['median']:.1f}",
                f"{v['worst']:.1f}",
                f"{v['over']} of {v['events']}",
            )
            for row, v in part["rows"].items()
        ]
        parts += [f"## {TITLES[part['kind']]}, {part['route']}: {part['verdict']}", _table(head, rows)]
        rows = [
            (event, part["judged"][event], part["events"][event], cause or "-", number)
            for event in part["events"]
            for cause, number in part["not_judged"][event].items() or [("", 0)]
        ]
        parts.append(_table(("Event", "Judged", "Of", "Why the others were not", "How many"), rows))
        if part["young"]["events"]:
            parts.append(f"In {_young(part['young'])}")
    if r["young"]["events"]:
        parts += [
            "## All mutes right after somebody began to speak",
            f"In all kinds and routes: {_young(r['young'])}",
        ]
    if r["over"]:
        lines = []
        for e in r["over"]:
            values = ", ".join(f"{row} {e['values'][row]:.1f}" for row in e["over"])
            notes = f" ({'; '.join(e['notes'])})" if e["notes"] else ""
            lines.append(f"- {e['recording']}, {e['event']} at {e['at']:.2f} s: {values}{notes}")
        parts += ["## Over a limit", "\n".join(lines)]
    if r["refused"]:
        # The list of all stalls of a busy machine is long. All of it is in run.json.
        lines = [f"- {x['recording']}: {'; '.join(shorten(why, 160) for why in x['why'])}" for x in r["refused"]]
        parts += ["## Refused, because of the machine or the rig", "\n".join(lines)]
    parts.append(
        f"The guard is {GUARD} ms. Not covered: WASAPI, and the click in the real window together with real sound."
    )
    return "\n\n".join(parts) + "\n"
