"""The four combinations of official Mumble and Brmble: what is recorded, what is refused, and what is reported."""

import json
import subprocess
from collections import Counter

import pytest
from test_rig import STUBS, fake_docker, mat, shell, speech  # noqa: F401

from brmble_harness import cli, compare, corpus, metrics, report, rig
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


def row(variant, seed, parallel=6, score=4.0, delay=60.0, gain=4.0, alarms=None):
    clips = [
        {"clip": i, "speaker": seed.split(".")[0], "found": True, "visqol": score, "plcmos": score} for i in (0, 1)
    ]
    kinds = ("gap", "discontinuity", "delay_jump", "mismatch", "delay_stays", "onset_lost")
    return {
        "run": f"{variant}_{seed}", "variant": variant, "seed": seed, "repeat": 1, "trace": "",
        "load": {"cpu": 0.2, "cpu_1s": 0.4, "stall_ms": 3.0}, "refused": 0,
        "session": f"x{parallel}", "client_error": [],
        "parallel": parallel, "brmble": BUILD if OURS in variant else None, "own_words": {},
        "seconds_judged": 60.0, "buffers": [], "clips": clips, "events": [], "alarms": alarms or {},
        "delay_ms": {"speech": {"median": delay, "p5": delay, "p95": delay + 1, "max": delay}, "chirps": None,
                     "chirps_unclear": 0, "chirps_sent": 5},
        "counts": dict.fromkeys(kinds, 0), "events_per_minute": 0.0, "gap_ms": 0, "clip_runs": 0,
        "gain_db": gain, "level_change_db": gain,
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


def test_only_a_soft_brmble_is_expected():
    ranges = limits()["ranges"]["rig-tuned"]
    low = {"gain_db": {"value": 0.0, "low": ranges["gain_min_db"], "high": ranges["gain_max_db"]}}
    high = {"gain_db": {"value": 20.0, "low": ranges["gain_min_db"], "high": ranges["gain_max_db"]}}
    late = {"delay_ms": {"value": 200.0, "low": None, "high": ranges["delay_max_ms"]}}
    alarms = {v: low for v in FOUR}
    rows = [row(v, t, alarms=alarms[v]) for v in FOUR for t in TEXTS]
    r = compare.summary(rows, FOUR, "rig-tuned")["variants"]
    assert [bool(r[v]["alarms"]["gain_db low"]["expected"]) for v in FOUR] == [False, False, True, True]
    assert r[FOUR[2]]["alarms"]["gain_db low"] | {"expected": 0} == {
        "runs": 6, "of": 6, "worst": 0.0, "limit": ranges["gain_min_db"], "expected": 0,
    }  # fmt: skip
    rows = [row(v, t, alarms=high | late) for v in FOUR for t in TEXTS]
    for x in compare.summary(rows, FOUR, "rig-tuned")["variants"].values():
        assert set(x["alarms"]) == {"gain_db high", "delay_ms high"}
        assert not any(a["expected"] for a in x["alarms"].values())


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


def test_the_whole_command(tmp_path, monkeypatch):
    fake_docker(monkeypatch)
    monkeypatch.setattr(rig, "build_brmble", lambda commit: (BUILD | {"commit": commit * 40}, tmp_path))
    monkeypatch.setattr(corpus, "verify", lambda *a: 0)
    monkeypatch.setattr(corpus, "speakers", lambda split, real=corpus.speakers: real(split)[:3])
    monkeypatch.setattr(metrics, "score_clip", lambda *a: {"visqol": 4.0, "plcmos": 4.0})
    out = tmp_path / "out"
    assert cli.main(["compare", "--out", str(out), "--workers", "1"]) == cli.BROKEN  # which Brmble?
    assert cli.main(["compare", "--commit", "a", "--out", str(out), "--workers", "1"]) == cli.PASS
    r = json.loads((out / "report.json").read_text())
    assert list(r["variants"]) == FOUR and r["brmble"]["commit"] == "a" * 40
    # The stand-in for the rig changes nothing, so nobody is louder, better or faster than anybody else.
    for v in FOUR[1:]:
        assert r["variants"][v]["difference"]["visqol"]["mean"] == 0
        assert abs(r["variants"][v]["delay_alone"]["difference"]["mean"]) < 0.5
    alarms = {v: r["variants"][v]["alarms"]["gain_db low"] for v in FOUR}
    assert all(a["runs"] == 3 for a in alarms.values())
    text = (out / "report.md").read_text()
    assert "no verdict" in text and "milestone 6" in text and "Not recorded" not in text
    # A second look at the same recordings needs no build.
    assert cli.main(["compare", "--recordings", str(out), "--workers", "1"]) == cli.PASS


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
