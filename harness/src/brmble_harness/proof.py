"""`harness proof`: the one run that proves the self-test, on speakers that were never used before. And `harness
rehearsal`, the same on ten other speakers, which says beforehand whether the proof has a fair chance.

config/proof.json holds the plan, written before anybody saw a result, and the log of every attempt. The rehearsal has
config/rehearsal.json. The commands take no options. The start of an attempt is written before the first recording, and
the verdict before any result is shown. A verdict is final, good or bad. Only an attempt that the machine spoilt may be
followed by another.

Until there is a verdict, `allow` keeps every other command away from these speakers.
"""

import hashlib
import json
import subprocess
import time
from collections import Counter

from . import calibrate, config, corpus, faults, material, rig, selftest, trials

ROOT = config.PATH.parents[1]
PATH = config.PATH.parent / "proof.json"
OUT = ROOT / "out" / "proof"
FINAL = ("pass", "fail")
NOT_PASSED = "not passed"  # only a rehearsal can end like this: the owner chooses
NO_VERDICT = "no verdict"
ONCE = ("proof", "rehearsal")  # splits that are used once, each by the command with that name
COUNTED = "false_alarms"  # the split of that count. It starts with other sentences of the evaluation speakers


class ProofError(RuntimeError):
    """The proof speakers would be used in another way than declared."""


def path(split):
    return PATH.with_name(f"{split}.json")


def recorded_in(split):
    return OUT if split == "proof" else OUT.with_name("rehearsal-of-ten")


def declared(split="proof"):
    return json.loads(path(split).read_text(encoding="utf-8")) | {"split": split}


def _save(d):
    path(d["split"]).write_text(json.dumps(d, indent=1) + "\n", encoding="utf-8", newline="\n")


def verdict(d):
    """The result of the attempt that gave one, "pass" or "fail". None before that."""
    return next((a["result"] for a in d["attempts"] if a["result"] in (*FINAL, NOT_PASSED)), None)


def allow(split, speakers=()):
    """Raise when a command would use speakers that are kept for another one.

    The proof speakers are for `harness proof`, until there is a verdict, and those of the rehearsal in the same way for
    `harness rehearsal`. The speech of the count of false alarms is for `harness false-alarms`, which gives totals. Four
    of its speakers are in the rehearsal too, and nobody may see how one of them does.
    """
    if split == COUNTED:
        raise ProofError("this speech is only for the count of false alarms: by `harness false-alarms`")
    for kept in ONCE:
        if (split == kept or set(speakers) & set(corpus.speakers(kept))) and not verdict(declared(kept)):
            raise ProofError(
                f"the {kept} speakers are still unused, and can be used once: by `harness {kept}`. "
                "Use --split calibration"
            )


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


def limits_sha256():
    """Hash of the content, so line endings and spaces do not matter."""
    return hashlib.sha256(json.dumps(json.loads(config.PATH.read_text()), sort_keys=True).encode()).hexdigest()


def commit():
    """The code that made a report. "-dirty" when files differ from that commit, None outside a repository."""
    try:
        return _git("describe", "--always", "--abbrev=40", "--dirty")
    except (ProofError, OSError):
        return None


def _changes(split="proof"):
    """Files of the harness that are not as committed. The log of the attempts itself does not count."""
    lines = _git("status", "--porcelain", "--", ".").splitlines()
    return [line[3:] for line in lines if not line.endswith(f"config/{split}.json")]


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
    if lim["false_alarms"].get("detectors_sha256") != calibrate.detectors_sha256(lim["detectors"]):
        raise ProofError("the false alarms were counted with other detectors. Run: harness false-alarms --write")
    if changed := _changes(split):
        raise ProofError(f"commit these first, so that the code of the {split} is known: {', '.join(changed)}")
    corpus.verify()
    selftest.versions()
    rig.ensure_image()


# --- the attempt ---------------------------------------------------------------------------------------


def _attempt(d):
    """The attempt that was stopped without a verdict, or a new one. Its start is written at once."""
    if d["attempts"] and d["attempts"][-1]["result"] is None:
        # The recordings that exist are kept, so nobody can choose between two of the same.
        a, what = d["attempts"][-1], "continued"
    else:
        number = len(d["attempts"]) + 1
        folder = recorded_in(d["split"]) / str(number)
        if folder.exists():
            raise ProofError(f"{folder} exists, but {path(d['split']).name} knows no such attempt")
        a, what = {"attempt": number, "result": None, "image": rig.image(), "log": []}, "started"
        d["attempts"].append(a)
    _log(d, a, f"{what} with {commit()}")
    return a


def _log(d, a, what):
    a["log"].append({"at": time.strftime("%Y-%m-%dT%H:%M:%S%z"), "what": what})
    _save(d)


def run(split="proof"):
    """The whole proof, or the whole rehearsal. Returns (result of the self-test, folder)."""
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
        if split == "rehearsal":
            r["rehearsal"] = rehearsed(r)
    except rig.SpoiltSession as e:
        a |= {"result": NO_VERDICT}
        _log(d, a, f"ended, the machine spoilt it: {e}")
        raise
    except BaseException as e:
        # No verdict, and not the machine. The attempt stays open and goes on with the same recordings.
        _log(d, a, f"stopped, {type(e).__name__}: {e}")
        raise
    made = sorted((f.parent.name, run["recording_sha256"]) for f, run in found)
    a |= r.get("rehearsal") or {"result": r["status"]}
    a |= {
        "gates": len(r["gates"]),
        "failed": [
            {k: g[k] for k in ("id", "value", "limit")} for g in r["gates"] if g["decides"] and g["state"] == "failed"
        ],
        # In the profiles that are only published. They change no verdict, and nobody may leave them out.
        "failed_elsewhere": [g["id"] for g in r["gates"] if not g["decides"] and g["state"] == "failed"],
        "invalid_runs": sum(s["invalid"] for s in shares.values()),
        "recordings_sha256": hashlib.sha256(json.dumps(made).encode()).hexdigest(),
    }
    _log(d, a, "ended")
    return r, folder


# --- is it complete? ------------------------------------------------------------------------------------


def check_recordings(found, split="proof"):
    """Exactly the planned recordings, each once, with one speaker, and made as planned."""
    have = Counter((r["variant"], r["split"], r["seed"], r["repeat"]) for _, r in found)
    want = Counter(recordings(split))
    if have != want:
        raise ProofError(f"missing recordings: {sorted(want - have)}, not planned: {sorted(have - want)}")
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
