"""The four combinations of official Mumble and Brmble: what is recorded, what is refused, and what is reported."""

import copy
import hashlib
import json
import pickle
import subprocess
from collections import Counter

import numpy as np
import pytest
from test_rig import STUBS, fake_docker, mat, shell, speech  # noqa: F401

from brmble_harness import analysis, bare, cli, compare, corpus, detect, metrics, opus, report, rig
from brmble_harness.config import limits

OURS = "brmble-40k-10ms"
FOUR = compare.combinations("tuned", OURS)
BUILD = {"commit": "c" * 40, "sha256": "d" * 64}


def test_the_first_combination_is_mumble_alone():
    assert FOUR == ["tuned+tuned", f"tuned+{OURS}", f"{OURS}+tuned", f"{OURS}+{OURS}"]
    assert rig.clients("tuned") == ("tuned", "tuned") and rig.clients(FOUR[1]) == ("tuned", OURS)


def test_every_text_has_every_combination_once_and_in_random_order():
    runs = compare.plan(FOUR, "calibration", 3, seed=1)
    who = corpus.speakers("calibration")
    assert Counter(runs) == Counter((v, "calibration", f"{s}.{n}", 1) for v in FOUR for s in who for n in range(3))
    groups = [runs[i : i + 4] for i in range(0, len(runs), 4)]
    assert all(len({r[2] for r in g}) == 1 for g in groups)  # neighbours in time, so equal conditions
    assert len({tuple(r[0] for r in g) for g in groups}) > 10
    # Nobody always goes first.
    assert min(Counter(g[0][0] for g in groups).values()) >= 2
    assert runs == compare.plan(FOUR, "calibration", 3, seed=1) != compare.plan(FOUR, "calibration", 3, seed=2)


def test_settings_of_brmble_follow_from_the_name():
    assert json.loads(rig.settings("brmble-72k-20ms")) == {
        "brmble": ["--bitrate", "72", "--packet", "20", "--mode", "continuous"]
    }
    with pytest.raises(FileNotFoundError):
        rig.settings("brmble-fast")
    lengths = {"tuned": 10, "tuned-72k": 10, "default": 20, "brmble-72k-20ms": 20, OURS: 10}
    assert {n: rig.frame_ms(n) for n in lengths} == lengths


def test_the_build_is_a_part_of_the_recipe():
    one, other = (rig.conditions(FOUR[1], brmble=BUILD | {"sha256": x * 64}) for x in "de")
    assert one != other
    assert rig.conditions(FOUR[1], brmble=BUILD) != rig.conditions(FOUR[2], brmble=BUILD) | {"variant": FOUR[1]}
    for variant, build in ((FOUR[1], None), ("tuned", BUILD), (FOUR[0], BUILD)):
        with pytest.raises(rig.RigError, match="build of Brmble"):
            rig.conditions(variant, brmble=build)


def test_each_side_gets_its_own_settings(tmp_path, monkeypatch, mat):  # noqa: F811
    calls = fake_docker(monkeypatch)
    rig.record(tmp_path / "a", mat, FOUR[2], brmble=BUILD, program=tmp_path)
    args = next(c for c in calls if c[0] == "run")
    assert f"SETTINGS_A={rig.settings(OURS)}" in args and f"SETTINGS_B={rig.settings('tuned')}" in args
    assert f"{tmp_path}:/brmble:ro" in args
    calls.clear()
    rig.record(tmp_path / "b", mat, FOUR[0])
    assert not any("/brmble" in str(a) for c in calls for a in c)


def sent(folder, text, **kw):
    (folder / "A.log").write_text(text)
    rig._check_brmble(folder / "A.log", OURS, **kw)


def test_brmble_that_sent_something_else_is_refused(tmp_path):
    line = "Sending: 6000 packets of {} ms in 1 utterances, {} kb/s\n"
    sent(tmp_path, "connected\n" + line.format(10, 40) + "more\n")
    for wrong in (line.format(20, 40), line.format(10, 35), line.format(10, 40.9)):
        with pytest.raises(rig.RigError, match="not as brmble-40k-10ms"):
            sent(tmp_path, wrong)
    sent(tmp_path, "it crashed", failed=True)  # that is a result of the client
    with pytest.raises(rig.RigError, match="does not say what it sent"):
        sent(tmp_path, "all went well")


def test_only_the_side_that_failed_may_be_silent_about_what_it_sent(tmp_path):
    (tmp_path / "A.log").write_text("it crashed")
    (tmp_path / "B.log").write_text("all went well")
    (tmp_path / "client-error.txt").write_text("client A ended with code 101 during the call\n")
    with pytest.raises(rig.RigError, match="B.log"):
        rig._check_settings(tmp_path, FOUR[3])
    (tmp_path / "rig-error.txt").write_text("rig: netem failed\n")  # invalid anyway
    rig._check_settings(tmp_path, FOUR[3])


# (2)
def test_a_program_that_is_not_the_noted_one_is_refused(tmp_path, monkeypatch):
    def git(*args):
        who = ("-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false")
        r = subprocess.run(["git", "-C", tmp_path, *who, *args], capture_output=True, text=True, check=True)
        return r.stdout.strip()

    git("init", "-q")
    git("commit", "-q", "--allow-empty", "-m", "one")
    commit = git("rev-parse", "HEAD")
    monkeypatch.setattr(rig, "ROOT", tmp_path)
    monkeypatch.setattr(rig, "docker", lambda *a, **k: pytest.fail("nothing may be built here"))
    folder = tmp_path / "out" / "brmble" / commit[:12]
    folder.mkdir(parents=True)
    (folder / "brmble-pulse").write_bytes(b"program")
    right = {"commit": commit, "sha256": rig._sha256(b"program")}
    for wrong in (None, {}, right | {"commit": "e" * 40}, right | {"sha256": "e" * 64}):
        if wrong is not None:
            (folder / "build.json").write_text(json.dumps(wrong))
        with pytest.raises(rig.RigError, match="not the program"):
            rig.build_brmble("HEAD")
    (folder / "build.json").write_text(json.dumps(right | {"how": "by hand"}))
    assert rig.build_brmble("HEAD") == (right, folder)


def test_a_client_that_takes_commands_is_asked_to_end(tmp_path):
    script = """
    mkfifo pipe; exec {fd}<>pipe; commands[A]=$fd
    bash -c 'read -r word; echo "told to $word"' <&"$fd" & client[A]=$!
    sleep 60 & client[B]=$!
    quit_clients; echo done; kill ${client[B]}
    """
    r, error = shell(tmp_path, STUBS + script)
    assert "told to quit" in r.stdout and "done" in r.stdout and error == ""


def test_a_client_that_does_not_end_is_a_result_of_the_client(tmp_path):
    script = "mkfifo pipe; exec {fd}<>pipe; commands[A]=$fd; sleep 60 & client[A]=$!; quit_clients; kill $!"
    assert "client A did not end when it was asked to" in shell(tmp_path, STUBS + script)[1]


# --- the report ----------------------------------------------------------------------------------------------


def row(variant, seed, parallel=6, score=4.0, delay=60.0, gain=4.0, alarms=None, pieces=None):
    """`pieces`: the level of each piece. Opus alone gives `gain`, so Brmble that talks is right with that."""
    alone = gain if variant.startswith(OURS) else None
    clips = [
        {"clip": i, "speaker": seed.split(".")[0], "found": True, "visqol": score, "plcmos": score} for i in (0, 1)
    ]
    kinds = ("gap", "discontinuity", "delay_jump", "mismatch", "delay_stays", "onset_lost")
    return {
        "run": f"{variant}_{seed}", "variant": variant, "seed": seed, "repeat": 1, "trace": "",
        "load": {"cpu": 0.2, "cpu_1s": 0.4, "stall_ms": 3.0}, "refused": 0,
        "session": f"x{parallel}", "client_error": [],
        "parallel": parallel, "together": parallel, "brmble": BUILD if OURS in variant else None, "own_words": {},
        "device_ms": 9.7 if variant.endswith(OURS) else 0.4,
        "seconds_judged": 60.0, "buffers": [], "clips": clips, "events": [], "alarms": alarms or {},
        "delay_ms": {"speech": {"median": delay, "p5": delay, "p95": delay + 1, "max": delay}, "chirps": None,
                     "chirps_unclear": 0, "chirps_sent": 5},
        "counts": dict.fromkeys(kinds, 0), "mismatch_not_followed": [], "cut_or_slide": [],
        "events_per_minute": 0.0, "gap_ms": 0, "clip_runs": 0, "cut_off_peaks": [],
        "gain_db": gain, "level_change_db": gain, "bare": None,
        "levels": [{"db": x, "alone_db": alone} for x in (pieces or (gain, gain))],
    }  # fmt: skip


TEXTS = [f"p{s}.0" for s in range(6)]


def test_differences_are_from_mumble_with_the_same_speech():
    rows = []
    for i, text in enumerate(TEXTS):
        for k, v in enumerate(FOUR):
            rows.append(row(v, text, score=3 + 0.1 * i + 0.2 * k, delay=50 + i - 5 * k))
            rows.append(row(v, text, 1, score=1.0, delay=40 + i - 7 * k))
    r = compare.summary(rows, FOUR, "rig-tuned")
    for k, v in enumerate(FOUR[1:], 1):
        x = r["variants"][v]
        assert x["difference"]["visqol"]["mean"] == pytest.approx(0.2 * k)  # not from the runs for the delay
        assert x["difference"]["visqol"]["n"] == 12 and x["difference"]["visqol"]["levels"]["speaker"] == 6
        assert x["delay_alone"]["difference"]["mean"] == pytest.approx(-7 * k)
        assert x["delay_beside"]["difference"]["mean"] == pytest.approx(-5 * k)
        # The means are of the same recordings, so they differ by exactly that.
        first = r["variants"][FOUR[0]]
        assert x["visqol"]["mean"] - first["visqol"]["mean"] == pytest.approx(x["difference"]["visqol"]["mean"])
        assert (x["runs"], x["recorded"]) == (6, 12)
    assert r["variants"][FOUR[0]]["difference"] == {}
    assert r["status"] == "pass"


def test_speech_that_was_not_recognised_has_no_level_in_the_table():
    rows = [row(v, t, gain=4.0) for v in FOUR for t in TEXTS]
    other_voice = next(r for r in rows if r["variant"] == FOUR[1])
    other_voice["level_change_db"] = 30.0
    other_voice["delay_ms"]["speech"] = None
    r = compare.summary(rows, FOUR, None)
    x = r["variants"][FOUR[1]]
    assert (x["level_change_db"]["max"], x["level_change_db"]["n"], x["level_unknown"]) == (4.0, 5, 1)
    assert [r["variants"][v]["level_unknown"] for v in FOUR] == [0, 1, 0, 0]
    text = report.compare_md(r | {"sessions": {}})
    table = text[text.index("Change of the speech level dB") :].split("\n\n")[0]
    assert "Left out: speech not recognised" in table and "30" not in table
    assert [line.split("|")[-2].strip() for line in table.splitlines()[2:]] == ["-", "1", "-", "-"]


def test_the_range_of_mumble_says_nothing_about_the_level_of_a_talking_brmble():
    ranges = limits()["ranges"]["rig-tuned"]
    low = {"level_change_db": {"value": 0.0, "low": ranges["level_min_db"], "high": ranges["level_max_db"]}}
    high = {"level_change_db": {"value": 20.0, "low": ranges["level_min_db"], "high": ranges["level_max_db"]}}
    late = {"delay_ms": {"value": 200.0, "low": None, "high": ranges["delay_max_ms"]}}
    rows = [row(v, t, alarms=low) for v in FOUR for t in TEXTS]
    r = compare.summary(rows, FOUR, "rig-tuned")["variants"]
    assert [list(r[v]["alarms"]) for v in FOUR] == [["level_change_db low"]] * 2 + [[]] * 2
    assert r[FOUR[1]]["alarms"]["level_change_db low"] == {
        "runs": 6, "of": 6, "worst": 0.0, "limit": ranges["level_min_db"],
    }  # fmt: skip
    rows = [row(v, t, alarms=high | late) for v in FOUR for t in TEXTS]
    r = compare.summary(rows, FOUR, "rig-tuned")["variants"]
    assert [set(r[v]["alarms"]) for v in FOUR] == [{"level_change_db high", "delay_ms high"}] * 2 + [
        {"delay_ms high"}
    ] * 2


def leveled(change, kind="rig-tuned", texts=TEXTS):
    """The summary and the report when these pieces are other than they should be. {combination: [(dB, dB) per text]}"""
    rows = []
    for v in FOUR:
        right = 0.1 if v.startswith(OURS) else 5.4  # Mumble raises the voice
        for i, t in enumerate(texts):
            off = change.get(v, [(0, 0)] * len(texts))[i]
            pieces = [None if x is None else right + x for x in off]
            rows.append(row(v, t, gain=right, pieces=pieces))
    r = compare.summary(rows, FOUR, kind)
    return r, report.compare_md(r | {"sessions": {}})


@pytest.mark.parametrize("v", FOUR[1:])
def test_brmble_may_not_be_softer_or_louder_than_what_should_come_out(v):
    """5.3 dB softer than Mumble is no fault, because Mumble raises the voice. A loss of our own is one."""
    r, text = leveled({})
    assert r["status"] == "pass" and all(r["variants"][w]["level"]["ok"] for w in FOUR[1:])
    assert "5.3 dB softer than with Mumble.** That is no fault" in text and "than it should be" not in text
    for loss in (-1.2, 1.2):
        r, text = leveled({v: [(loss, loss)] * 6})
        assert r["status"] == "fail"
        assert [w for w in FOUR[1:] if not r["variants"][w]["level"]["ok"]] == [v]
        assert f"**{v}: Brmble is {'softer' if loss < 0 else 'louder'} than it should be**" in text
    assert leveled({v: [(-0.9, -0.9)] * 6})[0]["status"] == "pass"
    # The whole interval has to be within 1 dB, and not only the mean.
    r, _ = leveled({v: [(-2.4, -2.4)] * 2 + [(0, 0)] * 4})
    x = r["variants"][v]["level"]
    assert x["difference"]["mean"] == pytest.approx(-0.8) and x["difference"]["low"] < -1 and r["status"] == "fail"


def test_a_loss_in_a_few_texts_is_not_hidden_by_the_mean():
    many = [f"p{s}.0" for s in range(20)]
    r, text = leveled({FOUR[1]: [(0, -3.0)] + [(0, 0)] * 19}, texts=many)
    x = r["variants"][FOUR[1]]["level"]
    assert x["ok"] and r["status"] == "pass"
    assert [(p["text"], round(p["db"], 1)) for p in x["outside"]] == [("p0.0, piece 2", -3.0)]
    assert x["worst"][0] == x["outside"][0] and len(x["worst"]) == compare.WORST
    assert f"these pieces are more than {x['limit_of_a_piece']} dB off:** p0.0, piece 2 (-3.0 dB)" in text
    # Brmble that talks has the limit of its own codec, and other settings of Mumble have none.
    ranges = limits()["ranges"]
    assert x["limit_of_a_piece"] == ranges["rig-tuned"]["level_beside_db"]
    assert r["variants"][FOUR[2]]["level"]["limit_of_a_piece"] == ranges["codec-40k-10ms"]["level_beside_db"]
    r, text = leveled({FOUR[1]: [(-3, -3)] * 6}, kind=None)
    assert r["variants"][FOUR[1]]["level"]["limit_of_a_piece"] is None and r["status"] == "fail"
    assert "no limit for these settings" in text


def test_a_level_that_cannot_be_measured_is_not_fine():
    r, text = leveled({FOUR[3]: [(None, 0)] + [(0, 0)] * 5})
    assert r["status"] == "fail" and r["variants"][FOUR[3]]["level"]["silent"] == ["p0.0, piece 1"]
    assert f"{FOUR[3]}: the level cannot be measured** in p0.0, piece 1" in text
    # If it is Mumble that gives nothing, then nobody knows what should come out. That is no fault, and no pass.
    r, text = leveled({FOUR[0]: [(None, 0)] + [(0, 0)] * 5})
    assert r["status"] == "unknown" and r["variants"][FOUR[1]]["level"]["nothing_beside_it"] == ["p0.0, piece 1"]
    # The table says the same as the verdict.
    mine = [line.split(" | ") for line in text.splitlines() if line.startswith(f"| {FOUR[1]} | {FOUR[0]} |")]
    assert [x[3] for x in mine if len(x) == 6] == [report.WITHIN[None]]
    assert f"**{FOUR[1]}: nobody can say whether Brmble changes the level**" in text
    assert "because Mumble gave no output there:** p0.0, piece 1" in text


def test_one_speaker_shows_nothing_about_the_level():
    r, text = leveled({}, texts=["p0.0", "p0.1"])
    assert r["variants"][FOUR[1]]["level"]["ok"] is None
    assert r["status"] == "unknown" and "nobody can say whether Brmble changes the level" in text


@pytest.mark.parametrize(("status", "code"), [("pass", 0), ("fail", 1), ("unknown", 2)])
def test_an_unknown_level_is_no_pass(tmp_path, monkeypatch, status, code):
    from brmble_harness import cli

    monkeypatch.setattr(corpus, "verify", lambda *a, **k: 0)
    monkeypatch.setattr(rig, "session", lambda *a, **k: ([], {}))
    monkeypatch.setattr(compare, "report", lambda *a: {"status": status})
    monkeypatch.setattr(report, "compare_md", lambda r: "")
    assert cli.main(["compare", "--recordings", str(tmp_path)]) == code


def test_the_report_says_which_mumble_it_is_about():
    assert report.ONLY_TUNED in leveled({})[1]
    four = compare.combinations("default", OURS)
    rows = [row(v, t) for v in four for t in TEXTS]
    assert report.ONLY_TUNED not in report.compare_md(compare.summary(rows, four, None) | {"sessions": {}})


# (8)
def test_a_client_that_crashes_after_some_speech_counts_and_is_shown():
    rows = [row(v, t) for v in FOUR for t in TEXTS]
    assert compare.summary(rows, FOUR, "rig-tuned")["status"] == "pass"
    rows[-1]["client_error"] = ["client B ended with code 101 during the call"]  # and there was output before
    r = compare.summary(rows, FOUR, "rig-tuned")
    assert r["status"] == "fail"
    assert [len(x["client_failed"]) for x in r["variants"].values()] == [0, 0, 0, 1]
    text = report.compare_md(r | {"sessions": {}})
    assert "a client failed** in" in text and "ended with code 101" in text and "| 1 of 6 |" in text
    # Also in a text that is left out of the means.
    rows = [r for r in rows if (r["variant"], r["seed"]) != (FOUR[0], TEXTS[-1])]
    assert len(compare.summary(rows, FOUR, None)["variants"][FOUR[3]]["client_failed"]) == 1


# (5)
def test_a_text_without_all_combinations_is_left_out_and_named():
    rows = [row(v, t, score=1.0 if t == TEXTS[0] else 4.0) for v in FOUR for t in TEXTS]
    rows = [r for r in rows if (r["variant"], r["seed"]) not in ((FOUR[1], TEXTS[0]), (FOUR[3], TEXTS[0]))]
    r = compare.summary(rows, FOUR, "rig-tuned")
    assert [x["visqol"]["mean"] for x in r["variants"].values()] == [4.0] * 4
    assert [x["runs"] for x in r["variants"].values()] == [5] * 4
    assert r["incomplete"] == [{"text": f"x6 {TEXTS[0]} 1", "missing": [FOUR[1], FOUR[3]]}]
    assert f"x6 {TEXTS[0]} 1: no {FOUR[1]}, {FOUR[3]}" in report.compare_md(r | {"sessions": {}})
    with pytest.raises(rig.RigError, match="all four"):
        compare.summary([row(v, TEXTS[i]) for i, v in enumerate(FOUR)], FOUR, None)


# (4)
def test_the_same_text_in_two_sessions_is_two_comparisons():
    rows = []
    for session, more in (("one", 0.1), ("two", 0.3)):
        for t in TEXTS:
            rows += [row(v, t, score=3 + more * k) | {"session": session} for k, v in enumerate(FOUR)]
    x = compare.summary(rows, FOUR, None)["variants"][FOUR[1]]["difference"]["visqol"]
    assert x["n"] == 24 and x["mean"] == pytest.approx(0.2)
    with pytest.raises(rig.RigError, match="two recordings of one text"):
        compare.summary([*rows, rows[0]], FOUR, None)


# (6)
def test_the_proxy_is_a_part_of_the_network():
    runs = [{"netem": n, "env": e} for n in (None, "delay 5ms") for e in ({}, {"PROXY_CMD": "N1"}, {"PROXY_CMD": "N2"})]
    assert len({compare.network(r) for r in runs}) == 6 and compare.network(runs[0]) == ""
    rows = []
    for i, r in enumerate(runs[:3]):
        rows += [row(v, t, score=3 + i * k) | {"trace": compare.network(r)} for k, v in enumerate(FOUR) for t in TEXTS]
    r = compare.summary(rows, FOUR, None)
    x = r["variants"][FOUR[1]]["difference"]["visqol"]
    assert x["n"] == 36 and x["mean"] == pytest.approx(1) and x["levels"]["trace"] == 3
    assert "good; PROXY_CMD=N1; PROXY_CMD=N2" in report.compare_md(r | {"sessions": {}})


# (3)
@pytest.mark.parametrize("what, other", [("versions", {"client": "2"}), ("image_id", "sha256:two"), ("image_id", None)])
def test_a_report_is_about_one_rig(what, other):
    runs = [{"versions": {"client": "1"}, "image_id": "sha256:one"} for _ in range(4)]
    compare._require_one_rig(runs)
    with pytest.raises(rig.RigError, match=what):
        compare._require_one_rig([*runs, runs[0] | {what: other}])
    with pytest.raises(rig.RigError, match="unknown"):
        compare._require_one_rig([{"versions": {"client": "1"}}])


def test_the_load_is_told_and_every_refused_recording_counts(tmp_path):
    for n, why in enumerate((["host CPU 78.5% on average, limit 50%"], ["machine stalled"], [])):
        (tmp_path / f"try{n + 1}").mkdir()
        (tmp_path / f"try{n + 1}" / "run.json").write_text(json.dumps({"invalid": why}))
    assert compare.refused(tmp_path / "try3") == 2
    rows = [row(v, t) for v in FOUR for t in TEXTS]
    rows[-1] |= {"refused": 2, "load": {"cpu": 0.45, "cpu_1s": 0.9, "stall_ms": 12.0}}
    r = compare.summary(rows, FOUR, "rig-tuned")
    assert [x["load_beside"]["refused"] for x in r["variants"].values()] == [0, 0, 0, 2]
    assert r["variants"][FOUR[3]]["load_beside"]["cpu"]["max"] == 0.45
    assert r["variants"][FOUR[3]]["load_alone"] is None
    text = report.compare_md(r | {"sessions": {}})
    assert "| 6 | 6 | 2 | 24 (20 to 45) | 90 | 4.5 (3.0 to 12.0) |" in text and "50% CPU" in text


def test_the_number_at_once_is_the_real_one_if_it_is_known():
    rows = [row(v, t) | {"together": n} for v in FOUR for t, n in zip(TEXTS, (6, 6, 6, 4, 4, None), strict=True)]
    assert compare.summary(rows, FOUR, None)["variants"][FOUR[0]]["load_beside"]["at_once"] == ["4", "6", "at most 6"]


def test_the_load_of_one_at_a_time_is_told_apart():
    calm = {"cpu": 0.1, "cpu_1s": 0.15, "stall_ms": 1.0}
    rows = [row(v, t) for v in FOUR for t in TEXTS]
    rows += [row(v, t, parallel=1) | {"load": calm} for v in FOUR for t in TEXTS]
    r = compare.summary(rows, FOUR, None)
    for x in r["variants"].values():
        assert x["load_beside"]["cpu"]["mean"] == pytest.approx(0.2) and x["load_beside"]["cpu_1s"] == 0.4
        assert x["load_alone"]["cpu"]["mean"] == pytest.approx(0.1) and x["load_alone"]["cpu_1s"] == 0.15
        assert x["load_alone"]["recorded"] == x["load_beside"]["recorded"] == len(TEXTS)
    text = report.compare_md(r | {"sessions": {}})
    assert text.count("| 6 | 6 | 0 | 20 (20 to 20) | 40 |") == text.count("| 1 | 6 | 0 | 10 (10 to 10) | 15 |") == 4


def step_rows():
    """Mumble 4.0, Opus as Mumble sets it 4.3, as Brmble sets it 4.5, Brmble 4.4. Texts differ much more than that."""
    rows, codec = [], []
    for i, t in enumerate(TEXTS):
        rows += [row(v, t, score=3 + 0.1 * i + s) for v, s in zip(FOUR, (1.0, 1.0, 1.4, 1.4), strict=True)]
        codec += [row(n, t, score=3 + 0.1 * i + s) for n, s in zip(compare.CODEC.values(), (1.3, 1.5), strict=True)]
    return rows, codec


def test_the_steps_from_mumble_to_brmble_add_up():
    rows, codec = step_rows()
    steps = compare.why(rows, codec, [], FOUR)["steps"]
    got = {name: d["visqol"]["mean"] for name, d in steps.items()}
    assert list(got.values()) == [pytest.approx(x) for x in (0.3, 0.2, -0.1, 0.4)]
    *parts, together = got.values()
    assert sum(parts) == pytest.approx(together)
    assert together == compare.summary(rows, FOUR, None)["variants"][FOUR[2]]["difference"]["visqol"]["mean"]


def test_what_belongs_to_the_first_table_stands_below_it():
    rows, codec = step_rows()
    for r in rows:
        r["level_change_db"] = 0.1 if r["variant"].startswith(OURS) else 5.4
    r = compare.summary(rows, FOUR, None) | {"sessions": {}}
    text = report.compare_md(r | {"why": compare.why(rows, codec, [], FOUR)})
    below = text.split("## Quality")[1].split("## Delay")[0]
    assert "| The mode of Opus | +0.20 (+0.20 to +0.20, n 12) |" in below and "was not measured" in below
    assert "5.3 dB softer" in below and "That is no fault" in below
    assert "needs a good network" in report.compare_md(r)


SNAPSHOT = """Sink Input #0
\tDriver: module-remap-sink.c
\tSink: 0
\tBuffer Latency: 20 usec
\tSink Latency: 1500 usec
Sink Input #2
\tSink: 1
\tBuffer Latency: 0 usec
\tSink Latency: 9999 usec
\t\tapplication.name = "Mumble"
Sink Input #3
\tSink: 3
\tBuffer Latency: 9000 usec
\tSink Latency: 7250 usec
"""


def test_the_block_of_the_device_comes_from_the_right_device(tmp_path):
    assert compare.baseline.device_latency(tmp_path) is None
    (tmp_path / "sink-inputs.txt").write_text(SNAPSHOT)
    assert compare.baseline.device_latency(tmp_path) == 7.25  # not the 9.999 of the one that nobody listens to


def test_a_block_is_unknown_with_few_recordings():
    """The largest of a few latencies is often much smaller than the block."""
    rows = [row(v, f"p{n}.0") for v in (FOUR[0], FOUR[1]) for n in range(compare.ENOUGH_FOR_A_BLOCK)]
    assert compare.blocks(rows) == {"tuned": 0.5, OURS: 10.0}
    assert compare.blocks(rows[1:]) == compare.blocks(rows[:-1]) == {"tuned": None, OURS: None}
    few = report.compare_md(
        compare.summary([row(v, t, parallel=1) for v in FOUR for t in TEXTS], FOUR, None) | {"sessions": {}}
    )
    assert "unknown part" in few and "| - | 60.0 (60.0 to 60.0) |" in few and "| - | - | ? | 60.0, 60.0, 60.0 |" in few


def test_a_block_that_was_measured_needs_no_estimate():
    rows = [row(v, TEXTS[0]) | {"block_ms": 0.5} for v in FOUR]
    assert compare.blocks(rows) == {"tuned": 0.5, OURS: 0.5}
    assert compare.blocks([*rows, row(FOUR[0], TEXTS[1])]) == {"tuned": None, OURS: None}


def test_the_hidden_part_of_a_delay_is_added_for_each_listener(monkeypatch):
    """The rig hid 10 ms with Brmble as the listener and 0.5 ms with tuned Mumble, and so it flattered Brmble."""
    monkeypatch.setattr(compare, "ENOUGH_FOR_A_BLOCK", 24)
    ms = dict(zip(FOUR, (67.0, 27.1, 53.0, 13.1), strict=True))
    rows = [row(v, t, parallel=p, delay=ms[v]) for v in FOUR for t in TEXTS for p in (1, 4)]
    assert compare.blocks(rows) == {"tuned": 0.5, OURS: 10.0}
    r = compare.summary(rows, FOUR, None)
    assert [x["hidden_ms"] for x in r["variants"].values()] == [0.5, 10.0, 0.5, 10.0]
    text = report.compare_md(r | {"sessions": {}})
    # Corrected and as it was in the recording, beside each other in both tables.
    first = text.split("## Quality")[1].split("## Delay")[0]
    assert "| 23.1 (23.1 to 23.1) | 13.1 (13.1 to 13.1) |" in first and "looks 9.5 ms faster than it is" in first
    alone = text.split("## Delay")[1].split("## Level")[0]
    assert "| 23.1, 23.1, 23.1 | -44.4 (-44.4 to -44.4, n 6) | 10.0 | 13.1, 13.1, 13.1 | -53.9 " in alone
    assert "| 53.5, 53.5, 53.5 | -14.0 (-14.0 to -14.0, n 6) | 0.5 |" in alone


def test_starts_that_lie_together_are_seen():
    """The rig once started both clients in step: 29 of 30 calls had one delay, and it looked like the only one."""
    even = [57 + 10 * n / 30 for n in range(30)]
    assert compare.starts(even)["chance"] > 0.9
    for together in ([67.0] * 29 + [57.0], [60 + 0.05 * n for n in range(30)], [69.9, 70.1] * 15, [36.1] * 10):
        assert compare.starts(together)["chance"] < 0.05
    assert compare.starts([67.0] * 9) is None


def test_mismatches_are_shown_in_both_ways():
    rows = [row(v, f"p{n}.0") for n in range(3) for v in FOUR]
    for r in rows:
        if r["variant"] == FOUR[1]:
            r["counts"]["mismatch"], r["mismatch_not_followed"], r["cut_or_slide"] = 1, [1.0, 2.0, 3.0], [[4.0, 20]] * 2
    text = report.compare_md(compare.summary(rows, FOUR, "rig-tuned") | {"sessions": {}})
    part = text[text.index("counted in two ways") :]
    assert f"| {FOUR[1]} | 3 | 3 | 9 | 6 |" in part and f"| {FOUR[0]} | 3 | 0 | 0 | 0 |" in part
    assert "## Outside the limits" in part


def test_it_does_not_matter_where_a_step_of_10_ms_begins():
    delays = [57.4, 58.9, 61.4, 63.9, 64.4, 64.9, 66.0, 66.5, 67.0, 67.0]
    seen = [compare.starts([d + move for d in delays])["chance"] for move in (0, 0.7, 3, 5, 9.99, 10)]
    assert max(seen) == min(seen)


def test_chance_calls_one_even_series_in_twenty_uneven():
    rng = np.random.default_rng(2)
    called = np.mean([compare.starts(rng.uniform(50, 60, 30).tolist())["chance"] < 0.05 for _ in range(2000)])
    assert 0.035 < called < 0.065


def test_the_report_shows_the_lowest_the_middle_and_the_highest_start():
    rows = [row(v, f"p{n}.0", delay=57 + n if v == FOUR[0] else 40.0) for v in FOUR for n in range(10)]
    rows = [r | {"block_ms": 0.5, "together": 1 if r["seed"] == "p3.0" else 3} for r in rows]
    delay = report.compare_md(compare.summary(rows, FOUR, None) | {"sessions": {}}).split("## Delay")[1]
    first, second = (next(x for x in delay.splitlines() if x.startswith(f"| {v} | beside")) for v in FOUR[:2])
    assert "| 10 | 9 | 57.5, 62.0, 66.5 |" in first and "not ruled out" in first
    assert "| 40.5, 40.5, 40.5 | -21.5 " in second and "**no**" in second


def test_an_unknown_block_stays_unknown(monkeypatch):
    monkeypatch.setattr(compare, "ENOUGH_FOR_A_BLOCK", 24)
    rows = [row(v, t, parallel=p) for v in FOUR for t in TEXTS for p in (1, 4)]
    rows[-1]["device_ms"] = None
    lost = compare.summary(rows, FOUR, None)
    assert lost["variants"][FOUR[3]]["hidden_ms"] is None
    assert "unknown part" in report.compare_md(lost | {"sessions": {}})


def test_equal_blocks_give_no_warning(monkeypatch):
    monkeypatch.setattr(compare, "ENOUGH_FOR_A_BLOCK", 12)
    rows = [row(v, t) | {"device_ms": 0.45} for v in FOUR for t in TEXTS]
    text = report.compare_md(compare.summary(rows, FOUR, None) | {"sessions": {}})
    assert "it was added here" in text and "faster than it is" not in text and "inferred from its latency" in text
    text = report.compare_md(compare.summary([r | {"block_ms": 0.5} for r in rows], FOUR, None) | {"sessions": {}})
    assert "measured in every recording" in text and "inferred" not in text


def test_an_explanation_is_compared_with_mumble_of_its_own_session():
    rows, codec = step_rows()
    first, changed = compare.explained("tuned")
    assert first == FOUR[0] and rig.explanation(rig.clients(changed)[0])
    other = [row(first, t, score=2.0, gain=5.0) | {"session": "explain"} for t in TEXTS]
    other += [row(changed, t, score=2.25, gain=0.0) | {"session": "explain"} for t in TEXTS]
    alone = [row(compare.CODEC["mumble"], t, score=2.35) | {"session": "explain"} for t in TEXTS]
    why = compare.why(rows, codec + alone, other, FOUR)
    x = why["explained"]
    assert x["variant"] == changed and x["runs"] == len(TEXTS)
    assert x["difference"]["visqol"]["mean"] == pytest.approx(0.25)
    assert x["left"]["visqol"]["mean"] == pytest.approx(0.1)
    assert [g["mean"] for g in x["gain_db"].values()] == [5.0, 0.0]
    before = compare.why(rows, codec, [], FOUR)
    assert (why["steps"], why["scores"]) == (before["steps"], before["scores"])  # it changes nothing else
    text = report.compare_md(compare.summary(rows, FOUR, None) | {"sessions": {}, "why": why})
    assert "never an opponent" in text and "0.0 dB (n 6) instead of 5.0 dB (n 6)" in text
    assert "Left out of that" not in text and "There a client failed" not in text


def test_what_goes_wrong_in_an_explanation_is_counted_and_named():
    rows, codec = step_rows()
    first, changed = compare.explained("tuned")
    other = [row(v, t, score=s) | {"session": "explain"} for v, s in ((first, 2.0), (changed, 2.25)) for t in TEXTS]
    alone = [row(compare.CODEC["mumble"], t, score=2.35) | {"session": "explain"} for t in TEXTS]
    # Nothing was heard of one, one crashed later, and one text has only one of the two.
    other[0] |= {"gain_db": None, "delay_ms": {"speech": None}}
    other[7]["client_error"] = ["client A ended with code 101"]
    other[5] |= {"clips": row(first, TEXTS[5], score=1.0)["clips"], "gain_db": 40.0}
    del other[11]
    why = compare.why(rows, codec + alone, other, FOUR)
    x = why["explained"]
    assert x["runs"] == 5 and x["difference"]["visqol"]["n"] == x["left"]["visqol"]["n"] == 10
    assert x["difference"]["visqol"]["mean"] == pytest.approx(0.25)
    assert [(g["mean"], g["n"]) for g in x["gain_db"].values()] == [(4.0, 4), (4.0, 5)]
    text = report.compare_md(compare.summary(rows, FOUR, None) | {"sessions": {}, "why": why})
    assert f"explain {TEXTS[5]} 1: no {changed}" in text and "ended with code 101" in text
    assert f"no output at all** in {first}_{TEXTS[0]}" in text and "instead of 4.0 dB (n 4)" in text
    with pytest.raises(rig.RigError, match="no text with both"):
        compare.why(rows, codec + alone, other[:5], FOUR)


def as_run(variant, **kw):
    return {"variant": variant, "netem": None, "env": {}} | kw


def test_an_explanation_has_the_mumble_and_the_network_of_the_comparison():
    runs, bad = [as_run(v) for v in FOUR], {"netem": "delay 20ms"}
    right = [as_run(v) for v in compare.explained("tuned")]
    compare._require_same_conditions(right, runs, FOUR)
    for wrong in ([as_run(v) for v in compare.explained("tuned-72k")], right[1:], [*right, as_run("default")]):
        with pytest.raises(rig.RigError, match="explains needs"):
            compare._require_same_conditions(wrong, runs, FOUR)
    for extra, found in (
        ([r | bad for r in right], runs),
        (right, [r | bad for r in runs]),
        ([right[0], right[1] | bad], runs),
    ):
        with pytest.raises(rig.RigError, match="another network"):
            compare._require_same_conditions(extra, found, FOUR)
    with pytest.raises(rig.RigError, match="nothing can be explained"):
        compare._require_same_conditions([r | bad for r in right], [r | bad for r in runs], FOUR)


@pytest.mark.parametrize(("mumble", "own", "name"), [
    ("tuned", OURS, "mode"), ("tuned-72k", "brmble-72k-10ms", "mode"),
    ("tuned", "brmble-72k-10ms", "settings"), ("default", OURS, "settings"),
])  # fmt: skip
def test_the_step_of_opus_is_only_its_mode_if_nothing_else_differs(mumble, own, name):
    four = compare.combinations(mumble, own)
    rows = [row(v, t) for v in four for t in TEXTS]
    codec = [row(n, t) for n in compare.CODEC.values() for t in TEXTS]
    assert list(compare.why(rows, codec, [], four)["steps"])[1] == f"The {name} of Opus"


@pytest.mark.parametrize(
    ("mumble", "own", "whose", "want"),
    [
        ("tuned", OURS, "mumble", (40000, 10, opus.AUDIO)),
        ("tuned", OURS, "brmble", (40000, 10, opus.RESTRICTED_LOWDELAY)),
        ("tuned-72k", "brmble-72k-20ms", "mumble", (72000, 10, opus.RESTRICTED_LOWDELAY)),
        ("tuned-72k", "brmble-72k-20ms", "brmble", (72000, 20, opus.RESTRICTED_LOWDELAY)),
    ],
)
def test_opus_alone_is_set_as_the_client_sets_it(tmp_path, monkeypatch, mumble, own, whose, want):
    asked = []
    monkeypatch.setattr(
        compare.baseline, "analyse_run", lambda folder, run, instead: asked.append(instead) or {"seed": 1}
    )
    name = compare.CODEC[whose]
    r = compare.codec_alone(tmp_path / "session" / "run" / "try1", {"netem": None, "env": {}}, name, mumble, own)
    assert asked == [want] and r["session"] == "session" and r["variant"] == name


def test_the_mode_of_opus_makes_a_difference():
    x = np.random.default_rng(1).normal(0, 0.1, 48000)
    assert opus.roundtrip(x, mode=opus.AUDIO).tolist() == opus.roundtrip(x).tolist()
    assert opus.roundtrip(x, mode=opus.RESTRICTED_LOWDELAY).tolist() != opus.roundtrip(x).tolist()


def test_one_comparison_has_one_build_and_all_combinations():
    runs = [row(v, t) for v in FOUR for t in TEXTS]
    assert compare._variants(runs) == FOUR
    with pytest.raises(rig.RigError, match="four combinations"):
        compare._variants([r for r in runs if r["variant"] != FOUR[3]])
    with pytest.raises(rig.RigError, match="four combinations"):
        compare._variants([*runs, row("default+default", TEXTS[0])])
    other = row(FOUR[3], TEXTS[0]) | {"brmble": BUILD | {"commit": "e" * 40}}
    with pytest.raises(rig.RigError, match="2 different builds"):
        compare._variants([*runs, other])


def test_only_settings_with_a_range_are_compared_with_it():
    assert compare.range_name(FOUR) == "rig-tuned"
    assert compare.range_name(compare.combinations("tuned-72k", "brmble-72k-10ms")) is None


def test_what_opus_alone_would_not_give_is_told_and_decides_nothing():
    rows = [row(v, t) for v in FOUR for t in TEXTS]
    assert "beside Opus alone" not in report.compare_md(compare.summary(rows, FOUR, None) | {"sessions": {}})
    mine = [r for r in rows if r["variant"] == FOUR[3]]
    for r in mine:
        r["bare"] = {"packets": 100, "other": [], "worst_db": -46.0, "compared": [(1.0, 9.0)]}
        r["events"] = [{"kind": "mismatch", "at_s": 3.0}]
    mine[0]["bare"] |= {"other": [(3.01, -5.0)], "worst_db": -5.0}
    mine[1]["bare"] |= {"other": [(i / 10, -9.0) for i in range(60)], "worst_db": -9.0}
    mine[2]["bare"] |= {"other": [(5.0, -20.0)], "worst_db": -20.0}
    mine[3]["bare"] |= {"compared": [(4.0, 9.0)]}
    r = compare.summary(rows, FOUR, None)
    text = report.compare_md(r | {"sessions": {}})
    assert r["status"] == "pass"
    assert "Of 600 packets with sound in 6 recordings, 62 (10.3%) differ by more than -30 dB" in text
    assert "61 differ by more than -10 dB" in text and "The worst has -5 dB" in text
    assert mine[2]["run"] not in text.split("## Brmble beside Opus alone")[1].split("## ")[0]
    assert "Of 6 mismatches, 3 are at a place where nothing differs" in text
    assert "2 are where a packet differs, and 1 where it was too quiet to compare" in text
    assert f"{mine[0]['run']}: 1 packet differs clearly**, at 3.01 s" in text
    assert text.count("no longer holds") == 1 and f"{mine[1]['run']}: most packets differ" in text


def test_brmble_may_not_cut_off_more_peaks_than_mumble():
    def judged(*peaks):
        """`peaks` per combination: how many in each text."""
        rows = [
            row(v, t) | {"cut_off_peaks": [0.5] * n} for v, own in zip(FOUR, peaks, strict=True)
            for t, n in zip(TEXTS, own, strict=True)
        ]  # fmt: skip
        r = compare.summary(rows, FOUR, None)
        text = report.compare_md(r | {"sessions": {}})
        many = [v for v in FOUR[1:] if r["variants"][v]["cut_off"]["too_many"]]
        assert (r["status"] == "fail") == bool(many) == ("more voice peaks cut off" in text)
        return many

    none, some = [0] * 6, [0, 2, 0, 1, 0, 0]
    assert judged(some, some, none, none) == []
    assert judged(some, none, some, some) == []  # as many is not more
    # Brmble talks: one peak more is too many, wherever it is.
    assert judged(some, some, [3, 0, 0, 0, 1, 0], none) == [FOUR[2]]
    assert judged(none, none, none, [0, 0, 0, 0, 0, 1]) == [FOUR[3]]
    # Mumble talks: its volume control never does the same twice, so it takes more than chance.
    assert judged(some, [1, 2, 1, 1, 1, 0], none, none) == []
    assert judged(some, [1, 3, 1, 2, 1, 1], none, none) == [FOUR[1]]


def test_the_report_says_whether_the_limits_are_frozen():
    r = compare.summary([row(v, t) for v in FOUR for t in TEXTS], FOUR, "rig-tuned") | {"sessions": {}}
    for left, says in (([], "(frozen by the owner)"), (["ranges.rig-tuned"], "(not final: ranges.rig-tuned)")):
        text = report.compare_md(r | {"not_final": left})
        assert says in text and "gives no verdict" in text


def once(f):
    """`f`, but the same audio is computed once. Every caller gets its own copy, so nobody can change the answer."""
    seen = {}

    def answer(*args, **kw):
        key = hashlib.sha256(pickle.dumps((args, kw))).digest()
        if key not in seen:
            seen[key] = f(*args, **kw)
        return copy.deepcopy(seen[key])

    return answer


def test_the_whole_command(tmp_path, monkeypatch):
    fake_docker(monkeypatch)
    # The stand-in gives every combination of a text the same recording, and the last command judges all of them again.
    # Both depend on their arguments only.
    monkeypatch.setattr(detect, "prepare", once(detect.prepare))
    monkeypatch.setattr(analysis, "analyse", once(analysis.analyse))
    monkeypatch.setattr(rig, "build_brmble", lambda commit: (BUILD | {"commit": commit * 40}, tmp_path))
    monkeypatch.setattr(corpus, "verify", lambda *a: 0)
    monkeypatch.setattr(corpus, "speakers", lambda split, real=corpus.speakers: real(split)[:3])
    monkeypatch.setattr(metrics, "score_clip", lambda *a: {"visqol": 4.0, "plcmos": 4.0})
    asked = []  # it takes seconds per recording, and test_bare.py tests it
    same = {"packets": 100, "other": [], "worst_db": -90.0, "compared": [(0.0, 9.0)]}
    monkeypatch.setattr(bare, "compare", lambda ref, deg, variant: asked.append(variant) or same)
    out = tmp_path / "out"
    assert cli.main(["compare", "--out", str(out), "--workers", "1"]) == cli.BROKEN  # which Brmble?
    assert cli.main(["compare", "--commit", "a", "--out", str(out), "--workers", "1"]) == cli.PASS
    r = json.loads((out / "report.json").read_text())
    assert list(r["variants"]) == FOUR and r["brmble"]["commit"] == "a" * 40
    # The stand-in for the rig changes nothing, so nobody is louder, better or faster than anybody else.
    for v in FOUR[1:]:
        assert r["variants"][v]["difference"]["visqol"]["mean"] == 0
        assert abs(r["variants"][v]["delay_alone"]["difference"]["mean"]) < 0.5
    # It does not raise the voice either. For Mumble that is outside its range, and for Brmble it is right.
    assert [r["variants"][v]["alarms"].get("level_change_db low", {"runs": 0})["runs"] for v in FOUR] == [3, 3, 0, 0]
    # The speech here is noise. Opus alone makes that 0.7 dB softer, and the stand-in does not.
    level = [r["variants"][v]["level"] for v in FOUR[1:]]
    assert [x["ok"] for x in level] == [True] * 3 and level[0]["difference"]["mean"] == 0
    assert all(0.5 < x["difference"]["mean"] < 0.9 for x in level[1:])
    text = (out / "report.md").read_text()
    assert "no verdict" in text and "milestone 6" in text and "Not recorded" not in text
    assert asked == [FOUR[3]] * 3 and "Of 300 packets with sound in 3 recordings, 0 (0.0%) differ" in text
    assert "was not measured" in text
    # The session that explains needs no build, and gets no place in the tables.
    both = tmp_path / "both"
    both.mkdir()
    out.rename(both / "delay")
    more = ["--texts", "2", "--parallel", "2", "--out", str(both / "quality")]
    assert cli.main(["compare", "--commit", "a", "--workers", "1", *more]) == cli.PASS
    assert cli.main(["compare", "--explain", "--out", str(both / "explain")]) == cli.PASS
    assert cli.main(["compare", "--recordings", str(both), "--workers", "1"]) == cli.PASS
    r = json.loads((both / "report.json").read_text())
    assert list(r["variants"]) == FOUR and [x["runs"] for x in r["variants"].values()] == [6] * 4
    # The delay series has the same texts under the same names. The steps are about the clips of the table only.
    clips = {x["difference"]["visqol"]["n"] for x in list(r["variants"].values())[1:]}
    assert {d["visqol"]["n"] for d in r["why"]["steps"].values()} == clips and len(clips) == 1
    assert {s["visqol"]["n"] for s in r["why"]["scores"].values()} == clips
    assert r["why"]["explained"]["runs"] == 3 and r["why"]["explained"]["difference"]["visqol"]["mean"] == 0


@pytest.mark.parametrize("split", ["proof", "evaluation"])
def test_other_speakers_than_those_of_the_calibration_stay_unused(split, capsys):
    with pytest.raises(SystemExit):
        cli.main(["compare", "--split", split, "--commit", "a"])
    assert "invalid choice" in capsys.readouterr().err


@pytest.mark.parametrize("dropouts", [0, 1])
def test_brmble_tells_about_its_own_devices(tmp_path, dropouts):
    trouble = "; DROPOUTS: device late 1 times (480 frames)" if dropouts else "; no dropouts"
    (tmp_path / "B.log").write_text(
        "Sending: 9 packets of 10 ms in 1 utterances, 40 kb/s\n"
        f"Microphone: 480 frames; no dropouts\nLoudspeaker: 480 frames{trouble}\n"
    )
    words = compare.own_words(tmp_path)
    assert list(words) == ["B"] and list(words["B"]) == ["Microphone", "Loudspeaker"]
    rows = [row(v, t) for v in FOUR for t in TEXTS]
    rows[-1]["own_words"] = words
    assert compare.summary(rows, FOUR, None)["variants"][FOUR[3]]["own_dropouts"] == dropouts
