"""The verdict over the whole second session: only the three rules of the README. Nothing that is missing is good."""

import json

import pytest

from brmble_harness import mute_check, mute_rig, mute_session, mute_verdict, rig


@pytest.fixture
def session(tmp_path, monkeypatch):
    """A session of the real plan that was opened, with reports as good as they can be. `change` gets the name of a
    program and its two reports before they are written. `looked` has the programs that were looked at."""
    root, tools = tmp_path / "session", {"plan": "p", "judge": "j", "account": "a", "harness": "h"}
    recordings = json.loads((mute_rig.FOLDER / "session2.json").read_text(encoding="utf-8"))["recordings"]
    tries = [{"folder": one["folder"], "try": "try1", "valid": True, "files": {}} for one in recordings]
    root.mkdir()
    looked, changes, sealed = [], [], {"plan": "p", "tries": tries}

    def check(folder, jobs):
        name = folder.name
        looked.append(name)
        good = name == "good"
        of = [one for one in recordings if one["folder"].split("/")[0] == name]
        event = None if good else mute_verdict.EVENTS[int(name.split("-")[1])]
        leaves = [one["folder"].split("/")[1] + "/try1" for one in of]
        over = [] if good else [{"recording": leaf, "event": event} for leaf in leaves]
        judge = {"judge": "j", "status": "green" if good else "no verdict", "over": over}
        accounts = [{"recording": leaf, "outside": [], "from_closed": [] if good else [{}]} for leaf in leaves]
        account = {"tool": "a", "status": "good" if good else "found", "accounts": accounts}
        for change in changes:
            change(name, judge, account)
        for path, report in (("report.json", judge), ("account/report.json", account)):
            (folder / path).parent.mkdir(parents=True, exist_ok=True)
            if report:
                (folder / path).write_text(json.dumps(report))
        return 2

    def run():
        (root / mute_session.SEALED).write_text(json.dumps(sealed))
        return mute_verdict.run(root)

    files = tmp_path / "files.json"
    files.write_text("{}")
    monkeypatch.setattr(mute_session, "FILES", files)
    monkeypatch.setattr(mute_session, "tools", lambda: tools)
    monkeypatch.setattr(mute_session, "refuse_sealed", lambda folder: None)
    monkeypatch.setattr(mute_check, "run", check)
    return type("Session", (), {"run": run, "changes": changes, "looked": looked, "sealed": sealed, "root": root})


def test_green_if_all_three_rules_are_true(session):
    r = session.run()
    assert r["status"] == "green" and all(r["rules"].values()) and len(r["faults"]) == 10
    assert session.looked == ["good", *(f"fault-{n}" for n in range(1, 9))]
    assert len(r["reports"]) == 9 and all(len(value) == 64 for of in r["reports"].values() for value in of.values())
    text = mute_verdict.markdown(r)
    assert text.startswith("# The second session: green") and "| 4 | key-udp-0 | key up | 1 | 1 | yes |" in text


def judge_red(name, judge, account):
    if name == "good":
        judge["status"] = "red"


def account_found(name, judge, account):
    if name == "good":
        account["status"] = "found"


def judge_without_verdict(name, judge, account):
    if name == "good":
        judge["status"] = "no verdict"


def account_unknown(name, judge, account):
    if name == "good":
        account["status"] = "unknown"


def one_of_two_not_found(name, judge, account):
    """By the account. Only one of the recordings of fault 3."""
    if name == "fault-3":
        account["accounts"][1]["from_closed"] = []


def not_red_about_it(name, judge, account):
    """The judge is red about something else than the fault."""
    if name == "fault-6":
        judge["over"][0]["event"] = "mute"


def another_try(name, judge, account):
    """What it says is about a try that does not count."""
    if name == "fault-1":
        judge["over"][0]["recording"] = "mute-udp-0/try2"


@pytest.mark.parametrize(
    ("change", "status"),
    [
        (judge_red, "red"),
        (account_found, "red"),
        (judge_without_verdict, "no verdict"),
        (account_unknown, "no verdict"),
        (one_of_two_not_found, "no verdict"),
        (not_red_about_it, "no verdict"),
        (another_try, "no verdict"),
    ],
)
def test_anything_else_is_not_green(session, change, status):
    session.changes.append(change)
    r = session.run()
    assert r["status"] == status and "**no**" in mute_verdict.markdown(r)


def test_red_stays_red_if_other_things_are_missing(session):
    session.changes += [judge_red, account_unknown, one_of_two_not_found]
    assert session.run()["status"] == "red"


@pytest.mark.parametrize("folder", ["good/mute-udp-0", "fault-3/mute-udp-2", "fault-5/changes-udp-0"])
def test_a_recording_that_is_missing_is_not_good(session, folder):
    next(t for t in session.sealed["tries"] if t["folder"] == folder)["valid"] = False
    r = session.run()
    assert r["status"] == "no verdict" and r["missing"] == [folder] and r["invalid"] == [f"{folder}/try1"]
    assert f"No valid recording: {folder}." in mute_verdict.markdown(r)


def test_an_account_with_named_packets_is_good(session):
    def named(name, judge, account):
        if name == "good":
            account["status"] = "good, except for the packets that are named"

    session.changes.append(named)
    assert session.run()["status"] == "green"


def test_every_program_is_looked_at_once(session):
    first, before = session.run(), len(session.looked)
    assert session.run() == first and len(session.looked) == before
    (session.root / "fault-2/account/report.json").write_text("{}")
    with pytest.raises(rig.RigError, match="fault-2 is not as it was written"):
        session.run()


def test_it_goes_on_after_it_was_stopped(session, monkeypatch):
    check, left = mute_check.run, ["fault-4"]

    def stops(folder, jobs):
        if folder.name in left:
            left.remove(folder.name)
            raise KeyboardInterrupt
        return check(folder, jobs)

    monkeypatch.setattr(mute_check, "run", stops)
    with pytest.raises(KeyboardInterrupt):
        session.run()
    assert session.run()["status"] == "green" and session.looked.count("good") == 1


def test_a_report_that_did_not_come_or_is_of_another_version_stops_it(session):
    session.changes.append(lambda name, judge, account: name == "fault-7" and account.clear())
    with pytest.raises(rig.RigError, match="fault-7: no report of the account"):
        session.run()
    session.changes[:] = [lambda name, judge, account: name == "fault-7" and account.update(tool="older")]
    with pytest.raises(rig.RigError, match="another version"):
        session.run()


def test_only_a_session_by_a_plan_has_a_verdict(tmp_path):
    with pytest.raises(rig.RigError, match="not a session by a plan"):
        mute_verdict.run(tmp_path)
