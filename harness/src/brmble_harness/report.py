"""Write report.json for programs and a short report.md for people."""

import json
from pathlib import Path


def write(out, result, text):
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "report.json").write_text(json.dumps(result, indent=1, default=_plain), encoding="utf-8", newline="\n")
    (out / "report.md").write_text(text, encoding="utf-8", newline="\n")
    return out


def _plain(v):
    return v.item() if hasattr(v, "item") else str(v)


def _table(head, rows):
    lines = ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
    return "\n".join(lines + ["| " + " | ".join(str(c) for c in r) + " |" for r in rows])


def _rate(t):
    if not t or not t["trials"]:
        return "-"
    low, high = t["interval_95"]
    each = f", {t['each'][0]}/{t['each'][1]} events" if t["each"][1] else ""
    return f"{t['found']}/{t['trials']} ({low:.0%}-{high:.0%}){each}"


def fault_table(faults):
    from .trials import CONTROLS, INFORMATION

    by = {}
    for t in faults:
        by.setdefault(t["fault"], {})[t["where"]] = t
    rows = []
    for name, w in by.items():
        role = "must stay quiet" if name in CONTROLS else "reported only" if name in INFORMATION else "must be found"
        rows.append((name, role, _rate(w.get("offline")), _rate(w.get("rig"))))
    rows.sort(key=lambda r: ("must be found", "must stay quiet", "reported only").index(r[1]))
    return _table(("Fault", "Role", "Offline, found (95% interval)", "In recordings"), rows)


def selftest_md(r):
    failed = [g for g in r["gates"] if not g["pass"]]
    parts = [
        f"# Self-test: {r['status']}",
        f"{len(r['gates']) - len(failed)} of {len(r['gates'])} gates passed in {r['seconds']:.0f} s. "
        f"Recordings: {len(r['recordings'])}. Audio for false alarms: {r['false_alarms']['hours']} hours.",
    ]
    if failed:
        rows = [(g["id"], g["value"], g["limit"], f"`{g['repro'][0]}`" if g["repro"] else "") for g in failed]
        parts += ["## Failed gates", _table(("Gate", "Value", "Limit", "Repeat one case"), rows)]
    parts += ["## Faults", fault_table(r["faults"])]
    parts += ["## Not covered yet", "\n".join(f"- {k}: {v}." for k, v in r["not_covered"].items())]
    parts += ["## False alarms on audio that is good by construction", false_alarm_table(r["false_alarms"])]
    if r["clean_mumble"]:
        kinds = list(next(iter(r["clean_mumble"].values()))["counts"])
        rows = [(v, round(x["hours"], 2), *(x["counts"][k] for k in kinds)) for v, x in r["clean_mumble"].items()]
        parts += ["The same counts in the untouched recordings of Mumble. These may be real:"]
        parts += [_table(("Variant", "Hours", *kinds), rows)]
    rows = [(f, v["visqol"], v["plcmos"]) for f, v in r["perceptual"].items()]
    parts += ["## Perceptual scores, mean per fault", _table(("Fault", "ViSQOL", "PLCMOS"), rows)]
    return "\n\n".join(parts) + "\n"


def false_alarm_table(heard):
    rows = [
        (k, v["count"], v["per_hour"], v["upper_95_per_hour"], v["allowed_in_one_hour"])
        for k, v in heard["kinds"].items()
    ]
    return _table(("Detector", "Count", "Per hour", "Upper 95% limit", "Allowance per hour"), rows)


def baseline_md(r):
    parts = [
        "# Mumble against Mumble",
        "Measured in the container rig with client and server 1.5.939. Delay is indicative; Windows decides.",
        "{invalid} of {runs} runs were invalid because of the machine ({share:.0%}, a session with a verdict may have "
        "{allowed:.0%}).".format(**r["session"]),
    ]
    rows = []
    for v, x in r["variants"].items():
        d, c = x["delay_of_run_medians"], x["counts"]
        rows.append((
            v, x["runs"], f"{d['mean']:.1f} (sd {d['sd']}, {d['min']:.1f}-{d['max']:.1f})",
            f"{x['delay_p95_worst_run']:.1f}",
            f"{x['visqol']['mean']:.2f}", f"{x['plcmos']['mean']:.2f}", c["gap"], c["discontinuity"], c["delay_jump"],
            c["mismatch"], x["events_per_minute"],
        ))  # fmt: skip
    head = "Variant|Runs|Run median delay ms|Worst p95|ViSQOL|PLCMOS|Gaps|Discont.|Jumps|Mismatch|Events/min".split("|")
    parts.append(_table(head, rows))
    for v, x in r["variants"].items():
        parts.append(f"**{v}**, medians per run: {', '.join(f'{m:.1f}' for m in x['delay_median_per_run'])} ms.")
        if silent := x["without_output"]:
            parts.append(
                f"**{v}: no output at all in {len(silent)} of {x['runs']} runs**: {', '.join(silent)}. "
                "They have no delay, and the lowest scores."
            )
    rows = []
    for v, x in r["variants"].items():
        for m, y in x["against_itself"].items():
            both = "" if "not_worse" not in y else "yes" if y["not_worse"] and y["not_worse_reversed"] else "no"
            rows.append(
                (
                    v,
                    m,
                    y["n"],
                    ", ".join(f"{n} {k}{'s' * (n != 1)}" for k, n in y["levels"].items()),
                    y["mean"],
                    f"{y['low']} to {y['high']}",
                    y["sd"],
                    both,
                    y.get("pairs_needed", ""),
                )
            )
    head = "Variant|Measure|Pairs|Drawn by|Mean difference|95% interval|sd|Within 0.10 both ways|Pairs needed".split(
        "|"
    )
    parts += [
        "## Same speech, two runs",
        _table(head, rows),
        "`Pairs needed` is the sample size for the A-against-A gate of docs/research/03, section 8.2, item 3, with "
        "the spread measured here. That gate belongs to milestone 1; this table only shows the spread.",
    ]
    return "\n\n".join(parts) + "\n"
