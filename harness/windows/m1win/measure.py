"""Command line: `python -m m1win.measure check|calibrate|run|clean`. README.md lists the approvals.

Exit codes: 0 done, 2 refused or broken harness, 4 time limit, 130 Ctrl+C.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import dataclasses
import datetime
import hashlib
import json
import math
import statistics
import sys
import tempfile
import time
import tomllib
import traceback
from collections.abc import Callable
from pathlib import Path

import numpy as np
import pywintypes
import soundfile as sf
import win32api
import win32event
import winerror

from . import analysis, mumble, voicemeeter
from . import coreaudio as ca
from .ending import avoid_crash_reports
from .guard import (
    DefaultsWatch,
    OwnerState,
    Refused,
    Route,
    Sandbox,
    TimeLimit,
    accept_ctrl_c,
    process_alive,
    refuse_store_python,
    route_problems,
)
from .outcome import Invalid
from .server import Server, ServerError, remove_leftovers
from .session import (
    Setup,
    calibrate,
    chirp_train,
    remove_temporary_leftovers,
    run_once,
    temporary_folder,
)
from .timeline import RATE

CLIENT_VERSION = "Mumble version 1.5.939"
CONFIG = Path(__file__).parents[1] / "local.toml"
MAX_REPEATS_PER_CELL, MAX_REPEAT_SHARE = 3, 0.10  # docs/research/03-automated-audio-testing.md, section 7.1
OVERHEAD_SECONDS = 17.0  # estimate per run: start 6, warm-up 5.5, tail 1.5, stop 1, analysis 3
CALIBRATION_SECONDS = 80.0


@dataclasses.dataclass(frozen=True)
class Config:
    route: Route
    client: Path
    speech: Path
    results: Path

    @classmethod
    def read(cls, path: Path, overrides: argparse.Namespace) -> Config:
        values = tomllib.loads(path.read_text(encoding="utf-8")) if path.exists() else {}
        values |= {
            key: value
            for key in ("feed", "mic", "sink", "client", "speech", "results")
            if (value := getattr(overrides, key)) is not None
        }
        missing = [
            key for key in ("feed", "mic", "sink", "client", "speech", "results") if not values.get(key)
        ]
        if missing:
            raise Refused(f"not configured: {', '.join(missing)} (in {path.name} or as arguments)")
        return cls(
            Route(values["feed"], values["mic"], values["sink"]),
            *(Path(values[key]) for key in ("client", "speech", "results")),
        )


def load_speech(path: Path) -> tuple[np.ndarray, int]:
    """The test input of the rig's `mkinput.py`, and how many chirps the analysis finds in it."""
    samples, rate = sf.read(path, dtype="float32", always_2d=True)
    if rate != RATE or samples.shape[1] != 1:
        raise Refused(f"the speech file must be {RATE} Hz mono; make it with the rig's mkinput.py")
    speech = samples[:, 0]
    return speech, _analyse_delayed(speech, 0)["chirps_sent"]


def _analyse_delayed(speech: np.ndarray, delay: int) -> dict:
    late = np.concatenate([np.zeros(delay, np.float32), speech])[: len(speech)]
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "test.wav"
        sf.write(path, np.stack([speech, late], axis=1), RATE, subtype="PCM_16")
        return analysis.analyse(path, quality=False)


def current_route_problems(route: Route) -> list[str]:
    return route_problems(route, {e.id: e for e in ca.inventory()}, ca.default_devices(), ca.sessions)


def client_version(client: Path) -> str:
    """Start the client the way a run does, hidden and in the job, but only to print its version."""
    folder = temporary_folder()
    try:
        (folder / "cfg.json").write_text('{"settings_version": 1}', encoding="utf-8")
        with Sandbox() as sandbox:
            child = sandbox.start(
                mumble.version_arguments(str(client), str(folder)), client.parent, folder / "out"
            )
            if child.wait(20) != 0:
                raise Refused("the client does not run")
        return (folder / "out").read_text(encoding="utf-8", errors="replace").strip()
    finally:
        remove_temporary_leftovers(lambda pid: pid != win32api.GetCurrentProcessId() and process_alive(pid))


def check(config: Config) -> bool:
    """Dry run: everything except opening an audio device and starting clients that do."""

    def client() -> str:
        found = client_version(config.client)
        if found != CLIENT_VERSION:
            raise Refused(f"expected '{CLIENT_VERSION}', found '{found}'")
        return found

    def server() -> str:
        with Server(limit_seconds=120) as running:
            return f"UDP round trips {running.udp_round_trips()}"

    def analyser() -> str:
        chirps = chirp_train(5, np.random.default_rng(1))
        found = _analyse_delayed(chirps, 2400)
        if found["chirps_found"] != 5 or abs(found["delay_ms_median"] - 50) > 0.1:
            raise Refused(f"a delay of 50 ms was measured as {found}")
        return "a known delay of 50 ms is found"

    def speech() -> str:
        samples, chirps = load_speech(config.speech)
        if chirps < 3:
            raise Refused(f"only {chirps} chirps in the speech file")
        return f"{len(samples) / RATE:.1f} s with {chirps} chirps"

    def profiles() -> str:
        for variant in mumble.VARIANTS:
            for role in (mumble.TALKER, mumble.LISTENER):
                mumble.merge(mumble.base_settings("in", "out", role, "db"), mumble.variant_settings(variant))
        return f"{len(mumble.VARIANTS)} variants"

    def route() -> str:
        ca.initialise_com()
        problems = current_route_problems(config.route)
        if problems:
            raise Refused("\n           ".join(problems))
        return "feed, mic and sink are free, virtual, active and nobody's default"

    parts = {
        "client": client,
        "server": server,
        "analysis": analyser,
        "speech": speech,
        "profiles": profiles,
        "route": route,
    }
    passed = True
    with concurrent.futures.ThreadPoolExecutor(len(parts)) as pool:
        for name, future in {name: pool.submit(part) for name, part in parts.items()}.items():
            try:
                print(f"  ok       {name}: {future.result()}")
            except Exception as error:  # noqa: BLE001 - every part reports
                passed = False
                print(f"  NOT OK   {name}: {error}")
    return passed


def schedule(variants: list[str], runs: int, rng: np.random.Generator) -> list[tuple[str, int]]:
    """Every round holds each variant once, in random order, so slow changes on the PC hit all alike."""
    return [(str(variant), number) for number in range(1, runs + 1) for variant in rng.permutation(variants)]


def estimate_seconds(speech_seconds: float, variants: int, runs: int) -> float:
    return CALIBRATION_SECONDS + variants * runs * (speech_seconds + OVERHEAD_SECONDS)


class Repeats:
    """The rule for invalid runs, fixed before the session: at most 3 per cell and 10% of all runs."""

    def __init__(self, total: int) -> None:
        self._limit, self.reasons = math.floor(MAX_REPEAT_SHARE * total), []

    def add(self, cell: str, reason: str) -> None:
        self.reasons.append((cell, reason))
        if sum(1 for other, _ in self.reasons if other == cell) > MAX_REPEATS_PER_CELL:
            raise Refused(f"{cell}: more than {MAX_REPEATS_PER_CELL} invalid runs; the harness is broken")
        if len(self.reasons) > self._limit:
            raise Refused(f"more than {self._limit} invalid runs in this session; the harness is broken")


def summary(results: list[dict]) -> str:
    """One line per variant. A run without output is a failed output: it counts, and hides nothing."""
    lines = [f"{'variant':<12} runs  no output   median ms   run medians min-max   dropout frames   gain dB"]
    for variant in dict.fromkeys(result["variant"] for result in results):
        group = [result for result in results if result["variant"] == variant]
        heard = [result for result in group if "delay_ms_median" in result]
        line = f"{variant:<12} {len(group):>4} {len(group) - len(heard):>10}"
        if heard:
            medians = [result["delay_ms_median"] for result in heard]
            line += (
                f" {statistics.median(medians):>11.1f} {min(medians):>13.1f} - {max(medians):<7.1f}"
                f" {sum(result['dropout_frames'] for result in heard):>12}"
                f" {statistics.median(result['gain_db_active'] for result in heard):>11.1f}"
            )
        lines.append(line)
    return "\n".join(lines)


def run_series(config: Config, arguments: argparse.Namespace, folder: Path, watch: DefaultsWatch) -> None:
    seed = arguments.seed if arguments.seed is not None else int(time.time())
    rng = np.random.default_rng(seed)
    speech, chirps = load_speech(config.speech)
    conditions = (
        f"client=1.5.939 server=1.5.939 bandwidth={arguments.server_bandwidth} server_verified=yes "
        f"speech={hashlib.sha256(speech.tobytes()).hexdigest()[:12]} os=windows"
    )
    setup = Setup(
        config.route, config.client, speech, chirps, conditions, arguments.show_windows, arguments.quality
    )
    plan = schedule(arguments.variants, arguments.runs, rng)
    repeats, results = Repeats(len(plan)), []
    print(f"seed {seed}, {len(plan)} runs, results in {folder}")
    print("calibration:", json.dumps(calibrate(config.route, folder / "calibration-start", rng, watch)))
    try:
        with Server(bandwidth=arguments.server_bandwidth) as server:
            print("server UDP:", server.udp_round_trips())
            for variant, number in plan:
                for attempt in range(MAX_REPEATS_PER_CELL + 1):
                    name = f"{variant}-{number:02}" + (f"-repeat{attempt}" if attempt else "")
                    try:
                        result = run_once(setup, server, variant, folder / name, rng, watch)
                    except Invalid as reason:
                        print(f"{name}: INVALID, {reason}", flush=True)
                        repeats.add(variant, str(reason))
                        continue
                    results.append(result)
                    print(
                        f"{name}: {result.get('delay_ms_median')} ms, "
                        f"chirps {result['chirps_found']}/{chirps}, "
                        f"dropout frames {result.get('dropout_frames')}",
                        flush=True,
                    )
                    break
        print("calibration:", json.dumps(calibrate(config.route, folder / "calibration-end", rng, watch)))
    finally:
        if results:
            print(summary(results))
        print(f"invalid runs: {len(repeats.reasons)}")
        (folder / "session.json").write_text(
            json.dumps(
                {"seed": seed, "plan": plan, "invalid": repeats.reasons, "conditions": conditions}, indent=1
            )
        )


def with_sound(config: Config, arguments: argparse.Namespace) -> None:
    """The guarded part: refuses first, watches during, and compares the PC's settings afterwards."""
    if not arguments.owner_agreed:
        raise Refused("this plays and records sound; agree on a time with the owner, then add --owner-agreed")
    problems = current_route_problems(config.route)
    if problems:
        raise Refused("this route may not be used:\n  " + "\n  ".join(problems))
    if client_version(config.client) != CLIENT_VERSION:
        raise Refused(f"the client is not {CLIENT_VERSION}")
    seconds = CALIBRATION_SECONDS
    if arguments.command == "run":
        seconds = estimate_seconds(sf.info(config.speech).duration, len(arguments.variants), arguments.runs)
    limit = 60 * arguments.limit_minutes if arguments.limit_minutes else 1.5 * seconds + 300
    print(f"expected {seconds / 60:.0f} minutes, stops by itself after {limit / 60:.0f}")
    folder = config.results / datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    folder.mkdir(parents=True)
    before, mixer, watch = OwnerState.read(), voicemeeter.routing(), DefaultsWatch()
    timer = TimeLimit(limit)
    try:
        if arguments.command == "run":
            run_series(config, arguments, folder, watch)
        else:
            print(
                json.dumps(
                    calibrate(config.route, folder / "calibration", np.random.default_rng(), watch), indent=1
                )
            )
    finally:
        timer.cancel()
        changes = before.differences(OwnerState.read())
        if mixer != voicemeeter.routing():
            changes.append("Voicemeeter's settings changed")
        print("audio settings of this PC: " + ("; ".join(changes) if changes else "unchanged"))


def clean() -> None:
    """Remove what a killed harness could have left: a container, profile folders. Never clients."""
    print("containers removed:", remove_leftovers(process_alive) or "none")
    print("profile folders removed:", remove_temporary_leftovers(process_alive) or "none")


def only_one():
    mutex = win32event.CreateMutex(None, False, "Local\\brmble-m1win")
    if win32api.GetLastError() == winerror.ERROR_ALREADY_EXISTS:
        raise Refused("another measurement is running")
    return mutex


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="python -m m1win.measure", description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=("check", "calibrate", "run", "clean"))
    parser.add_argument("--config", type=Path, default=CONFIG)
    for name in ("feed", "mic", "sink", "client", "speech", "results"):
        parser.add_argument(f"--{name}")
    parser.add_argument("--variants", nargs="+", default=list(mumble.VARIANTS), choices=mumble.VARIANTS)
    parser.add_argument("--runs", type=int, default=20, help="per variant")
    parser.add_argument("--server-bandwidth", type=int, default=558000)
    parser.add_argument("--seed", type=int)
    parser.add_argument("--limit-minutes", type=float)
    parser.add_argument("--quality", action="store_true", help="also ViSQOL, if it is installed")
    parser.add_argument("--show-windows", action="store_true", help="do not hide the clients")
    parser.add_argument(
        "--owner-agreed", action="store_true", help="the owner agreed to sound at this moment"
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    arguments = _parser().parse_args(argv)
    sys.stdout.reconfigure(line_buffering=True)  # nothing is lost when the time limit ends us
    avoid_crash_reports()
    ca.initialise_com()
    accept_ctrl_c()
    return reporting_failures(lambda: _command(arguments))


def _command(arguments: argparse.Namespace) -> int:
    refuse_store_python()
    mutex = only_one()  # noqa: F841 - held until the end
    if arguments.command == "clean":
        clean()
        return 0
    config = Config.read(arguments.config, arguments)
    if arguments.quality and not analysis.quality_available():
        raise Refused("--quality needs the package visqol")
    if arguments.command == "check":
        return 0 if check(config) else 2
    with_sound(config, arguments)
    return 0


def reporting_failures(action: Callable[[], int]) -> int:
    """Exit code of a command. Code 1 means a failed gate in this project, never a broken harness."""
    try:
        return action()
    except (Refused, Invalid, ServerError, pywintypes.error, OSError) as error:
        print(f"refused: {error}", file=sys.stderr)
        return 2
    except KeyboardInterrupt:
        print("stopped by Ctrl+C; everything we started is closed", file=sys.stderr)
        return 130
    except Exception:  # noqa: BLE001
        traceback.print_exc()
        return 2


if __name__ == "__main__":
    sys.exit(main())
