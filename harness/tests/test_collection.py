"""The check of another collection: that it sees what it is for, and opens nothing too early."""

import hashlib
import json

import numpy as np
import pytest
from scipy.signal import butter, resample_poly, sosfiltfilt
from synth import recording, speech

from brmble_harness import (
    calibrate,
    cli,
    closed,
    collection,
    config,
    corpus,
    faults,
    opus,
    proof,
    rig,
    selftest,
    trials,
)

SR = 48000
CHECK = closed.CHECK
LIMITS = (*collection.MARGIN, *collection.STORED, "noise_dbfs", "hum_dbfs")


@pytest.fixture(scope="module")
def sound():
    """Speech with a voice that reaches 20 kHz, as a good microphone gives it."""
    rng, x = np.random.default_rng(5), speech(12, 3)
    envelope = np.sqrt(np.convolve(x**2, np.ones(960) / 960, "same"))
    return x + 0.1 * envelope * rng.normal(0, 1, len(x)) + 1e-5 * rng.normal(0, 1, len(x))


def low_pass(x, hz):
    return sosfiltfilt(butter(12, hz, fs=SR, output="sos"), x)


def cut_holes(x):
    x, high = x.copy(), x - low_pass(x, 16000)
    for k in range(0, len(x), 4800):
        x[k : k + 1920] -= high[k : k + 1920]
    return x


DAMAGE = {
    "follows_db": lambda x: low_pass(x, 7000) + 1e-4 * np.random.default_rng(1).normal(0, 1, len(x)),
    "edge_8000_db": lambda x: resample_poly(resample_poly(x, 1, 3), 3, 1),
    "edge_11000_db": lambda x: low_pass(x, 11000),
    "edge_16000_db": lambda x: low_pass(x, 16000),
    "hum_db": lambda x: x + 0.002 * np.sin(2 * np.pi * 50 * np.arange(len(x)) / SR),
    "holes_percent": cut_holes,
    "noise_dbfs": lambda x: x + 0.001 * np.abs(x).max() * np.random.default_rng(2).normal(0, 1, len(x)) * 8,
    "clips": lambda x: np.clip(x, -0.5 * np.abs(x).max(), 0.5 * np.abs(x).max()),
}


def limits_of(sound):
    x = collection.equal(sound)
    damaged = {k: collection.sound(damage(x))[k] for k, damage in collection.STORED.items()}
    return collection.limits_from([collection.sound(sound)], [damaged]) | {"noise_dbfs": -63.7, "hum_dbfs": -77.6}


def not_good(x, lim):
    row = collection.sound(x)
    return collection.beyond(row, lim) + collection.stored_otherwise([row], lim)[0]


@pytest.mark.parametrize("what", DAMAGE)
def test_each_measure_sees_its_own_damage(sound, what):
    lim = limits_of(sound)
    assert not_good(sound, lim) == []
    assert what in not_good(DAMAGE[what](sound), lim)


def hum(dbfs, hz=50):
    return lambda x: collection.equal(x) + 10 ** (dbfs / 20) * 2**0.5 * np.sin(2 * np.pi * hz * np.arange(len(x)) / SR)


def test_hum_has_to_stand_out_and_to_be_loud(sound):
    """A tone that is planted in a quiet recording stands out at any level. Only from -77.6 dBFS on it is a fault."""
    lim = limits_of(sound) | {"hum_db": 9.6}
    quiet = sound - low_pass(sound, 600)  # a voice above the mains, so that nothing there hides or weakens a tone
    for hz in (50, 60, 100, 300):
        for level, wrong in ((-70, True), (-76, True), (-79, False), (-100, False)):
            row = collection.sound(hum(level, hz)(quiet))
            loudest = max(row["hum_lines"], key=lambda line: line[2])
            assert loudest[0] == hz and loudest[2] == pytest.approx(level, abs=0.6)
            assert row["hum_db"] > 9.6 and ("hum_db" in collection.beyond(row, lim)) == wrong, (hz, level)


def test_the_two_limits_of_hum_are_about_the_same_line(sound):
    row, lim = collection.sound(sound), limits_of(sound) | {"hum_db": 9.6}

    def told(*lines):
        return collection.beyond(row | {"hum_lines": list(lines)}, lim)

    assert told((50, 20.0, -100.0), (100, 3.0, -60.0)) == []  # one stands out, and the other is loud: a low voice
    assert told((50, 9.7, -77.5), (100, 3.0, -60.0)) == ["hum_db"]
    assert told((50, 9.6, -60.0)) == told((50, 40.0, -77.6)) == []
    assert told((50, float("nan"), float("nan"))) == told((50, None, None)) == told() == ["hum_db"]


def test_one_odd_speaker_does_not_say_how_a_collection_was_stored(sound):
    lim, good = limits_of(sound), collection.sound(sound)
    odd = collection.sound(low_pass(sound, 15000))
    assert collection.stored_otherwise([good, good, odd], lim)[0] == []
    assert collection.stored_otherwise([good, odd, odd], lim)[0] == ["edge_16000_db"]


def test_the_volume_of_a_file_does_not_matter(sound):
    a, b = collection.sound(sound), collection.sound(0.1 * sound)
    assert np.array(a.pop("hum_lines")) == pytest.approx(np.array(b.pop("hum_lines")), abs=0.1)
    assert a == pytest.approx(b, abs=0.1)


def test_every_measure_has_a_damage_and_no_value_is_no_pass(sound):
    assert {*DAMAGE, "hum_dbfs"} == set(LIMITS)
    lim = limits_of(sound)
    for nothing in (None, float("nan")):
        row = dict.fromkeys(lim, nothing) | {"hum_lines": nothing and [(50, nothing, nothing)]}
        assert collection.beyond(row, lim) == [*collection.MARGIN, "noise_dbfs"]
    assert collection.stored_otherwise([dict.fromkeys(lim, float("nan"))], lim)[0] == list(collection.STORED)


def test_the_limits_follow_the_rule():
    names = (*collection.MARGIN, *collection.STORED)
    rows = [dict.fromkeys(names, v) for v in (10.0, 20.0, 90.0)]
    damaged = [dict.fromkeys(names, 40.0) | {"follows_db": 4.0}]
    lim = collection.limits_from(rows, damaged)
    assert lim["hum_db"] == 93 and lim["holes_percent"] == 92 and lim["clips"] == 0
    assert lim["follows_db"] == 12 and lim["edge_8000_db"] == lim["edge_16000_db"] == 30
    with pytest.raises(ValueError, match="follows_db does not tell"):
        collection.limits_from(rows, [dict.fromkeys(names, 40.0)])


def count_of_now(lim):
    return lim["false_alarms"] | {"detectors_sha256": calibrate.detectors_sha256(lim["detectors"])}


def frozen(monkeypatch, tmp_path, hashed, change=None):
    """As if the declaration of the next rehearsal had this hash of the limits. True is the right one.

    Nothing was used or checked yet: what the real files say about that grows, and is not for a test.
    """
    unused = {"attempts": [], "owner_decision": None}
    d = json.loads(closed.path(closed.NEXT[0]).read_text(encoding="utf-8")) | {"limits_sha256": hashed} | unused
    path = tmp_path / "limits.json"
    lim = json.loads(config.PATH.read_text())
    count = count_of_now(lim)
    path.write_text(json.dumps(lim | {closed.COUNT: change(json.loads(json.dumps(count))) if change else count}))
    for split in (*closed.ONCE, *closed.CHECKS):
        real = json.loads(closed.path(split).read_text(encoding="utf-8"))
        (tmp_path / closed.path(split).name).write_text(json.dumps(real | unused), encoding="utf-8")
    monkeypatch.setattr(config, "PATH", path)
    if hashed is True:
        d["limits_sha256"] = closed.limits_sha256()
        d["collection_limits_sha256"] = collection.limits_sha256(collection.limits())
    closed.path(closed.NEXT[0]).write_text(json.dumps(d))


def agreed(monkeypatch, tmp_path, lim, declare=True):
    """These limits of the check, and their hash in the declaration of the next rehearsal."""
    path = tmp_path / "collection.json"
    path.write_text(json.dumps({"limits": lim}))
    monkeypatch.setattr(collection, "PATH", path)
    d = json.loads(closed.path(closed.NEXT[0]).read_text())
    right = hashlib.sha256(json.dumps(lim, sort_keys=True).encode()).hexdigest()
    d["collection_limits_sha256"] = right if declare is True else declare
    closed.path(closed.NEXT[0]).write_text(json.dumps(d))
    monkeypatch.setenv("BRMBLE_HARNESS_DATA", str(tmp_path / "data"))  # the lock lies there
    monkeypatch.setattr(proof, "commit", lambda: "abc")


def given(monkeypatch, made, opened=None):
    """These recordings lie in the folder. `opened` notes when their sound is opened."""
    monkeypatch.setattr(rig, "listed", lambda root, split: (made, {}))
    monkeypatch.setattr(rig, "session", lambda root, split, workers: (opened and opened(), (made, {}))[1])


def planned(tmp_path, monkeypatch):
    """The 60 recordings that the check asks for, made as planned."""
    monkeypatch.setattr(rig, "make_material", lambda split, source, seconds: f"{split}/{source}")
    monkeypatch.setattr(rig, "recipe", lambda mat, variant: {"variant": variant, "material_sha256": mat})
    out = []
    for v in trials.VARIANTS:
        for _, split, source, repeat in rig.speaker_plan(v, CHECK, 6):
            clips = [{"speaker": source.split(".")[0], "files": [f"{source}/{n}"]} for n in range(4)]
            run = {"variant": v, "split": split, "seed": source, "repeat": repeat, "recording_sha256": "1"}
            run |= {"material": {"clips": clips}, "material_sha256": f"{split}/{source}"}
            out.append((tmp_path / f"{v}_{source}" / "try1", run))
    return out


@pytest.mark.parametrize("hashed", [None, "of other limits"])
def test_nobody_hears_the_check_speakers_before_the_freeze(monkeypatch, tmp_path, capsys, hashed):
    frozen(monkeypatch, tmp_path, hashed)
    entry = corpus.utterances(CHECK)[0]
    with pytest.raises(closed.ProofError, match="after the freeze"):
        corpus.load_vctk(entry)
    assert cli.main(["record", "--split", CHECK, "--per-speaker", "6"]) == cli.BROKEN
    assert "after the freeze" in capsys.readouterr().err


def without_a_codec(count):
    del count["codecs"]["codec-40k-20ms"]
    return count


def with_more(count):
    count["codecs"]["codec-40k-10ms"]["kinds"]["mismatch"]["allowed_in_one_hour"] += 1
    return count


@pytest.mark.parametrize(
    "change", [without_a_codec, with_more, lambda count: count | {"detectors_sha256": "of other detectors"}]
)
def test_nobody_hears_them_after_a_count_that_does_not_hold(monkeypatch, tmp_path, change):
    frozen(monkeypatch, tmp_path, True, change)
    with pytest.raises(closed.ProofError, match="a count that holds"):
        closed.allow(CHECK)


def test_after_a_failed_rehearsal_the_next_declaration_is_asked(monkeypatch, tmp_path):
    frozen(monkeypatch, tmp_path, True)
    first, second = (json.loads(closed.path(s).read_text()) for s in closed.NEXT[:2])
    closed.path(closed.NEXT[0]).write_text(json.dumps(first | {"attempts": [{"result": "fail"}]}))
    with pytest.raises(closed.ProofError, match="after the freeze"):
        closed.allow(CHECK)
    now = {"limits_sha256": closed.limits_sha256()}
    closed.path(closed.NEXT[1]).write_text(json.dumps(second | now))
    with pytest.raises(closed.ProofError, match="declares the limits of the check"):
        closed.allow(CHECK)
    now["collection_limits_sha256"] = collection.limits_sha256(collection.limits())
    closed.path(closed.NEXT[1]).write_text(json.dumps(second | now))
    closed.allow(CHECK)


@pytest.mark.parametrize("what", ["collection_limits_sha256", "plan"])
def test_nobody_hears_them_before_the_new_limit_and_the_new_gates_are_frozen(monkeypatch, tmp_path, what):
    """limits.json did not change for the second check, so its hash alone would have opened these speakers at once."""
    frozen(monkeypatch, tmp_path, True)
    closed.allow(CHECK)
    d = closed.declared(closed.NEXT[0])
    old = "of the first check" if what != "plan" else d["plan"] | {"deciding": d["plan"]["deciding"][:-1]}
    closed.save(d | {what: old})
    for speakers in closed.CHECKS:
        with pytest.raises(closed.ProofError, match="after the freeze"):
            closed.allow(speakers)
        with pytest.raises(closed.ProofError, match="after the freeze"):
            corpus.load_vctk(corpus.utterances(speakers)[0])


def test_after_the_freeze_they_are_open_and_the_lists_are_not(monkeypatch, tmp_path):
    frozen(monkeypatch, tmp_path, True)
    closed.may_be_heard(e["name"] for e in corpus.utterances(CHECK))
    closed.allow(CHECK)
    with pytest.raises(closed.ProofError):
        closed.may_be_heard([corpus.utterances("rehearsal-3")[0]["name"]])


def test_the_check_needs_limits_and_all_recordings(monkeypatch, tmp_path):
    frozen(monkeypatch, tmp_path, True)
    monkeypatch.setattr(collection, "run_all", lambda *a: pytest.fail("something was measured"))
    given(monkeypatch, [], lambda: pytest.fail("sound was opened"))
    agreed(monkeypatch, tmp_path, None)
    with pytest.raises(closed.ProofError, match="no limits yet"):
        collection.check("root")
    lim = dict.fromkeys(LIMITS, 0)
    for other in (None, "of other limits"):
        agreed(monkeypatch, tmp_path, lim, declare=other)
        with pytest.raises(closed.ProofError, match="the freeze declares"):
            collection.check("root")
    agreed(monkeypatch, tmp_path, lim)
    with pytest.raises(closed.ProofError, match="missing recordings"):
        collection.check("root")
    agreed(monkeypatch, tmp_path, {k: v for k, v in lim.items() if k != "hum_dbfs"})
    with pytest.raises(closed.ProofError, match="no limits yet"):
        collection.check("root")


def begun(monkeypatch, tmp_path, result="pass"):
    """Everything is ready for the check. Returns (the recordings, a list that notes what was measured)."""
    frozen(monkeypatch, tmp_path, True)
    agreed(monkeypatch, tmp_path, dict.fromkeys(LIMITS, 0))
    made, measured = planned(tmp_path, monkeypatch), []
    given(monkeypatch, made)
    kept = dict.fromkeys(("outside", "beyond", "stored_otherwise", "medians", "level"), {})

    def measure(*a):
        measured.append(a)
        if isinstance(result, BaseException) and len(measured) == 1:
            raise result
        return kept | {"result": result if isinstance(result, str) else "pass", "sound": ["not in the repository"]}

    monkeypatch.setattr(collection, "_measured", measure)
    return made, measured


@pytest.mark.parametrize("result", ["pass", "fail"])
def test_every_verdict_closes_the_check(monkeypatch, tmp_path, result):
    made, measured = begun(monkeypatch, tmp_path, result)
    r = collection.check("root")
    d = closed.declared(CHECK)
    (a,) = d["attempts"]
    assert a["result"] == r["result"] == result and "sound" not in a and "level" in a
    assert [x["what"] for x in a["log"]] == ["started with abc", "ended"] and all(x["at"] for x in a["log"])
    assert (a["commit"], a["instrument"], a["recordings_sha256"]) == (
        "abc", closed.instrument(), proof.recordings_sha256(made))  # fmt: skip
    closed.save(d | {"owner_decision": "2027-01-02: again"})
    before = closed.path(CHECK).read_text()
    with pytest.raises(closed.ProofError, match=f"given already: {result}. There is one, and no other"):
        collection.check("root")
    assert len(measured) == 1 and closed.path(CHECK).read_text() == before


def test_the_start_is_written_before_any_sound_is_opened(monkeypatch, tmp_path):
    made, _ = begun(monkeypatch, tmp_path)
    seen = []
    given(monkeypatch, made, lambda: seen.append(closed.declared(CHECK)["attempts"][-1]))
    collection.check("root")
    ((a,), known) = (
        seen,
        {"attempt", "result", "on", "commit", "instrument", "limits_sha256", "recordings_sha256", "log"},
    )
    assert set(a) == known and a["result"] is None and all(a[k] for k in known - {"result"})


@pytest.mark.parametrize("stop", [KeyboardInterrupt(), MemoryError("full")])
def test_a_check_that_was_stopped_goes_on_as_it_began(monkeypatch, tmp_path, stop):
    made, measured = begun(monkeypatch, tmp_path, stop)
    with pytest.raises(type(stop)):
        collection.check("root")
    (a,) = closed.declared(CHECK)["attempts"]
    assert a["result"] is None and type(stop).__name__ in a["log"][-1]["what"]

    def refused(what):
        before = closed.path(CHECK).read_text()
        with pytest.raises(closed.ProofError, match=f"these are others now: {what}. Put them back"):
            collection.check("root")
        assert len(measured) == 1 and closed.path(CHECK).read_text() == before

    # Somebody who saw a part of it cannot choose other recordings, and cannot repair anything either.
    given(monkeypatch, [(made[0][0], made[0][1] | {"recording_sha256": "2"}), *made[1:]])
    refused("recordings_sha256")
    given(monkeypatch, made)
    with monkeypatch.context() as m:
        m.setattr(closed, "instrument", lambda: "another")
        refused("instrument")
    assert collection.check("root")["result"] == "pass"
    (a,) = closed.declared(CHECK)["attempts"]
    says = ["started with abc", "stopped without a verdict", "continued with abc", "ended"]
    assert all(x["what"].startswith(s) for x, s in zip(a["log"], says, strict=True)) and a["result"] == "pass"


def test_a_check_that_was_killed_leaves_its_start(monkeypatch, tmp_path):
    """Nobody could write that it was stopped, and the start is there all the same."""
    made, measured = begun(monkeypatch, tmp_path)
    collection._attempt(closed.declared(CHECK), {
        "instrument": closed.instrument(), "limits_sha256": closed.next_list()["collection_limits_sha256"],
        "recordings_sha256": "of others"})  # fmt: skip
    with pytest.raises(closed.ProofError, match="others now: recordings_sha256"):
        collection.check("root")
    assert measured == []


def test_an_instrument_that_changes_during_the_check_gives_no_verdict(monkeypatch, tmp_path):
    begun(monkeypatch, tmp_path)
    names = iter(["one", "two"])
    monkeypatch.setattr(closed, "instrument", lambda: next(names))
    with pytest.raises(closed.ProofError, match="were changed during the check"):
        collection.check("root")
    assert closed.declared(CHECK)["attempts"][0]["result"] is None


def test_two_folders_with_one_name_do_not_hide_a_piece(monkeypatch, tmp_path):
    """The same folder name under two sessions, each with other speech. Every piece has the name of what was planned."""
    seen = []
    monkeypatch.setattr(trials, "rig_case", lambda *a: None)
    monkeypatch.setattr(collection, "_outside", lambda profile, name, *a: seen.append(name))
    for seed in ("a.0", "b.0"):
        run = {"variant": "tuned", "seed": seed, "repeat": 1}
        collection._recorded(tmp_path / "s" / "same" / "try1", run, 0, None)
    assert seen == ["tuned a.0 r1/0", "tuned b.0 r1/0"]


def test_the_median_is_over_all_planned_pieces(monkeypatch):
    who = [f"{s}/{n}" for s, n in selftest.cases(CHECK)]
    rows = [
        {"profile": p, "piece": n, "level_db": 5.0, "softer_db": 1.0} for p in ("rig-tuned", "rig-default") for n in who
    ]
    assert collection.levels(rows)["rig-tuned"]["pieces"] == 60
    with pytest.raises(closed.ProofError, match="59 pieces, and 60 are planned"):
        collection.levels(rows[1:])
    with pytest.raises(rig.RigError, match="60 pieces have only 59 names"):
        collection.levels([rows[0] | {"piece": rows[1]["piece"]}, *rows[1:]])


def test_an_untouched_piece_is_held_against_the_same_ranges_as_in_the_selftest(monkeypatch):
    """The level beside the same speech too: behind a codec half a packet later, in a recording the other variant."""
    m = {"events": [], "level_change_db": -1.0, "delay_ms": {"speech": {"median": 1.0}}}
    seen, wide = [], {"level_beside_db": 0.5, "events_may_be_real": False}
    monkeypatch.setattr(trials, "clean", lambda case, lim: dict(m))
    monkeypatch.setattr(trials, "offline_case", lambda *a: "codec")
    monkeypatch.setattr(trials, "rig_case", lambda *a: "rig")
    monkeypatch.setattr(trials, "level_once_more", lambda case: {"codec": -1.2}[case])
    monkeypatch.setattr(trials, "recorded_level", lambda *other: {("other", "run", 1): 0.0}[other])
    monkeypatch.setattr(config, "limits", lambda: {"detectors": {}, "ranges": {
        "c": wide, "rig-tuned": wide | {"events_may_be_real": True}}})  # fmt: skip
    monkeypatch.setattr(trials, "inject", lambda case, name, *a: (0, 0, {"level_change_db": {"quiet_4db": -5.0}[name]}))

    def run_alarms(m, kind):
        seen.append(m["level_beside_db"])
        itself = {"level_change_db": 1}
        return (
            itself
            if m["level_beside_db"] is not None and abs(m["level_beside_db"]) <= 0.5
            else itself | {"level_beside_db": 1}
        )

    monkeypatch.setattr(trials, "run_alarms", run_alarms)
    made, run = closed.Path("a/try1"), {"variant": "tuned", "seed": "a.0", "repeat": 1}
    # The level by itself is for all pieces together, but only in recordings.
    assert collection._offline("s", 0, "c") == {"profile": "c", "piece": "s/0", "outside": ["level_change_db"]}
    r = collection._recorded(made, run, 0, ("other", "run", 1))
    assert r["outside"] == ["level_beside_db"] and (r["level_db"], r["softer_db"]) == (-1.0, -5.0)
    assert collection._recorded(made, run, 0, None)["outside"] == ["level_beside_db"]  # not measured is outside
    assert seen == [pytest.approx(0.2), -1.0, None]
    m["level_change_db"] = None
    assert "level_change_db" in collection._recorded(made, run, 0, ("other", "run", 1))["outside"]


def test_the_declared_limits_of_the_check_are_those_in_the_repository():
    lim = json.loads(collection.PATH.read_text(encoding="utf-8"))["limits"]
    for split in closed.NEXT:
        d = closed.declared(split)
        assert closed.verdict(d) or d["collection_limits_sha256"] in (None, collection.limits_sha256(lim))


def test_the_first_check_stays_a_failure():
    """The owner agreed to other limits after he had seen this, and that has to stay to be read."""
    (first,) = closed.declared("check")["attempts"]
    assert first["result"] == "fail" and first["outside"]["rig-tuned"] == 3 and len(first["beyond"]) == 31
    assert "after the outcome of the first check was seen" in closed.declared(CHECK)["agreed"]


def test_only_one_limit_of_the_check_is_new():
    """The hash of all the others is the one that the first check was declared with."""
    lim = collection.limits()
    assert lim.pop("hum_dbfs") == -77.6
    assert collection.limits_sha256(lim) == closed.declared("check")["attempts"][0]["limits_sha256"]


def test_the_check_has_60_pieces():
    assert len(selftest.cases(CHECK)) == 60 == 2 * len(rig.speaker_plan("tuned", CHECK, 6))


def test_every_job_can_be_done(monkeypatch, tmp_path, sound):
    """All of it, with made-up sound: 60 pieces to be held against, and the check of 60 pieces in every profile."""
    monkeypatch.setattr(corpus, "load_vctk", lambda e: sound[: e["samples"]])
    monkeypatch.setattr(collection, "run_all", lambda f, jobs, *a: [f(*job) for job in jobs[:1]])
    lim, rows = collection.calibration()
    assert (
        set(lim) == {*collection.MARGIN, *collection.STORED}
        and set(rows[0]) == {"piece", *lim, "noise_dbfs", "hum_lines"}
        and rows[0]["noise_dbfs"] > -150
    )

    frozen(monkeypatch, tmp_path, True)
    agreed(monkeypatch, tmp_path, lim | {"noise_dbfs": 0.0, "hum_dbfs": -77.6})
    asked, odd, level = [], 60, {"level_db": 5.0, "softer_db": 1.0}

    def outside(profile, name, case, beside):
        assert beside == -1.0
        asked.append(profile)
        bad = profile == "rig-tuned" and asked.count(profile) <= odd
        return {"profile": profile, "piece": name, "outside": ["noise_floor_dbfs"] if bad else [], **level}

    monkeypatch.setattr(collection, "_outside", outside)
    monkeypatch.setattr(collection.trials, "offline_case", lambda *a: None)
    monkeypatch.setattr(collection.trials, "rig_case", lambda *a: None)
    for measure in ("level_once_more", "recorded_level"):
        monkeypatch.setattr(collection.trials, measure, lambda *a: -1.0)
    monkeypatch.setattr(collection, "run_all", lambda f, jobs, *a: [f(*job) for job in jobs])
    monkeypatch.setattr(collection, "_sound", lambda split, s, n: rows[0] | {"piece": f"{s}/{n}", "noise_dbfs": -1.0})
    made = planned(tmp_path, monkeypatch)
    given(monkeypatch, made)
    unused = closed.path(CHECK).read_text()

    def check():
        closed.path(CHECK).write_text(unused)
        return collection.check("root")

    r = check()
    assert r["instrument"] == closed.instrument() and r["recordings_sha256"] == proof.recordings_sha256(made)
    assert len(r["sound"]) == 60 and {p: asked.count(p) for p in asked} == dict.fromkeys(r["outside"], 60)
    assert r["beyond"] == {} and r["outside"]["rig-tuned"] == 60 and r["result"] == "fail"
    assert {p: x["pieces"] for p, x in r["level"].items()} == {"rig-tuned": 60, "rig-default": 60}
    for some, want in ((0, "pass"), (1, "pass"), (2, "fail")):
        asked.clear()
        odd = some
        assert check()["result"] == want
    # A flaw in the source of one piece is published. `harness sieve` is what leaves it out, so it decides nothing here.
    odd = 0
    monkeypatch.setattr(collection, "_sound", lambda split, s, n: rows[0] | {"piece": f"{s}/{n}", "clips": int(n == 2)})
    r = check()
    assert r["result"] == "pass" and len(r["beyond"]) == 5 and all("clips" in b for b in r["beyond"].values())
    # The median is part of the check: a loss that is the same everywhere, and one that is planted and not seen.
    odd = 0
    for wrong in ({"level_db": 1.0}, {"softer_db": 3.0}, {"level_db": None}, {"softer_db": None}):
        level = {"level_db": 5.0, "softer_db": 1.0} | wrong
        assert check()["result"] == "fail", wrong


@pytest.mark.parametrize("lost", [0, 4])
def test_the_level_of_a_recording_is_measured_with_and_without_a_planted_loss(monkeypatch, lost):
    """With real sound: what the check does to one recording of a client that takes 5 dB, and one that takes 4 more."""
    x, clips = recording(clips=2, clip_seconds=10, seed=2)
    y = opus.roundtrip(x) * 10 ** (-(5 - lost) / 20) if lost else opus.roundtrip(x)
    case = faults.Case(x, y, [(s + 0.0065, e + 0.0065) for s, e in clips], None, live=True)
    r = collection._outside("rig-tuned", "a", case, trials.speech_level(case.ref, case.deg))
    assert r["level_db"] - r["softer_db"] == pytest.approx(4, abs=0.1) and "level_change_db" not in r["outside"]
