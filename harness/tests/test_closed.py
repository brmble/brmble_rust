"""Speech that is kept stays closed for everybody else, and its use leaves a trace. No speech is read here."""

import importlib.util
import json
import sys
from pathlib import Path

import numpy as np
import pytest
import soundfile
from test_proof import change, reached, ready, refused, result, unrehearsed  # noqa: F401

from brmble_harness import calibrate, cli, closed, config, corpus, detect, material, proof, selftest, trials

REPOSITORY = Path(__file__).resolve().parents[2]
DECLARATIONS = (*closed.ONCE, closed.COUNTED)


@pytest.fixture
def unused(tmp_path, monkeypatch):
    """Nothing of the kept speech was used yet, and a sentence that is opened is silence."""
    monkeypatch.setattr(config, "PATH", tmp_path / "limits.json")
    monkeypatch.setenv("BRMBLE_HARNESS_DATA", str(tmp_path / "data"))
    monkeypatch.delenv(closed.OPENED, raising=False)
    for split in DECLARATIONS:
        closed.path(split).write_text(json.dumps({"attempts": []}))
    monkeypatch.setattr(soundfile, "read", lambda *a, **k: (np.zeros(48000), 48000))


def begin(split, result=None):
    closed.path(split).write_text(json.dumps({"attempts": [{"result": result, "log": []}]}))


def of(split):
    return corpus.only_in(split)[0]


# --- 9. no way around ------------------------------------------------------------------------------------


@pytest.mark.parametrize("split", DECLARATIONS)
def test_no_sentence_that_is_kept_can_be_opened(unused, monkeypatch, split):
    monkeypatch.setattr(soundfile, "read", reached)
    with pytest.raises(closed.ProofError, match="is kept for `harness"):
        corpus.load_vctk(of(split))


@pytest.mark.parametrize("split", ["calibration", "evaluation"])
def test_the_other_speech_is_open(unused, split):
    assert len(corpus.load_vctk(of(split))) == 48000


@pytest.mark.parametrize("split", DECLARATIONS)
def test_a_command_opens_its_own_speech_only_after_it_wrote_down_its_start(unused, split):
    other = "rehearsal-3" if split == "proof" else "proof"
    with closed.opened(split), pytest.raises(closed.ProofError):
        corpus.load_vctk(of(split))  # no attempt is in the log
    begin(split)
    with pytest.raises(closed.ProofError):
        corpus.load_vctk(of(split))  # that attempt is of another program
    with closed.opened(split):
        assert len(corpus.load_vctk(of(split))) == 48000
        with pytest.raises(closed.ProofError):
            corpus.load_vctk(of(other))
    begin(split, "stopped" if split == closed.COUNTED else "no verdict")
    with closed.opened(split), pytest.raises(closed.ProofError):
        corpus.load_vctk(of(split))


def test_a_verdict_opens_the_speech_and_a_count_never_does(unused):
    for split in closed.ONCE:
        begin(split, "fail")
        assert len(corpus.load_vctk(of(split))) == 48000
    begin(closed.COUNTED, "counted")
    twice = {e["name"] for e in corpus.only_in("rehearsal")}
    counted = [e for e in corpus.only_in(closed.COUNTED) if e["name"] not in twice]
    # One of a speaker who is in the evaluation too, and one of a speaker who is in the rehearsal too.
    for e in (counted[0], next(e for e in counted if e["name"].startswith("p230_"))):
        with pytest.raises(closed.ProofError):
            corpus.load_vctk(e)


def test_a_sentence_in_no_list_is_closed_when_its_speaker_is_kept(unused):
    names = [f"{corpus.speakers(s)[0]}_001_mic2.flac" for s in ("proof", "rehearsal", "calibration")]
    for name in names[:2]:
        with pytest.raises(closed.ProofError):
            corpus.load_vctk({"name": name})
    assert len(corpus.load_vctk({"name": names[2]})) == 48000


@pytest.mark.parametrize("split", DECLARATIONS)
def test_the_speech_for_the_simulator_goes_past_the_same_guard(unused, monkeypatch, tmp_path, split):
    file = REPOSITORY / "crates" / "brmble-testkit" / "compare" / "speech.py"
    spec = importlib.util.spec_from_file_location("sim_speech", file)
    speech = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(speech)
    # Of the count, the first clip can be of an evaluation speaker, whose speech is open.
    monkeypatch.setattr(material, "clips", lambda s, seed: iter([[of(s)]]))
    monkeypatch.setattr(sys, "argv", ["speech.py", split, "30", str(tmp_path / "speech.wav")])
    with pytest.raises(closed.ProofError):
        speech.main()
    assert not (tmp_path / "speech.wav").exists()


def test_a_recording_of_kept_speech_is_closed_too(unused, monkeypatch, tmp_path):
    monkeypatch.setattr(soundfile, "read", reached)
    run = {"variant": "tuned", "material": {"clips": [{"start": 0, "end": 5, "files": [of("proof")["name"]]}]}}
    with pytest.raises(closed.ProofError):
        trials.rig_case(tmp_path, run)


# --- 1 and 4. the rehearsal before the proof -------------------------------------------------------------


def rehearsed(**values):
    a = {"attempt": 1, "result": "pass", "made_up": True, "log": [], "instrument": closed.instrument()}
    change(closed.path(closed.NEXT[0]), attempts=[a | values])


def test_there_is_no_proof_before_a_rehearsal(unrehearsed, capsys):  # noqa: F811
    refused(unrehearsed, capsys, "the rehearsal comes first")
    rehearsed(result=None)
    refused(unrehearsed, capsys, "the rehearsal comes first")
    rehearsed(result="no verdict")
    refused(unrehearsed, capsys, "the rehearsal comes first")
    rehearsed()
    assert cli.main(["proof"]) == cli.PASS


def test_after_a_failed_rehearsal_there_is_no_proof_whatever_is_written(ready, capsys):  # noqa: F811
    rehearsed(result="fail")
    change(closed.path("proof"), owner_decision="2026-12-28: go on")
    refused(ready, capsys, "ended with 'fail'")


def test_after_a_rehearsal_that_has_not_passed_only_the_owner_decides(ready, capsys):  # noqa: F811
    rehearsed(result="not passed")
    for nothing in (None, "", "  "):
        change(closed.path("proof"), owner_decision=nothing)
        refused(ready, capsys, "Only the owner can choose")
    change(closed.path("proof"), owner_decision="2026-12-28: the proof, without any change")
    assert cli.main(["proof"]) == cli.PASS


def test_the_proof_needs_the_instrument_that_was_rehearsed(ready, monkeypatch, capsys):  # noqa: F811
    rehearsed(instrument="of another day")
    refused(ready, capsys, "changed after the rehearsal")


@pytest.mark.parametrize(("command", "split"), [("proof", "proof"), ("rehearsal", closed.NEXT[0])])
def test_an_attempt_ends_with_the_instrument_that_it_began_with(unrehearsed, monkeypatch, command, split):  # noqa: F811
    if split == "proof":
        rehearsed()
    now, real = [], closed.instrument

    def changed_halfway(*a):
        monkeypatch.setattr(closed, "instrument", lambda: "another")
        now.append(1)
        return result()

    monkeypatch.setattr(proof, "check_recordings", lambda *a: None)
    monkeypatch.setattr(proof, "check_result", lambda *a: None)
    monkeypatch.setattr(selftest, "run", changed_halfway)
    assert cli.main([command]) == cli.BROKEN and now
    a = closed.declared(split)["attempts"][-1]
    assert (
        a["result"] is None and a["instrument"] == real() and "changed since this attempt began" in a["log"][-1]["what"]
    )
    assert cli.main([command]) == cli.BROKEN and len(now) == 1  # and it does not go on with the other one


def test_the_instrument_is_everything_that_injects_judges_and_adds_up(tmp_path, monkeypatch):
    here = tmp_path / "src" / "brmble_harness"
    for name, text in (("trials.py", "x = 1  # a\n"), ("faults.py", "y = 1\n"), ("closed.py", "")):
        (here / name).parent.mkdir(parents=True, exist_ok=True)
        (here / name).write_text(text)
    (tmp_path / "rig" / "settings").mkdir(parents=True)
    for name in ("rig/settings/tuned.json", "uv.lock", "limits.json"):
        (tmp_path / name).write_text("{}")
    monkeypatch.setattr(closed, "__file__", str(here / "closed.py"))
    monkeypatch.setattr(config, "PATH", tmp_path / "limits.json")
    seen = [closed.instrument()]
    (here / "trials.py").write_text("x = 1  # another comment\n")
    assert closed.instrument() == seen[0]
    for name, text in (("src/brmble_harness/trials.py", "x = 2\n"), ("src/brmble_harness/faults.py", "y = 2\n"),
                       ("src/brmble_harness/new.py", ""), ("rig/settings/tuned.json", "[]"), ("uv.lock", "1"),
                       ("limits.json", '{"a": 1}')):  # fmt: skip
        (tmp_path / name).write_text(text)
        seen.append(closed.instrument())
    assert len(set(seen)) == len(seen)


# --- 2 and 3. the count ----------------------------------------------------------------------------------

TOTALS = {"codec-40k-10ms": {"hours": 10.4, "kinds": {"gap": {"count": 3}}}}


@pytest.fixture
def counting(ready, monkeypatch):  # noqa: F811
    """`harness false-alarms` with a count that takes no time. Gives what the log said while it counted."""
    closed.path(closed.COUNTED).write_text(json.dumps({"attempts": []}))
    seen = []

    def good_audio(jobs):
        seen.append(closed.declared(closed.COUNTED)["attempts"][-1])
        return jobs

    monkeypatch.setattr(calibrate, "run_all", lambda f, jobs, *a: good_audio([]))
    monkeypatch.setattr(calibrate, "rates", lambda rows: TOTALS["codec-40k-10ms"])
    return seen


def counts():
    return closed.declared(closed.COUNTED)["attempts"]


def test_a_count_is_written_down_before_it_starts_and_before_it_is_shown(counting, monkeypatch, capsys):
    before = json.loads(config.PATH.read_text())["false_alarms"]
    monkeypatch.setattr(cli, "print", reached, raising=False)
    with pytest.raises(AssertionError, match="the work was started"):  # nobody saw a number, and still it is in the log
        cli.main(["false-alarms"])
    assert [a["result"] for a in counting] == [None] and "started" in counting[0]["log"][0]["what"]
    a = counts()[0]
    assert a["result"] == "counted" and a["codecs"]["codec-40k-10ms"]["kinds"]["gap"]["count"] == 3
    lim = json.loads(config.PATH.read_text())
    assert lim[proof.COUNT] == {k: a[k] for k in ("detectors_sha256", "codecs")}
    assert lim["false_alarms"] == before  # the limit of the gates stays


def test_a_count_never_becomes_its_own_limit(counting, capsys):
    lim = json.loads(config.PATH.read_text())
    del lim["false_alarms"]
    config.PATH.write_text(json.dumps(lim))
    assert cli.main(["false-alarms"]) == cli.BROKEN and "lost the first count" in capsys.readouterr().err
    assert counting == [] and counts() == [] and json.loads(config.PATH.read_text()) == lim


def test_another_count_needs_a_reason_that_stays(counting, capsys):
    assert cli.main(["false-alarms"]) == cli.PASS
    for more in ([], ["--reason", " "]):
        assert cli.main(["false-alarms", *more]) == cli.BROKEN and len(counts()) == 1
        assert "needs --reason" in capsys.readouterr().err
    assert cli.main(["false-alarms", "--reason", "a detector was repaired"]) == cli.PASS
    assert [a["reason"] for a in counts()] == [None, "a detector was repaired"]


@pytest.mark.parametrize("error", [RuntimeError("no memory"), KeyboardInterrupt()])
def test_a_stopped_count_stays_visible(counting, monkeypatch, error):
    def stop(*a):
        raise error

    before = config.PATH.read_text()
    monkeypatch.setattr(calibrate, "run_all", stop)
    assert cli.main(["false-alarms"]) == cli.BROKEN
    a = counts()[0]
    assert a["result"] == "stopped" and type(error).__name__ in a["log"][-1]["what"] and "codecs" not in a
    assert config.PATH.read_text() == before


def test_the_count_that_was_stopped_on_the_day_of_the_review_is_in_the_log():
    a = closed.declared(closed.COUNTED)["attempts"][0]
    assert a["result"] == "stopped" and "codecs" not in a


def test_a_count_belongs_to_detectors_that_did_not_change_meanwhile(counting, tmp_path, monkeypatch):
    lim = json.loads(config.PATH.read_text())["detectors"]
    source, changed = Path(detect.__file__).read_text(encoding="utf-8"), tmp_path / "detect.py"
    changed.write_text(source, encoding="utf-8")
    monkeypatch.setattr(detect, "__file__", str(changed))

    def meanwhile(*a):
        changed.write_text(source.replace("BEGUN_MS = 20", "BEGUN_MS = 5"), encoding="utf-8")
        return []

    monkeypatch.setattr(calibrate, "run_all", meanwhile)
    with pytest.raises(RuntimeError, match="changed while they were counted"):
        calibrate.false_alarms(lim)


@pytest.mark.parametrize("when", ["before", "meanwhile", "another part of the harness"])
def test_only_what_is_committed_is_counted(counting, monkeypatch, capsys, when):
    other = "harness/src/brmble_harness/detect.py"

    def meanwhile(*a):
        if when == "meanwhile":
            monkeypatch.setattr(proof, "_changes", lambda split: [other])
        else:
            monkeypatch.setattr(closed, "instrument", lambda: "another")
        return []

    if when == "before":
        monkeypatch.setattr(proof, "_changes", lambda split: [other])
    monkeypatch.setattr(calibrate, "run_all", meanwhile)
    assert cli.main(["false-alarms"]) == cli.BROKEN
    said = capsys.readouterr()
    assert (
        "changed during the count" if when.startswith("another") else other
    ) in said.err and '"count"' not in said.out
    assert [a["result"] for a in counts()] == ([] if when == "before" else ["stopped"])


# --- 5. one at a time ------------------------------------------------------------------------------------


@pytest.mark.parametrize("command", ["proof", "rehearsal", "false-alarms"])
def test_two_at_the_same_time_cannot_be(counting, capsys, command):
    split = closed.NEXT[0] if command == "rehearsal" else command.replace("-", "_")
    if command == "rehearsal":
        change(closed.path(split), attempts=[])
    before = closed.path(split).read_text()
    with closed.locked(split):
        assert cli.main([command]) == cli.BROKEN
        said = capsys.readouterr().err
        lock = corpus.data_dir() / f"{split}.lock"
        assert "runs already: process" in said and f"delete {lock}" in said
        assert closed.path(split).read_text() == before and counting == []
    assert not lock.exists()


def test_the_lock_is_there_until_the_result_is_written(ready, monkeypatch):  # noqa: F811
    held, real = [], closed.save

    def save(d):
        held.append((corpus.data_dir() / "proof.lock").exists())
        real(d)

    monkeypatch.setattr(closed, "save", save)
    assert cli.main(["proof"]) == cli.PASS
    assert held == [True, True] and not (corpus.data_dir() / "proof.lock").exists()
