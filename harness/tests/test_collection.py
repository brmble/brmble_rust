"""The check of another collection: that it sees what it is for, and opens nothing too early."""

import hashlib
import json

import numpy as np
import pytest
from scipy.signal import butter, resample_poly, sosfiltfilt
from synth import speech

from brmble_harness import calibrate, cli, closed, collection, config, corpus, proof, rig, selftest, trials

SR = 48000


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
    return collection.limits_from([collection.sound(sound)], [damaged]) | {"noise_dbfs": -63.7}


def not_good(x, lim):
    row = collection.sound(x)
    return collection.beyond(row, lim) + collection.stored_otherwise([row], lim)[0]


@pytest.mark.parametrize("what", DAMAGE)
def test_each_measure_sees_its_own_damage(sound, what):
    lim = limits_of(sound)
    assert not_good(sound, lim) == []
    assert what in not_good(DAMAGE[what](sound), lim)


def test_one_odd_speaker_does_not_say_how_a_collection_was_stored(sound):
    lim, good = limits_of(sound), collection.sound(sound)
    odd = collection.sound(low_pass(sound, 15000))
    assert collection.stored_otherwise([good, good, odd], lim)[0] == []
    assert collection.stored_otherwise([good, odd, odd], lim)[0] == ["edge_16000_db"]


def test_the_volume_of_a_file_does_not_matter(sound):
    a, b = collection.sound(sound), collection.sound(0.1 * sound)
    assert a == pytest.approx(b, abs=0.1)


def test_every_measure_has_a_damage_and_no_value_is_no_pass(sound):
    assert set(DAMAGE) == {*collection.MARGIN, *collection.STORED, "noise_dbfs"}
    lim = limits_of(sound)
    for nothing in (None, float("nan")):
        assert collection.beyond(dict.fromkeys(lim, nothing), lim) == [*collection.MARGIN, "noise_dbfs"]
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
    for split in (*closed.ONCE, closed.CHECK):
        real = json.loads(closed.path(split).read_text(encoding="utf-8"))
        (tmp_path / closed.path(split).name).write_text(json.dumps(real | unused), encoding="utf-8")
    monkeypatch.setattr(config, "PATH", path)
    if hashed is True:
        d["limits_sha256"] = closed.limits_sha256()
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


def planned(tmp_path, monkeypatch):
    """The 72 recordings that the check asks for, made as planned."""
    monkeypatch.setattr(rig, "make_material", lambda split, source, seconds: f"{split}/{source}")
    monkeypatch.setattr(rig, "recipe", lambda mat, variant: {"variant": variant, "material_sha256": mat})
    out = []
    for v in trials.VARIANTS:
        for _, split, source, repeat in rig.speaker_plan(v, "check", 6):
            clips = [{"speaker": source.split(".")[0], "files": [f"{source}/{n}"]} for n in range(4)]
            run = {"variant": v, "split": split, "seed": source, "repeat": repeat, "recording_sha256": "1"}
            run |= {"material": {"clips": clips}, "material_sha256": f"{split}/{source}"}
            out.append((tmp_path / f"{v}_{source}" / "try1", run))
    return out


@pytest.mark.parametrize("hashed", [None, "of other limits"])
def test_nobody_hears_the_check_speakers_before_the_freeze(monkeypatch, tmp_path, capsys, hashed):
    frozen(monkeypatch, tmp_path, hashed)
    entry = corpus.utterances("check")[0]
    with pytest.raises(closed.ProofError, match="after the freeze"):
        corpus.load_vctk(entry)
    assert cli.main(["record", "--split", "check", "--per-speaker", "6"]) == cli.BROKEN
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
        closed.allow("check")


def test_after_a_failed_rehearsal_the_next_declaration_is_asked(monkeypatch, tmp_path):
    frozen(monkeypatch, tmp_path, True)
    first, second = (json.loads(closed.path(s).read_text()) for s in closed.NEXT[:2])
    closed.path(closed.NEXT[0]).write_text(json.dumps(first | {"attempts": [{"result": "fail"}]}))
    with pytest.raises(closed.ProofError, match="after the freeze"):
        closed.allow("check")
    closed.path(closed.NEXT[1]).write_text(json.dumps(second | {"limits_sha256": closed.limits_sha256()}))
    closed.allow("check")


def test_after_the_freeze_they_are_open_and_the_lists_are_not(monkeypatch, tmp_path):
    frozen(monkeypatch, tmp_path, True)
    closed.may_be_heard(e["name"] for e in corpus.utterances("check"))
    closed.allow("check")
    with pytest.raises(closed.ProofError):
        closed.may_be_heard([corpus.utterances("rehearsal-3")[0]["name"]])


def test_the_check_needs_limits_and_all_recordings(monkeypatch, tmp_path):
    frozen(monkeypatch, tmp_path, True)
    monkeypatch.setattr(collection, "run_all", lambda *a: pytest.fail("something was measured"))
    agreed(monkeypatch, tmp_path, None)
    with pytest.raises(closed.ProofError, match="no limits yet"):
        collection.check([])
    lim = dict.fromkeys([*collection.MARGIN, *collection.STORED, "noise_dbfs"], 0)
    for other in (None, "of other limits"):
        agreed(monkeypatch, tmp_path, lim, declare=other)
        with pytest.raises(closed.ProofError, match="the freeze declares"):
            collection.check([])
    agreed(monkeypatch, tmp_path, lim)
    with pytest.raises(closed.ProofError, match="missing recordings"):
        collection.check([])


@pytest.mark.parametrize("what", ["one twice, one missing", "one twice", "another variant twice", "another speech"])
def test_the_check_takes_the_planned_recordings_and_no_others(monkeypatch, tmp_path, what):
    frozen(monkeypatch, tmp_path, True)
    monkeypatch.setattr(collection, "run_all", lambda *a: pytest.fail("something was measured"))
    agreed(monkeypatch, tmp_path, dict.fromkeys([*collection.MARGIN, *collection.STORED, "noise_dbfs"], 0))
    made = planned(tmp_path, monkeypatch)
    again = (tmp_path / "again" / "try1", made[0][1])
    if what == "one twice, one missing":  # as many as planned
        made = [again, *made[:1], *made[2:]]
    elif what == "one twice":
        made.append(again)
    elif what == "another variant twice":
        made[-1] = (made[-1][0], made[-1][1] | {"variant": "tuned"})
    else:
        made[0] = (made[0][0], made[0][1] | {"material_sha256": "of other speech"})
    with pytest.raises(closed.ProofError, match="missing recordings|not planned|not made as planned"):
        collection.check(made)


def test_an_untouched_piece_is_held_against_the_same_ranges_as_in_the_selftest(monkeypatch):
    """The level beside the same speech too: behind a codec half a packet later, in a recording the other variant."""
    m = {"level_change_db": -1.0, "delay_ms": {"speech": {"median": 1.0}}}
    seen, wide = [], {"level_beside_db": 0.5}
    monkeypatch.setattr(trials, "clean", lambda case, lim: dict(m))
    monkeypatch.setattr(trials, "offline_case", lambda *a: "codec")
    monkeypatch.setattr(trials, "rig_case", lambda *a: "rig")
    monkeypatch.setattr(trials, "level_once_more", lambda case: {"codec": -1.2}[case])
    monkeypatch.setattr(trials, "recorded_level", lambda *other: {("other", "run", 1): 0.0}[other])
    monkeypatch.setattr(config, "limits", lambda: {"detectors": {}, "ranges": {"c": wide, "rig-tuned": wide}})

    def run_alarms(m, kind):
        seen.append(m["level_beside_db"])
        return {} if m["level_beside_db"] is not None and abs(m["level_beside_db"]) <= 0.5 else {"level_beside_db": 1}

    monkeypatch.setattr(trials, "run_alarms", run_alarms)
    made, run = closed.Path("a/try1"), {"variant": "tuned"}
    assert collection._offline("s", 0, "c")["outside"] == []
    assert collection._recorded(made, run, 0, ("other", "run", 1))["outside"] == ["level_beside_db"]
    assert collection._recorded(made, run, 0, None)["outside"] == ["level_beside_db"]  # not measured is outside
    assert seen == [pytest.approx(0.2), -1.0, None]


def test_every_outcome_is_written_down_and_takes_the_decision_away(monkeypatch, tmp_path):
    frozen(monkeypatch, tmp_path, True)
    kept = ("instrument", "limits_sha256", "recordings_sha256", "outside", "beyond", "stored_otherwise", "medians")
    r = dict.fromkeys(kept, "1") | {"sound": ["not in the repository"]}
    collection.write_down(r | {"result": "fail"}, "abc")
    d = closed.declared("check")
    assert d["attempts"][0]["result"] == "fail" and "sound" not in d["attempts"][0]
    closed.save(d | {"owner_decision": "2027-01-02: go on"})
    collection.write_down(r | {"result": "pass"}, "abd")
    d = closed.declared("check")
    assert [a["result"] for a in d["attempts"]] == ["fail", "pass"] and d["owner_decision"] is None


def test_the_declared_limits_of_the_check_are_those_in_the_repository():
    lim = json.loads(collection.PATH.read_text(encoding="utf-8"))["limits"]
    for split in closed.NEXT:
        d = closed.declared(split)
        assert closed.verdict(d) or d["collection_limits_sha256"] in (None, collection.limits_sha256(lim))


def test_the_check_has_72_pieces():
    assert len(selftest.cases("check")) == 72 == 2 * len(rig.speaker_plan("tuned", "check", 6))


def test_every_job_can_be_done(monkeypatch, tmp_path, sound):
    """All of it, with made-up sound: 60 pieces to be held against, and the check of 72 pieces in every profile."""
    monkeypatch.setattr(corpus, "load_vctk", lambda e: sound[: e["samples"]])
    monkeypatch.setattr(collection, "run_all", lambda f, jobs, *a: [f(*job) for job in jobs[:1]])
    lim, rows = collection.calibration()
    assert (
        set(lim) == {*collection.MARGIN, *collection.STORED}
        and set(rows[0]) == {"piece", *lim, "noise_dbfs"}
        and rows[0]["noise_dbfs"] > -150
    )

    frozen(monkeypatch, tmp_path, True)
    agreed(monkeypatch, tmp_path, lim | {"noise_dbfs": 0.0})
    asked = []

    def outside(profile, name, case, beside):
        assert beside == -1.0
        asked.append(profile)
        return {"profile": profile, "piece": name, "outside": ["noise_floor_dbfs"] if profile == "rig-tuned" else []}

    monkeypatch.setattr(collection, "_outside", outside)
    monkeypatch.setattr(collection.trials, "offline_case", lambda *a: None)
    monkeypatch.setattr(collection.trials, "rig_case", lambda *a: None)
    for level in ("level_once_more", "recorded_level"):
        monkeypatch.setattr(collection.trials, level, lambda *a: -1.0)
    monkeypatch.setattr(collection, "run_all", lambda f, jobs, *a: [f(*job) for job in jobs])
    monkeypatch.setattr(collection, "_sound", lambda split, s, n: rows[0] | {"piece": f"{s}/{n}", "noise_dbfs": -1.0})
    made = planned(tmp_path, monkeypatch)
    r = collection.check(made)
    assert r["instrument"] == closed.instrument() and r["recordings_sha256"] == proof.recordings_sha256(made)
    assert len(r["sound"]) == 72 and {p: asked.count(p) for p in asked} == dict.fromkeys(r["outside"], 72)
    assert r["beyond"] == {} and r["outside"]["rig-tuned"] == 72 and r["result"] == "fail"
    monkeypatch.setattr(collection, "_outside", lambda p, name, *a: {"profile": p, "piece": name, "outside": []})
    assert collection.check(made)["result"] == "pass"
