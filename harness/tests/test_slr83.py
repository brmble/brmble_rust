"""The draw of the rehearsals from SLR83, without the web and without sound."""

import importlib.util
import json
import random
from collections import Counter
from pathlib import Path

import pytest

from brmble_harness import material

HERE = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("make_slr83", HERE / "corpus" / "make_slr83.py")
make = importlib.util.module_from_spec(spec)
spec.loader.exec_module(make)

OF_LONDON = {"irm": 3, "mif": 2, "mim": 3, "nof": 5, "nom": 14, "scf": 6, "scm": 11, "sof": 28, "som": 29}


def speakers(left_out=0):
    everybody = [f"{sort}{i:05d}" for sort, n in OF_LONDON.items() for i in range(n)]
    return everybody[left_out:]


@pytest.mark.parametrize("left_out", [0, 5])
def test_everybody_has_one_task_and_the_lists_are_alike(left_out):
    lists, checks, unused = make.deal(speakers(left_out), random.Random(1))
    assert [len(v) for v in lists.values()] == [30, 30, 30] and len(checks) == 6
    assert sorted([s for v in lists.values() for s in v] + checks + unused) == sorted(speakers(left_out))
    # With 96 speakers only two women are among those for checks, and then a man takes the place, as the rule says.
    assert Counter(s[2] for s in checks) == ({"f": 2, "m": 4} if left_out else {"f": 3, "m": 3})
    for sort in OF_LONDON:
        got = [sum(s.startswith(sort) for s in v) for v in lists.values()]
        assert max(got) - min(got) <= 1, (sort, got)


def test_no_text_twice_in_a_list():
    said = [f"line {i}" for i in range(60)]
    texts = {s: {f"{s}_{i}.wav": t for i, t in enumerate(said)} for s in ("sof00001", "som00001")}
    files = {n: {"name": n, "samples": 6 * 48000} for t in texts.values() for n in t}
    got = make.lines("rehearsal-3", texts, 4, texts, files, random.Random(1))
    assert len(got) == len({texts[e["name"].split("_")[0]][e["name"]] for e in got})
    for s in texts:
        assert material.pieces_in("rehearsal-3", s, [e for e in got if e["name"].startswith(s)]) == 4


def test_too_few_lines_draw_nothing():
    texts = {s: {f"{s}_{i}.wav": f"line {i}" for i in range(10)} for s in ("sof00001", "som00001")}
    files = {n: {"name": n, "samples": 6 * 48000} for t in texts.values() for n in t}
    with pytest.raises(SystemExit):
        make.lines("rehearsal-3", texts, 4, texts, files, random.Random(1))


def drawn(monkeypatch, tmp_path, committed):
    entries = {"rehearsal-3": [{"name": "a"}], "check": [{"name": "b"}]}
    monkeypatch.setattr(make, "MANIFEST", tmp_path / "slr83.json")
    monkeypatch.setattr(make, "_draw", lambda folder: (entries, ["som1"], {}, {}, "the same random numbers"))
    monkeypatch.setattr(make, "lines", lambda name, who, n, texts, files, rng: [{"name": f"{who}{n}{rng}", "size": 1}])
    make.write(committed(entries))
    make.draw_second_check(tmp_path)
    return json.loads(make.MANIFEST.read_text())["splits"]


def test_the_second_check_is_drawn_once_and_after_the_same_first_draw(monkeypatch, tmp_path):
    got = drawn(monkeypatch, tmp_path, lambda entries: entries)
    assert got["check-2"] == [{"name": "['som1']12the same random numbers", "size": 1}]
    assert got["check"] == [{"name": "b"}]
    with pytest.raises(SystemExit, match="drawn already"):
        make.draw_second_check(tmp_path)
    with pytest.raises(SystemExit, match="does not come out as it is committed"):
        drawn(monkeypatch, tmp_path, lambda entries: entries | {"check": [{"name": "c"}]})


def test_the_same_words_are_the_same_text():
    assert make.plain('  "The sun," she said, isn\'t OUT!') == make.plain("the sun she said isn't out")
    assert make.archive("sof02484") == "southern_english_female" and make.archive("wem1") == "welsh_english_male"
    assert make.local("sof_02484_0123") == "sof02484_0123"
