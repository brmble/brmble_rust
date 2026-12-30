"""The filter for a new collection: what it leaves out, what it keeps, and when it refuses."""

import numpy as np
import pytest
from synth import speech

from brmble_harness import cli, closed, collection, corpus, material, sieve
from brmble_harness.signals import SR


@pytest.fixture(scope="module")
def files():
    """Eight files of 10 s, of a voice that reaches 20 kHz, as a good microphone gives it."""
    rng, x = np.random.default_rng(5), speech(80, 3)
    envelope = np.sqrt(np.convolve(x**2, np.ones(960) / 960, "same"))
    x = x + 0.1 * envelope * rng.normal(0, 1, len(x)) + 1e-5 * rng.normal(0, 1, len(x))
    return np.split(collection.equal(x)[: 80 * SR], 8)


@pytest.fixture(scope="module")
def lim():
    return collection.limits()


def tone(x, dbfs, hz=100):
    return x + np.sqrt(2) * 10 ** (dbfs / 20) * np.sin(2 * np.pi * hz * np.arange(len(x)) / SR)


def test_good_files_stay(files, lim):
    assert sieve.reasons(files, lim) == ({}, [])


def test_a_clipped_file_goes_alone(files, lim):
    xs = list(files)
    xs[2] = np.clip(xs[2], *(np.array([-0.3, 0.3]) * np.abs(xs[2]).max()))
    assert sieve.reasons(xs, lim) == ({2: ["clips"]}, [])


@pytest.mark.parametrize(
    ("damage", "why"),
    [
        (lambda x: tone(x, -65), "hum_db"),
        (lambda x: x + 10 ** (-55 / 20) * np.random.default_rng(1).normal(0, 1, len(x)), "noise_dbfs"),
    ],
    ids=["hum", "noise"],
)
@pytest.mark.parametrize("hit", [{3}, {0, 2, 4, 6}, set(range(8))], ids=["one", "half", "all"])
def test_a_flaw_is_found_in_the_files_that_have_it(files, lim, damage, why, hit):
    """Joined files do not see it in one of them, or in half: these measures look at the quietest tenth."""
    found, whole = sieve.reasons([damage(x) if i in hit else x for i, x in enumerate(files)], lim)
    assert found == dict.fromkeys(sorted(hit), [why]) and whole == ([why] if len(hit) == 8 else [])


def test_what_a_speaker_has_as_a_whole_takes_all_his_files(monkeypatch, files, lim):
    """Also the files in which it is too weak to be seen."""
    joined = sum(map(len, files))
    monkeypatch.setattr(collection, "sound", lambda x: len(x))
    monkeypatch.setattr(collection, "beyond", lambda n, lim: ["hum_db", "clips"] if n == joined else [])
    assert sieve.reasons(files, lim) == (dict.fromkeys(range(8), ["hum_db"]), ["hum_db"])


def row(speaker, files=20, out=0, left=9):
    return {
        "speaker": speaker,
        "files": files,
        "out": {f"{speaker}_{i}": ["clips"] for i in range(out)},
        "whole": [],
        "pieces_left": left,
    }


def test_one_bad_file_does_not_take_its_speaker():
    r = sieve.verdict([row("a", out=1), row("b"), row("c", left=sieve.PIECES), row("d", left=sieve.PIECES - 1)])
    assert r["speakers_out"] == ["d"] and list(r["files_out"]) == ["a_0"] and r["per_reason"] == {"clips": 1}


@pytest.mark.parametrize(
    ("rows", "refused"),
    [
        ([row("a", 10, 1)], []),
        ([row("a", 10, 2)], ["2 of 10 files"]),
        ([row("a", left=0), row("b"), row("c"), row("d")], []),
        ([row("a", left=0), row("b"), row("c")], ["1 of 3 speakers"]),
    ],
)
def test_a_collection_with_too_many_flaws_is_refused(rows, refused):
    r = sieve.verdict(rows)
    assert r["refused"] == refused
    assert ("not refused" in sieve.text({**r, "pieces": 5})) == (not refused)


def test_only_what_is_left_counts_for_the_pieces(monkeypatch, files):
    entries = [{"name": f"x_{i}", "samples": len(x)} for i, x in enumerate(files)]
    monkeypatch.setattr(corpus, "utterances", lambda split, speaker: entries)
    monkeypatch.setattr(corpus, "load_vctk", lambda e: files[int(e["name"][2:])])
    asked = []
    monkeypatch.setattr(material, "pieces_in", lambda split, speaker, left: asked.append(left) or 7)
    monkeypatch.setattr(sieve, "reasons", lambda xs, lim: ({1: ["clips"], 3: ["hum_db"]}, []))
    r = sieve._speaker("calibration", "x")
    assert r == {
        "speaker": "x",
        "files": 8,
        "out": {"x_1": ["clips"], "x_3": ["hum_db"]},
        "whole": [],
        "pieces_left": 7,
    }
    assert [e["name"] for e in asked[0]] == ["x_0", "x_2", "x_4", "x_5", "x_6", "x_7"]


@pytest.mark.parametrize("split", [*closed.NEXT, "proof", closed.COUNTED])
def test_it_opens_nothing_that_is_kept(split, monkeypatch):
    monkeypatch.setattr(sieve, "run_all", lambda *a: pytest.fail("the work began"))
    with pytest.raises(closed.ProofError):
        sieve.run(split)
    with pytest.raises(SystemExit):
        cli.main(["sieve", split])
