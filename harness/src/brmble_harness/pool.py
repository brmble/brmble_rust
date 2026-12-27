"""Run independent analyses in parallel processes, each on one thread."""

import os
import sys
import time
from concurrent.futures import ProcessPoolExecutor

THREADS = ("OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS", "TF_NUM_INTRAOP_THREADS")


def default_workers():
    return max(1, int(os.environ.get("HARNESS_WORKERS", (os.cpu_count() or 4) - 2)))


GONE_FOR = 180  # seconds. The file can disappear for a moment between two measurements
STALE = 6000  # an older file was forgotten


def paused():
    """Whether HARNESS_PAUSE_FILE exists: somebody else on this machine is measuring time."""
    path = os.environ.get("HARNESS_PAUSE_FILE")
    try:
        return bool(path) and time.time() - os.stat(path).st_mtime < STALE
    except FileNotFoundError:
        return False


def wait_while_paused():
    if not paused():
        return
    gone_since = None
    while gone_since is None or time.monotonic() - gone_since < GONE_FOR:
        time.sleep(5)
        gone_since = None if paused() else gone_since or time.monotonic()


def _yield_to_others():
    """Analysis can wait; a recording or somebody else's work on this machine cannot."""
    if sys.platform == "win32":
        import ctypes

        kernel = ctypes.windll.kernel32
        kernel.GetCurrentProcess.restype = ctypes.c_void_p
        kernel.SetPriorityClass(ctypes.c_void_p(kernel.GetCurrentProcess()), 0x4000)  # below normal
    else:
        os.nice(10)


def _call(job):
    wait_while_paused()
    f, args = job
    return f(*args)


def run_all(f, arguments, workers=None, label=""):
    """[f(*a) for a in arguments], in order. An error in any of them stops everything: no silent holes."""
    arguments = list(arguments)
    workers = min(workers or default_workers(), len(arguments) or 1)
    start = time.time()
    if workers == 1:
        out = [_call((f, a)) for a in arguments]
    else:
        saved = {k: os.environ.get(k) for k in THREADS}
        os.environ.update(dict.fromkeys(THREADS, "1"))  # inherited by the workers
        try:
            with ProcessPoolExecutor(workers, initializer=_yield_to_others) as pool:
                out = list(pool.map(_call, [(f, a) for a in arguments]))
        finally:
            for k, v in saved.items():
                os.environ.pop(k, None) if v is None else os.environ.__setitem__(k, v)
    if label:
        print(f"{label}: {len(arguments)} in {time.time() - start:.0f} s", file=sys.stderr, flush=True)
    return out
