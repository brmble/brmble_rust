"""Run the container rig and keep everything needed to judge whether a recording is usable."""

import ctypes
import hashlib
import json
import os
import random
import subprocess
import sys
import threading
import time
from pathlib import Path

import soundfile as sf

from . import material
from .config import limits
from .pool import paused, wait_while_paused

ROOT = Path(__file__).resolve().parents[2]
RIG = ROOT / "rig"
VERSION = "1.5.939"


class RigError(RuntimeError):
    """The rig did not produce a usable recording: a broken harness, not a failed gate."""


def variants():
    return sorted(p.stem for p in (RIG / "settings").glob("*.json"))


def image():
    """Image name with a hash of its inputs, so a changed rig can never reuse an old image."""
    h = hashlib.sha256()
    for p in sorted(RIG.iterdir()):
        if p.is_file():
            h.update(p.name.encode() + b"\0" + p.read_bytes())
    return f"m0rig:{h.hexdigest()[:12]}"


def docker(*args, **kw):
    try:
        return subprocess.run(
            ["docker", *args], capture_output=True, text=True, encoding="utf-8", errors="replace", **kw
        )
    except FileNotFoundError as e:
        raise RigError("docker is not installed") from e


def ensure_image():
    name = image()
    if docker("image", "inspect", name).returncode:
        print(f"building {name}, about two minutes the first time", file=sys.stderr)
        r = docker("build", "-t", name, str(RIG))
        if r.returncode:
            raise RigError("rig image does not build:\n" + r.stderr[-2000:])
    return name


def _cpu_times():
    """(busy, total) of the whole host, in arbitrary units."""
    if sys.platform == "win32":
        idle, kernel, user = (ctypes.c_ulonglong() for _ in range(3))
        ctypes.windll.kernel32.GetSystemTimes(ctypes.byref(idle), ctypes.byref(kernel), ctypes.byref(user))
        total = kernel.value + user.value  # kernel time includes idle time
        return total - idle.value, total
    v = [int(x) for x in open("/proc/stat").readline().split()[1:]]
    return sum(v) - v[3] - v[4], sum(v)


class HostLoad:
    """Mean and highest one-second CPU load of the host while the block runs."""

    def __enter__(self):
        self._stop, self.samples = threading.Event(), []
        self._thread = threading.Thread(target=self._watch, daemon=True)
        self._thread.start()
        return self

    def _watch(self):
        busy, total = _cpu_times()
        while not self._stop.wait(1):
            b, t = _cpu_times()
            self.samples.append((b - busy) / max(1, t - total))
            busy, total = b, t

    def __exit__(self, *_):
        self._stop.set()
        self._thread.join()

    def summary(self):
        s = self.samples or [0.0]
        return {"mean": round(sum(s) / len(s), 3), "max_1s": round(max(s), 3)}


def wait_for_quiet(patience_s=1800):
    """Hold a run until other work on the machine pauses. Nothing about earlier results plays a part."""
    wait_while_paused()
    limit, end = limits()["run_validity"]["start_below_cpu"], time.monotonic() + patience_s
    while True:
        with HostLoad() as load:
            time.sleep(8.5)
        if load.summary()["mean"] <= limit:
            return
        if time.monotonic() > end:
            raise RigError(f"host CPU stayed above {limit:.0%} for {patience_s / 60:.0f} minutes")


def record(out, mat, variant="tuned", seed=0, warm=None, netem=None, env=None, floor_ms=None):
    """One run. Writes rec.wav, the logs and run.json to `out` and returns run.json's content.

    The container has loopback only. So a client cannot contact anything outside, and it can reach no other
    server than its own.

    env passes the proxy hook of run.sh through: CLIENT_A_PORT, PROXY_CMD, PROXY_READY_PORT, AUDIO_START_CMD.
    With floor_ms the clients are left out, and only the PulseAudio path is recorded.
    """
    out = Path(out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    sf.write(out / "in.wav", mat.audio, material.SR, subtype="PCM_16")
    settings = (RIG / "settings" / f"{variant}.json").read_text()
    # Tuned Mumble settles in 10 ms steps that differ per run, so the start is random by design.
    warm = round(random.uniform(2, 5), 3) if warm is None else warm
    name = f"m0rig-{os.getpid()}-{time.time_ns() % 10**9}"
    values = {"SETTINGS": settings, "WARM": warm, "NETEM": netem or "", **(env or {})}
    cmd = ["run", "--rm", "--name", name, "--network", "none", "--cap-add", "NET_ADMIN", "-v", f"{out}:/out"]
    for k, v in values.items():
        cmd += ["-e", f"{k}={v}"]
    if floor_ms is not None:
        cmd += ["--entrypoint", "/rig/floor.sh"]
    cmd += [ensure_image(), "/out/in.wav"] + ([str(floor_ms)] if floor_ms is not None else [])
    started = time.time()
    with HostLoad() as load:
        try:
            r = docker(*cmd, timeout=len(mat.audio) / material.SR + 120)
        except subprocess.TimeoutExpired as e:
            docker("rm", "-f", name)
            raise RigError(f"rig run {out.name} hung") from e
    versions = _read_versions(out)
    run = {
        "variant": "pulse-only" if floor_ms is not None else variant,
        "settings_sha256": hashlib.sha256(settings.encode()).hexdigest(),
        "floor_ms": floor_ms,
        "netem": netem,
        "env": env or {},
        "seed": seed,
        "warm": warm,
        "image": image(),
        "versions": versions,
        "started": time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(started)),
        "exit_code": r.returncode,
        "host_cpu": load.summary(),
        "stall": json.loads((out / "stall.json").read_text()) if (out / "stall.json").exists() else None,
        "material": mat.meta(),
    }
    run["invalid"] = invalid_reasons(run, out)
    if paused():
        run["invalid"].append("overlapped the start of another timing measurement")
    (out / "run.json").write_text(json.dumps(run, indent=1))
    (out / "in.wav").unlink()  # the left channel of the recording is the reference
    return run


def _read_versions(out):
    p = out / "versions.txt"
    return dict(line.split("=", 1) for line in p.read_text().split() if "=" in line) if p.exists() else {}


def invalid_reasons(run, out):
    """Causes outside the client only (docs/research/03, section 7.1). A bad result is never a reason."""
    lim, why = limits()["run_validity"], []
    if run["exit_code"]:
        error = out / "rig-error.txt"
        why.append(f"rig exit code {run['exit_code']}: {error.read_text().strip() if error.exists() else ''}")
    if not (out / "rec.wav").exists():
        return why + ["no recording"]
    if sf.info(out / "rec.wav").duration < run["material"]["seconds"]:
        why.append("recording is shorter than its input")
    if run["floor_ms"] is None:
        for side in ("client_reports", "server_reports"):
            if run["versions"].get(side) != VERSION:
                why.append(f"{side} {run['versions'].get(side)}, expected {VERSION}")
    if run["host_cpu"]["mean"] > lim["host_cpu_mean"]:
        why.append(f"host CPU {run['host_cpu']['mean']:.0%} on average, limit {lim['host_cpu_mean']:.0%}")
    if run["stall"] is None:
        why.append("no load measurement")
    elif run["stall"]["late_ms_max"] > lim["stall_ms"]:
        why.append(f"machine stalled for {run['stall']['late_ms_max']} ms, limit {lim['stall_ms']} ms")
    return why


def plan(variant, split, seeds, repeats=1, first_seed=0):
    """Runs that share a seed play the same audio, so their clips can be compared in pairs."""
    return [(variant, split, first_seed + s, r) for s in range(seeds) for r in range(1, repeats + 1)]


def interleave(*plans):
    """Take turns between plans, so machine load affects all variants alike."""
    width = max(map(len, plans))
    slots = [(i * width / len(p), k, run) for k, p in enumerate(plans) for i, run in enumerate(p)]
    return [run for _, _, run in sorted(slots, key=lambda t: t[:2])]


def record_plan(root, runs, seconds=60, attempts=3, **kw):
    """Record every planned run once. Invalid runs are repeated, bad results never are.

    Runs that are already present and valid are kept, so a stopped session can be continued.
    """
    root, done, invalid = Path(root), [], 0
    for i, (variant, split, seed, repeat) in enumerate(runs, 1):
        folder = root / f"{variant}_{split}_{seed:03d}_r{repeat}"
        tries = [json.loads(p.read_text()) for p in sorted(folder.glob("try*/run.json"))]
        invalid += sum(bool(t["invalid"]) for t in tries)
        while not (tries and not tries[-1]["invalid"]):
            if len(tries) == attempts:
                raise RigError(f"{folder.name} was invalid {attempts} times: {tries[-1]['invalid']}")
            out = folder / f"try{len(tries) + 1}"
            wait_for_quiet()
            run = record(out, material.build(split, seconds, seed), variant, seed, **kw)
            run |= {"split": split, "repeat": repeat}
            (out / "run.json").write_text(json.dumps(run, indent=1))
            state = "valid" if not run["invalid"] else "INVALID " + "; ".join(run["invalid"])
            print(
                f"[{i}/{len(runs)}] {folder.name}: {state}, CPU {run['host_cpu']['mean']:.0%}",
                file=sys.stderr,
                flush=True,
            )
            invalid += bool(run["invalid"])
            tries.append(run)
        done.append(folder / f"try{len(tries)}")
    share = invalid / (invalid + len(done))
    # More than 3 attempts is a choice for material without a verdict; the report then shows the share.
    if attempts <= 3 and invalid > 1 and share > limits()["run_validity"]["max_invalid_share"]:
        raise RigError(f"{invalid} of {invalid + len(done)} runs were invalid: the machine is too busy")
    return done


def find_runs(root):
    """Valid recordings under a folder, as (folder, run.json) pairs."""
    return [(p.parent, run) for p, run in _all_runs(root) if not run["invalid"]]


def invalid_share(root):
    """How often the machine spoilt a run. Above the limit a session may not give a verdict."""
    runs = [run for _, run in _all_runs(root)]
    bad = [run for run in runs if run["invalid"]]
    allowed = limits()["run_validity"]["max_invalid_share"]
    share = len(bad) / max(1, len(runs))
    return {
        "runs": len(runs),
        "invalid": len(bad),
        "share": round(share, 3),
        "allowed": allowed,
        "fit_for_a_verdict": share <= allowed or len(bad) <= 1,
        "reasons": sorted({w.split(" on average")[0].rstrip("0123456789.% ") for r in bad for w in r["invalid"]}),
    }


def _all_runs(root):
    return [(p, json.loads(p.read_text())) for p in sorted(Path(root).rglob("run.json"))]
