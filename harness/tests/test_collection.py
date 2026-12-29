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
    "clips": lambda x: np.clip(x, -0.5 * np.abs(x).max(), 0.5 * np.abs(x).max()),
}


@pytest.mark.parametrize("what", DAMAGE)
def test_each_measure_sees_its_own_damage(sound, what):
    good = collection.sound(sound)
    lim = collection.limits_from([good])
    assert collection.beyond(good, lim) == []
    assert what in collection.beyond(collection.sound(DAMAGE[what](sound)), lim)


def test_the_volume_of_a_file_does_not_matter(sound):
    a, b = collection.sound(sound), collection.sound(0.1 * sound)
    assert a == pytest.approx(b, abs=0.1)


def test_every_measure_has_a_damage_and_no_value_is_no_pass(sound):
    assert set(DAMAGE) == set(collection.MARGIN)
    lim = collection.limits_from([collection.sound(sound)])
    for nothing in (None, float("nan")):
        assert collection.beyond(dict.fromkeys(lim, nothing), lim) == list(lim)


def test_a_limit_is_the_worst_piece_and_the_margin():
    rows = [dict.fromkeys(collection.MARGIN, v) for v in (10.0, 20.0)]
    lim = collection.limits_from(rows)
    assert lim["follows_db"] == 7 and lim["hum_db"] == 23 and lim["holes_percent"] == 22 and lim["clips"] == 0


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
    path.write_text(json.dumps({"limits": dict.fromkeys([*collection.MARGIN, "noise_dbfs"], 0)}))
    with pytest.raises(closed.ProofError, match="0 recorded pieces"):
        collection.check([])
