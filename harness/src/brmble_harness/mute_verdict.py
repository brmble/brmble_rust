"""The verdict over all recordings of a session by a plan, by the three rules in harness/mute/README.md.

It lets the judge and the account look at the recordings of each program, once, and writes down the hash of every report
that they give. Then it counts. It says nothing that is not in those reports.
"""

import json
from pathlib import Path

from . import mute_check, mute_session, rig
from .report import _table

REPORTS = {"judge": "report.json", "account": "account/report.json"}
JUDGED = "judged.json"  # the hashes of the reports of every program that was looked at
GOOD = ("good", "good, except for the packets that are named")
# What the judge has to be red about for each fault, as in the README.
EVENTS = {1: "mute", 2: "mute", 3: "unmute", 4: "key up", 5: "mute", 6: "unmute", 7: "mute", 8: "unmute"}


def run(root, jobs=1):
    """The verdict. What was looked at before is not looked at once more, so this can go on after it was stopped."""
    root = Path(root).resolve()
    if not (root / mute_session.SEALED).exists():
        raise rig.RigError(f"{root} is not a session by a plan")
    note = root / JUDGED
    judged = json.loads(note.read_text(encoding="utf-8")) if note.exists() else {}
    for name in dict.fromkeys(one["folder"].split("/")[0] for one in mute_session.plan()["recordings"]):
        reports = {what: root / name / path for what, path in REPORTS.items()}
        if name not in judged:
            # Of a try to judge that was stopped, if there is anything.
            for path in reports.values():
                path.unlink(missing_ok=True)
            codes = mute_check.run(root / name, jobs)
            if lost := [what for what, path in reports.items() if not path.exists()]:
                raise rig.RigError(f"{name}: no report of the {' and the '.join(lost)}")
            written = {what: path.read_bytes() for what, path in reports.items()}
            for what, data in written.items():
                status = json.loads(data)["status"]
                if codes[what] != mute_check.exit_code(what, status):
                    raise rig.RigError(f"{name}: the {what} says {status}, and its command ended with {codes[what]}")
            judged[name] = {what: mute_session._hash(data) for what, data in written.items()}
            mute_session._write(note, judged)
        else:
            _reports(root, name, judged[name])
    mute_session.refuse_sealed(root)
    return outcome(root, judged)


def _reports(root, name, hashes):
    """The reports about one program. What is read here is what is checked, and nothing is read a second time."""
    paths = {what: root / name / path for what, path in REPORTS.items()}
    data = {what: path.read_bytes() for what, path in paths.items() if path.exists()}
    if {what: mute_session._hash(one) for what, one in data.items()} != hashes:
        raise rig.RigError(f"a report of {name} is not as it was written")
    return {what: json.loads(one) for what, one in data.items()}


def outcome(root, judged):
    plan, sealed = mute_session.plan(), json.loads((root / mute_session.SEALED).read_text(encoding="utf-8"))
    if mute_session.list_hash(root / mute_session.SEALED) != mute_session.list_hash(mute_session.FILES):
        raise rig.RigError(f"{root} is not the session of {mute_session.FILES.name}")
    tools = mute_session.tools()
    reports = {name: _reports(root, name, hashes) for name, hashes in judged.items()}
    for name, report in reports.items():
        if (report["judge"]["judge"], report["account"]["tool"]) != (tools["judge"], tools["account"]):
            raise rig.RigError(f"the reports of {name} are of another version of the tools")
    valid = {t["folder"]: t["try"] for t in sealed["tries"] if t["valid"]}
    missing = [one["folder"] for one in plan["recordings"] if one["folder"] not in valid]
    faults = []
    for one in plan["recordings"]:
        if one["program"] == "good" or one["folder"] not in valid:
            continue
        name, recording = one["folder"].split("/")
        number, of = int(one["program"].split()[1]), f"{recording}/{valid[one['folder']]}"
        over = [x["event"] for x in reports[name]["judge"]["over"] if x["recording"] == of]
        account = next((a for a in reports[name]["account"]["accounts"] if a["recording"] == of), {})
        found = len(account.get("outside", [])) + len(account.get("from_closed", []))
        row = {"fault": number, "recording": recording, "event": EVENTS[number], "over": over.count(EVENTS[number])}
        faults.append(row | {"found": found, "good": bool(row["over"] and found)})
    good = reports["good"]
    rules = {
        "the judge is green": good["judge"]["status"] == "green",
        "the account is good": good["account"]["status"] in GOOD,
        "both find the fault in every recording of a broken program": bool(faults)
        and all(row["good"] for row in faults)
        and not missing,
    }
    red = good["judge"]["status"] == "red" or good["account"]["status"] == "found"
    return {
        "status": "red" if red else "green" if all(rules.values()) else "no verdict",
        "rules": rules,
        "judge": good["judge"]["status"],
        "account": good["account"]["status"],
        "begins_late": good["judge"]["begins_late"],
        "another_start": good["account"]["another_start"],
        "faults": faults,
        "missing": missing,
        "tries": len(sealed["tries"]),
        "invalid": [f"{t['folder']}/{t['try']}" for t in sealed["tries"] if not t["valid"]],
        "tools": tools,
        "files": mute_session.list_hash(mute_session.FILES),
        "reports": judged,
    }


def _named(r):
    """What counts as good since the owner decided so, with the outcome of the second session known."""
    late, lines = [x for x in r["begins_late"] if x["excused"]], []
    if late:
        lines.append(f"- Unmutes in the middle of a sentence that lost more than the limit: **{len(late)}**.")
        for x in sorted(late, key=lambda x: x["rule"] - x["lost"]):
            lines.append(
                f"  - {x['recording']} at {x['at']:.2f} s: lost **{x['lost']:.1f} ms**. As it was made it loses "
                f"{x['rule']:.1f}, so **{x['lost'] - x['rule']:.1f} ms** is on top of that."
            )
    if r["another_start"]:
        lines.append(
            f"- Packets that could have begun a bit too early, with every bit the same: **{r['another_start']}**."
        )
    return lines and "Not counted against the program, by two decisions of the owner. See the reports:\n\n" + "\n".join(
        lines
    )


def markdown(r):
    rows = [(rule, "yes" if good else "**no**") for rule, good in r["rules"].items()]
    faults = [
        (x["fault"], x["recording"], x["event"], x["over"], x["found"], "yes" if x["good"] else "**no**")
        for x in r["faults"]
    ]
    head = ("Fault", "Recording", "Has to be over a limit", "Times over it", "Packets the account found", "Both")
    versions = [(what, f"`{value[:12]}`") for what, value in (r["tools"] | {"recordings": r["files"]}).items()]
    for name, of in r["reports"].items():
        versions += [(f"report of {name}, {what}", f"`{value[:12]}`") for what, value in of.items()]
    parts = [
        f"# The {mute_session.NAME} session: {r['status']}",
        f"The judge says {r['judge']} about the good program, and the account {r['account']}.",
        _table(("Rule", "True"), rows),
        _named(r),
        "## Programs that are broken on purpose",
        _table(head, faults),
        f"{r['tries']} tries, of which the machine spoilt {len(r['invalid'])}: {', '.join(r['invalid']) or 'none'}.",
        r["missing"] and f"No valid recording: {', '.join(r['missing'])}.",
        "## Versions",
        _table(("What", "Hash"), versions),
    ]
    return "\n\n".join(filter(None, parts)) + "\n"
