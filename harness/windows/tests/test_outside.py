"""The microphone closes, whatever hangs. With harmless processes that hang on purpose. No audio or docker."""

import json
import os
import subprocess
import sys
import time
from pathlib import Path

import numpy as np
import pytest

from m1win import away, ending, guard, outside, streams
from m1win.ending import LIMIT_CODE, OUTSIDE_CODE, OWNER_CODE, STUCK_CODE
from m1win.guard import process_alive

ROOT = Path(__file__).parents[1]
SLEEPER = [sys.executable, "-c", "import time; time.sleep(600)"]


def run(script: str, *words: str, **more) -> subprocess.CompletedProcess:
    return subprocess.run([sys.executable, "-c", script, *words], cwd=ROOT, timeout=40, **more)


def test_an_output_that_nobody_reads_does_not_keep_the_microphone_open():
    script = "from m1win.guard import TimeLimit\nTimeLimit(1)\nwhile True: print('x' * 1000)"
    blocked = subprocess.Popen([sys.executable, "-c", script], cwd=ROOT, stdout=subprocess.PIPE)
    try:
        assert blocked.wait(20) == LIMIT_CODE
    finally:
        blocked.kill()


def test_a_session_that_hangs_after_a_sign_of_the_owner_is_ended():
    script = """
import time
from m1win import away, coreaudio
coreaudio.initialise_com()
away.PATIENCE_SECONDS = 1
away.AwayWatch()
away.last_input_tick = lambda: -1
time.sleep(60)
"""
    assert run(script).returncode == OWNER_CODE


# A stream that never stops. No device: only a thread.
STUCK = """
import sys, time
from pathlib import Path
from m1win import side, streams
streams.STOP_SECONDS = 1
class Stuck(streams._Worker):
    def _run(self):
        if sys.argv[2] != "never ready":
            self.ready.set()
        time.sleep(60)
with side.Microphone(Path(sys.argv[1])).open("a run", 60):
    if sys.argv[2] == "forgotten":
        Stuck().start()
    else:
        with Stuck():
            if sys.argv[2] == "another error":
                raise RuntimeError("the client failed")
"""


@pytest.mark.parametrize("how", ["no error", "another error", "forgotten", "never ready"])
def test_the_ledger_never_says_closed_when_a_stream_did_not_stop(tmp_path, how):
    ledger = tmp_path / "ledger"
    assert run(STUCK, str(ledger), how).returncode == STUCK_CODE
    assert ["opens" in json.loads(line) for line in ledger.read_text().splitlines()] == [True]


def test_a_client_that_does_not_end_takes_the_harness_with_it():
    script = """
from m1win import guard
guard.end_job = lambda job: False
with guard.Sandbox():
    pass
"""
    assert run(script).returncode == STUCK_CODE


def test_a_failure_lets_go_of_the_stream():
    """Its traceback would hold the interface, and an open stream closes only when nobody holds it."""
    gone = []

    class Stream:
        def __del__(self):
            gone.append(True)

    class Fails(streams._Worker):
        def _run(self):
            stream = Stream()  # noqa: F841
            raise ValueError("the device is gone")

    with pytest.raises(ValueError, match="gone"), Fails():
        pass
    assert gone
    streams.require_all_closed()
    assert not streams._Worker.running


@pytest.fixture
def supervise(monkeypatch, capfd):
    """Runs a script under the guard outside. Returns its code, how long it took and what was said."""
    monkeypatch.chdir(ROOT)
    removed = []
    monkeypatch.setattr(outside, "remove_leftovers", lambda alive: removed.append("servers") or [])
    monkeypatch.setattr(outside, "remove_temporary_leftovers", lambda alive: removed.append("profiles") or [])

    def supervised(script: str, *words: str, seconds: float = 30, quiet_file: Path | None = None):
        begin = time.monotonic()
        code = outside.supervise([sys.executable, "-c", script, *words], seconds, quiet_file)
        return code, time.monotonic() - begin, capfd.readouterr(), removed

    return supervised


def test_a_session_that_ends_properly_is_left_alone(supervise):
    code, _, said, removed = supervise("import sys; print('done'); sys.exit(2)")
    assert (code, said.out.strip(), said.err, removed) == (2, "done", "", [])


def test_the_guard_outside_ends_what_cannot_end_itself(supervise, tmp_path):
    """Something holds Python, so no thread of the session can run. That is what the first guard cannot do."""
    script = """
import ctypes, sys
from pathlib import Path
from m1win.away import QuietSign
from m1win.guard import TimeLimit
QuietSign(Path(sys.argv[1])).__enter__()
TimeLimit(1)
ctypes.PyDLL("kernel32").Sleep(60000)
"""
    sign = tmp_path / "QUIET"
    code, seconds, said, removed = supervise(script, str(sign), quiet_file=sign)
    assert code == OUTSIDE_CODE and seconds < 15
    assert outside.ENDINGS[OUTSIDE_CODE] in said.err
    assert removed == ["servers", "profiles"]
    assert not sign.exists()


def test_a_watch_that_hangs_is_noticed_from_outside(supervise):
    script = """
import time
from m1win import away, coreaudio
coreaudio.initialise_com()
away.LONGEST_LOOK_SECONDS = 1
away.AwayWatch._look = lambda self: time.sleep(60)
away.AwayWatch()
time.sleep(60)
"""
    code, seconds, _, _ = supervise(script)
    assert code == OUTSIDE_CODE and seconds < 15


def test_a_limit_that_was_kept_ends_nothing(supervise):
    script = """
import time
from m1win.guard import TimeLimit
limit = TimeLimit(1)
time.sleep(0.5)
limit.cancel()
time.sleep(5)
"""
    assert supervise(script)[0] == 0


def test_the_whole_session_has_a_limit_too(supervise):
    code, seconds, _, _ = supervise("import time; time.sleep(60)", seconds=1)
    assert code == OUTSIDE_CODE and seconds < 10


def test_what_a_session_started_ends_with_it(supervise, tmp_path):
    script = f"""
import subprocess, sys
from pathlib import Path
Path(sys.argv[1]).write_text(str(subprocess.Popen({SLEEPER!r}).pid))
"""
    assert supervise(script, str(tmp_path / "pid"))[0] == 0
    assert not process_alive(int((tmp_path / "pid").read_text()))


def test_gone_means_that_windows_has_ended_them():
    """A process leaves its job a little before it has ended, and only then its streams are surely closed."""
    for _ in range(10):
        job = guard.new_job()
        for _ in range(3):
            guard.start_in_job(job, SLEEPER, ROOT, dict(os.environ))
        time.sleep(0.1)
        pids = guard.win32job.QueryInformationJobObject(job, guard.win32job.JobObjectBasicProcessIdList)
        assert len(pids) >= 3 and guard.end_job(job)
        assert not any(process_alive(pid) for pid in pids)


def test_a_crash_is_told_and_leaves_no_report(supervise):
    script = """
import faulthandler
from m1win import ending
assert not ending.makes_crash_reports(-1)
faulthandler._read_null()
"""
    code, _, said, removed = supervise(script)
    assert code == 2 and "crashed with code 0xc0000005" in said.err
    assert removed == ["servers", "profiles"]


def test_every_client_inherits_that_a_crash_makes_no_report(tmp_path):
    kernel = ending._kernel
    before = kernel.SetErrorMode(0)
    try:
        assert ending.makes_crash_reports(-1)
        with guard.Sandbox() as sandbox:
            child = sandbox.start(SLEEPER, tmp_path, tmp_path / "out")
            assert not ending.makes_crash_reports(child.handle)
    finally:
        kernel.SetErrorMode(before)


def test_mumble_cannot_write_its_own_dump(tmp_path):
    """It opens the file as Mumble does (os_win.cpp:85)."""
    import pywintypes
    import win32con
    import win32file

    from m1win import mumble

    mumble.write_profile(tmp_path / "p", mumble.TALKER, "tuned", "in", "out", "127.0.0.1", 5, "0" * 40)
    with pytest.raises(pywintypes.error):
        win32file.CreateFile(
            str(tmp_path / "p" / "mumble.dmp"),
            win32con.GENERIC_WRITE,
            0,
            None,
            win32con.CREATE_ALWAYS,
            win32con.FILE_ATTRIBUTE_NORMAL,
            None,
        )


def test_the_quiet_sign_of_somebody_else_stays(tmp_path):
    sign = tmp_path / "QUIET"
    sign.write_text("another agent measures")
    with away.QuietSign(sign):
        pass
    away.remove_quiet_sign_of_the_dead(sign)
    assert sign.read_text() == "another agent measures"
    sign.write_text(f"{away.QUIET_TEXT}{os.getpid()}, since now")  # alive
    away.remove_quiet_sign_of_the_dead(sign)
    assert sign.exists()
    sign.unlink()
    with away.QuietSign(sign):
        assert sign.exists()
    assert not sign.exists()
    away.remove_quiet_sign_of_the_dead(sign)


def test_no_sample_of_ours_goes_beyond_the_limit():
    sound = np.array([0.5, -40.0, np.nan, np.inf, 0.00001], np.float32)
    assert streams.limited(sound, 0.001).tolist() == pytest.approx([0.001, -0.001, 0.0, 0.001, 0.00001])
