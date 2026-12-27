"""The proof speakers are used once, by one command, as declared. Nothing here reads their speech."""

import json
import subprocess

import pytest

from brmble_harness import calibrate, cli, config, corpus, detect, metrics, proof, report, rig, selftest, trials


def reached(*a, **k):
    raise AssertionError("the work was started")


@pytest.fixture(autouse=True)
def no_speech(monkeypatch):
    """Without these, a broken guard would make this very test use up the speakers."""
    for module, name in (
        (corpus, "verify"), (corpus, "load_vctk"), (selftest, "run"), (rig, "record_plan"), (rig, "session"),
        (rig, "docker"), (trials, "offline_case"), (trials, "rig_case"), (metrics, "check_models"),
    ):  # fmt: skip
        monkeypatch.setattr(module, name, reached)


def recipe(mat, variant, **_):
    return {"variant": variant, "image": "m0rig:x", "netem": None, "material_sha256": mat}


def recorded():
    """The recordings of a session in which everything went as planned."""
    out = []
    for v, split, source, repeat in proof.recordings():
        clips = [{"speaker": source.split(".")[0]}] * 4
        run = {"split": split, "seed": source, "repeat": repeat, "recording_sha256": "1", "material": {"clips": clips}}
        name = proof.OUT / "1" / "recordings" / f"{v}_{source}" / "try1"
        out.append((name, run | recipe(f"{split}/{source}", v)))
    return out


def result(status="pass"):
    gates = [{"id": g[0], "pass": True, "state": "passed", "value": 1, "limit": 1, "repro": []}
             for g in selftest.expected(True)]  # fmt: skip
    if status == "fail":
        gates[3] |= {"pass": False, "state": "failed", "value": "120/128"}
    number = {f: 64 if f in trials.TALKERS else 512 for f in (*selftest.faults.FAULTS, *trials.TALKERS)}
    faults = [{"profile": p, "fault": f, "trials": n - 1, "skipped": 1} for p in selftest.profiles(True)
              for f, n in number.items()]  # fmt: skip
    return {"status": status, "gates": gates, "faults": faults, "scored": dict.fromkeys(selftest.profiles(True), 64)}


@pytest.fixture
def ready(tmp_path, monkeypatch):
    """A repository in which everything is frozen, and a rig and a self-test that only note that they ran."""
    lim = json.loads(config.PATH.read_text())
    lim.pop("not_final", None)
    lim["false_alarms"] = {"detectors_sha256": calibrate.detectors_sha256(lim["detectors"]), "codecs": {}}
    monkeypatch.setattr(config, "PATH", tmp_path / "limits.json")
    config.PATH.write_text(json.dumps(lim))
    monkeypatch.setattr(proof, "PATH", tmp_path / "proof.json")
    monkeypatch.setattr(proof, "OUT", tmp_path / "out")
    proof.PATH.write_text(json.dumps(
        {"plan": proof.plan(), "side_by_side": 8, "workers": 8, "speech_sha256": proof.speech_sha256(),
         "limits_sha256": proof.limits_sha256(), "attempts": []}))  # fmt: skip
    steps = []

    def step(name, value):
        def f(*a, **k):
            steps.append((name, a, json.loads(proof.PATH.read_text())["attempts"]))
            if isinstance(value, BaseException):
                raise value
            return value

        return f

    def use(record=None, session=None, test=None):
        monkeypatch.setattr(rig, "record_plan", step("record", record))
        session = recorded() if session is None else session
        monkeypatch.setattr(rig, "session", step("session", (session, {"recordings": {"invalid": 2}})))
        monkeypatch.setattr(selftest, "run", step("test", test or result()))

    use()
    for module, name in ((corpus, "verify"), (selftest, "versions"), (rig, "ensure_image")):
        monkeypatch.setattr(module, name, lambda *a: None)
    monkeypatch.setattr(rig, "make_material", lambda split, source, seconds: f"{split}/{source}")
    monkeypatch.setattr(rig, "recipe", recipe)
    monkeypatch.setattr(proof, "_changes", list)
    monkeypatch.setattr(report, "selftest_md", lambda r: "text")
    return steps, use


def change(file, **values):
    file.write_text(json.dumps(json.loads(file.read_text()) | values))


def attempts():
    return json.loads(proof.PATH.read_text())["attempts"]


# --- no other command ----------------------------------------------------------------------------------


@pytest.mark.parametrize(
    "command",
    [
        ["selftest", "--offline"],
        ["selftest", "--recordings", "x"],
        ["record", "--split", "proof"],
        ["report", "x", "--split", "proof"],
        ["trial", "gap_10ms", "codec-40k-10ms/p225/0", "--split", "proof"],
    ],
)
def test_other_commands_refuse_the_proof_speakers(ready, capsys, command):
    assert cli.main(command) == cli.BROKEN
    assert "proof speakers are still unused" in capsys.readouterr().err


@pytest.mark.parametrize(
    "command",
    [
        ["trial", "gap_10ms", "a_r1/0", "--recordings"],
        ["selftest", "--split", "calibration", "--recordings"],
        ["selftest", "--split", "evaluation", "--recordings"],
        ["report"],
        ["calibrate"],
    ],
)
@pytest.mark.parametrize(("split", "speaker"), [("proof", "p240"), ("calibration", "a proof speaker")])
def test_the_recordings_themselves_say_whose_they_are(ready, tmp_path, monkeypatch, capsys, command, split, speaker):
    if speaker == "a proof speaker":
        speaker = corpus.speakers("proof")[0]
    monkeypatch.setattr(rig, "session", reached)
    out = tmp_path / "s" / "a_r1" / "try1"
    out.mkdir(parents=True)
    run = {"invalid": [], "variant": "tuned", "split": split, "seed": 0, "repeat": 1,
           "material": {"clips": [{"speaker": speaker}]}}  # fmt: skip
    (out / "run.json").write_text(json.dumps(run))
    assert cli.main([*command, str(tmp_path / "s")]) == cli.BROKEN
    assert "proof speakers are still unused" in capsys.readouterr().err


@pytest.mark.parametrize("more", [["--offline"], ["--recordings", "x"], []])
def test_the_rehearsal_refuses_a_proof_speaker_in_its_own_list(ready, monkeypatch, capsys, more):
    speakers = corpus.speakers
    assert not set(speakers("evaluation")) & set(speakers("proof"))
    mixed = [*speakers("evaluation")[1:], speakers("proof")[0]]
    monkeypatch.setattr(corpus, "speakers", lambda split: mixed if split == "evaluation" else speakers(split))
    monkeypatch.setattr(corpus, "verify", reached)
    assert cli.main(["selftest", "--split", "evaluation", *more]) == cli.BROKEN
    assert "proof speakers are still unused" in capsys.readouterr().err


@pytest.mark.parametrize(
    "more", [["--workers", "2"], ["--speakers", "3"], ["--offline"], ["--recordings", "x"], ["--out", "x"], ["x"]]
)
def test_the_proof_takes_no_options(ready, more):
    with pytest.raises(SystemExit) as e:
        cli.main(["proof", *more])
    assert e.value.code == cli.BROKEN and ready[0] == []


# --- only when everything is frozen ----------------------------------------------------------------------


def test_limits_that_are_not_final_stop_the_proof(ready, capsys):
    change(config.PATH, not_final=["ranges.rig-tuned"])
    change(proof.PATH, limits_sha256=proof.limits_sha256())
    refused(ready, capsys, "not final: ranges.rig-tuned")


def refused(ready, capsys, why):
    before = proof.PATH.read_text()
    assert cli.main(["proof"]) == cli.BROKEN
    assert why in capsys.readouterr().err
    assert ready[0] == [] and proof.PATH.read_text() == before


@pytest.mark.parametrize("name", ["limits_sha256", "speech_sha256", "plan"])
def test_the_proof_must_be_the_declared_one(ready, capsys, name):
    change(proof.PATH, **{name: proof.plan() | {"speakers": 10} if name == "plan" else "0" * 64})
    refused(ready, capsys, name)


def test_undeclared_limits_stop_the_proof(ready, capsys):
    change(proof.PATH, limits_sha256=None)
    refused(ready, capsys, "not frozen")


def test_false_alarms_of_other_settings_stop_the_proof(ready, capsys):
    lim = json.loads(config.PATH.read_text())
    change(config.PATH, detectors=lim["detectors"] | {"residual_db": 99})
    change(proof.PATH, limits_sha256=proof.limits_sha256())
    refused(ready, capsys, "false alarms were counted with other")
    # The limits about several talkers play no part in that count.
    talkers = calibrate.detectors_sha256(lim["detectors"] | {"talker_peak_db": 99})
    assert talkers == calibrate.detectors_sha256(lim["detectors"])


def test_false_alarms_of_other_detector_code_stop_the_proof(ready, tmp_path, monkeypatch, capsys):
    source = open(detect.__file__, encoding="utf-8").read()
    changed = tmp_path / "detect.py"
    monkeypatch.setattr(detect, "__file__", str(changed))
    changed.write_text("# only a comment\n" + source, encoding="utf-8")
    assert cli.main(["proof"]) == cli.PASS
    change(proof.PATH, attempts=[])
    (proof.OUT / "1").rename(tmp_path / "elsewhere")
    ready[0].clear()
    changed.write_text(source.replace("BEGUN_MS = 20", "BEGUN_MS = 5"), encoding="utf-8")
    refused(ready, capsys, "false alarms were counted with other")


def test_changed_code_stops_the_proof(ready, monkeypatch, capsys):
    monkeypatch.setattr(proof, "_changes", lambda: ["harness/src/brmble_harness/detect.py"])
    refused(ready, capsys, "detect.py")


def test_only_the_log_of_the_attempts_may_be_uncommitted(tmp_path, monkeypatch):
    root = tmp_path / "harness"
    for name in ("config/proof.json", "src/detect.py"):
        (root / name).parent.mkdir(parents=True)
        (root / name).write_text("1")

    def git(*args):
        who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
        subprocess.run(["git", *who, *args], cwd=tmp_path, check=True, capture_output=True)

    monkeypatch.setattr(proof, "ROOT", root)
    assert proof.commit() is None
    git("init")
    git("add", ".")
    git("commit", "--no-gpg-sign", "-m", "x")
    assert proof._changes() == [] and len(proof.commit()) == 40
    (root / "config/proof.json").write_text("2")
    (tmp_path / "outside.txt").write_text("2")
    assert proof._changes() == []
    (root / "src/detect.py").write_text("2")
    (root / "src/new.py").write_text("2")
    assert proof._changes() == ["harness/src/detect.py", "harness/src/new.py"]
    assert proof.commit().endswith("-dirty")


def test_recordings_of_an_unknown_attempt_stop_the_proof(ready, capsys):
    (proof.OUT / "1").mkdir(parents=True)
    refused(ready, capsys, "knows no such attempt")


# --- one verdict ----------------------------------------------------------------------------------------


@pytest.mark.parametrize(("status", "code"), [("pass", cli.PASS), ("fail", cli.FAILED)])
def test_a_verdict_is_final(ready, capsys, status, code):
    steps, use = ready
    use(test=result(status))
    assert cli.main(["proof"]) == code
    assert [s[0] for s in steps] == ["record", "session", "test"]
    # The start was in the repository before the first recording.
    start = steps[0][2]
    assert len(start) == 1 and start[0]["result"] is None and "started with" in start[0]["log"][0]["what"]
    a = attempts()[0]
    assert (a["result"], a["invalid_runs"]) == (status, 2)
    assert a["failed"] == ([] if status == "pass" else [{"id": selftest.expected(True)[3][0], "value": "120/128",
                                                        "limit": 1}])  # fmt: skip
    assert (proof.OUT / "1" / "report.json").exists()
    steps.clear()
    refused(ready, capsys, "final")
    proof.allow("proof")  # from now on a fixed set to repeat


def test_the_verdict_is_written_before_anything_is_shown(ready, monkeypatch):
    monkeypatch.setattr(report, "write", reached)
    assert cli.main(["proof"]) == cli.BROKEN
    assert attempts()[0]["result"] == "pass"


def test_only_a_spoilt_session_may_be_repeated(ready, capsys):
    steps, use = ready
    use(record=rig.SpoiltSession("20 of 128 runs were invalid"))
    assert cli.main(["proof"]) == cli.BROKEN
    a = attempts()[0]
    assert a["result"] == "no verdict" and "20 of 128" in a["log"][-1]["what"]
    use()
    assert cli.main(["proof"]) == cli.PASS
    assert [a["result"] for a in attempts()] == ["no verdict", "pass"]
    folders = [s[1][0] for s in steps if s[0] == "record"]
    assert folders == [proof.OUT / "1" / "recordings", proof.OUT / "2" / "recordings"]


@pytest.mark.parametrize("error", [rig.RigError("docker stopped"), KeyboardInterrupt()])
def test_a_stopped_attempt_goes_on_with_its_own_recordings(ready, error):
    steps, use = ready
    use(record=error)
    assert cli.main(["proof"]) == cli.BROKEN
    assert attempts()[0]["result"] is None and "stopped" in attempts()[0]["log"][-1]["what"]
    use()
    assert cli.main(["proof"]) == cli.PASS
    a = attempts()
    assert len(a) == 1 and [w["what"].split()[0].strip(",") for w in a[0]["log"]] == [
        "started", "stopped", "continued", "ended"]  # fmt: skip
    assert len({s[1][0] for s in steps if s[0] == "record"}) == 1


# --- complete -------------------------------------------------------------------------------------------


def damaged(what):
    found = recorded()
    folder, run = found[5]
    if what == "one missing":
        return found[1:]
    if what == "one twice":
        return [*found, found[0]]
    new = {
        "other split": {"split": "calibration"},
        "two speakers": {"material": {"clips": [*run["material"]["clips"][:2], {"speaker": "p1"}, {"speaker": "p1"}]}},
        "half": {"material": {"clips": run["material"]["clips"][:2]}},
        "other speech": {"material_sha256": "other"},
        "other image": {"image": "m0rig:y"},
        "a network": {"netem": "delay 5ms"},
    }[what]
    found[5] = folder, run | new
    return found


@pytest.mark.parametrize(
    "what",
    ["one missing", "one twice", "other split", "two speakers", "half", "other speech", "other image", "a network"],
)
def test_no_verdict_from_other_recordings_than_planned(ready, what):
    steps, use = ready
    use(session=damaged(what))
    assert cli.main(["proof"]) == cli.BROKEN
    assert attempts()[0]["result"] is None and "ProofError" in attempts()[0]["log"][-1]["what"]
    assert "test" not in [s[0] for s in steps]


@pytest.mark.parametrize("what", ["gate missing", "gate twice", "trials missing", "row missing", "scores missing",
                                  "no verdict"])  # fmt: skip
def test_no_verdict_from_an_incomplete_result(ready, what):
    r = result()
    if what == "gate missing":
        r["gates"].pop()
    elif what == "gate twice":
        r["gates"].append(r["gates"][0])
    elif what == "trials missing":
        r["faults"][7]["trials"] -= 1
    elif what == "row missing":
        r["faults"].pop()
    elif what == "no verdict":
        r["status"] = selftest.FEW
    else:
        r["scored"]["rig-tuned"] = 63
    ready[1](test=r)
    assert cli.main(["proof"]) == cli.BROKEN
    assert attempts()[0]["result"] is None and "ProofError" in attempts()[0]["log"][-1]["what"]


def test_the_declaration_fits_the_repository():
    """A change of speech, plan or limits after the declaration must be visible as a change of the declaration."""
    d = proof.declared()
    assert d["speech_sha256"] == proof.speech_sha256() and d["plan"] == proof.plan()
    # None until the limits are frozen, and then nobody can give the proof.
    assert proof.verdict(d) or d["limits_sha256"] in (None, proof.limits_sha256())
    assert set(d) >= {"side_by_side", "workers", "attempts"}
