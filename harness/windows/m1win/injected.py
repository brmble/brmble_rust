"""Delay of official Mumble on real devices, with a test signal that a plugin puts in the microphone frames.

`python -m m1win.injected check|calibrate|run`. For a PC without a recording device that we can play into.
The talker's client records the real microphone. Our plugin replaces that sound by quiet noise bursts, right
before the encoder, and notes when. We record when each packet of the microphone was taken, and by loopback
what the listener's client plays. The delay runs from the time of the packet to the time of the loopback.

The plugin sits after Mumble's own sound processing. That part of the delay is measured separately, on the
library of the released client, and added (`processing_ms`).

The talker cannot connect before the plugin demonstrably replaces every frame, and is cut off when it stops
doing so (`link.py`). No sound of the microphone is kept. This route measures delay and nothing else.
"""

from __future__ import annotations

import argparse
import contextlib
import dataclasses
import datetime
import json
import os
import sys
import time
import tomllib
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path

import numpy as np
import pywintypes
import win32process

from . import brmble, ending, mumble, outside, voicemeeter
from . import coreaudio as ca
from .away import (
    AwayWatch,
    QuietSign,
    RecentItems,
    active_sessions,
    idle_seconds,
    owner_device_problems,
    program,
    wait_for_quiet,
)
from .bursts import (
    LOUDEST_DBFS,
    PROCESSING_PACKETS,
    Found,
    Unclear,
    as_recorded,
    delays,
    describe,
    match,
    packets_between,
    processing_delay,
    signal,
    sound_lost,
)
from .guard import Child, OwnerState, Refused, Route, Sandbox, TimeLimit, accept_ctrl_c, refuse_store_python
from .link import STALL_SECONDS, PluginMemory, PluginWatch, wait_for_proof
from .measure import CLIENT_VERSION, CONFIG, Repeats, client_version, only_one, reporting_failures
from .outcome import ClientFailed, Invalid
from .server import Server
from .session import (
    MAX_SYSTEM_LOAD,
    WARM_UP_SECONDS,
    CpuMeter,
    VoiceMeter,
    excuse,
    others_load,
    remove_profiles,
    start_clients,
    temporary_folder,
    verify_server,
    watch_clients,
)
from .streams import COUNTER_FREQUENCY, Line, PacketClock, Recorder, Relay, performance_counter
from .timeline import RATE, TIMING_BUDGET_MS, Block, ClockError, align

RECORD_SECONDS = 20
KNOWN_STEP = 1776  # samples, 37 ms: not a multiple of the 10 ms engine period
HIGHEST_START_LOAD = 0.25
LOOPBACK_LIMIT_MS = 5.0  # between the loopback and the playback clock: half a packet
PAUSE_MS = 5.0  # less than one period of the engine, and far more than time stamps are off
STEADY_MS = 2.0  # how late our own clock of the microphone may be, as a median of a part of the run
LEAST_PLAYED = 0.95  # of the recording
CUT_OFF_CODE = 4242  # of a talker that we ended ourselves


@dataclasses.dataclass(frozen=True)
class InjectedSetup:
    """What `session.start_clients` needs, without a feed: nobody plays to the talker."""

    route: Route
    client: Path
    plugin: Path
    brmble: Path | None = None  # the program in `brmble/`, for the variant of that name
    volume: float = 1.0  # of the listener
    imagined: bool = False  # Brmble gets devices that do not exist, for a dry run

    @property
    def loudest(self) -> float:
        """The hard limit for every sample at the loudspeaker, where full scale is 1."""
        return self.volume * 10 ** (LOUDEST_DBFS / 20)


def aligned(
    left: list[Block], right: list[Block], playing: type[RuntimeError] = Invalid
) -> tuple[np.ndarray, np.ndarray, dict]:
    """Both on one clock. A gap or a pause in what the loudspeaker played raises `playing`."""
    try:
        stereo, clock = align(left, right)
    except ClockError as error:
        # A pause disturbs the clock too, and then it is not the clock that is to blame.
        if (pause := longest_pause(right)) > PAUSE_MS:
            raise playing(f"the loudspeaker played nothing for {pause:.0f} ms") from error
        raise Invalid(f"clock: {error}") from error
    before, after = clock["gaps"]
    if before:
        raise Invalid(f"our own recording of the microphone has {before} gaps")
    if after:
        raise playing(f"what the loudspeaker played has {after} gaps")
    return stereo[:, 0], stereo[:, 1], clock


def longest_pause(blocks: list[Block]) -> float:
    """In ms: how much more time than sound there is between two blocks. A single wrong time stamp is none."""
    lengths = np.array([len(block.samples) for block in blocks])
    late = np.array([block.time for block in blocks]) - (np.cumsum(lengths) - lengths) / RATE
    steps = [late[at : at + 5].min() - late[max(0, at - 5) : at].max() for at in range(1, len(late))]
    return 1000 * max(0.0, *steps, 0.0)


@contextmanager
def plugin_environment(plugin: Path, shared: str, password: str = "", loudest: float = 1.0) -> Iterator[None]:
    """What the clients inherit. The first one lets Mumble find our plugin outside its own folder.

    The password is for Brmble. Mumble gets it on its command line. `loudest` is the other way around.
    """
    values = {
        "MUMBLE_VERSION_ROOT": str(plugin.parents[1]),
        "M1WIN_SHARED": shared,
        "BRMBLE_PASSWORD": password,
        "M1WIN_LOUDEST": f"{loudest:.9f}",
    }
    os.environ.update(values)
    try:
        yield
    finally:
        for name in values:
            os.environ.pop(name, None)


def matched(
    handled: np.ndarray, clock: PacketClock, frames: type[RuntimeError] = Invalid
) -> tuple[np.ndarray, np.ndarray, dict]:
    """Which packet is in which frame. Raises `frames` if they do not fit and it is not our own clock."""
    if len(clock.packets) < 100:
        raise Invalid(f"only {len(clock.packets)} packets of the microphone")
    if why := unsteady(clock):
        raise Invalid(why)
    try:
        return match(np.asarray(handled), np.asarray(clock.arrived))
    except Unclear as error:
        raise frames(str(error)) from error


def unsteady(clock: PacketClock) -> str:
    """What was wrong with the microphone or with our own clock of its packets. No client can cause this."""
    packets, arrived = clock.packets, np.asarray(clock.arrived[: len(clock.packets)])
    if len(packets) < 20:
        return ""  # that shows nothing
    positions = np.array([packet.position for packet in packets])
    if np.any(np.diff(positions) != len(packets[0].samples)):
        return "the microphone lost packets for our own clock too"
    hole = float(np.max(np.diff(arrived)))
    if hole > STALL_SECONDS / 2:
        return f"the microphone gave nothing for {1000 * hole:.0f} ms, or our own clock was late"
    ends = np.array([packet.time + len(packet.samples) / RATE for packet in packets])
    late = [1000 * float(np.median(part)) for part in np.array_split(arrived - ends, 8)]
    if max(late) > STEADY_MS:
        return f"our own clock of the microphone was {max(late):.1f} ms late"
    return ""


def step_of(found: list[Found], moment: float) -> float | None:
    """How much the delay changed at a known moment."""
    before = [burst.delay_ms for burst in found if burst.clear and burst.start + 1 < moment]
    after = [burst.delay_ms for burst in found if burst.clear and burst.start > moment + 0.2]
    if len(before) < 3 or len(after) < 3:
        return None
    return round(float(np.median(after) - np.median(before)), 3)


def calibrate(route: Route, watch: AwayWatch, samples: np.ndarray) -> dict:
    """Prove the method on these devices, without Mumble, and find its systematic error.

    The relay does what the plugin does, but it also knows which packet it really had.
    """
    loudest = 10 ** (LOUDEST_DBFS / 20)
    with Relay(route.mic, route.sink, samples, loudest) as relay, PacketClock(route.mic) as clock:
        with Recorder(route.sink, loopback=True) as out:
            watch.pause(14)
            inserted = relay.insert(KNOWN_STEP)
            watch.pause(12)
    frames, packets, lag = matched(np.array(relay.handled), clock)
    truth = np.array(relay.recorded)[frames] - np.array([clock.packets[packet].time for packet in packets])
    played = as_recorded(frames, packets, clock.packets, samples)
    source, result, quality = aligned(played, out.blocks)
    found = delays(source, result)
    moment = inserted - max(played[0].time, out.blocks[0].time)
    report: dict = {
        "relay": {
            "before_step": describe([burst for burst in found if burst.start + 1 < moment]),
            "expected_step_ms": KNOWN_STEP / RATE * 1000,
            "measured_step_ms": step_of(found, moment),
            "frames": len(frames),
            "frames_with_wrong_packet": int(np.count_nonzero(np.abs(truth) > 0.001)),
            "lag": lag,
            "clock": quality,
        }
    }
    report["loopback"] = loopback(route, watch, samples)
    return report


def loopback(route: Route, watch: AwayWatch, samples: np.ndarray, volume: float = 1.0) -> dict:
    """How much later than the playback clock the loopback has the sound. Opens no microphone."""
    loudest = volume * 10 ** (LOUDEST_DBFS / 20)
    with Line(route.sink, loudest) as line, Recorder(route.sink, loopback=True) as out:
        watch.pause(0.5)
        line.play(samples[: 10 * RATE].astype(np.float32) / 32768 * volume)
        watch.pause(11)
        blocks = line.blocks()
    source, result, quality = aligned(blocks, out.blocks)
    return describe(delays(source, result)) | {"clock": quality}


def loopback_problems(loopback: dict) -> list[str]:
    if "delay_ms" not in loopback or loopback["max"] - loopback["min"] > TIMING_BUDGET_MS:
        return ["the loopback has no steady delay"]
    if abs(loopback["delay_ms"]) > LOOPBACK_LIMIT_MS:
        return [f"the loopback is {loopback['delay_ms']} ms off, more than {LOOPBACK_LIMIT_MS} ms"]
    return []


def calibration_problems(report: dict) -> list[str]:
    """Limits fixed before the first measurement. Without this proof no number may be used."""
    relay, problems = report["relay"], []
    if "delay_ms" not in relay["before_step"]:
        problems.append("the relay has no clear delay")
    if relay["frames"] < 1000 or relay["frames_with_wrong_packet"]:
        problems.append(f"{relay['frames_with_wrong_packet']} of {relay['frames']} frames got a wrong packet")
    if relay["measured_step_ms"] is None or abs(relay["measured_step_ms"] - relay["expected_step_ms"]) > 0.5:
        problems.append(f"a known step of 37 ms was measured as {relay['measured_step_ms']}")
    return problems + loopback_problems(report["loopback"])


def cut_off(server: Server, talker: Child) -> None:
    """Stop the voice of the talker at once: end the login and the process."""
    server.gate.shut()
    with contextlib.suppress(pywintypes.error):  # it has ended already
        win32process.TerminateProcess(talker.handle, CUT_OFF_CODE)


def without_suppression(variant: str) -> bool:
    return mumble.variant_settings(variant).get("audio", {}).get("noise_cancel_mode") == "Off"


def sound_shift(
    processed: np.ndarray, clock: PacketClock, frames: np.ndarray, packets: np.ndarray, variant: str
) -> int | None:
    """Which packet is in which frame, from the sound itself. None if the sound does not show it."""
    try:
        older = packets_between(processed, np.array(clock.levels), frames, packets)
    except Unclear:
        return None
    if older != PROCESSING_PACKETS and without_suppression(variant):
        raise Refused(f"the sound in a frame is {older} packets old instead of {PROCESSING_PACKETS}")
    return older


def client_facts(
    variant: str, role: str, profiles: Path, recorded: tuple[float, float] | None = None
) -> dict:
    """What a client tells about its run, once it has ended. We `recorded` from and until these moments."""
    if variant == brmble.VARIANT:
        return brmble.parse((profiles / f"{role}.out").read_text("utf-8", errors="replace"), recorded)
    return mumble.parse_log((profiles / role / "Console.txt").read_text("utf-8", errors="replace"))


@contextmanager
def recorders(route: Route) -> Iterator[tuple[PacketClock, Recorder]]:
    with PacketClock(route.mic) as clock, Recorder(route.sink, loopback=True) as out:
        yield clock, out


def converse(
    setup: InjectedSetup,
    server: Server,
    variant: str,
    samples: np.ndarray,
    warm_up: float,
    watch: AwayWatch,
    listen: Callable = recorders,
) -> dict:
    """Fresh clients, a warm-up, and 20 s of bursts while `listen` records. With every rule that protects the
    owner. Has `failed` if a client did something wrong, and else all that is known about the run.
    """
    verify_server(server)
    route, profiles, ours = setup.route, temporary_folder(), variant == brmble.VARIANT
    guards: list[tuple[PluginWatch, Child]] = []
    load: dict = {}
    recorded = None

    def admit(role: str, child: Child) -> None:
        """Give the talker a connection, but only once its microphone demonstrably stays inside."""
        if role != mumble.TALKER:
            return

        def pause(seconds: float) -> None:
            watch.pause(seconds)
            if not child.running:
                raise ClientFailed(f"{role} ended by itself with code {child.wait(0)}")

        if why := wait_for_proof(memory, pause):
            watch_clients(sandbox, {role: child}, route, watch)  # a dialog would tell more
            raise (Invalid if memory.broken else ClientFailed)(f"{why}; the talker was not connected")
        guards.append((PluginWatch(memory, lambda: cut_off(server, child)), child))
        server.gate.open()

    def look() -> None:
        watch_clients(sandbox, children, route, watch)
        if guards[0][0].alarm:
            raise ClientFailed(guards[0][0].alarm)

    def real_reason(failure: ClientFailed) -> RuntimeError:
        """A talker that we cut off is gone too. Then the reason for that counts."""
        if not guards or not guards[0][0].alarm:
            return failure
        guard, talker = guards[0]
        code = talker.wait(5)
        if code != CUT_OFF_CODE:
            return ClientFailed(f"{mumble.TALKER} ended by itself with code {code}")
        return (Invalid if memory.broken else ClientFailed)(f"{guard.alarm}; the talker was cut off")

    with PluginMemory(samples) as memory:
        try:
            environment = plugin_environment(setup.plugin, memory.name, server.password, setup.loudest)
            with environment, Sandbox() as sandbox, others_load(sandbox, load):
                try:
                    children = start_clients(setup, server, variant, sandbox, profiles, watch, admit)
                    watch.pause(warm_up)
                    look()
                    voice, cpu = VoiceMeter(server, variant), CpuMeter(sandbox, children)
                    begin = performance_counter()
                    with listen(route) as recorded:
                        for second in range(1, RECORD_SECONDS + 1):
                            watch.pause(1.0)
                            look()
                            if second % 5 == 0 and second < RECORD_SECONDS:
                                voice.check()
                    end = performance_counter()
                    used, packets = cpu.read(), voice.finish()
                    verify_server(server)
                    look()
                    engine = {
                        name: ca.endpoint(device).current_frames
                        for name, device in (("mic", route.mic), ("sink", route.sink))
                    }
                    handled, processed = memory.handled() / COUNTER_FREQUENCY, memory.levels()
                    if ours:  # before it notices that the gate shuts
                        watch.pause(2 * brmble.LINE_SECONDS)  # so that it wrote a line after the end
                        times = (begin, end)
                        logs = {role: client_facts(variant, role, profiles, times) for role in children}
                finally:
                    server.gate.shut()  # before anything else ends
                    if ours:
                        sandbox.stop_children(patience=0)  # it has no window that can be closed
                    for guard, _ in guards:
                        guard.close()
            if not ours:
                logs = {role: client_facts(variant, role, profiles) for role in children}
        except ClientFailed as failure:
            reason = real_reason(failure)
            if isinstance(reason, Invalid):
                raise reason from failure
            # By the same rule for every client, see `outcome.py`.
            if why := excuse(server, load["others_share"]) or (recorded and unsteady(recorded[0])):
                raise Invalid(f"{why}; a client failed: {reason}") from failure
            return {"failed": str(reason), "others_share": load["others_share"]}
        finally:
            remove_profiles(profiles)
    if any(log["fell_back_to_default_device"] for log in logs.values()):
        raise Refused("a client fell back to the default device; stopped")
    return {
        "recorded": recorded,
        "handled": handled,
        "processed": processed,
        "load": used,
        "packets": packets,
        "engine": engine,
        "logs": logs,
    }


def run_once(
    setup: InjectedSetup,
    server: Server,
    variant: str,
    samples: np.ndarray,
    rng: np.random.Generator,
    watch: AwayWatch,
) -> dict:
    """One conversation and its delay. Returns numbers only."""
    warm_up = float(rng.uniform(*WARM_UP_SECONDS))
    run = converse(setup, server, variant, samples, warm_up, watch)
    facts = {"variant": variant, "warm_up_s": round(warm_up, 3), "own_server_verified": True}
    if "failed" in run:
        return facts | run
    if run["load"]["others_share"] > MAX_SYSTEM_LOAD:
        raise Invalid(f"other programs kept the PC {run['load']['others_share']:.0%} busy")
    logs = run["logs"]
    if variant == brmble.VARIANT:
        logs["faults"] = brmble.faults(logs[mumble.TALKER], logs[mumble.LISTENER])
    facts |= {
        "cpu": run["load"],
        "udp_per_second": run["packets"],
        "engine_frames": run["engine"],
        "clients": logs,
    }
    try:
        return facts | delay_of(run, variant, samples)
    except ClientFailed as failure:
        return facts | {"failed": str(failure)}


def delay_of(run: dict, variant: str, samples: np.ndarray) -> dict:
    """The delay in a run. `ClientFailed` if there is none because the client lost sound."""
    clock, out = run["recorded"]
    frames, packets, lag = matched(run["handled"], clock, ClientFailed)
    # Our client gets the signal where the sound comes in, so nothing of it comes before that.
    ours = variant == brmble.VARIANT
    older = None if ours else sound_shift(run["processed"], clock, frames, packets, variant)
    # The loopback only runs while somebody plays, and a client plays all the time, if only silence.
    played = sum(len(block.samples) for block in out.blocks) / RATE
    if played < LEAST_PLAYED * RECORD_SECONDS:
        raise ClientFailed(f"the loudspeaker played only {played:.1f} of {RECORD_SECONDS} s")
    recorded = as_recorded(frames, packets, clock.packets, samples)
    source, result, quality = aligned(recorded, out.blocks, ClientFailed)
    bursts = delays(source, result)
    found = describe(bursts)
    if "delay_ms" not in found:
        found["failed"] = f"only {found['clear']} of {found['bursts']} bursts came through clearly"
    # The same measure for every client. Only where the packets lie depends on the encoder.
    look_ahead = brmble.LOOK_AHEAD if ours else mumble.look_ahead(variant)
    found["sound"] = sound_lost(source, result, bursts, look_ahead)
    return found | {"lag": lag, "processing_in_place_packets": older, "clock": quality}


def schedule(rounds: int, rng: np.random.Generator) -> list[str]:
    """One run of each variant, then tuned and tuned-72k first: a series that is cut off is still useful."""
    first, rest = ("tuned", "tuned-72k"), ("default", "tuned-ns-on")
    half = rounds // 2
    plan: list[str] = []
    for number in range(half + rounds):
        if number < rounds:
            plan += [str(variant) for variant in rng.permutation(first)]
        if number == 0 or number > half:
            plan += [str(variant) for variant in rng.permutation(rest)]
    return plan


def paired(results: list[dict], variants: list[str], rng: np.random.Generator) -> str:
    """The first variant minus the second one, per pair of neighbouring runs.

    The phase between the clocks of two devices moves the delay by up to a packet, but slowly. Neighbours
    share it, so only their difference says something about the clients. With the same variant twice, this
    shows the spread of the method itself.
    """
    differences, incomplete = [], 0
    for first in range(0, len(results) - 1, 2):
        pair = results[first : first + 2]
        if any("delay_ms" not in result for result in pair):
            incomplete += 1
            continue
        a, b = pair if pair[0]["variant"] == variants[0] else pair[::-1]
        differences.append(a["delay_ms"] - b["delay_ms"])
    if len(differences) < 2:
        return f"pairs: {len(differences)}, too few to compare; without a delay: {incomplete}"
    values = np.array(differences)
    medians = np.median(rng.choice(values, (4000, len(values))), axis=1)
    low, high = np.percentile(medians, (2.5, 97.5))
    return (
        f"{variants[0]} minus {variants[1]}: median {np.median(values):.1f} ms, 95% interval"
        f" {low:.1f} to {high:.1f}, {len(values)} pairs, without a delay: {incomplete}"
    )


def summary(results: list[dict]) -> str:
    lines = [f"{'variant':<12} runs  no delay   median    sd   min - max     p95   largest change in a run"]
    for variant in (*mumble.VARIANTS, brmble.VARIANT):
        group = [result for result in results if result["variant"] == variant]
        heard = [result for result in group if "delay_ms" in result]
        line = f"{variant:<12} {len(group):>4} {len(group) - len(heard):>9}"
        if heard:
            delays = np.array([result["delay_ms"] for result in heard])
            line += (
                f" {np.median(delays):>8.1f} {delays.std(ddof=1) if len(delays) > 1 else 0:>5.1f}"
                f" {delays.min():>6.1f} - {delays.max():<6.1f} {np.percentile(delays, 95):>6.1f}"
                f" {max(result['max'] - result['min'] for result in heard):>8.1f}"
            )
        if group:
            lines.append(line)
    return "\n".join(lines)


def series(
    setup: InjectedSetup, arguments: argparse.Namespace, watch: AwayWatch, keep: Callable, offset: float
) -> None:
    rng = np.random.default_rng(arguments.seed)
    plan = schedule(arguments.runs, rng)
    if arguments.variants:
        plan = [str(name) for _ in range(arguments.runs) for name in rng.permutation(arguments.variants)]
    end, repeats, results = arguments.end, Repeats(max(20, len(plan))), []
    try:
        with Server(limit_seconds=7200, gated=True) as server:
            for number, variant in enumerate(plan):
                if time.monotonic() > end:
                    print(f"time is up after {number} of {len(plan)} runs")
                    break
                while True:
                    wait_for_quiet(watch, max(60, end - time.monotonic()), HIGHEST_START_LOAD, 3)
                    try:
                        result = run_once(setup, server, variant, signal(rng), rng, watch)
                        break
                    except Invalid as reason:
                        print(f"{number:>3} {variant}: INVALID, {reason}")
                        keep({"variant": variant, "invalid": str(reason)})
                        repeats.add(variant, str(reason))
                result["loopback_offset_ms"] = offset
                results.append(result)
                keep(result)
                if number == 0 and result.get("processing_in_place_packets") is None:
                    raise Refused(
                        "the first run does not show which packet is in which frame, so every delay could be"
                        " 10 ms wrong. The microphone must hear something: is it muted?"
                    )
                shown = {
                    key: result[key]
                    for key in (
                        "delay_ms",
                        "min",
                        "max",
                        "clear",
                        "bursts",
                        "contrast",
                        "out_dbfs",
                        "failed",
                    )
                    if key in result
                }
                print(f"{number:>3} {variant}: {shown} load {result.get('cpu', {}).get('system_share')}")
    finally:
        print(summary(results))
        if arguments.variants:
            print(paired(results, arguments.variants, rng))
        print(f"not in these numbers: 10 ms of processing, and the loopback is {offset} ms late")
        print(f"invalid runs: {len(repeats.reasons)}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m m1win.injected", description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=("check", "calibrate", "run"))
    parser.add_argument("--runs", type=int, default=20, help="per variant")
    parser.add_argument(
        "--variants", nargs=2, choices=mumble.VARIANTS, help="only these two, as neighbouring runs"
    )
    parser.add_argument(
        "--minutes", type=float, default=50, help="counted from now; start no new run after this time"
    )
    parser.add_argument("--seed", type=int, default=int(time.time()))
    parser.add_argument(
        "--quiet-file", type=Path, help="exists while we measure, for other agents on this PC"
    )
    parser.add_argument("--owner-agreed", action="store_true", help="the owner agreed to this use")
    words = sys.argv[1:] if argv is None else argv
    arguments = parser.parse_args(words)
    minutes = arguments.minutes if arguments.command == "run" else 3
    return guarded(words, arguments, "injected", minutes, _measure)


def guarded(
    words: list[str], arguments: argparse.Namespace, name: str, minutes: float, measure: Callable
) -> int:
    """Call `measure` if this PC may be used now, and leave the PC as it was. Returns the exit code.

    What opens a device runs in a second process, so that this one can end it whatever happens to it.
    """
    if arguments.command != "check" and not ending.guarded_from_outside():
        command = [sys.executable, "-m", f"m1win.{name}", *words]
        return outside.supervise(command, 60 * minutes + 600, arguments.quiet_file)
    ending.avoid_crash_reports()
    sys.stdout.reconfigure(line_buffering=True)
    ca.initialise_com()
    accept_ctrl_c()
    return reporting_failures(lambda: _guarded(arguments, name, minutes, measure))


def _guarded(arguments: argparse.Namespace, name: str, minutes: float, measure: Callable) -> int:
    refuse_store_python()
    arguments.end = time.monotonic() + 60 * minutes
    mutex = only_one()  # noqa: F841 - held until the end
    values = tomllib.loads(CONFIG.read_text(encoding="utf-8"))
    route = Route("", values["injected_mic"], values["injected_sink"])
    own = Path(values["brmble"]) if "brmble" in values else None
    setup = InjectedSetup(route, Path(values["client"]), Path(values["plugin"]), own)
    watch = AwayWatch()  # before we look around, so that nothing falls in between
    try:
        return _watched(arguments, name, minutes, measure, setup, watch)
    finally:
        watch.close()


def _watched(
    arguments: argparse.Namespace,
    name: str,
    minutes: float,
    measure: Callable,
    setup: InjectedSetup,
    watch: AwayWatch,
) -> int:
    route = setup.route
    # With what the watch saw first: it does not report that as new when it starts again later.
    using = sorted(program(pid) for pid in active_sessions() | watch.known)
    problems = owner_device_problems(route, {e.id: e for e in ca.inventory()}, using, idle_seconds())
    print(f"audio in use by: {using or 'nobody'}; last input {idle_seconds():.0f} s ago")
    if problems:
        raise Refused("this route may not be used now:\n  " + "\n  ".join(problems))
    if client_version(setup.client) != CLIENT_VERSION:
        raise Refused(f"the client is not {CLIENT_VERSION}")
    watch.check()
    if arguments.command == "check":
        print("ready; no audio device was opened")
        return 0
    if not arguments.owner_agreed:
        raise Refused("this uses the owner's microphone; it needs their agreement, then add --owner-agreed")
    results = Path(tomllib.loads(CONFIG.read_text(encoding="utf-8"))["results"])
    folder = results / f"{name}-{datetime.datetime.now():%Y%m%d-%H%M%S}"
    folder.mkdir(parents=True)
    before, mixer, recent = OwnerState.read(), voicemeeter.routing(), RecentItems()
    with QuietSign(arguments.quiet_file):
        timer = TimeLimit(60 * minutes + 300)
        try:
            print(f"load {wait_for_quiet(watch, 900, HIGHEST_START_LOAD):.0%}, seed {arguments.seed}")
            return measure(arguments, setup, folder, watch)
        finally:
            watch.close()
            timer.cancel()
            changes = before.differences(OwnerState.read())
            if mixer != voicemeeter.routing():
                changes.append("Voicemeeter's settings changed")
            print("audio settings of this PC: " + ("; ".join(changes) if changes else "unchanged"))
            print(f"recent items of Windows: {recent.restore()}")


def _measure(arguments: argparse.Namespace, setup: InjectedSetup, folder: Path, watch: AwayWatch) -> int:
    def keep(entry: dict) -> None:
        with (folder / "runs.jsonl").open("a", encoding="utf-8") as file:
            file.write(json.dumps(entry) + "\n")

    def proof(seed: int) -> tuple[list[str], float | None]:
        report = calibrate(setup.route, watch, signal(np.random.default_rng(seed)))
        print("calibration", json.dumps(report))
        keep({"calibration": report})
        return calibration_problems(report), report["loopback"].get("delay_ms")

    for name, suppression in (("without", False), ("with", True)):
        delay = processing_delay(setup.client, suppression, np.random.default_rng(1))
        print(f"processing_ms {name} noise suppression: {json.dumps(delay)}")
        keep({"processing_ms": delay, "noise_suppression": suppression})
        if delay["contrast"] < 2:
            raise Refused("the delay of the processing library is not clear")
    problems, offset = proof(arguments.seed)
    if problems:
        raise Refused("the method is not proven here: " + "; ".join(problems))
    if arguments.command == "run":
        series(setup, arguments, watch, keep, offset)
        problems, _ = proof(arguments.seed + 1)
        if problems:
            raise Refused("the method failed after the series: " + "; ".join(problems))
    return 0


if __name__ == "__main__":
    sys.exit(main())
