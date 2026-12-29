"""The check of another collection: that it sees what it is for, and opens nothing too early."""

import json

import numpy as np
import pytest
from scipy.signal import butter, resample_poly, sosfiltfilt
from synth import speech

from brmble_harness import cli, closed, collection, config, corpus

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


def frozen(monkeypatch, tmp_path, hashed):
    """As if the declaration of the next rehearsal had this hash of the limits. True is the right one."""
    d = json.loads(closed.path(closed.NEXT[0]).read_text(encoding="utf-8")) | {"limits_sha256": hashed}
    path = tmp_path / "limits.json"
    path.write_text(json.dumps(json.loads(config.PATH.read_text()) | {closed.COUNT: {"codecs": {}}}))
    for split in closed.ONCE:
        (tmp_path / closed.path(split).name).write_text(
            closed.path(split).read_text(encoding="utf-8"), encoding="utf-8"
        )
    monkeypatch.setattr(config, "PATH", path)
    if hashed is True:
        d["limits_sha256"] = closed.limits_sha256()
    closed.path(closed.NEXT[0]).write_text(json.dumps(d))


@pytest.mark.parametrize("hashed", [None, "of other limits"])
def test_nobody_hears_the_check_speakers_before_the_freeze(monkeypatch, tmp_path, capsys, hashed):
    frozen(monkeypatch, tmp_path, hashed)
    entry = corpus.utterances("check")[0]
    with pytest.raises(closed.ProofError, match="after the freeze"):
        corpus.load_vctk(entry)
    assert cli.main(["record", "--split", "check", "--per-speaker", "6"]) == cli.BROKEN
    assert "after the freeze" in capsys.readouterr().err


def test_after_the_freeze_they_are_open_and_the_lists_are_not(monkeypatch, tmp_path):
    frozen(monkeypatch, tmp_path, True)
    closed.may_be_heard(e["name"] for e in corpus.utterances("check"))
    closed.allow("check")
    with pytest.raises(closed.ProofError):
        closed.may_be_heard([corpus.utterances("rehearsal-3")[0]["name"]])


def test_the_check_needs_limits_and_all_recordings(monkeypatch, tmp_path):
    frozen(monkeypatch, tmp_path, True)
    path = tmp_path / "collection.json"
    monkeypatch.setattr(collection, "PATH", path)
    path.write_text(json.dumps({"limits": None}))
    with pytest.raises(closed.ProofError, match="no limits yet"):
        collection.check([])
    path.write_text(json.dumps({"limits": dict.fromkeys([*collection.MARGIN, *collection.STORED, "noise_dbfs"], 0)}))
    with pytest.raises(closed.ProofError, match="0 recorded pieces"):
        collection.check([])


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
    path = tmp_path / "collection.json"
    path.write_text(json.dumps({"limits": lim | {"noise_dbfs": 0.0}}))
    monkeypatch.setattr(collection, "PATH", path)
    asked = []

    def outside(profile, name, case):
        asked.append(profile)
        return {"profile": profile, "piece": name, "outside": ["noise_floor_dbfs"] if profile == "rig-tuned" else []}

    monkeypatch.setattr(collection, "_outside", outside)
    monkeypatch.setattr(collection.trials, "offline_case", lambda *a: None)
    monkeypatch.setattr(collection.trials, "rig_case", lambda *a: None)
    monkeypatch.setattr(collection, "run_all", lambda f, jobs, *a: [f(*job) for job in jobs])
    monkeypatch.setattr(collection, "_sound", lambda split, s, n: rows[0] | {"piece": f"{s}/{n}", "noise_dbfs": -1.0})
    clips = {"clips": [{}] * 4}
    made = [
        (tmp_path / f"{v}{n}" / "try1", {"variant": v, "material": clips})
        for v in ("tuned", "default")
        for n in range(36)
    ]
    r = collection.check(made)
    assert len(r["sound"]) == 72 and {p: asked.count(p) for p in asked} == dict.fromkeys(r["outside"], 72)
    assert r["beyond"] == {} and r["outside"]["rig-tuned"] == 72 and r["result"] == "fail"
    monkeypatch.setattr(collection, "_outside", lambda p, name, case: {"profile": p, "piece": name, "outside": []})
    assert collection.check(made)["result"] == "pass"
