"""Run independent analyses in parallel processes, each on one thread."""

import os
import sys
import time
from concurrent.futures import ProcessPoolExecutor

THREADS = ("OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS", "TF_NUM_INTRAOP_THREADS")


def default_workers():
    return max(1, int(os.environ.get("HARNESS_WORKERS", (os.cpu_count() or 4) - 2)))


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
    f, args = job
    return f(*args)


def run_all(f, arguments, workers=None, label=""):
    """[f(*a) for a in arguments], in order. An error in any of them stops everything: no silent holes."""
    arguments = list(arguments)
    workers = min(workers or default_workers(), len(arguments) or 1)
    start = time.time()
    if workers == 1:
        out = [f(*a) for a in arguments]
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
