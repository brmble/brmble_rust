"""A session that is recorded before the judge is final: by the plan and nothing else, and closed until then."""

import json
import stat

import numpy as np
import pytest

from brmble_harness import mute_account, mute_report, mute_rig, mute_session, mute_young, rig

COMMITS = [f"{n}" * 40 for n in range(9)]


@pytest.fixture
def session(tmp_path, monkeypatch):
    """A plan of ten recordings, and a rig that only pretends. `rig.bad` are folders of which every try is invalid."""
    made, bad = [], set()
    (tmp_path / "programs").mkdir()
    (tmp_path / "programs" / mute_rig.ENCODER).write_bytes(b"encoder")

    def fake(out, kind, route, number, built, trial, warm=None, made_by=None):
        out.mkdir(parents=True)
        mute_rig.write_given(out, route, *mute_rig.make(kind, number))
        (out / "rec.wav").write_bytes(b"what was heard")
        folder = f"{out.parent.parent.name}/{out.parent.name}"
        made.append((folder, built[0]["commit"], trial, warm))
        why = ["host CPU 71% on average, limit 50%"] if folder in bad else []
        run = {"kind": kind, "route": route, "number": number, "trial": trial, "tool": made_by, "invalid": why}
        (out / "run.json").write_text(json.dumps(run | {"brmble": built[0]}))
        return run

    sound = np.zeros(4800), [(0.05, "mute"), (0.1, "end")]
    monkeypatch.setattr(mute_rig, "make", lambda kind, number: sound)
    monkeypatch.setattr(mute_young, "make", lambda name: sound)
    monkeypatch.setattr(mute_rig, "record", fake)
    monkeypatch.setattr(mute_rig, "build", lambda c: ({"commit": c, "sha256": c[:3]}, tmp_path / "programs"))
    monkeypatch.setattr(mute_session, "_image", lambda: {"name": "image", "id": "1"})
    monkeypatch.setattr(mute_report, "plan", lambda: [("mute", "udp", 0), ("key", "tunnel", 1)])
    monkeypatch.setattr(rig, "wait_for_quiet", lambda: 0)
    for name in ("PLAN", "FILES", "FROZEN"):
        monkeypatch.setattr(mute_session, name, tmp_path / f"{name}.json")
    mute_session.write_plan(COMMITS[0], COMMITS[1:])
    session = type("Session", (), {"made": made, "bad": bad, "root": tmp_path / "out"})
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
    # And not with the next version of the judge either.
    monkeypatch.setattr(mute_rig, "tool", lambda: "another")
    with pytest.raises(rig.RigError, match="is sealed"):
        mute_session.refuse_sealed(session.root)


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


def test_the_plan_in_the_repository():
    """What the README promises: 52 recordings of the program and ten of broken ones."""
    fixed = json.loads((mute_rig.FOLDER / "session2.json").read_text(encoding="utf-8"))
    programs = [one["program"] for one in fixed["recordings"]]
    assert programs.count("good") == 52 and len(programs) == 62
    assert {name: programs.count(name) for name in set(programs) - {"good"}} == {
        f"fault {n}": len(runs) for n, runs in mute_session.FAULTS.items()
    }
    assert len({one["folder"] for one in fixed["recordings"]}) == 62
    assert len({program["sha256"] for program in fixed["programs"].values()}) == 9
    assert len({program["encoder"] for program in fixed["programs"].values()}) == 1
