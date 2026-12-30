"""Which recordings count: the right file, the right settings, the right speech, and a session that is fit."""

import hashlib
import json
import shutil
import subprocess

import numpy as np
import pytest
import soundfile as sf

from brmble_harness import cli, corpus, faults, material, metrics, report, rig, selftest, trials

SR = 48000


@pytest.fixture(autouse=True)
def speech(monkeypatch):
    """Noise in the place of the real sentences, so no corpus is needed."""

    def load(entry):
        rng = np.random.default_rng(int(entry["sha256"][:8], 16))
        return rng.normal(0, 0.05, entry["samples"]) * np.sin(np.arange(entry["samples"]) / 9000) ** 2

    monkeypatch.setattr(corpus, "load_vctk", load)
    monkeypatch.setenv("HARNESS_WORKERS", "1")  # patches do not reach other processes


@pytest.fixture
def mat():
    return material.assemble(material.speaker_piece("calibration", "p240", 0))


def sinks(bus, trash):
    """What `pactl list sinks` says about the two virtual devices, as far as we read it."""
    one = "Sink #{}\n\tState: RUNNING\n\tName: {}\n\tLatency: 123 usec, configured {} usec\n"
    more = "Sink #2\n\tState: IDLE\n\tName: playA\n\tLatency: 5 usec, configured 9000 usec\n"
    return one.format(0, "bus", bus) + one.format(1, "trash", trash) + more


def fake_docker(monkeypatch, left=None, output=True, settings=None):
    """Stands in for the container: writes what run.sh would leave behind."""
    calls = []

    def docker(*args, **_):
        calls.append(args)
        if args[0] == "run":
            out = rig.Path(next(a for a in args if str(a).endswith(":/out"))[: -len(":/out")])
            x, _ = sf.read(out / "in.wav")
            x = np.concatenate([np.zeros(SR), x if left is None else left, np.zeros(SR)])
            y = np.concatenate([np.zeros(960), x[:-960]]) * output
            sf.write(out / "rec.wav", np.stack([x, y], 1), SR, subtype="PCM_16")
            env = dict(a.split("=", 1) for a in args if "=" in str(a))
            for side, (source, sink) in rig.DEVICES.items():
                own = settings or env[f"SETTINGS_{side}"]
                if "brmble" in own:
                    (out / f"{side}.log").write_text("Sending: 9 packets of 10 ms in 1 utterances, 40 kb/s\n")
                    continue
                (out / f"settings-{side}.json").write_text(json.dumps(rig.client_settings(own, source, sink)))
            (out / "versions.txt").write_text("client_reports=1.5.939\nserver_reports=1.5.939\n")
            (out / "stall.json").write_text('{"late_ms_max": 1.0}')
            for when in ("before", "after"):
                (out / f"sinks-{when}.txt").write_text(sinks(500, 500))
        return subprocess.CompletedProcess(args, 0, "", "")

    monkeypatch.setattr(rig, "docker", docker)
    monkeypatch.setattr(rig, "wait_for_quiet", lambda *a: 0.1)
    monkeypatch.setattr(rig.HostLoad, "summary", lambda self: {"mean": 0.1, "max_1s": 0.2, "start": 0.1})
    return calls


PLAN = rig.plan("tuned", "calibration", 2)


def record(root, **kw):
    return rig.record_plan(root, PLAN, seconds=12, **kw)


# --- a recording belongs to its description (5) ---------------------------------------------------------


def test_recording_is_checked_against_its_own_speech(tmp_path, monkeypatch, mat):
    fake_docker(monkeypatch)
    run = rig.record(tmp_path / "a", mat)
    assert run["invalid"] == []
    assert run["recording_sha256"] == hashlib.sha256((tmp_path / "a/rec.wav").read_bytes()).hexdigest()
    rig.check_recording(tmp_path / "a", run)


def test_other_speech_with_the_same_chirps_is_refused(tmp_path, monkeypatch, mat):
    other = material.assemble(material.speaker_piece("calibration", "p308", 0))
    wrong = mat.audio.copy()
    for c in mat.clips:
        s, e = int(c.start * SR), int(c.end * SR)
        wrong[s:e] = np.resize(other.audio[SR:-SR], e - s)
    fake_docker(monkeypatch, left=wrong)
    run = rig.record(tmp_path / "a", mat)
    assert any("input" in w for w in run["invalid"])
    with pytest.raises(rig.RigError, match="input"):
        rig.check_recording(tmp_path / "a", run | {"invalid": []})


def test_one_matching_chirp_is_not_enough(tmp_path, monkeypatch, mat):
    left = mat.audio.copy()
    left[int((mat.chirps[1] - 0.1) * SR) : int((mat.chirps[1] + 0.1) * SR)] = 0
    fake_docker(monkeypatch, left=left)
    assert any("chirp" in w for w in rig.record(tmp_path / "a", mat)["invalid"])


@pytest.mark.parametrize("damage", ["other file", "no hash"])
def test_recording_that_changed_afterwards_is_refused(tmp_path, monkeypatch, damage):
    fake_docker(monkeypatch)
    folder = record(tmp_path)[0]
    if damage == "other file":
        x, _ = sf.read(folder / "rec.wav")
        sf.write(folder / "rec.wav", x * [1, 0.5], SR, subtype="PCM_16")
    else:
        run = json.loads((folder / "run.json").read_text())
        del run["recording_sha256"]
        (folder / "run.json").write_text(json.dumps(run))
    with pytest.raises(rig.RigError, match="hash"):
        rig.session(tmp_path)


# --- a session that was stopped -------------------------------------------------------------------------


@pytest.mark.parametrize("left", ["no run.json", "half a run.json", "no split", "an unfinished run.json"])
def test_a_recording_that_was_stopped_halfway_is_made_again(tmp_path, monkeypatch, left):
    calls = fake_docker(monkeypatch)
    folder, other = record(tmp_path)
    whole = (folder / "run.json").read_text()
    if left == "half a run.json":
        (folder / "run.json").write_text(whole[: len(whole) // 2])
    elif left == "no split":
        run = json.loads(whole)
        (folder / "run.json").write_text(json.dumps({k: v for k, v in run.items() if k != "split"}))
    else:
        (folder / "run.json").rename(folder / ("run.json.new" if "unfinished" in left else "gone"))
    (folder / "client-error.txt").write_text("client A failed, in the try that was stopped")
    kept, before = (other / "rec.wav").stat().st_mtime_ns, sum(c[0] == "run" for c in calls)
    assert record(tmp_path) == [folder, other]
    assert sum(c[0] == "run" for c in calls) == before + 1 and (other / "rec.wav").stat().st_mtime_ns == kept
    found, _ = rig.session(tmp_path)
    assert len(found) == 2 and all(r["split"] == "calibration" and r["client_error"] == [] for _, r in found)


def test_the_same_recording_cannot_be_planned_twice(tmp_path, monkeypatch):
    calls = fake_docker(monkeypatch)
    with pytest.raises(rig.RigError, match="planned twice"):
        rig.record_plan(tmp_path, [*PLAN, PLAN[0]], seconds=12)
    assert calls == [] and list(tmp_path.iterdir()) == []


def test_run_json_is_written_once_and_whole(tmp_path, monkeypatch):
    """Stopped at any moment, a session leaves either everything about a recording or no run.json."""
    fake_docker(monkeypatch)
    seen, replace = [], rig.os.replace

    def stopped(source, target):
        seen.append(json.loads(rig.Path(source).read_text()))
        if len(seen) == 2:
            raise KeyboardInterrupt
        replace(source, target)

    monkeypatch.setattr(rig.os, "replace", stopped)
    with pytest.raises(KeyboardInterrupt):
        record(tmp_path)
    assert all(r["split"] == "calibration" and {"repeat", "parallel", "together"} <= set(r) for r in seen)
    assert len(list(tmp_path.rglob("run.json"))) == 1
    monkeypatch.setattr(rig.os, "replace", replace)
    record(tmp_path)
    assert len(rig.session(tmp_path)[0]) == 2


# --- the reference cannot shift (12, 13) ----------------------------------------------------------------


def test_only_the_proxy_can_be_set_from_outside(tmp_path, monkeypatch, mat):
    calls = fake_docker(monkeypatch)
    for name in ("SETTINGS_A", "SETTINGS_B", "WARM", "NETEM", "PATH"):
        with pytest.raises(rig.RigError, match=name):
            rig.record(tmp_path / "a", mat, env={name: "{}"})
    assert calls == []
    rig.record(tmp_path / "a", mat, env={"CLIENT_A_PORT": "5000"})


def test_client_with_other_settings_than_the_frozen_ones_is_refused(tmp_path, monkeypatch, mat):
    fake_docker(monkeypatch, settings='{"audio": {"audio_quality": 99000}}')
    with pytest.raises(rig.RigError, match="settings"):
        rig.record(tmp_path / "a", mat)


@pytest.mark.parametrize("change", ["seconds", "netem", "env", "image", "settings", "material"])
def test_only_the_same_recording_is_used_again(tmp_path, monkeypatch, change):
    calls = fake_docker(monkeypatch)
    record(tmp_path)
    before = len(calls)
    assert len(record(tmp_path)) == 2 and len(calls) == before  # the same: nothing is recorded again
    kw = {"seconds": {"seconds": 20}, "netem": {"netem": "delay 5ms"}, "env": {"env": {"PROXY_CMD": "x"}}}
    if change == "image":
        monkeypatch.setattr(rig, "image", lambda: "m0rig:other")
    elif change == "settings":
        monkeypatch.setattr(rig, "settings", lambda variant: '{"audio": {}}')
    elif change == "material":
        monkeypatch.setattr(material, "CHIRP_PEAK", 0.4)
    with pytest.raises(rig.RigError, match="other"):
        rig.record_plan(tmp_path, PLAN, **({"seconds": 12} | kw.get(change, {})))


@pytest.mark.parametrize(("load", "size"), [(0.05, 6), (0.20, 3), (0.30, 2), (0.47, 1)])
def test_a_busy_machine_gets_fewer_recordings_side_by_side(load, size):
    """The limit of 50% stays what it is, so recordings that would break it are not started."""
    assert rig.batch_size(8, load) == size
    assert rig.batch_size(1, load) == 1


# --- one rule for every session (9) ---------------------------------------------------------------------


def fake_session(root, tries):
    """`tries` holds for every planned run a string such as "xx.": two invalid tries and a valid one."""
    for i, t in enumerate(tries):
        for k, state in enumerate(t, 1):
            out = root / f"tuned_evaluation_{i:03d}_r1" / f"try{k}"
            out.mkdir(parents=True)
            run = {"invalid": ["host CPU 80% on average"] if state == "x" else [], "variant": "tuned",
                   "split": "evaluation", "seed": i, "repeat": 1, **rig.conditions("tuned")}  # fmt: skip
            (out / "run.json").write_text(json.dumps(run))


@pytest.mark.parametrize(
    ("tries", "fit"),
    [
        (["."] * 9 + ["x."], True),  # 1 of 11
        (["."] * 8 + ["x."], True),  # exactly 10%
        (["."] * 7 + ["x."], False),  # 1 of 9, which rounds to 11%
        (["."] * 40 + ["xxx."], False),  # one run had more than three tries
        (["."] * 40 + ["x"], False),  # one run never succeeded
    ],
)
def test_a_session_that_the_machine_spoilt_gives_no_verdict(tmp_path, monkeypatch, tries, fit):
    monkeypatch.setattr(rig, "check_recording", lambda *a: None)
    fake_session(tmp_path, tries)
    if fit:
        assert len(rig.session(tmp_path)[0]) == len(tries)
    else:
        with pytest.raises(rig.RigError, match="invalid"):
            rig.session(tmp_path)


def test_a_good_session_cannot_hide_a_spoilt_one(tmp_path, monkeypatch):
    """Together 2 of 44 runs are invalid, but both are in the small session."""
    monkeypatch.setattr(rig, "check_recording", lambda *a: None)
    fake_session(tmp_path / "large", ["."] * 40)
    fake_session(tmp_path / "small", ["x.", "x."])
    assert len(rig.session(tmp_path / "large")[0]) == 40
    with pytest.raises(rig.RigError, match="small"):
        rig.session(tmp_path)


@pytest.mark.parametrize("change", ["settings_sha256", "image", "netem", "env", "floor_ms", "material_sha256"])
def test_old_recordings_of_another_recipe_are_refused(tmp_path, monkeypatch, change):
    fake_docker(monkeypatch)
    folder = record(tmp_path)[0]
    assert len(rig.session(tmp_path)[0]) == 2
    run = json.loads((folder / "run.json").read_text())
    run[change] = {"env": {"PROXY_CMD": "x"}, "netem": "delay 5ms", "floor_ms": 20}.get(change, "0" * 64)
    (folder / "run.json").write_text(json.dumps(run))
    with pytest.raises(rig.RigError, match=change):
        rig.session(tmp_path)


def test_a_report_may_be_about_a_network_but_a_selftest_not(tmp_path, monkeypatch):
    fake_docker(monkeypatch)
    record(tmp_path, netem="delay 5ms")
    assert len(rig.session(tmp_path, any_network=True)[0]) == 2
    with pytest.raises(rig.RigError, match="netem"):
        rig.session(tmp_path)


@pytest.mark.parametrize("command", [["report"], ["selftest", "--split", "calibration", "--recordings"], ["calibrate"]])
def test_every_command_refuses_a_spoilt_session(tmp_path, monkeypatch, command, capsys):
    from brmble_harness import cli

    monkeypatch.setattr(corpus, "verify", lambda *a, **k: 0)
    monkeypatch.setattr(rig, "check_recording", lambda *a: None)
    fake_session(tmp_path, ["x.", "x.", "."])
    assert cli.main([*command, str(tmp_path)]) == cli.BROKEN
    assert "invalid" in capsys.readouterr().err


# --- each piece of speech counts once, for its own speaker ------------------------------------------------


def test_a_part_counts_for_the_speaker_in_it(tmp_path, monkeypatch):
    fake_docker(monkeypatch)
    groups = [g for s in ("p240", "p308") for g in material.speaker_piece("calibration", s, 0)]
    run = rig.record(tmp_path / "a", material.assemble(groups)) | {"repeat": 1}  # a session writes that
    units = [selftest._rig_trials(tmp_path / "a", run, k, None, ["quiet_6db"])[0][0]["unit"] for k in (0, 1)]
    assert units == ["p240", "p308"]
    one = material.speaker_piece("calibration", "p240", 0)[:1] + material.speaker_piece("calibration", "p308", 0)[:1]
    run = rig.record(tmp_path / "b", material.assemble(one))
    with pytest.raises(rig.RigError, match="speaker"):
        selftest._rig_trials(tmp_path / "b", run, 0, None, ["quiet_6db"])


def test_the_same_speech_counts_once_per_variant():
    def made(variant, *names):
        return {"variant": variant, "material": {"clips": [{"speaker": n[:4], "files": [n]} for n in names]}}

    found = [
        ("r1", made("tuned", "p240_1", "p240_2", "p240_3", "p240_4")),
        ("r2", made("tuned", "p240_1", "p240_2", "p240_3", "p240_4")),  # played again
        ("r3", made("tuned", "p240_3", "p240_4", "p240_5", "p240_6")),  # half of it again
        ("r1", made("default", "p240_1", "p240_2")),
    ]
    parts = [(f, r["variant"], k) for f, r, k in selftest.recorded_parts(found)]
    assert parts == [("r1", "tuned", 0), ("r1", "tuned", 1), ("r3", "tuned", 1), ("r1", "default", 0)]


# --- a client without any output ------------------------------------------------------------------------


@pytest.fixture
def silent(tmp_path, monkeypatch):
    """Three speakers, and nothing comes out of any client."""

    def steady(entry):
        # Without dips, a lost sentence is one long gap, and most of it is free for the injectors.
        return np.random.default_rng(int(entry["sha256"][:8], 16)).normal(0, 0.05, entry["samples"])

    monkeypatch.setattr(corpus, "load_vctk", steady)
    fake_docker(monkeypatch, output=False)
    monkeypatch.setattr(corpus, "speakers", lambda split, real=corpus.speakers: real(split)[:3])
    rig.record_plan(tmp_path / "s", rig.speaker_plan("tuned", "calibration"))
    return tmp_path / "s"


def test_the_whole_selftest_fails_on_silent_recordings(silent):
    pytest.importorskip("visqol")
    found, _ = rig.session(silent, "calibration")
    r = selftest.run(found, "calibration", 0)  # no offline speakers: those gates miss their result
    assert r["status"] == "fail"
    assert not [g["id"] for g in r["gates"] if g["pass"]]
    rows = {(t["profile"], t["fault"]): t for t in r["faults"]}
    for f in (*faults.FAULTS, *trials.TALKERS):
        t = rows["rig-tuned", f]
        assert t["trials"] and t["found"] == (t["trials"] if f in trials.CONTROLS else 0), f
    json.dumps(r, allow_nan=False, default=float)
    assert "Self-test: fail" in report.selftest_md(r)


def test_report_of_a_variant_that_is_always_silent(silent, tmp_path, monkeypatch):
    monkeypatch.setattr(metrics, "score_clip", lambda *a: {"visqol": 1.0, "plcmos": 1.0})
    out = tmp_path / "report"
    code = cli.main(["report", str(silent), "--split", "calibration", "--out", str(out), "--workers", "1"])
    assert code == cli.FAILED
    v = json.loads((out / "report.json").read_text())["variants"]["tuned"]
    assert (v["visqol"]["mean"], v["plcmos"]["mean"]) == (1.0, 1.0)
    assert v["delay_of_run_medians"] is None and len(v["without_output"]) == v["runs"] == 3
    assert v["gap_ms"] > 0
    assert "no output at all in 3 of 3 runs" in (out / "report.md").read_text()


# --- whose fault is it (10) -----------------------------------------------------------------------------


def shell(tmp_path, script):
    bash = shutil.which("bash")
    if not bash:
        pytest.skip("no bash")
    (tmp_path / "test.sh").write_text(f". '{(rig.RIG / 'clients.sh').as_posix()}'\n{script}\n", newline="\n")
    r = subprocess.run([bash, "test.sh"], cwd=tmp_path, capture_output=True, text=True, timeout=60)
    error = tmp_path / "client-error.txt"
    return r, error.read_text() if error.exists() else ""


STUBS = "WORK=. ; authenticated() { false; }; "


def test_client_that_crashes_at_the_start_is_a_result_of_the_client(tmp_path):
    r, error = shell(tmp_path, STUBS + "bash -c 'exit 7' & client[A]=$!; await_client A 20; echo goes on")
    assert "goes on" in r.stdout  # the recording is still made, and it is silent
    assert "client A ended with code 7" in error


def test_client_that_never_connects_is_a_result_of_the_client(tmp_path):
    r, error = shell(tmp_path, STUBS + "sleep 9 & client[B]=$!; await_client B 1; echo goes on; kill $!")
    assert "goes on" in r.stdout and "client B was not connected after 1 s" in error


def test_client_that_dies_during_the_call_is_noted(tmp_path):
    _, error = shell(tmp_path, STUBS + "bash -c 'exit 3' & client[A]=$!; sleep 9 & client[B]=$!; sleep 0.5; "
                     "still_running A B; kill ${client[B]}")  # fmt: skip
    assert "client A ended with code 3" in error and "client B" not in error


@pytest.mark.parametrize("command, code", [("true", 0), ("exit 5", 3), ("no-such-program", 3), ("", 0)])
def test_a_trace_that_does_not_start_is_a_failure_of_the_rig(tmp_path, command, code):
    source = (rig.RIG / "pulse.sh").read_text()
    body = source[source.index("play_and_record() {") :].replace("/work/", "./").replace("/rig/", "./")
    stubs = "sleep() { :; }; parecord() { :; }; python3() { :; }; kill() { :; }; paplay() { echo played; }\n"
    stubs += "pactl() { :; }; blocks_were_kept() { :; }\n"
    r, _ = shell(tmp_path, f"{stubs}{body}\nAUDIO_START_CMD='{command}'; play_and_record in out; echo recorded")
    assert (r.returncode, "played" in r.stdout, "recorded" in r.stdout) == (code, not code, not code)
    error = tmp_path / "rig-error.txt"
    assert ("AUDIO_START_CMD failed" in error.read_text()) if code else not error.exists()


def test_failed_client_on_a_choked_machine_is_not_a_result(tmp_path, monkeypatch, mat):
    """The start is judged on its own: a quiet recording afterwards would hide it in the mean."""
    fake_docker(monkeypatch, output=False)
    choked = {"mean": 0.3, "max_1s": 1.0, "start": 0.9}
    monkeypatch.setattr(rig.HostLoad, "summary", lambda self: choked)
    assert rig.record(tmp_path / "a", mat)["invalid"] == []  # the clients did connect
    (tmp_path / "b").mkdir()
    (tmp_path / "b/client-error.txt").write_text("client A was not connected after 30 s\n")
    assert any("start" in w for w in rig.record(tmp_path / "b", mat)["invalid"])


def test_load_at_the_start_is_kept_apart():
    load = rig.HostLoad()
    load.samples = [1.0] * rig.START_S + [0.0] * rig.START_S * 3
    assert load.summary() == {"mean": 0.25, "max_1s": 1.0, "start": 1.0}


def pulse_part(first, last):
    source = (rig.RIG / "pulse.sh").read_text()
    return source[source.index(first) : source.index(last)]


@pytest.mark.parametrize(
    "stopped, kept", [("", "yes"), ("kill $!; wait $! 2>/dev/null", "no"), ("small_blocks=()", "no")]
)
def test_a_stream_that_keeps_the_blocks_small_and_stops_is_seen(tmp_path, stopped, kept):
    body = pulse_part("blocks_were_kept() {", "start_pulse() {")
    script = f"{body}\nfor i in 1 2; do sleep 20 & small_blocks+=($!); done; all=(${{small_blocks[@]}}); {stopped}\n"
    r, _ = shell(tmp_path, script + "blocks_were_kept && echo yes || echo no; kill ${all[@]} 2>/dev/null")
    assert r.stdout.split() == [kept]


@pytest.mark.parametrize("bus, trash, name, small", [
    (500, 500, "trash", "yes"), (500, 9000, "trash", "no"), (500, 500, "other", "no"),
])  # fmt: skip
def test_only_the_two_devices_of_the_rig_count_at_the_start(tmp_path, bus, trash, name, small):
    (tmp_path / "sinks.txt").write_text(sinks(bus, trash).replace("Name: trash", f"Name: {name}"), newline="\n")
    body = pulse_part("blocks_are_small() {", "# With tuned Mumble as the listener")
    r, _ = shell(tmp_path, f"pactl() {{ cat sinks.txt; }}\n{body}\nblocks_are_small && echo yes || echo no")
    assert r.stdout.split() == [small]


BOTH = sinks(500, 500)


@pytest.mark.parametrize("which", ["before", "after"])
@pytest.mark.parametrize("text", [
    "",
    BOTH[: BOTH.index("Sink #1")],  # one device
    BOTH[: BOTH.index("trash") + 5],  # it ends halfway: the name is there and the block is not
    BOTH.replace("Name: trash", "Name: other"),
    BOTH.replace("Latency: 123 usec, configured 500 usec\nSink #1", "Sink #1"),  # the block of the next one is not ours
])  # fmt: skip
def test_a_snapshot_that_is_not_complete_tells_no_block(tmp_path, which, text):
    for name in ("before", "after"):
        (tmp_path / f"sinks-{name}.txt").write_text(text if name == which else BOTH)
    assert rig._read_blocks(tmp_path) == {}
    (tmp_path / f"sinks-{which}.txt").write_text(BOTH)
    assert rig._read_blocks(tmp_path) == {"bus": 0.5, "trash": 0.5}


@pytest.mark.parametrize("before, after, told", [
    ((500, 500), (500, 500), None),
    ((10000, 500), (500, 500), "device bus made blocks of 10.0 ms"),  # it was longer for a part of the recording
    ((500, 500), (500, 20000), "device trash made blocks of 20.0 ms"),
    ((250, 500), (500, 500), "device bus made blocks of 0.25 ms"),
    ((500, 500), None, "not known"),
])  # fmt: skip
def test_a_recording_with_another_block_is_invalid_for_every_client(tmp_path, monkeypatch, before, after, told):
    monkeypatch.setattr(rig, "input_problems", lambda *a: [])  # another test is about those
    (tmp_path / "sinks-before.txt").write_text(sinks(*before))
    if after:
        (tmp_path / "sinks-after.txt").write_text(sinks(*after))
    sf.write(tmp_path / "rec.wav", np.zeros((SR, 2)), SR)
    for variant in ("tuned", "brmble-40k-10ms+tuned"):
        run = {"exit_code": 0, "floor_ms": 9, "variant": variant, "material": {"seconds": 1, "clips": [], "chirps": []},
               "host_cpu": {"mean": 0.1, "start": 0.1}, "client_error": [], "stall": {"late_ms_max": 1},
               "block_ms": rig._read_blocks(tmp_path)}  # fmt: skip
        why = rig.invalid_reasons(run, tmp_path)
        assert (why == []) if told is None else (why and all(told in w for w in why))


def test_a_failed_client_does_not_make_the_run_invalid(tmp_path, monkeypatch, mat):
    fake_docker(monkeypatch, output=False)
    (tmp_path / "a").mkdir()
    (tmp_path / "a/client-error.txt").write_text("client A ended with code 7 before it was connected\n")
    run = rig.record(tmp_path / "a", mat)
    assert run["invalid"] == []
    assert run["client_error"] == ["client A ended with code 7 before it was connected"]
