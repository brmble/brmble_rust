"""One run with two official clients, and the calibration of the route without them. Plays and records."""

from __future__ import annotations

import ctypes
import dataclasses
import json
import os
import shutil
import tempfile
import time
from pathlib import Path

import numpy as np
import soundfile as sf
import win32process
from scipy.signal import chirp

from . import analysis, mumble
from . import coreaudio as ca
from .guard import Child, DefaultsWatch, Refused, Route, Sandbox
from .server import HOST, Server, WrongServer
from .streams import Line, Recorder, Relay
from .timeline import RATE, Block, ClockError, align

WARM_UP_SECONDS = (3.0, 8.0)
START_LIMIT_SECONDS = 40
TAIL_SECONDS = 1.0
MAX_SYSTEM_LOAD = 0.5  # share of the whole PC; above it a run says more about the other programs
QUIET_DBFS = -70.0
TEMPORARY = "m1win-"


class Invalid(RuntimeError):
    """A cause outside the client under test spoiled the run. Only this allows a repeat, never the result."""


@dataclasses.dataclass(frozen=True)
class Setup:
    route: Route
    client: Path
    speech: np.ndarray
    chirps: int
    conditions: str  # what must be equal for runs to be compared
    visible: bool
    quality: bool


class CpuMeter:
    """Load of the clients in cores, and of the whole PC as a share, since the start."""

    def __init__(self, children: dict[str, Child]) -> None:
        self._children = children
        self._start = self._read()

    def _read(self) -> tuple[float, dict[str, float], int, int]:
        idle, kernel, user = (ctypes.c_uint64() for _ in range(3))
        ctypes.windll.kernel32.GetSystemTimes(ctypes.byref(idle), ctypes.byref(kernel), ctypes.byref(user))
        used = {}
        for role, child in self._children.items():
            times = win32process.GetProcessTimes(child.handle)
            used[role] = (times["KernelTime"] + times["UserTime"]) / 1e7
        return time.perf_counter(), used, idle.value, kernel.value + user.value  # kernel includes idle

    def read(self) -> dict:
        (then, before, idle_0, total_0), (now, after, idle_1, total_1) = self._start, self._read()
        load = {f"{role}_cores": round((after[role] - before[role]) / (now - then), 4) for role in after}
        return load | {"system_share": round(1 - (idle_1 - idle_0) / max(1, total_1 - total_0), 3)}


def temporary_folder() -> Path:
    return Path(tempfile.mkdtemp(prefix=f"{TEMPORARY}{os.getpid()}-"))


def remove_temporary_leftovers(owner_alive) -> list[str]:
    """Remove profile folders of a harness that was killed. The process id is part of the name."""
    removed = []
    for folder in Path(tempfile.gettempdir()).glob(f"{TEMPORARY}*-*"):
        pid = folder.name.removeprefix(TEMPORARY).split("-")[0]
        if folder.is_dir() and pid.isdigit() and not owner_alive(int(pid)):
            shutil.rmtree(folder, ignore_errors=True)
            removed.append(folder.name)
    return removed


def strays(children: dict[str, Child], route: Route) -> list[str]:
    """Clients with a running stream on a device that is not theirs, such as the owner's microphone."""
    roles = {child.pid: role for role, child in children.items()}
    return [
        roles[pid]
        for device in ca.active_ids()
        if device not in (route.mic, route.sink)
        for pid, state in ca.sessions(device)
        if state == "active" and pid in roles
    ]


def unexpected_windows(titles: list[str]) -> list[str]:
    return [title or "(no title)" for title in titles if not title.startswith("Mumble | m1win-")]


def _watch(sandbox: Sandbox, children: dict[str, Child], route: Route, watch: DefaultsWatch) -> None:
    """Called often while the clients run. `Refused` ends the session, `Invalid` only this run."""
    wrong = strays(children, route)
    if wrong:
        raise Refused(f"{', '.join(wrong)} opened a device outside the test route; stopped at once")
    watch.check()
    for role, child in children.items():
        if not child.running:
            raise Invalid(f"{role} ended by itself with code {child.wait(0)}")
    dialogs = unexpected_windows([title for _, title, _ in sandbox.windows()])
    if dialogs:
        raise Invalid(f"unexpected window: {dialogs}")


def _verify(server: Server) -> None:
    try:
        server.verify()
    except WrongServer as error:
        raise Invalid(str(error)) from error


def _start_clients(
    setup: Setup, server: Server, variant: str, sandbox: Sandbox, profiles: Path, watch: DefaultsWatch
) -> dict[str, Child]:
    route, before, children = setup.route, server.joined(), {}
    for role in (mumble.TALKER, mumble.LISTENER):
        folder = profiles / role
        mumble.write_profile(
            folder, role, variant, route.mic, route.sink, HOST, server.port, server.certificate_sha1
        )
        command = mumble.arguments(str(setup.client), str(folder), role, HOST, server.port, server.password)
        children[role] = sandbox.start(command, setup.client.parent, profiles / f"{role}.out")
        _watch(sandbox, children, route, watch)
    deadline = time.monotonic() + START_LIMIT_SECONDS
    while any(server.joined()[role] <= before[role] for role in children):
        _watch(sandbox, children, route, watch)
        if time.monotonic() > deadline:
            raise Invalid("the clients did not connect in time")
        time.sleep(0.2)
    return children


def run_once(
    setup: Setup, server: Server, variant: str, folder: Path, rng: np.random.Generator, watch: DefaultsWatch
) -> dict:
    """Fresh clients, random warm-up, one playback of the test speech. Returns and stores the result."""
    folder.mkdir(parents=True)
    _verify(server)
    route, profiles = setup.route, temporary_folder()
    warm_up, offset = float(rng.uniform(*WARM_UP_SECONDS)), int(rng.integers(0, 2 * RATE // 100))
    try:
        with Sandbox(setup.visible) as sandbox, Line(route.feed) as line:
            children = _start_clients(setup, server, variant, sandbox, profiles, watch)
            time.sleep(warm_up)
            _watch(sandbox, children, route, watch)
            datagrams, cpu = server.udp_datagrams(), CpuMeter(children)
            with Recorder(route.mic) as mic, Recorder(route.sink, loopback=True) as out:
                line.play(np.concatenate([np.zeros(offset, np.float32), setup.speech]))
                while not line.finished.wait(0.5):
                    _watch(sandbox, children, route, watch)
                time.sleep(TAIL_SECONDS)
            load = cpu.read()
            _verify(server)
            packets = [b - a for a, b in zip(datagrams, server.udp_datagrams(), strict=True)]
            engine = {
                name: ca.endpoint(device).current_frames
                for name, device in (("mic", route.mic), ("sink", route.sink))
            }
        logs = {}
        for role in children:
            text = (profiles / role / "Console.txt").read_text(encoding="utf-8", errors="replace")
            (folder / f"{role}.log").write_text(text, encoding="utf-8")
            logs[role] = mumble.parse_log(text)
        if any(log["fell_back_to_default_device"] for log in logs.values()):
            raise Refused("a client fell back to the default device; stopped")
    finally:
        shutil.rmtree(profiles, ignore_errors=True)
    windows = {
        "engine_frames": engine,
        "cpu": load,
        "clients": logs,
        "feed_starved": line.starved,
        "udp_in_out": packets,
        "warm_up_s": round(warm_up, 3),
        "offset_samples": offset,
        "own_server_verified": True,  # before and after the recording, see Server.verify
    }
    seconds = len(setup.speech) / RATE
    result = _store(folder, mic.blocks, out.blocks, setup.quality)
    result |= {"variant": variant, "windows": windows}
    problems = invalid_reasons(result, setup.chirps, seconds)
    (folder / "facts.json").write_text(json.dumps(result, indent=1), encoding="utf-8")
    if problems:
        raise Invalid("; ".join(problems))
    analysis.write_group(folder, result, f"variant={variant} {setup.conditions} engine={engine}")
    return result


def _store(folder: Path, left: list[Block], right: list[Block], quality: bool = False) -> dict:
    stamps = {
        name: [(b.time, len(b.samples), b.discontinuity, b.bad_time) for b in blocks]
        for name, blocks in (("left", left), ("right", right))
    }
    np.savez_compressed(folder / "stamps.npz", **stamps)  # the raw evidence for every clock decision
    try:
        stereo, clock = align(left, right)
    except ClockError as error:
        raise Invalid(f"clock: {error}") from error
    sf.write(folder / "rec.wav", stereo, RATE, subtype="PCM_16")
    return analysis.analyse(folder / "rec.wav", quality) | {"clock": clock}


def invalid_reasons(result: dict, chirps: int, seconds: float) -> list[str]:
    """Faults of the harness or the PC. Delay, dropouts and quality of the client are never a reason."""
    windows, problems = result["windows"], []
    if any(result["clock"]["gaps"]):
        problems.append(f"the recording has gaps {result['clock']['gaps']}")
    if windows["feed_starved"]:
        problems.append("the test speech was interrupted")
    if result["chirps_sent"] != chirps:
        problems.append(f"{result['chirps_sent']} of {chirps} chirps reached the microphone")
    if windows["cpu"]["system_share"] > MAX_SYSTEM_LOAD:
        problems.append(f"the PC was busy ({windows['cpu']['system_share']:.0%})")
    if min(windows["udp_in_out"]) < 40 * seconds:  # at most 2 frames of 10 ms per packet, so 50 per second
        problems.append(f"voice did not go over UDP (datagrams {windows['udp_in_out']})")
    return problems


def chirp_train(count: int, rng: np.random.Generator) -> np.ndarray:
    """The rig's chirp, more than a second apart, at random phases of the 10 ms engine period."""
    n = RATE // 25
    tone = 0.5 * chirp(np.arange(n) / RATE, 300, 0.04, 8000) * np.hanning(n)
    parts = []
    for _ in range(count):
        parts += [np.zeros(int(1.3 * RATE) + int(rng.integers(0, 960))), tone]
    return np.concatenate([*parts, np.zeros(RATE // 2)]).astype(np.float32)


def _level(blocks: list[Block]) -> float:
    if not blocks:
        return -200.0
    return float(10 * np.log10(np.mean(np.concatenate([block.samples for block in blocks]) ** 2) + 1e-20))


def calibrate(
    route: Route, folder: Path, rng: np.random.Generator, watch: DefaultsWatch, count: int = 12
) -> dict:
    """What the route itself does, without Mumble. Also proves that it carries sound at all."""
    folder.mkdir(parents=True)
    report: dict = {}

    def keep(name: str, left: list[Block], right: list[Block]) -> dict:
        (folder / name).mkdir()
        result = _store(folder / name, left, right)
        if result["chirps_found"] < count:
            raise Refused(
                f"{name}: only {result['chirps_found']} of {count} chirps arrived; this route does not work"
            )
        watch.check()
        return {
            key: result[key]
            for key in (
                "delay_ms_median",
                "delay_ms_min",
                "delay_ms_max",
                "gain_db_active",
                "dropout_frames",
                "clock",
            )
        }

    def play(line: Line) -> None:
        line.play(chirp_train(count, rng))
        while not line.finished.wait(0.5):
            watch.check()
        time.sleep(TAIL_SECONDS)

    with Line(route.feed) as line:
        with Recorder(route.mic) as idle:
            time.sleep(1.5)
        report["mic_idle_dbfs"] = round(_level(idle.blocks), 1)
        if report["mic_idle_dbfs"] > QUIET_DBFS:
            raise Refused(
                f"something else is audible on the virtual microphone ({report['mic_idle_dbfs']} dBFS)"
            )
        with Recorder(route.feed, loopback=True) as played, Recorder(route.mic) as mic:
            play(line)
        report["cable"] = keep("cable", played.blocks, mic.blocks)
        with (
            Relay(route.mic, route.sink) as relay,
            Recorder(route.mic) as mic,
            Recorder(route.sink, loopback=True) as out,
        ):
            play(line)
        report["floor"] = keep("floor", mic.blocks, out.blocks) | {
            "input_buffer": relay.input_buffer,
            "output_buffer": relay.output_buffer,
            "underruns": relay.underruns,
        }
    with Line(route.sink) as line, Recorder(route.sink, loopback=True) as out:
        play(line)
        early = 0.05  # the analysis looks forward only, and the recording may be ahead of the device clock
        blocks = line.blocks(shift=-early)
    bias = keep("loopback", blocks, out.blocks)
    report["loopback"] = {
        "recorded_after_played_ms": round(bias["delay_ms_median"] - 1000 * early, 2),
        "spread_ms": round(bias["delay_ms_max"] - bias["delay_ms_min"], 2),
    }
    (folder / "calibration.json").write_text(json.dumps(report, indent=1), encoding="utf-8")
    return report
