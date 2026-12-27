"""One run with two official clients, and the calibration of the route without them. Plays and records."""

from __future__ import annotations

import contextlib
import dataclasses
import itertools
import json
import os
import shutil
import tempfile
import time
from collections.abc import Callable, Iterator
from pathlib import Path

import numpy as np
import soundfile as sf
import win32process
from scipy.signal import chirp

from . import analysis, brmble, mumble
from . import coreaudio as ca
from .away import system_times
from .ending import makes_crash_reports
from .guard import Child, DefaultsWatch, Refused, Route, Sandbox, missing_endpoints
from .outcome import ClientFailed, Invalid
from .server import HOST, Server, ServerError
from .streams import Line, Recorder, Relay
from .timeline import RATE, Block, ClockError, align

WARM_UP_SECONDS = (3.0, 8.0)
START_LIMIT_SECONDS = 40
TAIL_SECONDS = 1.0
MAX_SYSTEM_LOAD = 0.5  # share of the whole PC; above it a run says more about the other programs
MOST_LOST = 2  # of 100 packets on this PC, half of what `VoiceMeter` lets a client miss
QUIET_DBFS = -70.0
TEMPORARY = Path(tempfile.gettempdir()) / "brmble-m1win-profiles"
MARK = "made-by-brmble-m1win"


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
    """Load of the clients in cores, and of the PC as a share, since the start.

    `others_share` is without our clients: a client that keeps the PC busy itself is no excuse for its result.
    """

    def __init__(self, sandbox: Sandbox, children: dict[str, Child]) -> None:
        self._sandbox, self._children = sandbox, children
        self._start = self._read()

    def _read(self) -> tuple[float, dict[str, float], int, int, int]:
        idle, total = system_times()
        used = {}
        for role, child in self._children.items():
            times = win32process.GetProcessTimes(child.handle)
            used[role] = (times["KernelTime"] + times["UserTime"]) / 1e7
        return time.perf_counter(), used, idle, total, self._sandbox.processor_time()

    def read(self) -> dict:
        (then, before, *start), (now, after, *end) = self._start, self._read()
        idle, total, ours = (late - early for early, late in zip(start, end, strict=True))
        load = {f"{role}_cores": round((after[role] - before[role]) / (now - then), 4) for role in after}
        share = 1 - idle / max(1, total)
        others = max(0.0, share - ours / max(1, total))
        return load | {"system_share": round(share, 3), "others_share": round(others, 3)}


@contextlib.contextmanager
def others_load(sandbox: Sandbox, load: dict) -> Iterator[None]:
    """Fills `load` when the clients are about to end, also when one of them failed."""
    meter = CpuMeter(sandbox, {})
    try:
        yield
    finally:
        load |= meter.read()


def temporary_folder() -> Path:
    """A folder for throw-away profiles, inside one folder of our own and with a mark that we made it."""
    TEMPORARY.mkdir(exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix="run-", dir=TEMPORARY))
    (folder / MARK).write_text(f"{MARK} {os.getpid()}", encoding="utf-8")
    return folder


def remove_temporary_leftovers(owner_alive) -> list[str]:
    """Remove profile folders of a harness that was killed: only marked ones, in our own folder."""
    removed = []
    for mark in TEMPORARY.glob(f"run-*/{MARK}"):
        name, _, pid = mark.read_text(encoding="utf-8").partition(" ")
        if name == MARK and pid.isdigit() and not owner_alive(int(pid)):
            remove_profiles(mark.parent)
            removed.append(mark.parent.name)
    return removed


def remove_profiles(folder: Path, seconds: float = 5) -> None:
    """Every file that a client wrote. One that just ended can hold on to a file for a moment."""
    deadline = time.monotonic() + seconds
    while folder.exists():
        shutil.rmtree(folder, ignore_errors=True)
        if folder.exists():
            if time.monotonic() > deadline:
                raise Refused(f"could not remove {folder.name}, which holds the files of a client")
            time.sleep(0.1)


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


def watch_clients(sandbox: Sandbox, children: dict[str, Child], route: Route, watch: DefaultsWatch) -> None:
    """Called often while the clients run. `Refused` ends the session, `ClientFailed` only this run."""
    if gone := missing_endpoints(route):
        raise Refused(f"{', '.join(gone)}: the device is gone, so Mumble would take the default; stopped")
    wrong = strays(children, route)
    if wrong:
        raise Refused(f"{', '.join(wrong)} opened a device outside the test route; stopped at once")
    watch.check()
    for role, child in children.items():
        if not child.running:
            raise ClientFailed(f"{role} ended by itself with code {child.wait(0)}")
    dialogs = unexpected_windows([title for _, title, _ in sandbox.windows()])
    if dialogs:
        raise ClientFailed(f"{len(dialogs)} unexpected window(s)")


def verify_server(server: Server) -> None:
    try:
        server.verify()
    except (ServerError, OSError) as error:
        raise Invalid(f"the server: {error}") from error


def excuse(server: Server, others_share: float) -> str:
    """Why a run in which a client failed says nothing about that client. Empty if it does.

    Only what can be shown counts: other programs that took the PC, or our own server that does not work.
    """
    if others_share > MAX_SYSTEM_LOAD:
        return f"other programs kept the PC {others_share:.0%} busy"
    try:
        verify_server(server)
        lost = server.udp_round_trips(100)["lost"]
    except (Invalid, ServerError, OSError) as error:
        return str(error)
    if lost > MOST_LOST:
        return f"{lost} of 100 packets were lost on the way to our own server and back"
    return ""


def client_command(setup, server: Server, variant: str, role: str, folder: Path) -> tuple[list[str], Path]:
    """The command line of a client, and the folder to start it in. Makes its profile, if it needs one."""
    route, volume = setup.route, getattr(setup, "volume", 1.0)
    if variant == brmble.VARIANT:
        address, device = (HOST, server.port), route.mic if role == mumble.TALKER else route.sink
        command = brmble.arguments(
            setup.brmble,
            role,
            address,
            server.certificate_sha256,
            device,
            volume,
            setup.loudest,
            setup.imagined,
        )
        return command, setup.brmble.parent
    mumble.write_profile(
        folder,
        role,
        variant,
        route.mic,
        route.sink,
        HOST,
        server.port,
        server.certificate_sha1,
        plugin=getattr(setup, "plugin", None),
        volume=volume if role == mumble.LISTENER else 1.0,
    )
    command = mumble.arguments(str(setup.client), str(folder), role, HOST, server.port, server.password)
    return command, setup.client.parent


def start_clients(
    setup: Setup,
    server: Server,
    variant: str,
    sandbox: Sandbox,
    profiles: Path,
    watch: DefaultsWatch,
    started: Callable[[str, Child], None] = lambda role, child: None,
) -> dict[str, Child]:
    """Start both clients and wait until they are on the server. `started` runs right after each start."""
    route, before, children = setup.route, server.joined(), {}
    for role in (mumble.TALKER, mumble.LISTENER):
        command, place = client_command(setup, server, variant, role, profiles / role)
        watch_clients(sandbox, children, route, watch)  # right before and right after the start
        # Only the talker replaces its microphone. The listener has none, and must not touch those notes.
        without = () if role == mumble.TALKER else ("M1WIN_SHARED",)
        children[role] = sandbox.start(command, place, profiles / f"{role}.out", without)
        watch.ours.add(children[role].pid)
        watch_clients(sandbox, children, route, watch)
        started(role, children[role])
    deadline = time.monotonic() + START_LIMIT_SECONDS
    while True:
        now = server.joined()
        absent = [role for role in children if now[role] <= before[role]]
        if not absent:
            break
        watch_clients(sandbox, children, route, watch)
        if time.monotonic() > deadline:
            raise ClientFailed(f"{', '.join(absent)} did not connect within {START_LIMIT_SECONDS} s")
        watch.pause(0.2)
    require_no_crash_reports(children)
    return children


def require_no_crash_reports(children: dict[str, Child]) -> None:
    """They inherited this, but can change it themselves."""
    for last in (False, True):
        if not any(makes_crash_reports(child.handle) for child in children.values()):
            return
        if not last:
            time.sleep(1)  # loading a library can change this for a moment
    raise Refused("a client would let Windows write its memory to disk when it crashes; stopped")


class VoiceMeter:
    """Voice packets at the server. Over TCP they would not count here, and the delay would mean nothing."""

    def __init__(self, server: Server, variant: str) -> None:
        if variant == brmble.VARIANT:
            self.expected = float(brmble.PACKETS_PER_SECOND)
        else:
            network = mumble.variant_settings(variant).get("network", {})
            self.expected = 100 / network.get("frames_per_packet", mumble.DEFAULT_FRAMES_PER_PACKET)
        self._server = server
        self._first = self._last = self._read()

    def _read(self) -> tuple[float, tuple[int, int]]:
        before = time.perf_counter()
        counters = self._server.udp_datagrams()
        return (before + time.perf_counter()) / 2, counters

    def check(self, share: float = 0.85) -> list[float]:
        """Rates in and out since the last check. The time of a reading is only known to about 0.2 s."""
        now = self._read()
        rates = self._rates(self._last, now, share)
        self._last = now
        return rates

    def finish(self) -> dict:
        self.check()
        return {"expected": self.expected, "in_out": self._rates(self._first, self._last, 0.95)}

    def _rates(self, first, last, share: float) -> list[float]:
        rates = [round((b - a) / (last[0] - first[0]), 1) for a, b in zip(first[1], last[1], strict=True)]
        if min(rates) < share * self.expected:
            raise ClientFailed(f"voice did not go over UDP: {rates} of {self.expected:g} packets per second")
        return rates


def run_once(
    setup: Setup, server: Server, variant: str, folder: Path, rng: np.random.Generator, watch: DefaultsWatch
) -> dict:
    """Fresh clients, random warm-up, one playback of the test speech. Returns and stores the result."""
    folder.mkdir(parents=True)
    verify_server(server)
    route, profiles = setup.route, temporary_folder()
    warm_up, offset = float(rng.uniform(*WARM_UP_SECONDS)), int(rng.integers(0, 2 * RATE // 100))
    ticks, load = itertools.count(), {}
    try:
        with Sandbox(setup.visible) as sandbox, Line(route.feed) as line, others_load(sandbox, load):
            children = start_clients(setup, server, variant, sandbox, profiles, watch)
            watch.pause(warm_up)
            watch_clients(sandbox, children, route, watch)
            voice, cpu = VoiceMeter(server, variant), CpuMeter(sandbox, children)
            with Recorder(route.mic) as mic, Recorder(route.sink, loopback=True) as out:
                line.play(np.concatenate([np.zeros(offset, np.float32), setup.speech]))
                while not line.finished.wait(0.5):
                    watch_clients(sandbox, children, route, watch)
                    if next(ticks) % 10 == 9:
                        voice.check()
                watch.pause(TAIL_SECONDS)
            used, packets = cpu.read(), voice.finish()
            verify_server(server)
            engine = {
                name: ca.endpoint(device).current_frames
                for name, device in (("mic", route.mic), ("sink", route.sink))
            }
        logs = {}
        for role in children:
            text = (profiles / role / "Console.txt").read_text(encoding="utf-8", errors="replace")
            logs[role] = mumble.parse_log(text)
        if any(log["fell_back_to_default_device"] for log in logs.values()):
            raise Refused("a client fell back to the default device; stopped")
    except ClientFailed as failure:
        if why := excuse(server, load["others_share"]):
            raise Invalid(f"{why}; a client failed: {failure}") from failure
        result = {"variant": variant, "failed": str(failure), "chirps_sent": setup.chirps, "chirps_found": 0}
        (folder / "result.json").write_text(json.dumps(result), encoding="utf-8")
        return result
    finally:
        remove_profiles(profiles)
    windows = {
        "engine_frames": engine,
        "cpu": used,
        "clients": logs,
        "feed_starved": line.starved,
        "udp_per_second": packets,
        "warm_up_s": round(warm_up, 3),
        "offset_samples": offset,
        "own_server_verified": True,  # before and after the recording, see Server.verify
    }
    result = _store(folder, mic.blocks, out.blocks, setup.quality)
    result |= {"variant": variant, "windows": windows}
    problems = invalid_reasons(result, setup.chirps)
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
    result = analysis.analyse(folder / "rec.wav", quality) | {"clock": clock}
    del result["file"]  # a path holds a user name
    return result


def invalid_reasons(result: dict, chirps: int) -> list[str]:
    """Faults of the harness or the PC. Delay, dropouts and quality of the client are never a reason."""
    windows, problems = result["windows"], []
    if any(result["clock"]["gaps"]):
        problems.append(f"the recording has gaps {result['clock']['gaps']}")
    if windows["feed_starved"]:
        problems.append("the test speech was interrupted")
    if result["chirps_sent"] != chirps:
        problems.append(f"{result['chirps_sent']} of {chirps} chirps reached the microphone")
    if windows["cpu"]["others_share"] > MAX_SYSTEM_LOAD:
        problems.append(f"other programs kept the PC {windows['cpu']['others_share']:.0%} busy")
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
