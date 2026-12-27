"""Watch the machine, not the client: how late does a 5 ms sleep wake up, and how busy is the CPU?

This is the evidence for calling a run invalid because of load (docs/research/03, section 7.1).
Runs until SIGINT, then prints JSON.
"""

import json
import signal
import time


def cpu():
    v = [int(x) for x in open("/proc/stat").readline().split()[1:]]
    return sum(v), v[3] + v[4]


stop = False


def on_signal(*_):
    global stop
    stop = True


signal.signal(signal.SIGINT, on_signal)
signal.signal(signal.SIGTERM, on_signal)
total0, idle0 = cpu()
start = last = time.monotonic()
late = []
while not stop:
    time.sleep(0.005)
    now = time.monotonic()
    late.append((1000 * (now - last) - 5, now - start))
    last = now
total1, idle1 = cpu()
ms = sorted(v for v, _ in late)
print(
    json.dumps(
        {
            "seconds": round(last - start, 2),
            "wakeups": len(ms),
            "late_ms_p50": round(ms[len(ms) // 2], 3),
            "late_ms_p999": round(ms[int(len(ms) * 0.999)], 3),
            "late_ms_max": round(ms[-1], 3),
            "stalls": [{"at_s": round(t, 3), "late_ms": round(v, 2)} for v, t in late if v > 5],
            "vm_cpu_busy": round(1 - (idle1 - idle0) / max(1, total1 - total0), 3),
        }
    )
)
