"""The verdict over a whole session: only the three rules of the README. Nothing that is missing is good."""

import json
from pathlib import Path

import pytest

from brmble_harness import mute_check, mute_rig, mute_session, mute_verdict, report, rig

# A real one. A later session has the same recordings in it.
PLAN = mute_rig.FOLDER / "session2.json"


@pytest.fixture
def session(tmp_path, monkeypatch):
    """A session of the real plan that was opened, with reports as good as they can be. `change` gets the name of a
    program and its two reports before they are written. `looked` has the programs that were looked at."""
    root, tools = tmp_path / "session", {"plan": "p", "judge": "j", "account": "a", "harness": "h"}
    recordings = json.loads(PLAN.read_text(encoding="utf-8"))["recordings"]
    tries = [{"folder": one["folder"], "try": "try1", "valid": True, "files": {}} for one in recordings]
    root.mkdir()
    looked, changes, codes, sealed = [], [], {}, {"plan": "p", "tries": tries}

    def check(folder, jobs):
        name = folder.name
        looked.append(name)
        good = name == "good"
        of = [one for one in recordings if one["folder"].split("/")[0] == name]
        event = None if good else mute_verdict.EVENTS[int(name.split("-")[1])]
        leaves = [one["folder"].split("/")[1] + "/try1" for one in of]
        over = [] if good else [{"recording": leaf, "event": event} for leaf in leaves]
        judge = {"judge": "j", "status": "green" if good else "no verdict", "over": over, "begins_late": []}
        accounts = [{"recording": leaf, "outside": [], "from_closed": [] if good else [{}]} for leaf in leaves]
        account = {"tool": "a", "status": "good" if good else "found", "accounts": accounts, "another_start": 0}
        for change in changes:
            change(name, judge, account)
        for path, says in (("report.json", judge), ("account/report.json", account)):
            (folder / path).parent.mkdir(parents=True, exist_ok=True)
            if says:
                (folder / path).write_text(json.dumps(says))
        ends = {"judge": judge.get("status"), "account": account.get("status")}
        ends = {what: mute_check.exit_code(what, status) for what, status in ends.items()}
        return ends | codes.get(name, {})

    files = tmp_path / "files.json"

    def run():
        for path in (root / mute_session.SEALED, files):
            path.write_text(json.dumps(sealed))
        return mute_verdict.run(root)

    monkeypatch.setattr(mute_session, "PLAN", PLAN)
    monkeypatch.setattr(mute_session, "FILES", files)
    monkeypatch.setattr(mute_session, "tools", lambda: tools)
    monkeypatch.setattr(mute_session, "refuse_sealed", lambda folder: None)
    monkeypatch.setattr(mute_check, "run", check)
    known = {"run": run, "changes": changes, "codes": codes, "looked": looked, "sealed": sealed, "root": root}
    return type("Session", (), known | {"files": files})


def test_green_if_all_three_rules_are_true(session):
    r = session.run()
    assert r["status"] == "green" and all(r["rules"].values()) and len(r["faults"]) == 10
    assert session.looked == ["good", *(f"fault-{n}" for n in range(1, 9))]
    assert len(r["reports"]) == 9 and all(len(value) == 64 for of in r["reports"].values() for value in of.values())
    text = mute_verdict.markdown(r)
    assert text.startswith("# The third session: green") and "| 4 | key-udp-0 | key up | 1 | 1 | yes |" in text


def test_what_does_not_count_is_in_the_verdict(session):
    """The owner made both rules looser with an outcome known. So nobody may have to look for it in another report."""
    # The one that lost the most is not the one with the most on top.
    late = [
        {
            "recording": "mute-udp-1/try1",
            "at": 17.8,
            "lost": 150.0,
            "rule": 149.0,
            "on_top": 1.0,
            "judged": True,
            "excused": True,
        },
        {
            "recording": "mute-udp-2/try1",
            "at": 9.25,
            "lost": 141.5,
            "rule": 101.5,
            "on_top": 40.0,
            "judged": True,
            "excused": True,
        },
    ]

    def change(name, judge, account):
        if name == "good":
            judge["begins_late"], account["another_start"] = late, 2

    assert "Not counted" not in mute_verdict.markdown(session.run())
    (session.root / mute_verdict.JUDGED).unlink()
    session.changes.append(change)
    r = session.run()
    text = mute_verdict.markdown(r)
    assert r["status"] == "green" and (r["begins_late"], r["another_start"]) == (late, 2)
    assert "lost more than the limit: **2**" in text
    first = "mute-udp-2/try1 at 9.25 s: lost **141.5 ms**. As it was made it loses 101.5, so **40.00 ms** is on top"
    second = "mute-udp-1/try1 at 17.80 s: lost **150.0 ms**. As it was made it loses 149.0, so **1.00 ms** is on top"
    assert -1 < text.index(first) < text.index(second)
    assert "with every bit the same: **2**" in text
    # One that is red is not excused, and stands with the others that are.
    assert "lost more than" not in mute_verdict.markdown(r | {"begins_late": [late[0] | {"excused": False}]})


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


def test_what_is_counted_is_what_was_checked(session, monkeypatch):
    """A report that changes after the first look at its hash."""
    session.changes.append(judge_red)
    path = session.root / "good/report.json"

    def changes_it(folder):
        path.write_text(path.read_text().replace('"red"', '"green"'))

    monkeypatch.setattr(mute_session, "refuse_sealed", changes_it)
    with pytest.raises(rig.RigError, match="a report of good is not as it was written"):
        session.run()


def test_the_list_of_files_has_to_be_the_one_in_the_repository(session, monkeypatch):
    monkeypatch.setattr(mute_session, "refuse_sealed", lambda folder: session.files.write_text('{"plan": "p"}'))
    with pytest.raises(rig.RigError, match="is not the session of files.json"):
        session.run()


@pytest.mark.parametrize(
    ("name", "what", "code"),
    [
        ("good", "judge", 1),  # green, and then a Python that crashed
        ("good", "account", 2),  # good, and then a harness that is broken
        ("good", "judge", 137),  # a container that was stopped
        ("fault-2", "judge", 0),
        ("fault-2", "account", 125),
    ],
)
def test_a_command_that_ends_in_another_way_than_its_report_says_stops_it(session, name, what, code):
    session.codes[name] = {what: code}
    with pytest.raises(rig.RigError, match=f"{name}: the {what} says .* ended with {code}"):
        session.run()
    assert name not in json.loads((session.root / mute_verdict.JUDGED).read_text() if name != "good" else "{}")


def test_the_exit_codes_of_both_are_as_they_were():
    judge = {status: mute_check.exit_code("judge", status) for status in ("green", "red", "no verdict")}
    assert judge == {"green": 0, "red": 1, "no verdict": 2}
    statuses = ("good", "found", "unknown", "good, except for the packets that are named")
    assert [mute_check.exit_code("account", status) for status in statuses] == [0, 1, 2, 2]


def test_a_report_that_breaks_off_is_not_there(tmp_path, monkeypatch):
    """report.json comes last and all at once."""
    write = Path.write_text

    def breaks(path, text, **how):
        write(path, text[:5] if "json" in path.name else text, **how)
        if "json" in path.name:
            raise KeyboardInterrupt

    with monkeypatch.context() as patch:
        patch.setattr(Path, "write_text", breaks)
        with pytest.raises(KeyboardInterrupt):
            report.write(tmp_path, {"status": "green"}, "text")
    assert not (tmp_path / "report.json").exists() and (tmp_path / "report.md").read_text() == "text"
    report.write(tmp_path, {"status": "green"}, "text")
    assert json.loads((tmp_path / "report.json").read_text()) == {"status": "green"}
    assert sorted(path.name for path in tmp_path.iterdir()) == ["report.json", "report.md"]


def test_only_a_session_by_a_plan_has_a_verdict(tmp_path):
    with pytest.raises(rig.RigError, match="not a session by a plan"):
        mute_verdict.run(tmp_path)
