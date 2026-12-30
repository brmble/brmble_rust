"""Run the container rig and keep everything needed to judge whether a recording is usable."""

import ctypes
import functools
import hashlib
import json
import os
import random
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import uuid
from concurrent.futures import ThreadPoolExecutor
from fractions import Fraction
from pathlib import Path

import numpy as np
import soundfile as sf

from . import analysis, corpus, material, opus
from .config import limits
from .pool import paused, run_all, wait_while_paused

ROOT = Path(__file__).resolve().parents[2]
RIG = ROOT / "rig"
VERSION = "1.5.939"


class RigError(RuntimeError):
    """The rig did not produce a usable recording: a broken harness, not a failed gate."""


class SpoiltSession(RigError):
    """The machine was too busy for a verdict. The one reason to make a session again."""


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


@functools.cache
def image_id(name):
    """Of the image itself. Another one can get the same name, if it is built again."""
    r = docker("image", "inspect", "--format", "{{.Id}}", name)
    return r.stdout.strip() if r.returncode == 0 else None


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


START_S = 30  # as long as run.sh waits for a client to connect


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
        first = s[:START_S]
        return {
            "mean": sum(s) / len(s),
            "max_1s": max(s),
            "start": sum(first) / len(first),
        }


def wait_for_quiet(patience_s=1800):
    """Hold a run until other work on the machine pauses, and return the load that is left.

    Nothing about earlier results plays a part.
    """
    wait_while_paused()
    limit, end = limits()["run_validity"]["start_below_cpu"], time.monotonic() + patience_s
    while True:
        with HostLoad() as load:
            time.sleep(8.5)
        if (mean := load.summary()["mean"]) <= limit:
            return mean
        if time.monotonic() > end:
            raise RigError(f"host CPU stayed above {limit:.0%} for {patience_s / 60:.0f} minutes")


# Of a PC with 16 threads: one recording gave 28%, three gave 41% and four 47%. It was 0.04 before the blocks of the
# virtual devices were kept small.
LOAD_PER_RUN = 0.07


def batch_size(most, load):
    """How many recordings fit beside the present load without breaking the validity limit."""
    room = limits()["run_validity"]["host_cpu_mean"] - 0.03 - load
    return min(most, max(1, int(room / LOAD_PER_RUN + 1e-9)))


PROXY_HOOK = ("CLIENT_A_PORT", "CLIENT_B_PORT", "PROXY_CMD", "PROXY_READY_PORT", "AUDIO_START_CMD")
DEVICES = {"A": ("micA", "trash"), "B": ("trash.monitor", "spkB")}  # what run.sh gives each client


def clients(variant):
    """The names of the talker and of the listener. "tuned+brmble-40k-10ms" has two, "tuned" is both."""
    talker, _, listener = variant.partition("+")
    return talker, listener or talker


# Mumble with one thing changed, to explain a difference. Never an opponent: these are not in settings/, where every
# file defines a reference, and only the report of a comparison takes them.
# Speex may make the voice louder by at most 30000 / loudness (AudioInput.cpp:760 of 1.5.939), so here by nothing. The
# rest of its work stays: it still makes loud speech softer and comes back. Mumble has no setting to stop that. Noise
# suppression is off in the tuned settings already.
EXPLAIN = {"explain-no-agc": {"audio": {"loudness": 30000}}}


def explanation(name):
    """(what is changed, in which reference) of "explain-no-agc-tuned", or None for everybody else."""
    return next(((e, name[len(e) + 1 :]) for e in EXPLAIN if name.startswith(e + "-")), None)


def settings(name):
    """The settings of one client as text: the frozen ones of official Mumble, or the options of Brmble."""
    if found := explanation(name):
        own = json.loads(settings(found[1]))
        for group, values in EXPLAIN[found[0]].items():
            own[group] = own.get(group, {}) | values
        return json.dumps(own)
    if own := re.fullmatch(r"brmble-(\d+)k-(\d+)ms", name):
        # Continuous, as Mumble in the rig: whether speech is noticed in time is another question.
        options = ["--bitrate", own[1], "--packet", own[2], "--mode", "continuous"]
        return json.dumps({"brmble": options})
    return (RIG / "settings" / f"{name}.json").read_text()


def is_brmble(name):
    return "brmble" in json.loads(settings(name))


def frame_ms(name):
    """Length of the packets that this client sends."""
    own = json.loads(settings(name))
    if "brmble" in own:
        return int(own["brmble"][own["brmble"].index("--packet") + 1])
    return 10 * own.get("network", {}).get("frames_per_packet", 2)  # 2 is the default of Mumble


def bitrate(name):
    """Bits per second that this client asks of Opus."""
    own = json.loads(settings(name))
    if "brmble" in own:
        return 1000 * int(own["brmble"][own["brmble"].index("--bitrate") + 1])
    return own.get("audio", {}).get("audio_quality", 40000)  # the default of Mumble


def codec(name):
    """How this client codes speech, as `opus.roundtrip` takes it: bits per second, ms in a packet, mode of Opus."""
    rate = bitrate(name)
    # Brmble always takes the mode with the least look-ahead (`Format::coding` in capture.rs of the engine).
    return rate, frame_ms(name), opus.RESTRICTED_LOWDELAY if is_brmble(name) else opus.application(rate)


def build_brmble(commit, dockerfile=ROOT / "brmble.Dockerfile", folder="brmble", program="brmble-pulse"):
    """Brmble as one commit has it: ({"commit", "sha256"}, the folder with the program). Builds it once."""

    def git(*args):
        r = subprocess.run(["git", "-C", str(ROOT), *args], capture_output=True, text=True)
        if r.returncode:
            raise RigError(f"git {args[0]}: {r.stderr.strip()}")
        return r.stdout.strip()

    commit = git("rev-parse", "--verify", f"{commit}^{{commit}}")
    top, folder = git("rev-parse", "--show-toplevel"), ROOT / "out" / folder / commit[:12]
    program, note = folder / program, folder / "build.json"
    if not program.exists():
        print(f"building Brmble {commit[:12]}, some minutes", file=sys.stderr)
        with tempfile.TemporaryDirectory() as source:
            archive = Path(source) / "source.tar"
            # The same bytes on every machine, whatever git does with line ends there.
            files = ("Cargo.toml", "Cargo.lock", "crates")
            git("-C", top, "-c", "core.autocrlf=false", "archive", "-o", str(archive), commit, *files)
            with tarfile.open(archive) as tar:
                tar.extractall(Path(source) / "src", filter="data")
            jobs = os.environ.get("CARGO_BUILD_JOBS", "default")
            r = docker("build", "-f", str(dockerfile), "--build-arg", f"CARGO_BUILD_JOBS={jobs}",
                       "--output", f"type=local,dest={folder}", str(Path(source) / "src"))  # fmt: skip
        if r.returncode or not program.exists():
            raise RigError("Brmble does not build:\n" + r.stderr[-3000:])
        note.write_text(json.dumps({"commit": commit, "sha256": _sha256(program.read_bytes())}))
    build = {"commit": commit, "sha256": _sha256(program.read_bytes())}
    noted = json.loads(note.read_text()) if note.exists() else {}
    if {k: noted.get(k) for k in build} != build:
        raise RigError(f"{program} is not the program that {note} is about. Remove the folder to build it again")
    return build, folder


def client_settings(text, source, sink):
    """What mkcfg.py makes of them for one client."""
    with tempfile.TemporaryDirectory() as folder:
        out = Path(folder) / "cfg.json"
        subprocess.run([sys.executable, str(RIG / "mkcfg.py"), str(out), source, sink, text], check=True)
        return json.loads(out.read_text())


def _sha256(data):
    return hashlib.sha256(data).hexdigest()


def recipe(mat, variant="tuned", netem=None, env=None, floor_ms=None, brmble=None):
    """Everything that decides what a recording is, except chance. Only the same recipe is the same recording."""
    foreign = sorted(set(env or {}) - set(PROXY_HOOK))
    if foreign:
        raise RigError(f"{', '.join(foreign)} may not be set from outside. Only the proxy hook can: {PROXY_HOOK}")
    return conditions(variant, netem, env, floor_ms, brmble) | {"material_sha256": _material_sha256(mat)}


def conditions(variant, netem=None, env=None, floor_ms=None, brmble=None):
    """The part of a recipe that does not depend on the speech. `brmble` says which build took part, if any."""
    if (brmble is not None) != any(map(is_brmble, clients(variant))):
        raise RigError(f"{variant} needs {'no' if brmble else 'a'} build of Brmble")
    return {
        "variant": "pulse-only" if floor_ms is not None else variant,
        "settings_sha256": _sha256("\0".join(dict.fromkeys(map(settings, clients(variant)))).encode()),
        "brmble": brmble,
        "floor_ms": floor_ms,
        "netem": netem,
        "env": env or {},
        "image": image(),
    }


def _material_sha256(mat):
    return _sha256(np.round(mat.audio * 32768).astype("<i4").tobytes())


def record(
    out,
    mat,
    variant="tuned",
    seed=0,
    warm=None,
    netem=None,
    env=None,
    floor_ms=None,
    brmble=None,
    program=None,
    planned=None,
):
    """One run. Writes rec.wav, the logs and run.json to `out` and returns run.json's content.

    The container has loopback only. So a client cannot contact anything outside, and it can reach no other
    server than its own.

    env passes the proxy hook of run.sh through, and nothing else. With floor_ms the clients are left out, and
    only the PulseAudio path is recorded. `brmble` and `program` are what build_brmble() returns. `planned` is what
    the plan of a session adds to run.json.
    """
    what = recipe(mat, variant, netem, env, floor_ms, brmble)
    out = Path(out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    sf.write(out / "in.wav", mat.audio, material.SR, subtype="PCM_16")
    # Tuned Mumble settles in 10 ms steps that differ per run, so the start is random by design.
    warm = round(random.uniform(2, 5), 3) if warm is None else warm
    name = f"m0rig-{os.getpid()}-{uuid.uuid4().hex[:10]}"
    talker, listener = map(settings, clients(variant))
    values = {**what["env"], "SETTINGS_A": talker, "SETTINGS_B": listener, "WARM": warm, "NETEM": netem or ""}
    cmd = ["run", "--rm", "--name", name, "--network", "none", "--cap-add", "NET_ADMIN", "-v", f"{out}:/out"]
    if brmble is not None:
        cmd += ["-v", f"{program}:/brmble:ro"]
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
    if floor_ms is None:
        _check_settings(out, variant)
    error = out / "client-error.txt"
    run = what | {
        "seed": seed,
        "warm": warm,
        "versions": _read_versions(out),
        "image_id": image_id(what["image"]),
        "started": time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(started)),
        "exit_code": r.returncode,
        "host_cpu": load.summary(),
        "stall": json.loads((out / "stall.json").read_text()) if (out / "stall.json").exists() else None,
        "block_ms": _read_blocks(out),
        "client_error": error.read_text().splitlines() if error.exists() else [],
        "material": mat.meta(),
    }
    run["invalid"] = invalid_reasons(run, out)
    if paused():
        run["invalid"].append("overlapped the start of another timing measurement")
    if (out / "rec.wav").exists():
        run["recording_sha256"] = _sha256((out / "rec.wav").read_bytes())
    run |= planned or {}
    # All of it or nothing: with run.json a try counts as made, also when the session is stopped right now.
    (out / "run.json.new").write_text(json.dumps(run, indent=1))
    os.replace(out / "run.json.new", out / "run.json")
    (out / "in.wav").unlink()  # the left channel of the recording is the reference
    return run


BLOCK_MS = 0.5  # the shortest that PulseAudio makes, and the one that pulse.sh keeps for every client


def _read_blocks(out):
    """{virtual device: how long its blocks were, in ms}. Of before and after the playback, the one that is further
    from BLOCK_MS. Empty if one of the two snapshots does not tell it for both devices."""
    seen = {name: [] for name in ("bus", "trash")}
    for f in (out / "sinks-before.txt", out / "sinks-after.txt"):
        text = f.read_text(errors="replace") if f.exists() else ""
        for sink in re.split(r"^Sink #\d+$", text, flags=re.M)[1:]:
            name = re.search(r"^\s+Name: (\S+)$", sink, re.M)
            block = re.search(r"^\s+Latency: \d+ usec, configured (\d+) usec$", sink, re.M)
            if name and block and name[1] in seen:
                seen[name[1]].append(int(block[1]) / 1000)
    if any(len(x) != 2 for x in seen.values()):
        return {}
    return {name: max(x, key=lambda ms: abs(ms - BLOCK_MS)) for name, x in seen.items()}


def _read_versions(out):
    p = out / "versions.txt"
    return dict(line.split("=", 1) for line in p.read_text().split() if "=" in line) if p.exists() else {}


def _check_settings(out, variant):
    """The settings that each client really got must be those of the variant."""
    if (out / "rig-error.txt").exists():
        return  # the run is invalid, and maybe no client was even started
    errors = out / "client-error.txt"
    failed = errors.read_text() if errors.exists() else ""
    for (side, devices), name in zip(DEVICES.items(), clients(variant), strict=True):
        if is_brmble(name):
            _check_brmble(out / f"{side}.log", name, failed=f"client {side} " in failed)
            continue
        used = out / f"settings-{side}.json"
        if used.exists() and json.loads(used.read_text()) != client_settings(settings(name), *devices):
            raise RigError(f"client {side} did not run with the settings of {name}: see {used}")


SENT = re.compile(r"^Sending: (\d+) packets of (\d+) ms in \d+ utterances, ([\d.]+) kb/s$", re.M)


def _check_brmble(log, name, failed=False):
    """What Brmble says at its end that it sent. One that `failed` before its end is a result of that client, and
    nobody knows what it sent. Without that, a missing line means that this check does not work."""
    sent = SENT.search(log.read_text(encoding="utf-8", errors="replace")) if log.exists() else None
    if not sent and not failed:
        raise RigError(f"{name} ended well and does not say what it sent: see {log}")
    if sent and f"brmble-{sent[3]}k-{sent[2]}ms" != name:
        raise RigError(f"Brmble sent {sent[3]} kb/s in packets of {sent[2]} ms, and not as {name}: see {log}")


def invalid_reasons(run, out):
    """Causes outside the client only (docs/research/03, section 7.1). A bad result is never a reason, and
    neither is a client that crashes or never connects: see rig/clients.sh."""
    lim, why = limits()["run_validity"], []
    if run["exit_code"]:
        error = out / "rig-error.txt"
        why.append(f"rig exit code {run['exit_code']}: {error.read_text().strip() if error.exists() else ''}")
    if not (out / "rec.wav").exists():
        return why + ["no recording"]
    if sf.info(out / "rec.wav").duration < run["material"]["seconds"]:
        why.append("recording is shorter than its input")
    else:
        why += input_problems(sf.read(out / "rec.wav", always_2d=True)[0][:, 0], run["material"])
    # A longer block hides more of the delay. That is the rig, whoever the client is.
    if not run["block_ms"]:
        why.append("the blocks of the virtual devices are not known")
    why += [f"virtual device {name} made blocks of {ms} ms, not {BLOCK_MS}"
            for name, ms in run["block_ms"].items() if ms != BLOCK_MS]  # fmt: skip
    if run["floor_ms"] is None:
        for side in ("client_reports", "server_reports"):
            if run["versions"].get(side) != VERSION:
                why.append(f"{side} {run['versions'].get(side)}, expected {VERSION}")
    if run["host_cpu"]["mean"] > lim["host_cpu_mean"]:
        why.append(f"host CPU {run['host_cpu']['mean']:.1%} on average, limit {lim['host_cpu_mean']:.0%}")
    elif run["client_error"] and run["host_cpu"]["start"] > lim["host_cpu_mean"]:
        # Then nobody can tell whether the client or the machine failed.
        why.append(f"client failed with host CPU {run['host_cpu']['start']:.1%} at the start")
    if run["stall"] is None:
        why.append("no load measurement")
    elif run["stall"]["late_ms_max"] > lim["stall_ms"]:
        why.append(f"machine stalled for {run['stall']['late_ms_max']} ms, limit {lim['stall_ms']} ms")
    return why


SAME_INPUT = 0.99  # correlation per clip. The input channel is a digital copy, so it is 1 unless playback failed


def input_problems(ref, meta):
    """Why the input channel does not hold the speech that `meta` declares. Empty when it does."""
    try:
        first = int(round(analysis.input_offset(ref, meta) * material.SR))
    except ValueError as e:
        return [f"input channel: {e}"]
    want = material.rebuild(meta).audio
    for number, c in enumerate(meta["clips"]):
        s, e = int(c["start"] * material.SR), int(c["end"] * material.SR)
        x = want[s:e]
        best = 0.0
        for shift in range(-2, 3):  # a chirp gives the start to about a sample
            y = ref[max(0, first + shift + s) : first + shift + e]
            if len(y) == len(x):
                best = max(best, float(x @ y / np.sqrt((x @ x) * (y @ y) + 1e-12)))
        if best < SAME_INPUT:
            return [f"input channel: clip {number} is not the declared speech, correlation {best:.3f}"]
    return []


def check_recording(folder, run):
    """A recording must be the file, and hold the speech, that its run.json says."""
    path = folder / "rec.wav"
    if not path.exists() or run.get("recording_sha256") != _sha256(path.read_bytes()):
        raise RigError(f"{path} does not have the hash that its run.json gives")
    if run["material_sha256"] != _material_sha256(material.rebuild(run["material"])):
        raise RigError(f"{path}: material_sha256 is not that of the speech in its run.json")
    problems = input_problems(sf.read(path, always_2d=True)[0][:, 0], run["material"])
    if problems:
        raise RigError(f"{path}: {problems[0]}")


def plan(variant, split, seeds, repeats=1, first_seed=0):
    """Runs that share a seed play the same audio, so their clips can be compared in pairs."""
    return [(variant, split, first_seed + s, r) for s in range(seeds) for r in range(1, repeats + 1)]


PIECES = 2  # in one recording of one speaker


def speaker_plan(variant, split, recordings=1):
    """Recordings of one speaker each, all with other sentences. Their source is "speaker.number"."""
    return [(variant, split, f"{s}.{n}", 1) for n in range(recordings) for s in corpus.speakers(split)]


def interleave(*plans):
    """Take turns between plans, so machine load affects all variants alike."""
    width = max(map(len, plans))
    slots = [(i * width / len(p), k, run) for k, p in enumerate(plans) for i, run in enumerate(p)]
    return [run for _, _, run in sorted(slots, key=lambda t: t[:2])]


def make_material(split, source, seconds):
    """`source` is a seed for material with many speakers, or a "speaker.number" of speaker_plan."""
    if isinstance(source, str):
        speaker, number = source.split(".")
        first = PIECES * int(number)
        pieces = [material.speaker_piece(split, speaker, first + i) for i in range(PIECES)]
        return material.assemble([group for piece in pieces for group in piece])
    return material.build(split, seconds, source)


MAX_TRIES = 3  # per planned run (docs/research/03, section 7.1)


def _tries(folder):
    """run.json of every try that was finished. A try without a whole one was stopped halfway: it was never made."""
    out = []
    for p in sorted(folder.glob("try*/run.json")):
        try:
            run = json.loads(p.read_text())
        except ValueError:
            continue
        if "split" in run:
            out.append(run)
    return out


def record_plan(root, runs, seconds=60, parallel=1, brmble=None, **kw):
    """Record every planned run once. Invalid runs are repeated right away, bad results never are.

    A stopped session can be continued: a valid run that is present is kept, if it was made by the same recipe.
    With `parallel` above 1 up to so many runs share the machine. That is for material in which faults are
    injected, not for comparing delay (docs/research/03, section 9). `brmble` is what build_brmble() returns,
    for the variants with a client of our own.
    """
    build, program = brmble or (None, None)

    def of(variant):
        return kw | ({"brmble": build} if any(map(is_brmble, clients(variant))) else {})

    def programs(variant):
        return {"program": program} if any(map(is_brmble, clients(variant))) else {}

    root, todo, folders = Path(root), [], []
    for variant, split, source, repeat in runs:
        name = f"{source:03d}" if isinstance(source, int) else source
        folder = root / f"{variant}_{split}_{name}_r{repeat}"
        if folder in folders:  # the second would empty what the first has just made
            raise RigError(f"{folder.name} is planned twice")
        folders.append(folder)
        tries = _tries(folder)
        if tries:
            now = recipe(make_material(split, source, seconds), variant, **of(variant))
            other = sorted({k for t in tries for k in now if t.get(k) != now[k]})
            if other:
                raise RigError(f"{folder} holds a run of another recipe: other {', '.join(other)}. Use another folder")
        if not tries or tries[-1]["invalid"]:
            todo.append((folder, variant, split, source, repeat, len(tries)))

    def one(job, wait_s, together):
        folder, variant, split, source, repeat, tried = job
        time.sleep(wait_s)  # not everything starts in the same second
        mat = make_material(split, source, seconds)
        out = folder / f"try{tried + 1}"
        if out.exists():  # left by a session that was stopped, and nothing in it may end up in this try
            shutil.rmtree(out)
        # `parallel` is what was asked for, and `together` how many really started together.
        planned = {"split": split, "repeat": repeat, "parallel": parallel, "together": together}
        return record(out, mat, variant, source, **of(variant), **programs(variant), planned=planned)

    left = len(todo)
    while todo:
        size = batch_size(parallel, wait_for_quiet())
        batch, todo = todo[:size], todo[size:]
        for folder, *_, tried in batch:
            if tried >= MAX_TRIES:
                raise SpoiltSession(f"{folder.name} was invalid {tried} times: the machine is too busy")
        with ThreadPoolExecutor(size) as pool:
            done = list(pool.map(one, batch, [0.7 * i for i in range(len(batch))], [len(batch)] * len(batch)))
        again = []
        for job, run in zip(batch, done, strict=True):
            left -= not run["invalid"]
            state = "INVALID " + "; ".join(run["invalid"]) if run["invalid"] else "valid"
            state += "".join(f", {e}" for e in run["client_error"])
            print(
                f"{job[0].name}: {state}, CPU {run['host_cpu']['mean']:.0%}, {left} to go", file=sys.stderr, flush=True
            )
            if run["invalid"]:
                again.append((*job[:-1], job[-1] + 1))
        todo = again + todo
    _require_fit(root, invalid_share(_all_runs(root)))
    return [sorted(f.glob("try*"))[-1] for f in folders]


def _require_fit(root, share):
    if not share["fit_for_a_verdict"]:
        raise SpoiltSession(
            f"{share['invalid']} of {share['runs']} runs in {root} were invalid ({share['share']:.1%}, limit "
            f"{share['allowed']:.0%}), and one run had {share['most_tries']} tries (limit {MAX_TRIES}). "
            f"The machine was too busy, so there is no verdict. {share['reasons']}"
        )


def session(root, split=None, workers=None, any_network=False):
    """The recordings below a folder, checked. Every command that judges recordings gets them here.

    Returns ([(folder, run.json)], {session: how often the machine spoilt a run}). A recording that is not what its
    run.json says gives no verdict at all: RigError, exit code 2. The same goes for what listed() refuses.
    """
    found, shares = listed(root, split, any_network)
    run_all(check_recording, found, workers, "checking recordings")
    return found, shares


def listed(root, split=None, any_network=False):
    """As session(), by every run.json alone: no sound is opened.

    A session with too many invalid runs is refused, and so are recordings made with other settings or another image
    than the present ones, and those over a damaged network or a proxy, unless `any_network`.
    """
    sessions = {}
    for p, run in _all_runs(root):
        sessions.setdefault(p.parents[2], []).append((p, run))
    shares = {folder: invalid_share(runs) for folder, runs in sessions.items()}
    for folder, share in shares.items():
        _require_fit(folder, share)
    found = [(f, r) for f, r in find_runs(root) if split in (None, r["split"])]
    if not found:
        raise RigError(f"no valid {split or ''} recordings in {root}")
    for folder, run in found:
        network = {k: run.get(k) for k in ("netem", "env")} if any_network else {}
        # Which build of Brmble took part is what a comparison is about, so any may be here.
        want = conditions(run["variant"], brmble=run.get("brmble"), **network)
        if other := [k for k in want if k not in run or run[k] != want[k]]:
            raise RigError(f"{folder} was not made by the present recipe: other {', '.join(other)}")
    return found, {folder.name: share for folder, share in shares.items()}


def find_runs(root):
    """Valid recordings under a folder, as (folder, run.json) pairs. Not checked: see session()."""
    return [(p.parent, run) for p, run in _all_runs(root) if not run["invalid"]]


def invalid_share(found):
    """How often the machine spoilt a run of one session. Above the limit it may not give a verdict."""
    tries = {}
    for p, run in found:
        tries.setdefault(p.parent.parent, []).append(run)
    runs = [r for t in tries.values() for r in t]
    bad = [r for r in runs if r["invalid"]]
    # Compared as exact fractions: 1 of 9 is more than 10%, and 1 of 10 is not.
    allowed = Fraction(str(limits()["run_validity"]["max_invalid_share"]))
    most = max(map(len, tries.values()), default=0)
    finished = all(not t[-1]["invalid"] for t in tries.values())
    return {
        "runs": len(runs),
        "invalid": len(bad),
        "share": len(bad) / max(1, len(runs)),
        "allowed": float(allowed),
        "most_tries": most,
        "fit_for_a_verdict": len(bad) <= allowed * len(runs) and most <= MAX_TRIES and finished,
        "reasons": sorted({re.split(r" [\d.]+(%| ms)| \d+:", w)[0] for r in bad for w in r["invalid"]}),
    }


def _all_runs(root):
    """In the order of the tries, also when there are ten or more."""
    found = sorted(
        Path(root).rglob("run.json"), key=lambda p: (str(p.parent.parent), len(p.parent.name), p.parent.name)
    )
    return [(p, json.loads(p.read_text())) for p in found]
