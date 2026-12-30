"""A session that is recorded before the judge is final: by the plan and nothing else, and closed until then."""

import json
import shutil
import stat
from pathlib import Path

import numpy as np
import pytest

from brmble_harness import mute_account, mute_report, mute_rig, mute_session, mute_young, rig

COMMITS = [f"{n}" * 40 for n in range(9)]


@pytest.fixture
def session(tmp_path, monkeypatch):
    """A plan of ten recordings, and a rig that only pretends. `bad` are folders of which every try is invalid, and
    `breaks` has for a folder what its next tries raise, before or after they wrote a run.json."""
    made, bad, breaks = [], set(), {}
    (tmp_path / "programs").mkdir()
    (tmp_path / "programs" / mute_rig.ENCODER).write_bytes(b"encoder")

    def fake(out, kind, route, number, built, trial, warm=None, made_by=None):
        out.mkdir(parents=True)
        mute_rig.write_given(out, route, *mute_rig.make(kind, number))
        (out / "rec.wav").write_bytes(b"what was heard")
        folder = f"{out.parent.parent.name}/{out.parent.name}"
        made.append((folder, built[0]["commit"], trial, warm))
        noted = json.loads((session.root / mute_session.SEALED).read_text())
        assert noted["tries"][-1] == {"folder": folder, "try": out.name, "valid": False}
        with pytest.raises(rig.RigError, match="is sealed"):
            mute_session.refuse_sealed(out)
        errors = breaks.get(folder, [])
        if errors and errors[0][0] == "before":
            raise errors.pop(0)[1]
        why = ["host CPU 71% on average, limit 50%"] if folder in bad else []
        run = {"kind": kind, "route": route, "number": number, "trial": trial, "tool": made_by, "invalid": why}
        (out / "run.json").write_text(json.dumps(run | {"brmble": built[0]}))
        if errors:
            raise errors.pop(0)[1]
        return run

    sound = np.zeros(4800), [(0.05, "mute"), (0.1, "end")]
    monkeypatch.setattr(mute_rig, "make", lambda kind, number: sound)
    monkeypatch.setattr(mute_young, "make", lambda name: sound)
    monkeypatch.setattr(mute_rig, "record", fake)
    monkeypatch.setattr(mute_rig, "build", lambda c: ({"commit": c, "sha256": c[:3]}, tmp_path / "programs"))
    monkeypatch.setattr(mute_session, "_image", lambda: {"name": "image", "id": "1"})
    monkeypatch.setattr(mute_report, "plan", lambda: [("mute", "udp", 0), ("key", "tunnel", 1)])
    monkeypatch.setattr(rig, "wait_for_quiet", lambda: 0)
    monkeypatch.setattr(mute_session, "_wait_for_containers", lambda: None)
    for name in ("PLAN", "FILES", "FROZEN"):
        monkeypatch.setattr(mute_session, name, tmp_path / f"{name}.json")
    mute_session.write_plan(COMMITS[0], COMMITS[1:])
    session = type("Session", (), {"made": made, "bad": bad, "breaks": breaks, "root": tmp_path / "out"})
    yield session
    for path in session.root.rglob("*"):
        path.chmod(stat.S_IREAD | stat.S_IWRITE | stat.S_IEXEC)


def freeze():
    mute_session.FROZEN.write_text(json.dumps(mute_session.tools()))


def test_the_plan_is_followed_and_nothing_is_said_about_the_sound(session, capsys):
    session.bad.add("fault-3/mute-udp-2")
    mute_session.record(session.root)
    wanted = [(one["folder"], one["program"]) for one in mute_session.plan()["recordings"]]
    assert wanted[:4] == [("good/mute-udp-0", "good"), ("good/key-tunnel-1", "good")] + [
        (f"good/young-{route}-{mute_young.FINAL}", "good") for route in mute_rig.ROUTES
    ]
    assert len(wanted) == 4 + 10
    folders = [folder for folder, *_ in session.made]
    assert list(dict.fromkeys(folders)) == [folder for folder, _ in wanted]
    # Three tries, and then it is missing. All of them stay.
    assert {folder for folder in folders if folders.count(folder) != 1} == session.bad
    assert folders.count("fault-3/mute-udp-2") == 3
    assert [trial for *_, trial, _ in session.made[:4]] == [None] * 4
    assert all(trial.startswith("fault") for *_, trial, _ in session.made[4:])
    lines = capsys.readouterr().err.splitlines()
    assert {line.split(": ")[1].split(",")[0] for line in lines} == {"ok", "invalid"} and "71" not in "".join(lines)
    listed = json.loads(mute_session.FILES.read_text())
    assert len(listed["tries"]) == len(folders) and all("rec.wav" in one["files"] for one in listed["tries"])


def test_a_session_goes_on_where_it_stopped(session):
    mute_session.record(session.root)
    before = len(session.made)
    mute_session.record(session.root)
    assert len(session.made) == before


def noted(session, folder):
    return [t for t in json.loads((session.root / mute_session.SEALED).read_text())["tries"] if t["folder"] == folder]


@pytest.mark.parametrize("when", ["before", "after"])
def test_a_try_that_breaks_off_counts_and_stays(session, capsys, when):
    folder = "good/key-tunnel-1"
    session.breaks[folder] = [(when, rig.RigError("it hung after 12.3 s"))]
    mute_session.record(session.root)
    first, second = noted(session, folder)
    assert (first["valid"], first["why"]) == (False, "broke off") and second["valid"] and "why" not in second
    assert {"rec.wav", "in.wav", mute_session.BROKE_OFF} <= set(first["files"]) and "run.json" not in first["files"]
    assert ("run-broke-off.json" in first["files"]) == (when == "after")
    left = session.root / folder / "try1"
    assert "12.3" in (left / mute_session.BROKE_OFF).read_text() and "12.3" not in capsys.readouterr().err
    freeze()
    mute_session.open_sealed(session.root)


def test_a_session_that_was_stopped_in_a_try_counts_it(session):
    folder = "good/key-tunnel-1"
    session.breaks[folder] = [("before", KeyboardInterrupt()), ("after", KeyboardInterrupt())]
    for _ in range(2):
        with pytest.raises(KeyboardInterrupt):
            mute_session.record(session.root)
        assert not mute_session.FILES.exists()
    mute_session.record(session.root)
    tries = noted(session, folder)
    assert [(t["try"], t["valid"], t.get("why")) for t in tries] == [
        ("try1", False, "broke off"),
        ("try2", False, "broke off"),
        ("try3", True, None),
    ]
    assert all("rec.wav" in t["files"] for t in tries)
    assert (
        json.loads(mute_session.FILES.read_text())["tries"]
        == json.loads((session.root / mute_session.SEALED).read_text())["tries"]
    )


def test_three_tries_that_break_off_are_all_that_there_are(session):
    folder = "good/key-tunnel-1"
    session.breaks[folder] = [("before", KeyboardInterrupt()) for _ in range(3)]
    for _ in range(3):
        with pytest.raises(KeyboardInterrupt):
            mute_session.record(session.root)
    mute_session.record(session.root)
    assert len(noted(session, folder)) == 3 and [made[0] for made in session.made].count(folder) == 3


def test_a_machine_that_breaks_does_not_use_up_all_tries(session):
    session.breaks["good/mute-udp-0"] = [("before", OSError("no docker")) for _ in range(2)]
    with pytest.raises(rig.RigError, match="two tries in a row"):
        mute_session.record(session.root)
    assert len(session.made) == 2 and not mute_session.FILES.exists()
    mute_session.record(session.root)
    assert [t["valid"] for t in noted(session, "good/mute-udp-0")] == [False, False, True]


def test_a_folder_that_nobody_wrote_down_is_not_thrown_away(session):
    left = session.root / "good/mute-udp-0/try1"
    left.mkdir(parents=True)
    (left / "rec.wav").write_bytes(b"from somewhere")
    with pytest.raises(rig.RigError, match="nobody wrote down"):
        mute_session.record(session.root)
    assert (left / "rec.wav").read_bytes() == b"from somewhere" and not session.made


def test_the_container_of_a_session_that_was_stopped_ends_first(monkeypatch):
    names, slept = ["brmble-app-mute-1-a", "brmble-app-mute-1-a", ""], []
    monkeypatch.setattr(rig, "docker", lambda *_: type("Out", (), {"stdout": names.pop(0)}))
    monkeypatch.setattr(mute_session.time, "sleep", slept.append)
    mute_session._wait_for_containers()
    assert slept == [10, 10] and not names


def test_what_is_sealed_cannot_be_looked_at(session, monkeypatch):
    mute_session.record(session.root)
    monkeypatch.setattr(mute_account.opus, "own_encoder", lambda: True)
    for folder in (session.root, session.root / "good", session.root.parent):
        for look in (mute_report.report, mute_account.of_all):
            with pytest.raises(rig.RigError, match="is sealed"):
                look(folder)
    with pytest.raises(rig.RigError, match="have to be those of"):
        mute_session.open_sealed(session.root)
    freeze()
    mute_session.open_sealed(session.root)
    mute_session.refuse_sealed(session.root / "good")
    with pytest.raises(rig.RigError, match="was opened"):
        mute_session.record(session.root)
    with pytest.raises(rig.RigError, match="opens only once"):
        mute_session.open_sealed(session.root)
    # And not with the next version of the judge either.
    monkeypatch.setattr(mute_rig, "tool", lambda: "another")
    with pytest.raises(rig.RigError, match="is sealed"):
        mute_session.refuse_sealed(session.root)


def test_a_file_that_changes_after_the_opening_is_noticed(session):
    mute_session.record(session.root)
    freeze()
    mute_session.open_sealed(session.root)
    path = session.root / "good/mute-udp-0/try1/rec.wav"
    path.chmod(stat.S_IREAD | stat.S_IWRITE)
    path.write_bytes(b"something else")
    for folder in (session.root, session.root / "good", path.parent):
        with pytest.raises(rig.RigError, match="is not as it was recorded"):
            mute_session.refuse_sealed(folder)
    # Another program has nothing to do with it. A report next to the recordings is no change either.
    (session.root / "fault-1" / "report.json").write_text("{}")
    mute_session.refuse_sealed(session.root / "fault-1")


def test_another_list_of_files_after_the_opening_is_noticed(session):
    """Also if it fits the files that are there now."""
    mute_session.record(session.root)
    freeze()
    mute_session.open_sealed(session.root)
    path = session.root / "good/mute-udp-0/try1/rec.wav"
    path.chmod(stat.S_IREAD | stat.S_IWRITE)
    path.write_bytes(b"something else")
    note = session.root / mute_session.SEALED
    sealed = json.loads(note.read_text())
    sealed["tries"][0]["files"] = mute_session._hashes(path.parent)
    note.write_text(json.dumps(sealed))
    with pytest.raises(rig.RigError, match="not the list of files with which it was opened"):
        mute_session.refuse_sealed(session.root / "good")


def test_only_one_of_two_openings_at_the_same_time_succeeds(session, monkeypatch):
    mute_session.record(session.root)
    freeze()
    hashes, other = mute_session._hashes, []

    def while_another_one_opens(out):
        if not other:
            other.append("busy")
            mute_session.open_sealed(session.root)
            other.append("opened")
        return hashes(out)

    monkeypatch.setattr(mute_session, "_hashes", while_another_one_opens)
    with pytest.raises(rig.RigError, match="opens only once"):
        mute_session.open_sealed(session.root)
    assert other == ["busy", "opened"]
    assert [path.name for path in session.root.glob("opened*")] == [mute_session.OPENED]


def test_an_opening_that_breaks_off_opens_nothing(session, monkeypatch):
    mute_session.record(session.root)
    freeze()
    with monkeypatch.context() as patch:

        def breaks(path, what):
            path.write_text('{"plan": ')
            raise KeyboardInterrupt

        patch.setattr(mute_session, "_write", breaks)
        with pytest.raises(KeyboardInterrupt):
            mute_session.open_sealed(session.root)
    assert not list(session.root.glob("opened*"))
    mute_session.open_sealed(session.root)
    mute_session.refuse_sealed(session.root)


def test_a_recording_of_the_plan_outside_of_its_folder_is_refused(session, tmp_path):
    mute_session.record(session.root)
    copy = tmp_path / "elsewhere" / "mute-udp-0" / "try1"
    shutil.copytree(session.root / "good/mute-udp-0/try1", copy)
    freeze()
    mute_session.open_sealed(session.root)
    for folder in (copy, tmp_path / "elsewhere"):
        with pytest.raises(rig.RigError, match="not in its folder"):
            mute_session.refuse_sealed(folder)
    # Nor one that somebody put into the session.
    shutil.copytree(copy, session.root / "good/mute-udp-0/try7")
    with pytest.raises(rig.RigError, match="not in its folder"):
        mute_session.refuse_sealed(session.root / "good")
    run = json.loads((copy / "run.json").read_text()) | {"tool": "another plan"}
    (copy / "run.json").chmod(stat.S_IREAD | stat.S_IWRITE)
    (copy / "run.json").write_text(json.dumps(run))
    mute_session.refuse_sealed(copy)


@pytest.mark.parametrize("name", ["mute_report", "mute_check", "mute_session", "mute_verdict", "rig", "cli", "report"])
def test_all_code_that_has_a_part_in_the_verdict_is_frozen(monkeypatch, name):
    before, read = mute_session.tools(), Path.read_text

    def changed(path, *args, **how):
        return read(path, *args, **how) + ("# another line\n" if path.name == f"{name}.py" else "")

    monkeypatch.setattr(Path, "read_text", changed)
    after = mute_session.tools()
    assert [what for what in before if before[what] != after[what]] == ["harness"]


def test_the_code_has_the_same_hash_on_every_system(monkeypatch):
    """In a rehearsal the container refused what was opened outside: Windows puts Dockerfile after check.Dockerfile."""
    seen = []
    monkeypatch.setattr(mute_session, "_hash", lambda data: seen.append(data.decode()) or "hash")
    mute_session.instrument()
    names = seen[0].split("\0")[::2]
    assert names == sorted(names) and "mute/Dockerfile" in names and "mute/check.Dockerfile" in names


def test_a_file_that_changed_is_noticed(session):
    mute_session.record(session.root)
    freeze()
    path = session.root / "good/mute-udp-0/try1/rec.wav"
    path.chmod(stat.S_IREAD | stat.S_IWRITE)
    path.write_bytes(b"something else")
    with pytest.raises(rig.RigError, match="is not as it was recorded"):
        mute_session.open_sealed(session.root)


@pytest.mark.parametrize("what", ["sound", "image", "program"])
def test_nothing_is_recorded_if_something_differs_from_the_plan(session, monkeypatch, what):
    if what == "sound":
        monkeypatch.setattr(mute_rig, "make", lambda kind, number: (np.ones(4800) / 2, [(0.05, "mute")]))
    elif what == "image":
        monkeypatch.setattr(mute_session, "_image", lambda: {"name": "image", "id": "2"})
    else:
        built = {"commit": COMMITS[0], "sha256": "other"}, mute_rig.build(COMMITS[0])[1]
        monkeypatch.setattr(mute_rig, "build", lambda c: built)
    with pytest.raises(rig.RigError, match=r"plan"):
        mute_session.record(session.root)
    assert not session.made


PLANS = [path for path in sorted(mute_rig.FOLDER.glob("session*.json")) if path.stem[7:].isdigit()]


@pytest.mark.parametrize("path", PLANS, ids=lambda path: path.stem)
def test_the_plan_in_the_repository(path):
    """What the README promises: 52 recordings of the program and ten of broken ones."""
    fixed = json.loads(path.read_text(encoding="utf-8"))
    programs = [one["program"] for one in fixed["recordings"]]
    assert programs.count("good") == 52 and len(programs) == 62
    assert {name: programs.count(name) for name in set(programs) - {"good"}} == {
        f"fault {n}": len(runs) for n, runs in mute_session.FAULTS.items()
    }
    assert len({one["folder"] for one in fixed["recordings"]}) == 62
    assert len({program["sha256"] for program in fixed["programs"].values()}) == 9
    assert len({program["encoder"] for program in fixed["programs"].values()}) == 1


def test_a_session_without_a_plan_says_so(tmp_path, monkeypatch):
    """Everything else of the harness still works then, and no recording is taken for one of that session."""
    monkeypatch.setattr(mute_session, "PLAN", tmp_path / "none.json")
    (tmp_path / "run.json").write_text("{}")
    mute_session.refuse_sealed(tmp_path)
    assert mute_session.plan_hash() is None
    with pytest.raises(rig.RigError, match="has no plan yet"):
        mute_session.check_plan()


def test_the_plan_of_the_second_session_is_not_this_one():
    """It was judged once, by tools of before, and its list of files does not open anything any more."""
    assert mute_session.NUMBER == 3 and "session3" in mute_session.PLAN.name
    assert "session3" in mute_session.FILES.name and "session3" in mute_session.FROZEN.name
