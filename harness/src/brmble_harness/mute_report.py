"""Many recordings of mutes: make them, and say what they show. See harness/mute/README.md."""

import json
import shutil
import sys
from collections import defaultdict
from pathlib import Path
from textwrap import shorten

from . import mute_rig, rig
from .mute import GUARD, LIMITS, ROWS, YOUNG, judge, summary
from .report import _table

NAMES = {"mute": ("mute", "unmute"), "changes": ("mute", "unmute"), "key": ("key down", "key up")}
TITLES = {
    "mute": "Mute while speaking",
    "key": "Hold the talk key",
    "changes": "Everything else changes during a mute",
}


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
            run = mute_rig.record(out, kind, route, number, built, trial)
            tries.append(run)
            state = "INVALID: " + "; ".join(run["invalid"]) if run["invalid"] else "valid"
            cpu = run["host_cpu"]["mean"]
            print(f"{folder.name}: {state}, CPU {cpu:.0%}, {len(runs) - i - 1} to go", file=sys.stderr, flush=True)


def _runs(root):
    """Every try that was finished, as (run.json, what is in it)."""
    return [(path, json.loads(path.read_text())) for path in sorted(Path(root).glob("**/try*/run.json"))]


def report(root):
    found = _runs(root)
    if not found:
        raise ValueError(f"there are no recordings in {root}")
    combinations, bad, refused = defaultdict(list), [], []
    for path, run in found:
        folder = path.parent
        name = f"{folder.parent.name}/{folder.name}"
        if run["invalid"]:
            refused.append({"recording": name, "why": run["invalid"]})
            # In a trial it is still of use to see what the judge says about it.
            if not run["trial"] or not _readable(folder):
                continue
        events = judge(mute_rig.read(folder))
        combinations[run["kind"], run["route"]] += events
        bad += [
            {"recording": name, "event": e.name, "at": e.at, "over": e.over, "values": e.values, "notes": e.notes}
            for e in events
            if e.over and not e.not_judged
        ]
    parts = {}
    for (kind, route), events in sorted(combinations.items()):
        planned = dict.fromkeys(NAMES[kind], mute_rig.RECORDINGS[kind] * mute_rig.EVENTS[kind])
        parts[f"{kind} {route}"] = {"kind": kind, "route": route} | summary(events, planned)
    share = rig.invalid_share(found)
    missing = [f"{k} {r}" for k in mute_rig.KINDS for r in mute_rig.ROUTES if f"{k} {r}" not in parts]
    trials = sorted({run["trial"] for _, run in found if run["trial"]})
    tools, builds = {run["tool"] for _, run in found}, {json.dumps(run["brmble"]) for _, run in found}
    why = []
    if trials:
        why.append(f"these recordings test the tool and count for nothing ({', '.join(trials)})")
    if tools != {mute_rig.tool()}:
        why.append("they were made with another version of the judge or of the plan")
    if len(builds) > 1:
        why.append("they are of more than one build of Brmble")
    if not share["fit_for_a_verdict"] and not trials:
        why.append(f"the machine spoilt {share['invalid']} of {share['runs']} recordings")
    verdicts = {part["verdict"] for part in parts.values()}
    if missing:
        why.append(f"there is nothing of {', '.join(missing)}")
    if "none" in verdicts:
        why.append("too few events could be judged")
    return {
        # What is red stays red, also if other things are missing.
        "status": "no verdict" if trials else "red" if "red" in verdicts else "no verdict" if why else "green",
        "no_verdict_because": why,
        "limits": LIMITS["status"],
        "tool": sorted(tools),
        "brmble": [json.loads(build) for build in sorted(builds)],
        "sessions": share,
        "combinations": parts,
        "over": bad,
        "refused": refused,
    }


def _readable(folder):
    try:
        return bool(mute_rig.read(folder))
    except (rig.RigError, OSError, RuntimeError, IndexError):
        return False


def markdown(r):
    builds = ", ".join(build["commit"][:12] for build in r["brmble"])
    parts = [
        f"# Mute and the talk key: {r['status']}",
        f"Brmble {builds} talks to official Mumble. Judge and plan: {', '.join(tool[:12] for tool in r['tool'])}. "
        f"Limits: {r['limits']}.",
    ]
    if r["no_verdict_because"]:
        parts.append("There is no full verdict:\n\n" + "\n".join(f"- {why}" for why in r["no_verdict_because"]))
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
        if (young := part["young"])["events"]:
            worst = ", ".join(f"{ROWS[row]['what']}: {value:.1f}" for row, value in young["worst"].items())
            parts.append(
                f"In {young['events']} of these, somebody had begun to speak less than {1000 * YOUNG:.0f} ms before. "
                f"Judged: {young['judged']}, over a limit: {young['red']}. The worst of them: {worst or 'nothing'}."
            )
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
