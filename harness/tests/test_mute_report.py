"""What a session of mutes says as a whole. The recordings are made up, and so is what the judge says about them."""

import json

import pytest

from brmble_harness import cli, mute_report, mute_rig, mute_session, mute_young, rig
from brmble_harness.mute import Event

GOOD = {
    "mute": {"mute_after": 0.0},
    "unmute": {"unmute_before": 0.0},
    "key down": {"key_down_before": 20.0},
    "key up": {"key_up_after": 200.0},
}


def session(root, runs=None, **changed):
    for kind, route, number in runs or mute_report.plan() + mute_report.young_plan():
        folder = root / f"{kind}-{route}-{number}" / "try1"
        folder.mkdir(parents=True)
        run = {"kind": kind, "route": route, "trial": None, "tool": mute_rig.tool(), "invalid": []}
        run |= {"brmble": {"commit": "a" * 40, "sha256": "b" * 64}, "young": mute_young.tool()} | changed
        (folder / "run.json").write_text(json.dumps(run))


def opened(root):
    """As a session by the plan is after `mute-session --open`. Nothing else may look at recordings by the plan."""
    tries = [
        {
            "folder": path.parent.parent.name,
            "try": path.parent.name,
            "valid": True,
            "files": mute_session._hashes(path.parent),
        }
        for path in root.glob("*/try*/run.json")
    ]
    sealed = {"plan": mute_session.plan_hash(), "tries": tries}
    (root / mute_session.SEALED).write_text(json.dumps(sealed))
    (root / mute_session.OPENED).write_text(json.dumps(mute_session.as_opened(root)))


@pytest.fixture
def report(tmp_path, monkeypatch):
    """report(change, **run): the report about a whole session. `change` gets the events of every recording."""

    def make(change=lambda folder, events: events, runs=None, **run):
        session(tmp_path, runs, **run)
        if run.get("tool") and run["tool"] == mute_session.plan_hash():
            opened(tmp_path)
        monkeypatch.setattr(mute_rig, "read", lambda folder: folder)

        def judge(folder):
            kind = folder.parent.name.split("-")[0]
            names = mute_report.NAMES[kind] * (mute_rig.EVENTS | {"young": 10})[kind]
            events = [Event(name, 1.0, dict(GOOD[name]), age=0.3 if kind == "young" else None) for name in names]
            return change(folder.parent.name, events)

        monkeypatch.setattr(mute_report, "judge", judge)
        return mute_report.report(tmp_path)

    return make


@pytest.fixture
def plan(monkeypatch):
    """A real one: that of a new session is not always there yet."""
    monkeypatch.setattr(mute_session, "PLAN", mute_rig.FOLDER / "session2.json")


def test_a_whole_session_without_a_fault_is_green(report):
    r = report()
    assert r["status"] == "green" and not r["no_verdict_because"]
    assert r["combinations"]["mute udp"]["judged"] == {"mute": 80, "unmute": 80}
    assert r["combinations"]["changes tunnel"]["judged"] == {"mute": 10, "unmute": 10}
    assert r["combinations"]["young udp"]["judged"] == {"mute": 10}
    assert r["young"] == {"events": 20, "judged": 20, "red": 0, "worst": {"mute_after": 0.0}}
    assert "# Mute and the talk key: green" in mute_report.markdown(r)


def test_one_event_over_a_limit_is_red_and_the_report_says_where(report):
    def leak(folder, events):
        if folder == "mute-tunnel-3":
            events[2].values["mute_after"] = 11.0
        return events

    r = report(leak)
    assert r["status"] == "red"
    assert "mute-tunnel-3/try1, mute at 1.00 s: mute_after 11.0" in mute_report.markdown(r)


def test_the_report_counts_what_was_not_judged_with_its_cause(report):
    def unclear(folder, events):
        if folder.startswith("changes-udp") and folder[-1] in "01":
            events[1] = Event("unmute", 1.0, not_judged="nobody speaks around it")
        return events

    r = report(unclear)
    # 8 of 10, and all ten mutes do not help.
    assert r["status"] == "no verdict"
    assert "| unmute | 8 | 10 | nobody speaks around it | 2 |" in mute_report.markdown(r)


def test_mutes_right_after_somebody_began_to_speak_have_a_line_of_their_own(report):
    def early(folder, events):
        if folder in ("mute-udp-0", "mute-udp-1", "mute-udp-2"):
            events[0].age = 0.3
            events[0].values["mute_after"] = 4.0
        if folder == "mute-udp-2":
            events[0] = Event("mute", 1.0, not_judged="no packet comes before it", age=0.44)
        return events

    text = mute_report.markdown(report(early))
    assert "In 3 of these" in text and "Judged: 2, over a limit: 0." in text and ": 4.0." in text
    assert "In all kinds and routes: 23 of these" in text and "Judged: 22, over a limit: 0." in text


def test_two_of_ten_that_nobody_can_judge_right_after_somebody_began_to_speak_is_no_verdict(report):
    def unclear(folder, events):
        if folder == f"young-udp-{mute_young.FINAL}":
            events[:2] = [Event("mute", 1.0, not_judged="no packet comes before it", age=0.3) for _ in range(2)]
        return events

    r = report(unclear)
    assert r["status"] == "no verdict" and r["combinations"]["young udp"]["verdict"] == "none"


def test_another_plan_for_those_mutes_is_no_verdict(report):
    assert "made with another plan" in " ".join(report(young="another")["no_verdict_because"])


def test_the_plan_for_those_mutes():
    plans = mute_young.plans()
    # In the first session every sentence was new. For the second one there were too few of them.
    first = [name for title, plan in plans.items() if title != mute_young.FINAL for name in plan["sentences"]]
    second = plans[mute_young.FINAL]["sentences"]
    assert len(first) == len(set(first)) and len(second) == len(set(second))
    for plan in plans.values():
        times = [at for at, _ in plan["commands"]]
        assert [what for _, what in plan["commands"]] == ["mute", "unmute"] * 10
        assert min(b - a for a, b in zip(times[::2], times[1::2], strict=True)) >= 1.999
        assert len(plan["expected_age_ms"]) == 10
        assert min(plan["expected_age_ms"]) >= 220 and max(plan["expected_age_ms"]) <= 400


@pytest.mark.parametrize(
    ("run", "why"),
    [
        ({"trial": "a fault on purpose"}, "count for nothing"),
        ({"tool": "of last week"}, "another version of the judge"),
        ({"invalid": ["machine stalled"]}, "the machine spoilt 52 of 52"),
    ],
)
def test_no_verdict(report, run, why):
    r = report(**run)
    assert r["status"] == "no verdict"
    assert any(why in reason for reason in r["no_verdict_because"])


def test_recordings_by_the_plan_of_the_session_can_be_green_whatever_the_judge_is_now(plan, report):
    """They were made before the judge was final, so they have the hash of their plan in place of that of the judge."""
    r = report(tool=mute_session.plan_hash(), young="another")
    assert r["status"] == "green" and not r["no_verdict_because"]
    assert r["tool"] == [mute_session.plan_hash()] and r["judge"] == mute_rig.tool() != mute_session.plan_hash()


def test_without_a_plan_nothing_was_made_by_it(report, monkeypatch, tmp_path):
    monkeypatch.setattr(mute_session, "PLAN", tmp_path / "none.json")
    r = report(tool=None)
    assert r["status"] == "no verdict" and "another version of the judge" in " ".join(r["no_verdict_because"])


@pytest.mark.parametrize("key", ["tool", "young"])
@pytest.mark.parametrize("is_there", [True, False])
def test_the_command_gives_a_report_about_recordings_without_a_version(report, monkeypatch, tmp_path, key, is_there):
    monkeypatch.setattr(mute_session, "PLAN", tmp_path / "none.json")
    report(**{key: None})
    for path in [] if is_there else tmp_path.glob("**/run.json"):
        run = json.loads(path.read_text())
        del run[key]
        path.write_text(json.dumps(run))
    out = tmp_path / "out"
    assert cli.main(["mute", "--recordings", str(tmp_path), "--out", str(out)]) == cli.NOTHING_PROVEN
    text = (out / "report.md").read_text(encoding="utf-8")
    assert ("Recorded by: no version." in text) == (key == "tool")
    assert json.loads((out / "report.json").read_text(encoding="utf-8"))["status"] == "no verdict"


def test_recordings_by_another_plan_are_no_verdict(plan, report, monkeypatch, tmp_path):
    before = mute_session.plan_hash()
    other = tmp_path / "plan.json"
    other.write_text(mute_session.PLAN.read_text(encoding="utf-8") + "\n", encoding="utf-8")
    monkeypatch.setattr(mute_session, "PLAN", other)
    r = report(tool=before)
    assert r["status"] == "no verdict" and "another version of the judge" in " ".join(r["no_verdict_because"])


def test_one_recording_that_is_not_by_the_plan_is_no_verdict(plan, report, tmp_path):
    assert report(tool=mute_session.plan_hash())["status"] == "green"
    path = next(tmp_path.glob("**/run.json"))
    path.write_text(json.dumps(json.loads(path.read_text()) | {"tool": mute_rig.tool()}))
    opened(tmp_path)
    r = mute_report.report(tmp_path)
    assert r["status"] == "no verdict" and "another version of the judge" in " ".join(r["no_verdict_because"])


def test_a_part_of_the_plan():
    runs = mute_report.plan(("mute",), ("udp",), 2)
    assert runs == [("mute", "udp", 0), ("mute", "udp", 1)]
    assert len(mute_report.plan()) == 50


def test_a_part_of_the_plan_is_no_verdict(report):
    r = report(runs=mute_report.plan(("mute",), ("udp",), 2))
    assert r["status"] == "no verdict"
    assert "50 of the 52 planned recordings are not there" in " ".join(r["no_verdict_because"])


def test_one_recording_less_is_no_verdict(report):
    """72 of the 80 mutes would be enough for the rule of 90%."""
    runs = [run for run in mute_report.plan() + mute_report.young_plan() if run != ("mute", "udp", 4)]
    r = report(runs=runs)
    assert r["combinations"]["mute udp"]["verdict"] == "green"
    assert r["status"] == "no verdict"
    assert r["no_verdict_because"] == ["1 of the 52 planned recordings are not there: mute-udp-4"]


def test_one_recording_too_many_is_no_verdict(report):
    r = report(runs=mute_report.plan() + mute_report.young_plan() + [("mute", "udp", 10)])
    assert r["status"] == "no verdict"
    assert "1 recordings are not in the plan, or there twice: mute-udp-10" in " ".join(r["no_verdict_because"])


@pytest.mark.parametrize(("over", "status"), [(0.0, "no verdict"), (11.0, "red")])
def test_a_mute_that_is_not_young_does_not_count_as_one(report, over, status):
    def late(folder, events):
        if folder == f"young-udp-{mute_young.FINAL}":
            for event in events[:2]:
                event.age, event.values = 0.45, {"mute_after": over}
        return events

    r = report(late)
    assert r["status"] == status
    if not over:
        part = r["combinations"]["young udp"]
        assert part["judged"] == {"mute": 8} and part["events"] == {"mute": 10}
        assert part["not_judged"]["mute"] == {"somebody spoke for longer already": 2}


def test_a_session_goes_on_only_with_the_same_program_and_judge(tmp_path):
    session(tmp_path, tool="of last week")
    with pytest.raises(rig.RigError, match="another tool"):
        built = {"commit": "a" * 40, "sha256": "b" * 64}, None
        mute_report.record_plan(tmp_path, mute_report.plan(), built)
