"""`harness proof`: the one run that proves the self-test, on speakers that were never used before. And `harness
rehearsal`, the same on other speakers, which says beforehand whether the proof has a fair chance.

config/proof.json holds the plan, written before anybody saw a result, and the log of every attempt. Every rehearsal has
such a file too, and `next_rehearsal` says whose turn it is. The commands take no options. The start of an attempt is
written before the first recording, and the verdict before any result is shown. A verdict is final, good or bad. Only an
attempt that the machine spoilt may be followed by another.

The proof comes after a rehearsal, with the same instrument. `harness false-alarms` keeps a log in the same way, in
config/false-alarms.json. Until there is a verdict, `closed` keeps everybody else away from these speakers.
"""

import hashlib
import json
import subprocess
from collections import Counter

from . import calibrate, closed, config, corpus, faults, material, report, rig, selftest, trials

ROOT = config.PATH.parents[1]
OUT = ROOT / "out" / "proof"
FINAL = ("pass", "fail")
NO_VERDICT = "no verdict"
STOPPED = "stopped"  # a count without totals
COUNT, limits_sha256 = closed.COUNT, closed.limits_sha256

ProofError, ONCE, NOT_PASSED, COUNTED = closed.ProofError, closed.ONCE, closed.NOT_PASSED, closed.COUNTED
path, declared, verdict, allow = closed.path, closed.declared, closed.verdict, closed.allow


def recorded_in(split):
    return OUT.with_name({"proof": OUT.name, "rehearsal": "rehearsal-of-ten"}.get(split, split))


# --- what is declared ----------------------------------------------------------------------------------


def plan(split="proof"):
    """What this code would do. It has to be what the declaration says, down to the name of every gate."""
    gates = selftest.expected(True)
    return {
        "speakers": len(corpus.speakers(split)),
        "pieces_per_speaker": selftest.PIECES[split],
        "recordings_per_speaker": selftest.PIECES[split] // rig.PIECES,
        "mixes_per_speaker_behind_a_codec": selftest.MIXES.get(split, 1),
        "variants": list(trials.VARIANTS),
        "codecs": list(trials.OFFLINE),
        "deciding": [name for name, _, profile, _ in gates if profile in selftest.DECIDING],
        "only_published": [name for name, _, profile, _ in gates if profile not in selftest.DECIDING],
    }


def recordings(split="proof"):
    """[(variant, split, source, repeat)] in the order in which they are made."""
    number = selftest.PIECES[split] // rig.PIECES
    return rig.interleave(*(rig.speaker_plan(v, split, number) for v in trials.VARIANTS))


def trials_planned(split="proof"):
    """{profile: (trials of every fault, mixes of talkers, scores)}.

    Offline every speaker gives one score and one mix, or a few, and in the rig every recording gives one of both
    (selftest.run). The mixes and scores of one speaker are not independent: their gates ask for a share and for a
    mean, and prove nothing more.
    """
    speakers = len(corpus.speakers(split))
    out = dict.fromkeys(trials.OFFLINE, (len(selftest.cases(split)), speakers * selftest.MIXES.get(split, 1), speakers))
    for v, number in Counter(v for v, *_ in recordings(split)).items():
        out[f"rig-{v}"] = number * rig.PIECES, number, number
    return out


def speech_sha256(split="proof"):
    """Hash of the sentences in every offline case and every recording, in order. Reads no audio."""
    offline = [
        [
            codec,
            speaker,
            piece,
            [[e["sha256"] for e in group] for group in material.speaker_piece(split, speaker, piece)],
        ]
        for speaker, piece in selftest.cases(split)
        for codec in trials.OFFLINE
    ]
    number = selftest.PIECES[split] // rig.PIECES
    recorded = [list(r) for v in trials.VARIANTS for r in rig.speaker_plan(v, split, number)]
    return hashlib.sha256(json.dumps([offline, recorded]).encode()).hexdigest()


def commit():
    """The code that made a report. "-dirty" when files differ from that commit, None outside a repository."""
    try:
        return _git("describe", "--always", "--abbrev=40", "--dirty")
    except (ProofError, OSError):
        return None


def _changes(split="proof"):
    """Files of the harness that are not as committed. The log of the attempts itself does not count."""
    lines = _git("status", "--porcelain", "--", ".").splitlines()
    return [line[3:] for line in lines if not line.endswith(f"config/{path(split).name}")]


def _git(*args):
    r = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True)
    if r.returncode:
        raise ProofError(f"git {args[0]}: {r.stderr.strip()}")
    return r.stdout.rstrip()


def require_ready(d):
    """Everything that must hold before one of these speakers is used."""
    split, name = d["split"], path(d["split"]).name
    if v := verdict(d):
        raise ProofError(f"there is a verdict already: {v}. It is final, and the {split} cannot be given again")
    lim = json.loads(config.PATH.read_text())
    if lim.get("not_final"):
        raise ProofError(f"these limits are not final: {', '.join(lim['not_final'])}")
    if not d["limits_sha256"]:
        raise ProofError(f"{name} declares no limits: they are not frozen yet")
    for what, now in (("limits_sha256", limits_sha256()), ("speech_sha256", speech_sha256(split))):
        if d[what] != now:
            raise ProofError(f"{what} is {now}, but {name} declares {d[what]}")
    now, then = plan(split), d["plan"]
    if wrong := sorted(k for k in now.keys() | then.keys() if now.get(k) != then.get(k)):
        raise ProofError(f"{name} declares another plan: {', '.join(wrong)}")
    require_count(lim)
    if changed := _changes(split):
        raise ProofError(f"commit these first, so that the code of the {split} is known: {', '.join(changed)}")
    if split == "proof":
        _require_rehearsal(d)
    corpus.verify(False, (split,))
    selftest.versions()
    rig.ensure_image()


STOP_AFTER = 2  # rehearsals of the new lists that did not pass. Then the owner is asked


def next_rehearsal():
    """The split of the next rehearsal, by the rules of docs/research/03, section 8.4, H, or a ProofError.

    The lists are used in their order. One only opens for an instrument that no rehearsal has judged, that was repaired
    and reviewed, and after two that did not pass only the owner opens the third.
    """
    judged = [(s, a) for s in closed.REHEARSALS if (a := closed.judged(declared(s)))]
    if passed := [s for s, a in judged if a["result"] == "pass"]:
        raise ProofError(f"{passed[0]} has passed. What comes next is the proof, when the owner says so")
    split = next((s for s in closed.NEXT if not verdict(declared(s))), None)
    if not split:
        raise ProofError("all three lists are used up. The owner is asked")
    d, now = declared(split), closed.instrument()
    if same := [s for s, a in judged if a.get("instrument") == now]:
        raise ProofError(f"{same[0]} did not pass with this very instrument. Another try with it would only be luck")
    if missing := [k for k in ("repaired", "reviewed") if not str(d.get(k) or "").strip()]:
        raise ProofError(f"{path(split).name} does not say what was {' and '.join(missing)} since the last rehearsal")
    if sum(s in closed.NEXT for s, _ in judged) >= STOP_AFTER and not str(d.get("owner_decision") or "").strip():
        raise ProofError(
            f"{STOP_AFTER} rehearsals did not pass, so everything stops here. Only the owner opens the third list: "
            f"write what he decided, with the date, as owner_decision in {path(split).name}"
        )
    _require_check(d, now)
    return split


DROPPED = "This collection is not used any more, and there is no third check"


def _require_check(d, instrument):
    """The check of the collection was passed with this instrument and the declared limits.

    Nothing opens a rehearsal after a second check that failed: then the collection is not used any more.
    """
    c, name = declared(closed.CHECK), path(closed.CHECK).name
    last = (c["attempts"] or [{}])[-1]
    want = {"result": "pass", "instrument": instrument, "limits_sha256": d["collection_limits_sha256"]}
    failed = [a for a in c["attempts"] if a["result"] not in ("pass", None)]  # None was stopped, and can go on
    if failed or not d["collection_limits_sha256"] or any(last.get(k) != v for k, v in want.items()):
        raise ProofError(
            f"{name} has {'a check that failed' if failed else 'no pass with this instrument and these limits'}. "
            + (DROPPED if failed else "Run: harness collection --recordings DIR")
        )


def _require_rehearsal(d):
    """The proof can be given once, so first the same instrument has to be good enough on other speakers."""
    _, a = closed.rehearsed() or (None, None)
    if not a:
        raise ProofError("the rehearsal comes first: `harness rehearsal`")
    if a["result"] not in ("pass", NOT_PASSED):
        raise ProofError(f"the rehearsal ended with {a['result']!r}, so there is no proof with this instrument")
    if a["result"] == NOT_PASSED and not str(d.get("owner_decision") or "").strip():
        raise ProofError(
            f"the rehearsal has not passed. Only the owner can choose the proof now: write what he decided, with the "
            f"date, as owner_decision in {path('proof').name}"
        )
    if a.get("instrument") != closed.instrument():
        raise ProofError("the instrument was changed after the rehearsal: code, rig, versions or limits")


def require_count(lim):
    """The false alarms were counted with these detectors, all of them, and there are not too many."""
    first = lim["false_alarms"]
    counted = lim.get(COUNT) or first
    if counted.get("detectors_sha256") != calibrate.detectors_sha256(lim["detectors"]):
        raise ProofError("the false alarms were counted with other detectors. Run: harness false-alarms")
    want = {(codec, kind) for codec in trials.OFFLINE for kind in first["codecs"].get(codec, {"kinds": ()})["kinds"]}
    have = {(codec, kind) for codec, x in counted["codecs"].items() for kind in x["kinds"]}
    if have != want or {codec for codec, _ in want} != set(trials.OFFLINE):
        raise ProofError("the count of false alarms does not have every codec and every detector of the frozen one")
    if noisy := noisier(lim):
        raise ProofError(f"these detectors give more false alarms than the frozen count allows: {', '.join(noisy)}")


def noisier(lim):
    """What is over the frozen limit in the count with the present detectors: ["codec-40k-10ms mismatch: 7, not 6"].

    The gates keep the rates of the first count, `false_alarms`. A later one, with changed detectors, stands beside it,
    or a detector with more false alarms would give itself more room (docs/research/03, section 8.4, H). The measure is
    what the count lets a detector have in one hour, by its number of events and by their spread between speakers.
    """
    out = []
    for codec, x in (lim.get(COUNT) or {"codecs": {}})["codecs"].items():
        for kind, now in x["kinds"].items():
            most = lim["false_alarms"]["codecs"][codec]["kinds"][kind]["allowed_in_one_hour"]
            if now["allowed_in_one_hour"] > most:
                out.append(f"{codec} {kind}: {now['allowed_in_one_hour']}, not {most}")
    return out


# --- the attempt ---------------------------------------------------------------------------------------


def _attempt(d):
    """The attempt that was stopped without a verdict, or a new one. Its start is written at once."""
    if d["attempts"] and d["attempts"][-1]["result"] is None:
        # The recordings that exist are kept, so nobody can choose between two of the same.
        a, what = d["attempts"][-1], "continued"
        _require_the_same(a)
    else:
        number = len(d["attempts"]) + 1
        folder = recorded_in(d["split"]) / str(number)
        if folder.exists():
            raise ProofError(f"{folder} exists, but {path(d['split']).name} knows no such attempt")
        a, what = {"attempt": number, "result": None, "image": rig.image(), "log": []}, "started"
        a["instrument"] = closed.instrument()
        d["attempts"].append(a)
    closed.log(d, a, f"{what} with {commit()}")
    return a


def _require_the_same(a):
    if a["instrument"] != closed.instrument():
        raise ProofError(
            "the instrument was changed since this attempt began: code, rig, versions or limits. Put it back, or let "
            f"the owner end this attempt by hand, as {NO_VERDICT!r} with the reason in its log"
        )


def run(split="proof"):
    """The whole proof, or the whole rehearsal. Returns (result of the self-test, folder)."""
    with closed.locked(split), closed.opened(split):
        return _run(split)


def _run(split):
    d = declared(split)
    require_ready(d)
    a = _attempt(d)
    folder = recorded_in(split) / str(a["attempt"])
    try:
        rig.record_plan(folder / "recordings", recordings(split), parallel=d["side_by_side"])
        found, shares = rig.session(folder / "recordings", workers=d["workers"])
        check_recordings(found, split)
        r = selftest.run(found, split, None, d["workers"])
        check_result(r, split)
        _require_the_same(a)
        if split != "proof":
            r["rehearsal"] = rehearsed(r)
    except rig.SpoiltSession as e:
        a |= {"result": NO_VERDICT}
        closed.log(d, a, f"ended, the machine spoilt it: {e}")
        raise
    except BaseException as e:
        # No verdict, and not the machine. The attempt stays open and goes on with the same recordings.
        closed.log(d, a, f"stopped, {type(e).__name__}: {e}")
        raise
    a |= r.get("rehearsal") or {"result": r["status"]}
    a |= {
        "gates": len(r["gates"]),
        "failed": [
            {k: g[k] for k in ("id", "value", "limit")} for g in r["gates"] if g["decides"] and g["state"] == "failed"
        ],
        # In the profiles that are only published. They change no verdict, and nobody may leave them out.
        "failed_elsewhere": [g["id"] for g in r["gates"] if not g["decides"] and g["state"] == "failed"],
        "invalid_runs": sum(s["invalid"] for s in shares.values()),
        "recordings_sha256": recordings_sha256(found),
    }
    closed.log(d, a, "ended")
    return r, folder


def count(reason=None, workers=None):
    """The false alarms of the frozen limits, in speech that they never saw. Returns the totals.

    Whoever counts again until the number is nice has tuned the detectors on this speech. So every start stays in the
    log, the totals are in it before anybody sees them, and another count needs a reason.
    """
    with closed.locked(COUNTED), closed.opened(COUNTED):
        d = declared(COUNTED)
        if d["attempts"] and not (reason or "").strip():
            raise ProofError(
                f"{path(COUNTED).name} has {len(d['attempts'])} earlier counts, finished or not. "
                "Another one needs --reason, and that stays in the file"
            )
        require_committed()
        corpus.verify(false_alarms=True)
        lim = json.loads(config.PATH.read_text())
        if not lim.get("false_alarms"):
            raise ProofError(
                f"{config.PATH.name} has lost the first count, `false_alarms`. That is the limit of the gates, so this "
                "count would become its own limit. Put it back"
            )
        a = {"attempt": len(d["attempts"]) + 1, "result": None, "reason": reason, "log": []}
        a["instrument"] = closed.instrument()
        d["attempts"].append(a)
        closed.log(d, a, f"started with {commit()}")
        try:
            got = report.rounded(calibrate.false_alarms(lim["detectors"], workers))
            require_committed()
            if closed.instrument() != a["instrument"]:
                raise ProofError("the harness was changed during the count, so nobody knows whose count this is")
        except BaseException as e:
            a["result"] = STOPPED
            closed.log(d, a, f"stopped without totals, {type(e).__name__}: {e}")
            raise
        a |= {"result": "counted", **got}
        closed.log(d, a, "ended")
        # The first count is the limit of the gates and stays. Every later one is held against it.
        config.PATH.write_text(json.dumps(lim | {COUNT: got}, indent=1) + "\n", newline="\n")
        return got


def require_committed(split=COUNTED):
    if changed := _changes(split):
        raise ProofError(f"commit these first, so that it is known what is counted: {', '.join(changed)}")


# --- is it complete? ------------------------------------------------------------------------------------


def recordings_sha256(found):
    made = sorted((f.parent.name, run["recording_sha256"]) for f, run in found)
    return hashlib.sha256(json.dumps(made).encode()).hexdigest()


def require_planned(found, split="proof"):
    """Every planned recording once, by what its run.json says. No sound is opened."""
    have = Counter((r["variant"], r["split"], r["seed"], r["repeat"]) for _, r in found)
    want = Counter(recordings(split))
    if have != want:
        raise ProofError(f"missing recordings: {sorted(want - have)}, not planned: {sorted(have - want)}")


def check_recordings(found, split="proof"):
    """Exactly the planned recordings, each once, with one speaker, and made as planned."""
    require_planned(found, split)
    for folder, r in found:
        speakers = {c["speaker"] for c in r["material"]["clips"]}
        if speakers != {r["seed"].split(".")[0]} or trials.parts(r) != rig.PIECES:
            raise ProofError(f"{folder} holds {trials.parts(r)} pieces of {sorted(speakers)}")
        planned = rig.recipe(rig.make_material(r["split"], r["seed"], None), r["variant"])
        if other := [k for k in planned if k not in r or r[k] != planned[k]]:
            raise ProofError(f"{folder} was not made as planned: other {', '.join(other)}")


def check_result(r, split="proof"):
    """Exactly the planned gates, each once, and behind every one of them all speakers and all trials."""
    want, gates = Counter(name for name, *_ in selftest.expected(True)), Counter(g["id"] for g in r["gates"])
    if gates != want:
        raise ProofError(f"missing gates: {sorted(want - gates)}, not planned: {sorted(gates - want)}")
    number = trials_planned(split)
    planned = {(p, f): n for p, (n, _, _) in number.items() for f in faults.FAULTS}
    planned |= {(p, f): n for p, (_, n, _) in number.items() for f in trials.TALKERS}
    made = {(t["profile"], t["fault"]): t["trials"] + t["skipped"] for t in r["faults"]}
    if made != planned:
        wrong = sorted(k for k in made.keys() | planned.keys() if made.get(k) != planned.get(k))
        raise ProofError(f"not the planned number of trials: {wrong[:5]}")
    pieces = {p: x["pieces"] for p, x in r["levels"].items()}
    if pieces != {p: n for p, (n, _, _) in number.items() if p not in trials.OFFLINE}:
        raise ProofError(f"the median of the level is not over the planned pieces: {pieces}")
    if split == "proof" and r["status"] not in FINAL:
        raise ProofError(f"{r['status']!r} is no verdict")
    if r["scored"] != {p: n for p, (_, _, n) in number.items()}:
        raise ProofError(f"not the planned number of scores: {r['scored']}")


# --- what a rehearsal says ------------------------------------------------------------------------------

# Misses of a gate: with so many it is good enough, and with so many the owner chooses. Per fault in one piece (120 of
# them) and per mix of talkers (60). Fixed before the rehearsal, see docs/research/03, section 8.4, G.
MOST = {"piece": (3, 5), "mix": (2, 3)}


def rehearsed(r):
    """{"result": "pass", "not passed" or "fail", "why": [...]}. Only the gates that decide take part.

    It proves nothing. It says whether the proof has a fair chance. "not passed" is for one or two gates that are only
    just too bad, and then the owner chooses.
    """
    table = {(t["profile"], t["fault"]): t for t in r["faults"]}
    sorts = {name: (sort, what) for name, sort, _, what in selftest.expected(True)}
    near, bad = [], []
    for g in r["gates"]:
        if not g["decides"]:
            continue
        sort, what = sorts[g["id"]]
        if sort != "fault":
            if g["state"] != "passed":
                bad.append(f"{g['id']}: {g['value']}, limit {g['limit']}")
            continue
        t = table[g["profile"], what]
        missed = t["found"] if what in trials.CONTROLS else t["trials"] - t["found"]
        enough, some = MOST["mix" if what in trials.TALKERS else "piece"]
        if missed > enough or g["state"] == "failed":
            told = f"{g['id']}: {missed} misses in {t['trials']}, and {t['skipped']} without a place"
            (bad if missed > some or g["state"] == "failed" else near).append(told)
    result = "fail" if bad or len(near) > 2 else NOT_PASSED if near else "pass"
    return {"result": result, "why": bad + near}
