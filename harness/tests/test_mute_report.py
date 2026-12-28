"""What a session of mutes says as a whole. The recordings are made up, and so is what the judge says about them."""

import json

import pytest

from brmble_harness import mute_report, mute_rig, rig
from brmble_harness.mute import Event

GOOD = {
    "mute": {"mute_after": 0.0},
    "unmute": {"unmute_before": 0.0},
    "key down": {"key_down_before": 20.0},
    "key up": {"key_up_after": 200.0},
}


def session(root, **changed):
    for kind, route, number in mute_report.plan():
        folder = root / f"{kind}-{route}-{number}" / "try1"
        folder.mkdir(parents=True)
        run = {"kind": kind, "route": route, "trial": None, "tool": mute_rig.tool(), "invalid": []}
        run |= {"brmble": {"commit": "a" * 40, "sha256": "b" * 64}} | changed
        (folder / "run.json").write_text(json.dumps(run))


@pytest.fixture
def report(tmp_path, monkeypatch):
    """report(change, **run): the report about a whole session. `change` gets the events of every recording."""

    def make(change=lambda folder, events: events, **run):
        session(tmp_path, **run)
        monkeypatch.setattr(mute_rig, "read", lambda folder: folder)

        def judge(folder):
            kind = folder.parent.name.split("-")[0]
            names = mute_report.NAMES[kind] * mute_rig.EVENTS[kind]
            return change(folder.parent.name, [Event(name, 1.0, dict(GOOD[name])) for name in names])

        monkeypatch.setattr(mute_report, "judge", judge)
        return mute_report.report(tmp_path)

    return make


def test_a_whole_session_without_a_fault_is_green(report):
    r = report()
    assert r["status"] == "green" and not r["no_verdict_because"]
    assert r["combinations"]["mute udp"]["judged"] == {"mute": 80, "unmute": 80}
    assert r["combinations"]["changes tunnel"]["judged"] == {"mute": 10, "unmute": 10}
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
    assert text.count("somebody had begun to speak less than 450 ms before") == 1
    assert "In 3 of these" in text and "Judged: 2, over a limit: 0." in text and ": 4.0." in text


@pytest.mark.parametrize(
    ("run", "why"),
    [
        ({"trial": "a fault on purpose"}, "count for nothing"),
        ({"tool": "of last week"}, "another version of the judge"),
        ({"invalid": ["machine stalled"]}, "the machine spoilt 50 of 50"),
    ],
)
def test_no_verdict(report, run, why):
    r = report(**run)
    assert r["status"] == "no verdict"
    assert any(why in reason for reason in r["no_verdict_because"])


def test_a_part_of_the_plan_is_no_verdict():
    runs = mute_report.plan(("mute",), ("udp",), 2)
    assert runs == [("mute", "udp", 0), ("mute", "udp", 1)]
    assert len(mute_report.plan()) == 50


def test_a_session_goes_on_only_with_the_same_program_and_judge(tmp_path):
    session(tmp_path, tool="of last week")
    with pytest.raises(rig.RigError, match="another tool"):
        built = {"commit": "a" * 40, "sha256": "b" * 64}, None
        mute_report.record_plan(tmp_path, mute_report.plan(), built)
