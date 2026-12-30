"""The speakers of the proof, and those of the rehearsal, are used once, by one command, as declared. Nothing here reads
their speech."""

import json
import subprocess

import pytest

from brmble_harness import (
    calibrate,
    cli,
    closed,
    config,
    corpus,
    detect,
    faults,
    material,
    metrics,
    proof,
    report,
    rig,
    selftest,
    trials,
)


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


def recorded(split="proof"):
    """The recordings of a session in which everything went as planned."""
    out = []
    for v, _, source, repeat in proof.recordings(split):
        clips = [{"speaker": source.split(".")[0], "files": [f"{source}/{n}"]} for n in range(4)]
        run = {"split": split, "seed": source, "repeat": repeat, "recording_sha256": "1", "material": {"clips": clips}}
        name = proof.recorded_in(split) / "1" / "recordings" / f"{v}_{source}" / "try1"
        out.append((name, run | recipe(f"{split}/{source}", v)))
    return out


REAL_RUN, REAL_REPORT, REAL_LIMITS = selftest.run, report.selftest_md, config.limits()


def without_audio(missed=(), jobs_done=None):
    """Takes the place of the parallel processes: every job of the self-test gets the answer of a good harness, without
    any audio. So the number of answers is that of the real lists of jobs. `missed` are (label, number of the job)."""

    def answer(label, n, f, job):
        if f in (selftest._offline_trials, selftest._rig_trials):
            offline = f is selftest._offline_trials
            profile = job[1] if offline else f"rig-{job[1]['variant']}"
            unit = job[2] if offline else trials.part_clips(job[1], job[2])[0]["speaker"]
            rows = [{"profile": profile, "unit": unit, "fault": x, "key": (str(n), 0), "marks": [],
                     "piece": str(n),
                     "evidence": {"level_db": 1.4 if x == trials.LOSS_EVERYWHERE else 5.4},
                     "found": (x in trials.CONTROLS) == ((label, n) in missed)} for x in job[-1]]  # fmt: skip
            counts = dict.fromkeys(calibrate.KINDS, 0)
            return rows, {"profile": profile, "hours": 0.01, "counts": counts, "events": []}
        if f in (selftest._offline_talkers, selftest._rig_talkers):
            profile = job[1] if f is selftest._offline_talkers else f"rig-{job[1][0]}"
            got = {x: {"found": x not in trials.CONTROLS, "evidence": []} for x in trials.TALKERS}
            return trials.talker_rows(got | {"key": (profile, n)}, profile)
        profile = job[1] if f is selftest._offline_drops else f"rig-{job[1]['variant']}"
        score = {x: {"visqol": 3.0, "plcmos": 3.0} for x in selftest.SCORED}
        return {"profile": profile, "key": (n,), "none": {"visqol": 4.5, "plcmos": 4.5}} | score

    def run_all(f, arguments, workers=None, label=""):
        arguments = list(arguments)
        if jobs_done is not None:
            jobs_done[label] = len(arguments)
        return [answer(label, n, f, job) for n, job in enumerate(arguments)]

    return run_all


def result(status="pass"):
    gates = [{"id": g[0], "pass": True, "state": "passed", "value": 1, "limit": 1, "repro": [],
              "decides": g[2] in selftest.DECIDING} for g in selftest.expected(True)]  # fmt: skip
    if status == "fail":
        gates[3] |= {"pass": False, "state": "failed", "value": "120/128"}
    mixed = {p: 256 if p.startswith("rig-") else 64 for p in selftest.profiles(True)}
    rows = [{"profile": p, "fault": f, "trials": n - 1, "skipped": 1} for p, mixes in mixed.items()
            for f, n in (dict.fromkeys(faults.FAULTS, 512) | dict.fromkeys(trials.TALKERS, mixes)).items()]  # fmt: skip
    levels = {p: {"pieces": 512} for p in mixed if p.startswith("rig-")}
    return {"status": status, "gates": gates, "faults": rows, "scored": mixed, "levels": levels}


FIRST = closed.NEXT[0]
REHEARSED = {"attempt": 1, "result": "pass", "made_up": True, "log": []}


def rates(allowed):
    kinds = {"mismatch": {"allowed_in_one_hour": allowed}}
    return {"codecs": {codec: {"kinds": kinds} for codec in trials.OFFLINE}}


def checked(**other):
    """An outcome of the check of the collection."""
    good = {"result": "pass", "instrument": closed.instrument(), "limits_sha256": "of the check"}
    return good | {"recordings_sha256": "1"} | other


@pytest.fixture
def ready(tmp_path, monkeypatch):
    """A repository in which everything is frozen, and a rig and a self-test that only note that they ran."""
    lim = json.loads(config.PATH.read_text())
    lim.pop("not_final", None)
    lim.pop(proof.COUNT, None)  # a later count belongs to the first one, and that is a made-up one here
    lim["false_alarms"] = rates(6) | {"detectors_sha256": calibrate.detectors_sha256(lim["detectors"])}
    monkeypatch.setattr(config, "PATH", tmp_path / "limits.json")
    config.PATH.write_text(json.dumps(lim))
    monkeypatch.setenv("BRMBLE_HARNESS_DATA", str(tmp_path / "data"))
    monkeypatch.setattr(proof, "OUT", tmp_path / "out")
    for split in proof.ONCE:
        proof.path(split).write_text(json.dumps(
            {"plan": proof.plan(split), "side_by_side": 8, "workers": 8, "speech_sha256": proof.speech_sha256(split),
             "limits_sha256": proof.limits_sha256(), "attempts": []}))  # fmt: skip
    before = {"attempt": 1, "result": "not passed", "made_up": True, "log": [], "instrument": "of the second rehearsal"}
    change(proof.path("rehearsal"), attempts=[before])
    for split in closed.NEXT:
        change(proof.path(split), repaired="the detector for swapped packets", reviewed="by somebody else")
    change(proof.path(FIRST), attempts=[REHEARSED | {"instrument": closed.instrument()}])
    for split in closed.NEXT:
        change(proof.path(split), collection_limits_sha256="of the check")
    proof.path(closed.CHECK).write_text(json.dumps({"owner_decision": None, "attempts": [checked()]}))
    steps = []

    def step(name, value):
        def f(*a, **k):
            log = [x for split in proof.ONCE for x in proof.declared(split)["attempts"]]
            steps.append((name, a, [x for x in log if "made_up" not in x]))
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
    config.limits.cache_clear()  # what a test reads here is not for the tests after it
    for module, name in ((corpus, "verify"), (selftest, "versions"), (rig, "ensure_image")):
        monkeypatch.setattr(module, name, lambda *a, **k: None)
    monkeypatch.setattr(rig, "make_material", lambda split, source, seconds: f"{split}/{source}")
    monkeypatch.setattr(rig, "recipe", recipe)
    monkeypatch.setattr(proof, "_changes", lambda split: [])
    monkeypatch.setattr(report, "selftest_md", lambda r: "text")
    yield steps, use
    config.limits.cache_clear()


@pytest.fixture
def unrehearsed(ready):
    for split in ("rehearsal", FIRST):
        change(proof.path(split), attempts=[])
    return ready


def change(file, **values):
    file.write_text(json.dumps(json.loads(file.read_text()) | values))


def attempts():
    return json.loads(proof.path("proof").read_text())["attempts"]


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
@pytest.mark.parametrize(
    ("split", "speaker", "why"),
    [
        ("proof", "p240", "proof speakers are still unused"),
        ("calibration", "a proof speaker", "proof speakers are still unused"),
        ("false_alarms", "p240", "only for the count of false alarms"),
        ("rehearsal", "p240", "rehearsal speakers are still unused"),
        ("calibration", "a counted speaker", "rehearsal speakers are still unused"),
    ],
)
def test_the_recordings_themselves_say_whose_they_are(
    unrehearsed, tmp_path, monkeypatch, capsys, command, split, speaker, why
):
    if speaker == "a proof speaker":
        speaker = corpus.speakers("proof")[0]
    elif speaker == "a counted speaker":
        speaker = only_counted()[0]
    monkeypatch.setattr(rig, "session", reached)
    out = tmp_path / "s" / "a_r1" / "try1"
    out.mkdir(parents=True)
    run = {"invalid": [], "variant": "tuned", "split": split, "seed": 0, "repeat": 1,
           "material": {"clips": [{"speaker": speaker}]}}  # fmt: skip
    (out / "run.json").write_text(json.dumps(run))
    assert cli.main([*command, str(tmp_path / "s")]) == cli.BROKEN
    assert why in capsys.readouterr().err


def only_counted():
    return sorted(set(corpus.speakers("false_alarms")) - set(corpus.speakers("evaluation")))


@pytest.mark.parametrize(
    "command", [["trial", "gap_10ms", "codec-40k-10ms/p230/0"], ["record"], ["selftest"], ["report", "x"]]
)
def test_no_command_takes_the_speech_of_the_count(unrehearsed, monkeypatch, capsys, command):
    """It gives totals only. A trial would show how one speaker does."""
    for module, name in ((corpus, "verify"), (rig, "session")):
        monkeypatch.setattr(module, name, reached)
    with pytest.raises(SystemExit):
        cli.main([*command, "--split", "false_alarms"])
    assert "invalid choice" in capsys.readouterr().err
    assert len(only_counted()) == 4 and set(only_counted()) < set(corpus.speakers("rehearsal"))
    for split, speakers, why in (
        ("false_alarms", (), "only for the count"),
        ("calibration", only_counted()[:1], "rehearsal speakers"),
    ):
        with pytest.raises(proof.ProofError, match=why):
            proof.allow(split, speakers)
    proof.allow("evaluation", corpus.speakers("evaluation"))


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
    change(proof.path("proof"), limits_sha256=proof.limits_sha256())
    refused(ready, capsys, "not final: ranges.rig-tuned")


def refused(ready, capsys, why):
    before = proof.path("proof").read_text()
    assert cli.main(["proof"]) == cli.BROKEN
    assert why in capsys.readouterr().err
    assert ready[0] == [] and proof.path("proof").read_text() == before


@pytest.mark.parametrize("name", ["limits_sha256", "speech_sha256", "plan"])
def test_the_proof_must_be_the_declared_one(ready, capsys, name):
    change(proof.path("proof"), **{name: proof.plan() | {"speakers": 10} if name == "plan" else "0" * 64})
    refused(ready, capsys, "another plan: speakers" if name == "plan" else name)


@pytest.mark.parametrize("what", ["another gate", "one decides no more", "both ways", "unknown"])
def test_the_names_of_the_gates_are_declared_and_not_only_their_number(ready, monkeypatch, capsys, what):
    p = proof.plan()
    assert (len(p["deciding"]), len(p["only_published"])) == (69, 105)
    if what == "another gate":  # in the code, with the same numbers
        gates = [
            ("found.rig-tuned.nothing", *g[1:]) if g[0] == "found.rig-tuned.gap_10ms" else g
            for g in selftest.expected(True)
        ]
        monkeypatch.setattr(selftest, "expected", lambda with_rig: gates)
    elif what == "one decides no more":
        change(proof.path("proof"), plan=p | {"deciding": p["deciding"][1:]})
    elif what == "both ways":  # two profiles change places. That is more than two names, and as many
        monkeypatch.setattr(selftest, "DECIDING", ("rig-tuned", "codec-72k-10ms"))
        assert len(proof.plan()["deciding"]) == 69
    else:
        change(proof.path("proof"), plan=p | {"more": 1})
    refused(ready, capsys, "another plan: " + ("more" if what == "unknown" else "deciding"))


def test_undeclared_limits_stop_the_proof(ready, capsys):
    change(proof.path("proof"), limits_sha256=None)
    refused(ready, capsys, "not frozen")


def test_false_alarms_of_other_settings_stop_the_proof(ready, capsys):
    lim = json.loads(config.PATH.read_text())
    change(config.PATH, detectors=lim["detectors"] | {"residual_db": 99})
    change(proof.path("proof"), limits_sha256=proof.limits_sha256())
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
    change(proof.path("proof"), attempts=[])
    (proof.OUT / "1").rename(tmp_path / "elsewhere")
    ready[0].clear()
    changed.write_text(source.replace("BEGUN_MS = 20", "BEGUN_MS = 5"), encoding="utf-8")
    refused(ready, capsys, "false alarms were counted with other")


def test_changed_code_stops_the_proof(ready, monkeypatch, capsys):
    monkeypatch.setattr(proof, "_changes", lambda split: ["harness/src/brmble_harness/detect.py"])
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


@pytest.mark.parametrize(("misses", "code"), [(0, cli.PASS), (200, cli.FAILED)])
def test_the_real_self_test_of_the_whole_plan_ends_with_a_verdict(ready, monkeypatch, misses, code):
    """Everything between the recordings and the verdict is real, except the audio. The proof can be given once, and
    takes hours: a completeness check that asks for another number than the self-test makes would waste it."""
    jobs, missed = {}, {("faults in recordings", n) for n in range(misses)}
    monkeypatch.setattr(report, "selftest_md", REAL_REPORT)
    monkeypatch.setattr(selftest, "run", REAL_RUN)
    monkeypatch.setattr(selftest, "versions", dict)
    monkeypatch.setattr(selftest, "run_all", without_audio(missed, jobs))
    rates = {c: {"kinds": {k: {"upper_95_per_hour": 0.3} for k in calibrate.KINDS}} for c in trials.OFFLINE}
    lim = {"false_alarms": {"codecs": rates}, "ranges": REAL_LIMITS["ranges"]}
    monkeypatch.setattr(selftest, "limits", lambda: lim)
    assert cli.main(["proof"]) == code
    a = attempts()[0]
    assert a["result"] == {cli.PASS: "pass", cli.FAILED: "fail"}[code] and a["gates"] == 174
    assert bool(a["failed"]) == (code == cli.FAILED)
    # 64 speakers with 8 pieces in 3 settings, in 4 jobs each. In the rig 4 recordings of 2 pieces, in 2 variants.
    assert jobs == {"offline faults": 64 * 8 * 3 * 4, "talkers": 64 * 3, "perceptual scores": 64 * 3,
                    "faults in recordings": 64 * 4 * 2 * 2 * 4, "talkers in recordings": 64 * 4 * 2,
                    "perceptual scores of recordings": 64 * 4 * 2}  # fmt: skip
    assert "17 misses" in (proof.OUT / "1" / "report.md").read_text()


@pytest.mark.parametrize(("misses", "want"), [(0, "pass"), (1, "pass"), (80, "fail")])
def test_the_real_self_test_of_the_whole_rehearsal_ends_with_a_verdict(unrehearsed, monkeypatch, misses, want):
    unrehearsed[1](session=recorded(FIRST))
    jobs, missed = {}, {("faults in recordings", n) for n in range(misses)}
    monkeypatch.setattr(report, "selftest_md", REAL_REPORT)
    monkeypatch.setattr(selftest, "run", REAL_RUN)
    monkeypatch.setattr(selftest, "versions", dict)
    monkeypatch.setattr(selftest, "run_all", without_audio(missed, jobs))
    rates = {c: {"kinds": {k: {"upper_95_per_hour": 0.3} for k in calibrate.KINDS}} for c in trials.OFFLINE}
    lim = {"false_alarms": {"codecs": rates}, "ranges": REAL_LIMITS["ranges"]}
    monkeypatch.setattr(selftest, "limits", lambda: lim)
    assert cli.main(["rehearsal"]) == {"pass": cli.PASS, "fail": cli.FAILED}[want]
    # 30 speakers with 4 pieces, and 2 mixes of each behind a codec. In the rig 2 recordings of 2 pieces.
    assert jobs == {"offline faults": 30 * 4 * 3 * 4, "talkers": 30 * 2 * 3, "perceptual scores": 30 * 3,
                    "faults in recordings": 30 * 2 * 2 * 2 * 4, "talkers in recordings": 30 * 2 * 2,
                    "perceptual scores of recordings": 30 * 2 * 2}  # fmt: skip
    text = (proof.recorded_in(FIRST) / "1" / "report.md").read_text()
    assert f"**As a rehearsal of the proof: {want}.**" in text and not (proof.OUT / "1").exists()


def test_what_fails_elsewhere_is_in_the_log_and_is_no_failure(ready):
    """The profiles that do not decide are published. The log of the proof names them, and the verdict stays."""
    _, use = ready
    r = result()
    other = next(g for g in r["gates"] if not g["decides"])
    other |= {"pass": False, "state": "failed"}
    use(test=r)
    assert cli.main(["proof"]) == cli.PASS
    a = attempts()[0]
    assert (a["result"], a["failed"], a["failed_elsewhere"]) == ("pass", [], [other["id"]])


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


@pytest.mark.parametrize("what", ["whole", "one missing", "one speaker missing", "one variant missing",
                                  "the proof speakers' number", "fewer speakers", "no speakers"])  # fmt: skip
def test_only_a_whole_rehearsal_is_judged(ready, tmp_path, monkeypatch, capsys, what):
    found = recorded("evaluation")
    assert len(found) == 24 * 3 * 2
    first = found[0][1]["seed"].split(".")[0]
    if what == "one missing":
        found.pop()
    elif what == "one speaker missing":
        found = [(f, r) for f, r in found if r["seed"].split(".")[0] != first]
    elif what == "one variant missing":
        found = [(f, r) for f, r in found if r["variant"] == "tuned"]
    elif what == "the proof speakers' number":
        found += [(f, r | {"seed": f"{first}.3"}) for f, r in found[:1]]
    judged = []
    monkeypatch.setattr(rig, "session", lambda *a, **k: (found, {}))
    monkeypatch.setattr(selftest, "run", lambda *a: judged.append(a) or result() | {"seconds": 1})
    monkeypatch.setattr(report, "write", lambda *a: None)
    more = {"fewer speakers": ["--speakers", "3"], "no speakers": ["--speakers", "0"]}.get(what, [])
    code = cli.main(["selftest", "--split", "evaluation", "--recordings", str(tmp_path / "none"), *more])
    assert (code, len(judged)) == ((cli.PASS, 1) if what == "whole" else (cli.BROKEN, 0))


# --- the rehearsal -------------------------------------------------------------------------------------


def rehearsal_result(missed=(), failed=(), skipped=0):
    """What the self-test gives for ten speakers: enough is found, and too few speakers to prove it."""
    planned = proof.trials_planned(FIRST)
    rows, gates = [], []
    for p, (pieces, mixes, _) in planned.items():
        for f, n in (dict.fromkeys(faults.FAULTS, pieces) | dict.fromkeys(trials.TALKERS, mixes)).items():
            wrong, n = dict(missed).get((p, f), 0), n - skipped
            rows.append({"profile": p, "fault": f, "trials": n, "skipped": skipped,
                         "found": wrong if f in trials.CONTROLS else n - wrong})  # fmt: skip
    for name, sort, p, _ in selftest.expected(True):
        state = "failed" if name in failed else "unproven" if sort == "fault" else "passed"
        gates.append({"id": name, "profile": p, "decides": p in selftest.DECIDING, "state": state, "repro": [],
                      "pass": state == "passed", "value": "1/2", "limit": 1})  # fmt: skip
    scored = {p: n for p, (*_, n) in planned.items()}
    levels = {p: {"pieces": n} for p, (n, *_) in planned.items() if p.startswith("rig-")}
    return {"status": selftest.FEW, "gates": gates, "faults": rows, "scored": scored, "levels": levels}


TUNED, OURS = selftest.DECIDING


@pytest.mark.parametrize(
    ("missed", "failed", "want"),
    [
        ({}, (), "pass"),
        (
            {(TUNED, "gap_10ms"): 3, (OURS, "none"): 3, (OURS, "talker_missing"): 2, (TUNED, "talker_control"): 2},
            (),
            "pass",
        ),
        ({("rig-default", "gap_10ms"): 60}, ("found.rig-default.gap_10ms", "false_alarms.codec-72k-10ms.gap"), "pass"),
        ({(TUNED, "gap_10ms"): 4}, (), "not passed"),
        ({(TUNED, "gap_10ms"): 5, (OURS, "talker_control"): 3}, (), "not passed"),
        ({(TUNED, "gap_10ms"): 4, (TUNED, "none"): 4, (OURS, "none"): 4}, (), "fail"),
        ({(TUNED, "gap_10ms"): 6}, (), "fail"),
        ({(TUNED, "talker_missing"): 4}, (), "fail"),
        ({}, ("false_alarms.codec-40k-10ms.gap",), "fail"),
        ({}, ("visqol.drops_for.rig-tuned.bad_resampler",), "fail"),
        ({}, ("found.rig-tuned.gap_10ms",), "fail"),  # for another reason than misses: no place for most of them
    ],
)
def test_what_a_rehearsal_says(unrehearsed, capsys, missed, failed, want):
    unrehearsed[1](session=recorded(FIRST), test=rehearsal_result(missed.items(), failed))
    assert cli.main(["rehearsal"]) == {"pass": cli.PASS, "fail": cli.FAILED}.get(want, cli.NOTHING_PROVEN)
    d = proof.declared(FIRST)
    assert proof.verdict(d) == want and bool(d["attempts"][0]["why"]) == (want != "pass")
    assert f"{want}: " in capsys.readouterr().out and attempts() == []
    # It is judged once, and only then may somebody look at its cases. Those of the proof stay closed.
    assert cli.main(["rehearsal"]) == cli.BROKEN
    assert ("has passed" if want == "pass" else "with this very instrument") in capsys.readouterr().err
    with pytest.raises(proof.ProofError, match="cannot be given again"):
        proof.run(FIRST)
    proof.allow(FIRST, corpus.speakers(FIRST))
    with pytest.raises(proof.ProofError, match="proof speakers"):
        proof.allow("proof")


@pytest.mark.parametrize("split", closed.REHEARSALS)
def test_the_speakers_of_the_rehearsal_are_closed_until_then(unrehearsed, capsys, split):
    key = f"codec-40k-10ms/{corpus.speakers(split)[0]}/0"
    assert cli.main(["trial", "gap_10ms", key, "--split", split]) == cli.BROKEN
    assert f"the {split} speakers are still unused" in capsys.readouterr().err


def test_the_rehearsal_must_be_the_declared_one(unrehearsed, monkeypatch, capsys):
    for name, value in (("speech_sha256", "0"), ("limits_sha256", "0"), ("plan", proof.plan())):
        before = proof.path(FIRST).read_text()
        change(proof.path(FIRST), **{name: value})
        assert cli.main(["rehearsal"]) == cli.BROKEN and unrehearsed[0] == []
        assert ("another plan" if name == "plan" else name) in capsys.readouterr().err
        proof.path(FIRST).write_text(before)
    with pytest.raises(proof.ProofError, match="trials"):
        unrehearsed[1](session=recorded(FIRST), test=rehearsal_result(skipped=0) | {"faults": []})
        proof.run(FIRST)


def test_the_median_of_the_level_needs_every_planned_piece():
    r = rehearsal_result()
    proof.check_result(r, FIRST)
    r["levels"][TUNED]["pieces"] -= 1
    with pytest.raises(proof.ProofError, match="median of the level is not over the planned pieces"):
        proof.check_result(r, FIRST)


def test_every_rehearsal_has_its_own_speakers_and_120_pieces():
    lists = ("calibration", "evaluation", "proof", *closed.REHEARSALS, *closed.CHECKS)
    who = {s: set(corpus.speakers(s)) for s in lists}
    assert sum(map(len, who.values())) == len(set().union(*who.values()))
    assert {s: len(who[s]) for s in closed.REHEARSALS} == {"rehearsal": 10} | dict.fromkeys(closed.NEXT, 30)
    for s in closed.REHEARSALS:
        p = proof.trials_planned(s)
        assert p[TUNED] == (120, 60, 60) and p[OURS] == (120, 60, len(who[s]))
        names = [e["name"] for case in selftest.cases(s) for g in material.speaker_piece(s, *case) for e in g]
        assert len(names) == len(set(names))


# --- at most three, by strict rules (docs/research/03, section 8.4, H) -----------------------------------


def after(*results, **attempt):
    """The new lists ended like this, the first one first, each with another instrument than the one of now."""
    for split, r in zip(closed.NEXT, results, strict=False):
        a = {"attempt": 1, "result": r, "made_up": True, "log": [], "instrument": f"of {split}"} | attempt
        change(proof.path(split), attempts=[a])


def test_the_lists_are_used_in_their_order(unrehearsed):
    assert proof.next_rehearsal() == "rehearsal-3"
    after("no verdict")  # the machine spoilt it: the same list again
    assert proof.next_rehearsal() == "rehearsal-3"
    after("fail")
    assert proof.next_rehearsal() == "rehearsal-4"


@pytest.mark.parametrize("result", ["fail", "not passed"])
def test_a_list_only_opens_for_a_repaired_and_reviewed_instrument(unrehearsed, capsys, result):
    after(result, instrument=closed.instrument())
    assert cli.main(["rehearsal"]) == cli.BROKEN and "with this very instrument" in capsys.readouterr().err
    after(result)
    for what in ("repaired", "reviewed"):
        before = proof.path("rehearsal-4").read_text()
        change(proof.path("rehearsal-4"), **{what: " "})
        assert cli.main(["rehearsal"]) == cli.BROKEN and f"what was {what}" in capsys.readouterr().err
        proof.path("rehearsal-4").write_text(before)
    assert unrehearsed[0] == [] and proof.next_rehearsal() == "rehearsal-4"


def test_the_instrument_of_the_second_rehearsal_gets_no_other_try(ready):
    change(proof.path(FIRST), attempts=[])
    assert proof.next_rehearsal() == FIRST
    change(proof.path("rehearsal"), attempts=[REHEARSED | {"result": "not passed", "instrument": closed.instrument()}])
    with pytest.raises(proof.ProofError, match="with this very instrument"):
        proof.next_rehearsal()


@pytest.mark.parametrize("results", [("fail", "fail"), ("not passed", "fail"), ("fail", "not passed")])
def test_after_two_that_did_not_pass_only_the_owner_opens_the_third(unrehearsed, capsys, results):
    after(*results)
    assert cli.main(["rehearsal"]) == cli.BROKEN and "Only the owner opens the third" in capsys.readouterr().err
    change(proof.path("rehearsal-5"), owner_decision="2027-01-02: the third list, after a new repair")
    assert proof.next_rehearsal() == "rehearsal-5"
    after(*results, "fail")
    with pytest.raises(proof.ProofError, match="all three lists are used up"):
        proof.next_rehearsal()


def test_after_a_pass_there_is_no_other_rehearsal(unrehearsed):
    after("fail", "pass")
    with pytest.raises(proof.ProofError, match="rehearsal-4 has passed"):
        proof.next_rehearsal()


def test_the_last_rehearsal_opens_the_proof_and_not_an_earlier_one(ready, capsys):
    after("fail", "pass", instrument=closed.instrument())
    assert cli.main(["proof"]) == cli.PASS


def test_a_later_failure_closes_the_proof(ready, capsys):
    after("not passed", "fail", instrument=closed.instrument())
    change(proof.path("proof"), owner_decision="2026-12-29: go on")
    refused(ready, capsys, "ended with 'fail'")


# --- the false alarms of changed detectors ---------------------------------------------------------------


def test_a_count_without_every_codec_and_detector_is_no_count(ready, capsys):
    lim = json.loads(config.PATH.read_text())
    good = lim["false_alarms"]
    for codec in good["codecs"]:
        less = {k: v for k, v in good["codecs"].items() if k != codec}
        for codecs in (less, less | {codec: {"kinds": {}}}):
            config.PATH.write_text(json.dumps(lim | {proof.COUNT: good | {"codecs": codecs}}))
            change(proof.path("proof"), limits_sha256=proof.limits_sha256())
            refused(ready, capsys, "does not have every codec")


# --- the check of the collection --------------------------------------------------------------------------


@pytest.mark.parametrize(
    "outcomes",
    [
        [],
        [{"result": "fail"}],
        [{"result": "fail"}, {}],  # not again until it passes
        [{"instrument": "another"}],
        [{"result": None}],  # stopped halfway
        [{"limits_sha256": "of other limits"}],
    ],
)
def test_no_rehearsal_without_a_check_that_was_passed(unrehearsed, capsys, outcomes):
    file = proof.path(closed.CHECK)
    change(file, attempts=[checked(**o) for o in outcomes])
    says = proof.DROPPED if any(o.get("result") == "fail" for o in outcomes) else "harness collection"
    for decision in (None, "2027-01-02: with this collection all the same"):  # it was agreed that this opens nothing
        change(file, owner_decision=decision)
        assert cli.main(["rehearsal"]) == cli.BROKEN and says in capsys.readouterr().err
    assert unrehearsed[0] == []


def test_a_check_counts_only_with_the_limits_that_were_declared(unrehearsed):
    assert proof.next_rehearsal() == FIRST
    change(proof.path(FIRST), collection_limits_sha256=None)
    change(proof.path(closed.CHECK), attempts=[checked(limits_sha256=None)])
    with pytest.raises(proof.ProofError, match="harness collection"):
        proof.next_rehearsal()


def test_a_new_count_is_held_against_the_frozen_one(ready, capsys):
    lim = json.loads(config.PATH.read_text())
    now = lim["false_alarms"]["detectors_sha256"]
    for allowed, stops in ((6, False), (7, True)):
        new = {"false_alarms": rates(6) | {"detectors_sha256": "of before"}}
        new |= {proof.COUNT: rates(allowed) | {"detectors_sha256": now}}
        assert bool(proof.noisier(lim | new)) == stops
    config.PATH.write_text(json.dumps(lim | new))
    change(proof.path("proof"), limits_sha256=proof.limits_sha256())
    refused(ready, capsys, "more false alarms than the frozen count allows: codec-40k-10ms mismatch: 7, not 6")


@pytest.mark.parametrize("split", proof.ONCE)
def test_the_declaration_fits_the_repository(split):
    """A change of speech, plan or limits after the declaration must be visible as a change of the declaration."""
    d = proof.declared(split)
    assert d["speech_sha256"] == proof.speech_sha256(split)
    # What has a verdict stays as it was declared then, also when a gate comes later.
    assert proof.verdict(d) or d["plan"] == proof.plan(split)
    # None until the limits are frozen, and then nobody can give the proof.
    assert proof.verdict(d) or d["limits_sha256"] in (None, proof.limits_sha256())
    assert set(d) >= {"side_by_side", "workers", "attempts"}
