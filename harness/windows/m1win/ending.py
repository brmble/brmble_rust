"""How the harness ends itself when it must, so that no microphone stays open whatever hangs.

There are two guards, and both look at the same limits. Inside, a thread ends the process
(`guard.TimeLimit`, `away.AwayWatch`). It prints nothing and touches no file before that, because whatever
reads our output can be what hangs. It does need Python to let it run. The guard outside does not
(`outside.py`): it is another process, and reads the limits from shared memory.
"""

from __future__ import annotations

import ctypes
import mmap
import os
import threading
import time
from typing import NoReturn

LIMIT_CODE, OWNER_CODE, STUCK_CODE, OUTSIDE_CODE = 4, 5, 6, 7
VARIABLE = "M1WIN_LIMITS"  # the name of the shared memory, for the process that is guarded
PLACES = 16

_kernel = ctypes.windll.kernel32
_terminate = _kernel.TerminateProcess  # looked up now, because later a library can be in the way
_terminate.argtypes = (ctypes.c_void_p, ctypes.c_uint)
_OURSELVES = ctypes.c_void_p(-1)

NO_CRASH_BOX = 0x0002  # SEM_NOGPFAULTERRORBOX: "The system does not invoke Windows Error Reporting"
_NO_HEAP = 0x0001  # WER_FAULT_REPORTING_FLAG_NOHEAP
_HARD_ERROR_MODE = 12  # ProcessDefaultHardErrorMode


def end_now(code: int) -> NoReturn:
    """End this process at once. Windows then closes its streams, and the job object with the clients.

    Not `sys.exit` or `ExitProcess`: they run code of others first, which can wait for a thread that hangs.
    """
    _terminate(_OURSELVES, code)
    os._exit(code)


def avoid_crash_reports() -> None:
    """A crash writes no memory to disk: it could hold sound of the microphone. Children inherit the first."""
    _kernel.SetErrorMode(_kernel.GetErrorMode() | NO_CRASH_BOX)
    _kernel.WerSetFlags(_NO_HEAP)


def makes_crash_reports(process: int) -> bool:
    """Whether Windows would report a crash of the process with this handle. In doubt it would."""
    mode = ctypes.c_ulong()
    query = ctypes.windll.ntdll.NtQueryInformationProcess
    failed = query(ctypes.c_void_p(int(process)), _HARD_ERROR_MODE, ctypes.byref(mode), 4, None)
    return bool(failed) or not mode.value & NO_CRASH_BOX


class Limits:
    """Moments after which the guarded process may not live any more. The guard outside reads them too.

    They are on the performance counter, which is the same for every process.
    """

    def __init__(self, name: str) -> None:
        memory = mmap.mmap(-1, PLACES * ctypes.sizeof(ctypes.c_double), tagname=name)
        self.moments = (ctypes.c_double * PLACES).from_buffer(memory)

    def passed(self, now: float) -> bool:
        return any(0 < moment < now for moment in self.moments)


_limits = Limits(os.environ[VARIABLE]) if os.environ.get(VARIABLE) else None
_free, _lock = list(range(PLACES)), threading.Lock()


def guarded_from_outside() -> bool:
    return _limits is not None


class Lease:
    """How long this process may still live. Only the guard outside looks at it."""

    def __init__(self, seconds: float) -> None:
        with _lock:
            self._place = _free.pop()
        self.renew(seconds)

    def renew(self, seconds: float) -> None:
        if _limits:
            _limits.moments[self._place] = time.perf_counter() + seconds

    def end(self) -> None:
        if _limits:
            _limits.moments[self._place] = 0.0
        with _lock:
            _free.append(self._place)
