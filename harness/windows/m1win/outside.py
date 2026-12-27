"""The second guard: another process, that ends the session when it did not end itself.

The first guard is a thread (`guard.TimeLimit`), and it cannot run when something holds Python itself. This
process starts the session, and opens no device. It ends the session a few seconds after any of its limits
passed, also the one of an open microphone. It takes away what is left, and says what happened. If this
process is killed, Windows ends the session as well.
"""

from __future__ import annotations

import os
import secrets
import signal
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path

import win32api

from .away import remove_quiet_sign_of_the_dead
from .ending import (
    LIMIT_CODE,
    OUTSIDE_CODE,
    OWNER_CODE,
    STUCK_CODE,
    VARIABLE,
    Limits,
    avoid_crash_reports,
)
from .guard import Refused, accept_ctrl_c, end_job, new_job, process_alive, start_in_job
from .server import ServerError, remove_leftovers
from .session import remove_temporary_leftovers

GRACE_SECONDS = 3.0  # the session gets this long to end itself
AFTER_CTRL_C_SECONDS = 20.0  # to close everything properly
ENDINGS = {
    LIMIT_CODE: "a time limit passed or the PC slept, so the session ended itself",
    OWNER_CODE: "the owner may be back and the session did not stop in time, so it ended itself",
    STUCK_CODE: "a stream or a client did not stop, so the session ended itself to close the microphone",
    OUTSIDE_CODE: "the session did not end itself in time, and was ended from outside",
}


def supervise(command: list[str], seconds: float, quiet_file: Path | None = None) -> int:
    """Run the session, for `seconds` at most. Returns its exit code, 7 if we ended it, 2 after a crash."""
    name = f"Local\\m1win-limits-{os.getpid()}-{secrets.token_hex(8)}"
    limits, job = Limits(name), new_job()
    avoid_crash_reports()
    accept_ctrl_c()
    end = time.perf_counter() + seconds

    def hurry(*_: object) -> None:  # the session got the same Ctrl+C, and closes everything
        nonlocal end
        end = min(end, time.perf_counter() + AFTER_CTRL_C_SECONDS)

    before = signal.signal(signal.SIGINT, hurry)
    try:
        session = start_in_job(job, command, Path.cwd(), os.environ | {VARIABLE: name})
        while (code := session.wait(0.25)) is None:
            now = time.perf_counter()
            if now > end or limits.passed(now - GRACE_SECONDS):
                code = OUTSIDE_CODE
                break
        gone = end_job(job, OUTSIDE_CODE)  # also what a session that ended itself left behind
        win32api.CloseHandle(job)
        if quiet_file:
            remove_quiet_sign_of_the_dead(quiet_file)
    finally:
        signal.signal(signal.SIGINT, before)
    # From here on it does not matter if somebody reads what we say.
    if not gone:
        print("COULD NOT END the session. The microphone may still be open", file=sys.stderr)
    crashed = code not in ENDINGS and not 0 <= code < 256
    if crashed or code in ENDINGS:
        print(ENDINGS.get(code, f"the session crashed with code 0x{code & 0xFFFFFFFF:08x}"), file=sys.stderr)
        for what, remove in (("servers", remove_leftovers), ("profiles", remove_temporary_leftovers)):
            print(f"{what} of a session that is gone: {_removed(remove)}", file=sys.stderr)
    return 2 if crashed else code


def _removed(remove: Callable) -> str:
    try:
        return f"removed {len(remove(process_alive))}"
    except (Refused, ServerError, OSError, subprocess.SubprocessError) as error:
        return f"could not remove them ({error})"
