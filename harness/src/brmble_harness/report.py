"""Write report.json for programs and a short report.md for people."""

import json
from pathlib import Path

from . import bare


def rounded(v):
    """For people. Every rule has been applied by now: nothing may be rounded before it is compared."""
    if isinstance(v, dict):
        return {k: rounded(x) for k, x in v.items()}
    if isinstance(v, list | tuple):
        return [rounded(x) for x in v]
    v = v.item() if hasattr(v, "item") else v
    return round(v, 4) if isinstance(v, float) else v


def write(out, result, text):
    """report.json comes last and all at once, so if it is there, the report is finished."""
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "report.md").write_text(text, encoding="utf-8", newline="\n")
    new = out / "report.json.new"
    new.write_text(json.dumps(rounded(result), indent=1, default=str), encoding="utf-8", newline="\n")
    new.replace(out / "report.json")
    return out


def _table(head, rows):
    lines = ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
    return "\n".join(lines + ["| " + " | ".join(str(c) for c in r) + " |" for r in rows])


def _rate(t):
    if not t or not t["trials"]:
        return "-"
    more = [f"{t['each'][0]}/{t['each'][1]} events"] if t["each"][1] else []
    more += [f"{way} {n}" for way, n in t["ways"].items()]
    more += [f"{t['apart']} apart"] if t.get("apart") else []
    return f"{t['found']}/{t['trials']}" + (f" ({', '.join(more)})" if more else "")


ROLES = ("must be found", "must stay quiet", "reported only")


MARK = {"passed": "", "failed": "**", "unproven": "_"}


def fault_table(rows):
    """One column per profile. A row that does not pass is bold, one that proves nothing is in italics."""
    from .selftest import DECIDING
    from .trials import CONTROLS, INFORMATION

    profiles, by = list(dict.fromkeys(t["profile"] for t in rows)), {}
    for t in rows:
        by.setdefault(t["fault"], {})[t["profile"]] = t
    out = []
    for name, w in by.items():
        role = ROLES[1] if name in CONTROLS else ROLES[2] if name in INFORMATION else ROLES[0]
        mark = {p: MARK[w[p]["state"]] if p in w else "" for p in profiles}
        out.append((name, role, *(mark[p] + _rate(w.get(p)) + mark[p] for p in profiles)))
    head = ("Fault", "Role", *(f"{p} (decides)" if p in DECIDING else p for p in profiles))
    return _table(head, sorted(out, key=lambda r: ROLES.index(r[1])))


def _labels(rows):
    """The rows of every profile that nobody may lean on, in words."""
    found = {}
    for t in rows:
        if t["label"]:
            found.setdefault((t["profile"], t["label"]), []).append(f"{t['fault']} ({_rate(t)})")
    told = [f"- **{p}: {label}:** {', '.join(names)}." for (p, label), names in sorted(found.items())]
    return "\n".join(told) or "Nothing, as far as there were enough speakers to say it."


# Whoever says something about Brmble with this instrument says this too.
ONLY_TUNED = "Compared with Mumble tuned for low latency. This says nothing about Mumble with its default settings."


def _rehearsal(x):
    if not x:
        return []
    return [
        f"**As a rehearsal of the proof: {x['result']}.** It proves nothing. Good enough is at most 3 misses in 120 "
        "pieces or 2 in 60 mixes for every gate that decides, with the scores, the counted false alarms and the median "
        "of the level within their limits. With one or two gates at 4 or 5 misses, or 3 in the mixes, it has not "
        "passed, and the owner chooses. Anything worse has failed.",
        *(["\n".join(f"- {w}" for w in x["why"])] if x["why"] else []),
    ]


def level_table(levels):
    rows = [
        (
            p,
            x["pieces"],
            f"{x['low']} to {x['high']}",
            _db(x["median_db"]),
            _db(x["softer_median_db"]),
            len(x["outside"]),
        )
        for p, x in levels.items()
    ]
    head = ("Profile", "Pieces", "Range, dB", "Median, dB", "Median with 4 dB less everywhere", "Pieces outside")
    return _table(head, rows)


def _db(v):
    return "-" if v is None else f"{v:.2f}"


def _levels(levels):
    if not levels:
        return []
    out = [f"{p}: {k} ({_db(v)} dB)" for p, x in levels.items() for k, v in x["outside"].items()]
    return [
        "## Level of the recordings of Mumble",
        level_table(levels),
        "Mumble has a volume control of its own. So the level of one piece by itself is only published, and the median "
        "of all has to be within the range. **It does not see a loss that is in both recordings of fewer than half of "
        "the pieces,** of one speaker for instance. Those outside the range: " + ("; ".join(out) or "none") + ".",
    ]


def selftest_md(r):
    from .selftest import DECIDING

    decide = [g for g in r["gates"] if g["decides"]]
    failed, few = ([g for g in decide if g["state"] == s] for s in ("failed", "unproven"))
    elsewhere = [g for g in r["gates"] if not g["decides"] and g["state"] == "failed"]
    parts = [
        f"# Self-test: {r['status']}",
        *_rehearsal(r.get("rehearsal")),
        f"Of {len(r['gates'])} gates {len(decide)} decide: everything in {' and '.join(DECIDING)}. "
        f"{len(decide) - len(failed) - len(few)} of those passed, {len(failed)} failed, and for "
        f"{len(few)} there were not enough speakers to prove what was found. It took {r['seconds']:.0f} s. "
        f"Mode: {r['mode']}. Speech: {r['speakers']} speakers of the {r['split']} split. "
        f"Recordings: {len(r['recordings'])}.",
        f"What it proves holds for a verdict that says: *{ONLY_TUNED}*",
    ]
    for title, these in (("## Failed gates", failed), ("## Failed, and only published", elsewhere)):
        if these:
            rows = [(g["id"], g["value"], g["limit"], f"`{g['repro'][0]}`" if g["repro"] else "") for g in these]
            parts += [title, _table(("Gate", "Value", "Limit", "Repeat one case"), rows)]
    parts += [
        "## Faults found, per profile",
        fault_table(r["faults"]),
        "Bold does not pass. In italics: at least 95% was right, but so few speakers cannot prove it. A skip of 10 ms "
        "counts with a click at the skip or with a jump, and the table says how often there was each. The level is "
        "judged by itself and beside the same speech: at 6 dB both have to find it, and at less one of them. By itself "
        "it counts only when the piece was within the range before. The others are apart: there it has to be found "
        "beside the same speech.",
        "A profile passes a row when at least 95% right is proven with 95% confidence, counted per speaker: with 64 "
        "speakers and 512 trials that allows 17 misses if all are of different speakers, and can be fewer if not. "
        "Mixes of talkers share speakers, so for them only the share is judged.",
        *_levels(r.get("levels")),
        "## What nobody may lean on",
        "By the same limit, also for the profiles that do not decide and for the faults that are only reported. No "
        "verdict about Brmble may rest on these, in that profile.",
        _labels(r["faults"]),
    ]
    ladder = r["clipping_ladder"]
    if ladder["found_of"]:
        head = [f"{low}-{high}" if high else f"{low} or more" for low, high in ladder["samples"]]
        rows = [(p, *(f"{a}/{n}" if n else "-" for a, n in v)) for p, v in ladder["found_of"].items()]
        parts += ["## Weakest clipping that is found, by samples cut in one word", _table(("Profile", *head), rows)]
    parts += ["## Not covered yet", "\n".join(f"- {k}: {v}." for k, v in r["not_covered"].items())]
    if r["clean"]:
        kinds = list(next(iter(r["clean"].values()))["counts"])
        rows = [(p, round(x["hours"], 2), *(x["counts"][k] for k in kinds)) for p, x in r["clean"].items()]
        parts += ["## Events in audio without a fault", _table(("Profile", "Hours", *kinds), rows)]
        parts += ["Those of a codec are false alarms. Those in recordings of Mumble may be real."]
        for p, x in r["clean"].items():
            if "mismatch_second_only" in x:
                own, every = x["mismatch_second_only"], x["counts"]["mismatch"]
                parts.append(
                    f"**Mismatches in {p} may not be compared with those in another profile.** Only there two "
                    f"detectors for swapped packets count, and {own} of these {every} were seen by the second one "
                    "only. That one is not to be trusted after a change of delay of more than 10 ms."
                )
    if r["perceptual"]:
        faults = list(next(iter(r["perceptual"].values())))
        rows = [(p, *(f"{v[f]['visqol']} / {v[f]['plcmos']}" for f in faults)) for p, v in r["perceptual"].items()]
        parts += ["## ViSQOL / PLCMOS, mean per fault", _table(("Profile", *faults), rows)]
        parts += ["The scores for clipping are information: only the detector decides about it."]
    return "\n\n".join(parts) + "\n"


def false_alarm_table(heard):
    rows = [
        (c, k, v["count"], v["per_hour"], v["speakers_with_one"], v["upper_95_per_hour"], v["allowed_in_one_hour"])
        for c, x in heard.items()
        for k, v in x["kinds"].items()
    ]
    head = "Codec|Detector|Count|Per hour|Speakers with one|Upper 95% limit|Allowance per hour".split("|")
    return _table(head, rows)


def baseline_md(r):
    parts = [
        "# Mumble against Mumble",
        "Measured in the container rig with client and server 1.5.939. Delay is indicative; Windows decides.",
        *(
            "Session {0}: {invalid} of {runs} runs were invalid because of the machine ({share:.0%}, a session with a "
            "verdict may have {allowed:.0%}).".format(name, **s)
            for name, s in r["sessions"].items()
        ),
    ]
    rows = []
    for v, x in r["variants"].items():
        d, c = x["delay_of_run_medians"], x["counts"]
        rows.append((
            v, x["runs"], f"{d['mean']:.1f} (sd {d['sd']}, {d['min']:.1f}-{d['max']:.1f})" if d else "not available",
            f"{x['delay_p95_worst_run']:.1f}" if d else "not available",
            f"{x['visqol']['mean']:.2f}", f"{x['plcmos']['mean']:.2f}", c["gap"], c["discontinuity"], c["delay_jump"],
            c["mismatch"], x["events_per_minute"],
        ))  # fmt: skip
    head = "Variant|Runs|Run median delay ms|Worst p95|ViSQOL|PLCMOS|Gaps|Discont.|Jumps|Mismatch|Events/min".split("|")
    parts.append(_table(head, rows))
    for v, x in r["variants"].items():
        if d := x["delay_median_per_run"]:
            parts.append(f"**{v}**, medians per run: {', '.join(f'{m:.1f}' for m in d)} ms.")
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


def _from_to(x, digits=1):
    return "-" if not x else f"{x['mean']:.{digits}f} ({x['min']:.{digits}f} to {x['max']:.{digits}f})"


SPREAD = ("min", "median", "max")


def _spread(x):
    return "-" if not x else ", ".join(f"{x[k]:.1f}" for k in SPREAD)


def _whole(x, hidden, keys=("mean", "min", "max")):
    """A delay with the block that the virtual device hides, see compare.blocks(). None if that is not known."""
    return {**x, **{k: x[k] + hidden for k in keys}} if x and hidden is not None else None


def _beside(n, series):
    """The last recording of a series, and those on a busy computer, have nothing beside them."""
    return "-" if series == "delay_alone" else "?" if n is None else n


def _starts(x):
    if not x:
        return "too few runs"
    return f"{'**no**' if x['chance'] < 0.05 else 'not ruled out'}, p {x['chance']:.3f}, sd {x['sd']:.1f}"


def _better(x, digits=2):
    return "-" if not x else f"{x['mean']:+.{digits}f} ({x['low']:+.{digits}f} to {x['high']:+.{digits}f}, n {x['n']})"


def _louder(x):
    """The gain over the recordings in which something was heard."""
    return f"{x['mean']:.1f} dB (n {x['n']})" if x else "unknown (n 0)"


def _in_mind(r):
    """What nobody may leave out who passes the first table on. So it stands right below it."""
    first, _, talks, _ = r["variants"].values()
    levels = [x["level_change_db"] for x in (first, talks)]
    parts = ["**Whoever passes this table on, passes this on too:**"]
    if why := r.get("why"):
        rows = [(name, _better(d.get("visqol")), _better(d.get("plcmos"))) for name, d in why["steps"].items()]
        scores = "; ".join(
            f"{name}: ViSQOL {s['visqol']['mean']:.2f}, PLCMOS {s['plcmos']['mean']:.2f}"
            for name, s in why["scores"].items()
        )
        parts += [
            "1. **Where the difference in score with Brmble as the talker comes from.** The same speech also went "
            "through Opus alone, without any client. The scores punish every change to the voice, also one that "
            "people like, such as making it louder. Brmble does nothing to the voice until milestone 6, so what it "
            "gains there may go away.",
            _table(("Step", "ViSQOL", "PLCMOS"), rows),
            scores + ".",
        ]
        if x := why["explained"]:
            before, after = x["gain_db"].values()
            parts.append(
                f"Mumble that may not make speech louder ({x['variant']}, {x['runs']} runs, only to explain and never "
                f"an opponent), against Mumble as it is in the same session: ViSQOL "
                f"{_better(x['difference'].get('visqol'))}, PLCMOS {_better(x['difference'].get('plcmos'))}. "
                f"Its gain is {_louder(after)} instead of {_louder(before)}. From there to Opus alone, on "
                f"the same speech, is another {_better(x['left'].get('visqol'))} in ViSQOL and "
                f"{_better(x['left'].get('plcmos'))} in PLCMOS. Its volume control still makes "
                "speech softer and back, so a part of that can be left here."
            )
            parts += [
                f"**Left out of that, because one of the two is missing:** {t['text']}: no {', '.join(t['missing'])}."
                for t in x["incomplete"]
            ]
            parts += [f"**There a client failed** in {f['run']}: {'; '.join(f['why'])}." for f in x["client_failed"]]
            if silent := x["without_output"]:
                parts.append(f"**There was no output at all** in {', '.join(silent)}.")
        else:
            parts.append(
                "How much of the first step is its volume control was not measured (`harness compare --explain`)."
            )
    else:
        parts.append("1. **Where a difference in score comes from** was not looked at: that needs a good network.")
    hidden = {v.partition("+")[2]: x["hidden_ms"] for v, x in r["variants"].items()}
    if None in hidden.values():
        parts.append(
            "2. **The delays are too short by an unknown part, and that part can differ per listener.** How long the "
            "blocks of the device were is not known, because there are too few recordings or their snapshots are lost. "
            "So only the delay in the recording is shown."
        )
    else:
        told = " and ".join(f"{ms:.1f} ms with {name} as the listener" for name, ms in hidden.items())
        parts.append(
            "2. **The virtual device hides a part of every delay, and it was added here.** It gives away a block "
            f"before it sounds: {told}. How long a block is was "
            + ("measured in every recording." if r["block_measured"] else "inferred from its latency, see the README.")
        )
        if (gap := max(hidden.values()) - min(hidden.values())) >= 1:
            parts.append(
                f"**So the rig does not treat both listeners the same.** In the recordings themselves "
                f"{max(hidden, key=hidden.get)} looks {gap:.1f} ms faster than it is."
            )
    if all(levels):
        softer = levels[0]["mean"] - levels[1]["mean"]
        parts.append(
            f"3. **With Brmble as the talker, speech is {softer:.1f} dB softer than with Mumble.** That is no fault: "
            "Mumble raises the voice, and Brmble has no volume control until milestone 6. But a listener notices it, "
            "and the scores do not show it, because every clip is brought to one level first. Whether Brmble loses "
            "any level by itself is judged below, against what should come out."
        )
    return parts


def _level_words(v, x):
    d, limit = x["difference"], x["limit_of_a_piece"]
    if x["silent"]:
        return f"**{v}: the level cannot be measured** in {', '.join(x['silent'])}, so it does not pass."
    if x["ok"] is None:
        return f"**{v}: nobody can say whether Brmble changes the level**, so this is unknown and not good."
    if x["ok"] is False:
        return (
            f"**{v}: Brmble is {'softer' if d['mean'] < 0 else 'louder'} than it should be**, by {_better(d)} dB "
            f"against {x['against']}. At most 1 dB is allowed, with the whole interval."
        )
    if limit is not None and x["outside"]:
        told = ", ".join(f"{p['text']} ({p['db']:+.1f} dB)" for p in x["outside"])
        return f"**{v}: the mean is within 1 dB, but these pieces are more than {limit} dB off:** {told}."
    return None


WITHIN = {True: "yes", False: "**no**", None: "**unknown**: too few speakers, or nothing to hold it against"}


def _against_what_should_come_out(r):
    rows = [
        (v, x["against"], _better(x["difference"]), WITHIN[x["ok"]],
         ", ".join(f"{p['db']:+.2f} ({p['text']})" for p in x["worst"]) or "-",
         "no limit for these settings" if x["limit_of_a_piece"] is None
         else f"{len(x['outside'])} beyond {x['limit_of_a_piece']} dB")
        for v, y in r["variants"].items() if (x := y["level"])
    ]  # fmt: skip
    head = ("Combination", "Against", "Difference dB", "Within 1 dB", "The pieces that differ most", "Single pieces")
    lonely = {t for y in r["variants"].values() if y["level"] for t in y["level"]["nothing_beside_it"]}
    return [
        "## Does Brmble change the level?",
        _table(head, rows),
        *([f"**Not compared, because Mumble gave no output there:** {', '.join(sorted(lonely))}."] if lonely else []),
        "Below 0 is softer. When Mumble talks, Brmble has to give what Mumble gives with the same speech. When Brmble "
        "talks, it has to give what Opus alone makes of the microphone. Over all texts it may be at most 1 dB softer "
        "or louder, with the whole 95% interval. A mean can hide a loss in a few texts, so the worst stand next to "
        "it. The 1 dB was set when it was known that Brmble passes it.",
    ]


def _beside_opus(runs):
    """Brmble to Brmble against Opus alone. It decides nothing, see bare.py."""
    mine = [r for r in runs if r.get("bare")]
    if not mine:
        return []
    packets, other = sum(r["bare"]["packets"] for r in mine), sum(len(r["bare"]["other"]) for r in mine)
    # Two sessions can have a run with the same name, so the name is no key.
    clear = [[s for s, db in r["bare"]["other"] if db > bare.CLEARLY_DB] for r in mine]
    worst = max(r["bare"]["worst_db"] for r in mine)
    found = [(r, e) for r in mine for e in r["events"] if e["kind"] == "mismatch"]
    whose = [bare.from_opus(e["at_s"], r["bare"]) for r, e in found]
    parts = [
        "## Brmble beside Opus alone",
        "In a good network Brmble to Brmble has to give what Opus alone makes of the same speech, because Brmble "
        f"leaves the voice alone. Of {packets} packets with sound in {len(mine)} recordings, {other} "
        f"({other / max(1, packets):.1%}) differ by more than {bare.SAME_DB:.0f} dB against their own sound. In the "
        "first 40 recordings it was 0.9%, mostly at the same places when a text was recorded again. "
        f"{sum(map(len, clear))} differ by more than {bare.CLEARLY_DB:.0f} dB, as a lost or changed packet "
        f"does. The worst has {worst:.0f} dB. "
        f"Of {len(found)} mismatches, {whose.count(True)} are at a place where nothing differs, so they come from "
        f"Opus. {whose.count(False)} are where a packet differs, and {whose.count(None)} where it was too quiet to "
        "compare, so nothing is known about those. This decides nothing and changes no limit.",
    ]
    for r, at in zip(mine, clear, strict=True):
        if len(r["bare"]["other"]) > bare.TOO_MANY * r["bare"]["packets"]:
            parts.append(
                f"**{r['run']}: most packets differ.** Either Brmble works on the voice now (from milestone 6), and "
                "then this comparison no longer holds, or its delay changed during the call."
            )
        elif at:
            what = "packets differ" if at[1:] else "packet differs"
            parts.append(f"**{r['run']}: {len(at)} {what} clearly**, at {', '.join(f'{s:.2f}' for s in at[:9])} s.")
    return parts


def compare_md(r):
    """No verdict anywhere, also when the limits are frozen: the rules for one belong to a later milestone."""
    state = f"not final: {', '.join(r['not_final'])}" if r["not_final"] else "frozen by the owner"
    parts = [
        "# Brmble in the place of official Mumble",
        "Talker + listener. The same speech, rig and detectors for all four. The differences are from the first line, "
        "with their 95% interval: above 0 is better for a score, and slower for a delay.",
        f"Brmble: commit {r['brmble']['commit'][:12]}, program {r['brmble']['sha256'][:12]}. "
        f"Limits: {r['limits'] or 'none for these settings, so this only reports'} ({state}). "
        "**This compares, and gives no verdict.**",
        *([f"**{ONLY_TUNED}**"] if next(iter(r["variants"])).startswith("tuned") else []),
        *(
            "Session {0}: {invalid} of {runs} runs were invalid because of the machine ({share:.0%}, a session with a "
            "verdict may have {allowed:.0%}).".format(name, **s)
            for name, s in r["sessions"].items()
        ),
    ]
    if any(r["networks"]):
        parts.append("Networks, together in every number below: " + "; ".join(n or "good" for n in r["networks"]) + ".")
    if r["incomplete"]:
        told = "\n".join(f"- {t['text']}: no {', '.join(t['missing'])}" for t in r["incomplete"])
        parts.append(f"**Left out of all scores and delays, because a combination is missing:**\n\n{told}")
    rows = []
    for v, x in r["variants"].items():
        c, d = x["counts"], x["delay_beside"] or x["delay_alone"]
        rows.append((
            v, x["runs"], f"{x['visqol']['mean']:.2f}", _better(x["difference"].get("visqol")),
            f"{x['plcmos']['mean']:.2f}", _better(x["difference"].get("plcmos")),
            _from_to(_whole(d and d["medians"], x["hidden_ms"])), _from_to(d and d["medians"]),
            c["gap"], c["discontinuity"], c["delay_jump"], c["mismatch"], c["onset_lost"],
            x["clip_runs"], x["cut_off_peaks"], f"{len(x['client_failed'])} of {x['recorded']}",
        ))  # fmt: skip
    head = "Combination|Runs|ViSQOL|Difference|PLCMOS|Difference|Delay ms|In the recording|Gaps|Discont.|Jumps|Mismatch"
    head += "|Onsets|Clipped|Cut off at full scale|Client failed"
    parts += ["## Quality, and the delay that it was bought with", _table(head.split("|"), rows)]
    parts += _in_mind(r)
    for v, x in r["variants"].items():
        if silent := x["without_output"]:
            parts.append(f"**{v}: no output at all in {len(silent)} of {x['recorded']} runs**: {', '.join(silent)}.")
        if (c := x["cut_off"]) and c["too_many"]:
            parts.append(
                f"**{v}: more voice peaks cut off at full scale than Mumble has** with the same speech, {c['here']} "
                f"against {c['first']}. More in {c['texts_more']} texts and fewer in {c['texts_fewer']}."
            )
        if x["level"] and (words := _level_words(v, x["level"])):
            parts.append(words)
        for f in x["client_failed"]:
            parts.append(f"**{v}: a client failed** in {f['run']}: {'; '.join(f['why'])}. Its scores count.")
    first = next(iter(r["variants"].values()))["hidden_ms"]

    def more(x):
        return None if None in (first, x["hidden_ms"]) else x["hidden_ms"] - first

    rows = [
        (v, series, d["medians"]["n"], _beside(d["beside_another"], key),
         _spread(_whole(d["medians"], x["hidden_ms"], SPREAD)),
         _better(_whole(d["difference"], more(x), ("mean", "low", "high")), 1),
         "?" if x["hidden_ms"] is None else f"{x['hidden_ms']:.1f}", _spread(d["medians"]),
         _better(d["difference"], 1), f"{d['p95_worst_run']:.1f}", _starts(d["starts"]))
        for series, key in (("beside others", "delay_beside"), ("alone", "delay_alone"))
        for v, x in r["variants"].items() if (d := x[key])
    ]  # fmt: skip
    head = ["Combination", "Recorded", "Runs", "Really beside another", "Lowest, median, highest ms"]
    head += ["Difference of the means", "Hidden block ms", "In the recording", "Difference there", "Worst p95 there"]
    head += ["Spread over 10 ms"]
    parts += [
        "## Delay",
        _table(head, rows),
        "Every run is a separate start of both clients, and these are the median delays of the runs. So a user can get "
        "any of them, also the highest. If recordings beside others are not slower than those that were made alone, "
        "the larger series says the most.",
        "The delay with official Mumble depends on how the steps of 10 ms of both clients happen to lie. If that is by "
        "chance, the median delays are spread evenly over 10 ms, with an sd of 2.9. The last column tests that. "
        '"**no**" means that chance gives such a series less than once in 20 times. Then either this rig starts the '
        "clients in step, and the median is one case out of many, or that combination has no such phases. The table "
        "cannot tell which. A delay that changes during a run is not looked at in this test.",
        "In a container, through PulseAudio. Windows decides about delay.",
    ]
    rows = [
        (v, _from_to(x["gain_db"]), _from_to(x["level_change_db"]), x["level_unknown"] or "-")
        for v, x in r["variants"].items()
    ]
    parts += [
        "## Level, as people would hear it",
        _table(("Combination", "Gain dB", "Change of the speech level dB", "Left out: speech not recognised"), rows),
        "The scores do not show this: every clip is brought to one level first.",
        *_against_what_should_come_out(r),
    ]
    rows = [(v, x["runs"], *x["mismatch_ways"].values()) for v, x in r["variants"].items()]
    head = ("Combination", "Runs", "Small changes followed", "Not followed", "Cut or slide")
    parts += [
        "## Mismatches, counted in two ways",
        _table(head, rows),
        "A client that plays 0.4% faster or slower moves its delay by less than 1 ms. The first way follows that, and "
        "it is the number in the first table. In the second way all speech behind such a change is a mismatch. The "
        "last column has the moves that a cut and a change of speed explain equally well, mostly in a pause. They are "
        "no events. None of these numbers decides anything about a client.",
    ]
    rows = [
        (v, name, f"{a['runs']} of {a['of']}", "-" if a["limit"] is None else a["limit"],
         "-" if a["worst"] is None else f"{a['worst']:.1f}")
        for v, x in r["variants"].items() for name, a in (x["alarms"] or {}).items()
    ]  # fmt: skip
    if r["limits"]:
        parts.append("## Outside the limits")
        head = ("Combination", "Measure", "Runs", "Limit", "Worst")
        parts.append(_table(head, rows) if rows else "Nothing.")
        parts.append("The ranges are those of Mumble. For the level of a Brmble that talks they say nothing.")
    parts += _beside_opus(r["runs"])
    rows = [
        (v, " or ".join(m["at_once"]), m["recorded"], m["refused"],
         _from_to({k: 100 * m["cpu"][k] for k in ("mean", "min", "max")}, 0),
         f"{100 * m['cpu_1s']:.0f}", _from_to(m["stall_ms"]))
        for series in ("load_beside", "load_alone") for v, x in r["variants"].items() if (m := x[series])
    ]  # fmt: skip
    head = "Combination|At once|Runs|Refused|CPU % per run|Busiest second %|Longest stall per run ms".split("|")
    lim = r["run_validity"]
    parts += [
        "## How busy the computer was",
        _table(head, rows),
        f"A recording is refused and made again above {lim['host_cpu_mean']:.0%} CPU on average or a stall of "
        f"{lim['stall_ms']} ms. These limits were there before, and are the same for all combinations. A busy computer "
        "probably hits Brmble first, because it keeps less sound in store.",
    ]
    told = ", ".join(f"{v} {x['own_dropouts']}" for v, x in r["variants"].items())
    parts.append(f"Devices of Brmble that reported a dropout themselves: {told}.")
    return "\n\n".join(parts) + "\n"
