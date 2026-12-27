"""Brmble next to tuned official Mumble, on the owner's own microphone and loudspeaker, with nothing to hear.

`python -m m1win.side plan|dry-run|check|run`. `plan` prints what `run` would do and needs nothing. `dry-run`
starts our own server and Brmble with imagined devices, with every rule that protects the owner, and opens no
device. `check` reads whether this PC may be used now. Only `run` opens devices.

A run first measures how late the loopback of the loudspeaker is, for each period that its engine can have.
Then it asks which packet is in which frame of Mumble (`packetcheck.py`). Then it compares, in pairs of
neighbouring runs in random order. The signal of `injected.py` takes the place of the microphone in both
clients, and the volume of the listeners is so low that the signal is far below what can be heard.

The microphone is never open for longer than 25 minutes in one session. No run starts if it might not fit.
"""

from __future__ import annotations

import argparse
import contextlib
import dataclasses
import json
import sys
import time
import tomllib
from collections.abc import Callable, Iterator
from pathlib import Path

import numpy as np

from . import brmble, injected, mumble, packetcheck
from . import coreaudio as ca
from .away import AwayWatch, wait_for_quiet
from .bursts import LEVEL_DBFS, PROCESSING_PACKETS, Unclear, signal
from .guard import DefaultsWatch, Refused, Route, TimeLimit
from .measure import CONFIG, Repeats, reporting_failures
from .server import Server, ServerError
from .session import Invalid
from .streams import Period

# Both are tuned. The second has the bitrate of Brmble, and then the encoder looks 4 ms less far ahead.
OPPONENTS = ("tuned", "tuned-72k")
MICROPHONE_SECONDS = 25 * 60
LONGEST_RUN = 90  # seconds; an open microphone ends after this, whatever happens
USUAL_RUN = 34  # seconds, with 4 s to start the clients and 5.5 s of warm-up on average (inferred)
LONGEST_CHECK, USUAL_CHECK = 60, 15
VOLUME = 0.01  # of both listeners. The lowest at which Mumble plays anything
PACKET_MS = 10.0
SAME_OFFSET_MS = 0.5  # between the loopback before and after the pairs
PERIOD_LIMIT_SECONDS = 40  # Windows keeps a short period for about 10 s after the last stream


class OutOfTime(RuntimeError):
    """The microphone might stay open for longer than was agreed."""


class Microphone:
    """Counts how long the microphone is open. The file also shows an opening that never ended properly."""

    def __init__(
        self,
        ledger: Path,
        limit: float = MICROPHONE_SECONDS,
        clock: Callable[[], float] = time.monotonic,
        stop: Callable[[], None] = lambda: None,
    ) -> None:
        self._ledger, self._limit, self._clock, self._stop = ledger, limit, clock, stop
        self.used = 0.0

    @property
    def room(self) -> float:
        return self._limit - self.used

    @contextlib.contextmanager
    def open(self, what: str, most: float) -> Iterator[None]:
        if most > self.room:
            raise OutOfTime(f"{self.room:.0f} s of microphone left, and {what} can take {most:.0f} s")
        self._note({"opens": what, "most_s": most})
        begin, limit = self._clock(), TimeLimit(most, self._stop)
        try:
            yield
        finally:
            limit.cancel()
            seconds = self._clock() - begin
            self.used += seconds
            self._note({"closed": what, "seconds": round(seconds, 1), "total_s": round(self.used, 1)})

    def _note(self, entry: dict) -> None:
        with self._ledger.open("a", encoding="utf-8") as file:
            file.write(json.dumps({"at": time.strftime("%H:%M:%S")} | entry) + "\n")


def orders(pairs: int, rng: np.random.Generator, against: str = "tuned") -> list[tuple[str, str]]:
    """Which client goes first in each pair. By chance, but both orders are in every two pairs.

    So an effect of the order cannot look like a difference, also if the time is up early.
    """
    first = [flip ^ late for flip in rng.integers(0, 2, (pairs + 1) // 2) for late in (0, 1)]
    both = (against, brmble.VARIANT)
    return [both[::-1] if turned else both for turned in first[:pairs]]


def compare(
    order: list[tuple[str, str]],
    room: Callable[[], float],
    run: Callable[[str], dict],
    keep: Callable[[dict], None],
) -> Iterator[list[dict]]:
    """Runs in pairs of neighbours. Gives each pair when it is complete; `keep` gets everything.

    Only an invalid run is repeated, never one with a result that somebody does not like. A run is also
    invalid if the server does not answer: docker did that once when the PC was busy.
    """
    repeats = Repeats(max(20, 2 * len(order)))
    for number, variants in enumerate(order):
        pair: list[dict] = []
        for variant in variants:
            while True:
                if room() < LONGEST_RUN * (len(variants) - len(pair)):
                    print(f"no more time after {number} of {len(order)} pairs")
                    return
                try:
                    result = run(variant)
                    break
                except (Invalid, ServerError) as reason:
                    print(f"{number:>3} {variant}: INVALID, {reason}")
                    keep({"pair": number, "variant": variant, "invalid": str(reason)})
                    repeats.add(variant, str(reason))
            keep({"pair": number} | result)
            pair.append(result)
        yield pair


def corrected(result: dict, offsets: dict[int, float], processing_packets: int) -> dict:
    """The delay from the microphone to the loudspeaker. Without an offset for its period there is none."""
    frames = result.get("engine_frames", {}).get("sink")
    delay = {key: value for key, value in result.items() if key != "delay_ms"}
    if "delay_ms" not in result or frames not in offsets:
        return delay
    # Mumble gets the signal after its own processing, Brmble before all of it.
    processing = 0.0 if result["variant"] == brmble.VARIANT else PACKET_MS * processing_packets
    return delay | {"delay_ms": result["delay_ms"] + processing - offsets[frames]}


def plan(pairs: int, seed: int, against: str = "tuned") -> str:
    """What `run` does, with times. The order is the real one for this seed, unless a run is invalid."""
    rng, lines = np.random.default_rng(seed), []
    fits = int((MICROPHONE_SECONDS - USUAL_CHECK - 2 * LONGEST_RUN) // (2 * USUAL_RUN)) + 1
    microphone = USUAL_CHECK + 2 * USUAL_RUN * min(pairs, fits)
    lines.append(f"{'what':<44}{'microphone':>12}  heard")
    lines.append(f"{'loopback at both periods of the engine':<44}{'0 s':>12}  {level():.0f} dBFS")
    lines.append(f"{'packet check, only the talker of Mumble':<44}{USUAL_CHECK:>10} s  nothing is played")
    for number, order in enumerate(orders(pairs, rng, against)[:fits], 1):
        lines.append(f"{f'pair {number}: ' + ', '.join(order):<44}{2 * USUAL_RUN:>10} s  {level():.0f} dBFS")
    lines.append(f"{'loopback again':<44}{'0 s':>12}  {level():.0f} dBFS")
    lines.append(
        f"microphone: about {microphone / 60:.0f} min, never more than {MICROPHONE_SECONDS // 60} min"
    )
    lines.append(f"no run starts with less than {LONGEST_RUN} s left for it; one that hangs ends after that")
    if pairs > fits:
        lines.append(f"only {fits} of {pairs} pairs fit")
    return "\n".join(lines)


def level() -> float:
    """Of the signal on the loudspeaker, relative to full scale."""
    return LEVEL_DBFS + 20 * float(np.log10(VOLUME))


def usual_period(route: Route, watch: AwayWatch, limit: float = PERIOD_LIMIT_SECONDS) -> None:
    """Wait until no short period is left from another client. Mumble must not get a better engine from us."""
    deadline = time.monotonic() + limit
    while True:
        ends = [ca.endpoint(device) for device in (route.mic, route.sink)]
        if all(end.current_frames == end.engine_frames[0] for end in ends):
            return
        if time.monotonic() > deadline:
            raise Refused("another program keeps a short period, so Mumble would not run as it always does")
        watch.pause(1)


def loopback_offsets(route: Route, watch: AwayWatch, samples: np.ndarray, keep: Callable) -> dict[int, float]:
    """How late the loopback is with each period that a client can cause. No microphone."""
    default, _, minimum, _ = ca.endpoint(route.sink).engine_frames
    offsets = {}
    for frames in sorted({default, minimum}, reverse=True):
        usual_period(route, watch)
        short = Period(route.sink, frames) if frames != default else contextlib.nullcontext()
        with short:
            report = injected.loopback(route, watch, samples, VOLUME)
            now = ca.endpoint(route.sink).current_frames
        keep({"loopback": report, "engine_frames": now})
        print(f"loopback at {now} frames: {report.get('delay_ms')} ms, contrast {report['contrast']}")
        if now != frames:
            raise Refused(f"the engine works with {now} frames instead of {frames}")
        if problems := injected.loopback_problems(report):
            raise Refused("the method is not proven at this level: " + "; ".join(problems))
        offsets[frames] = report["delay_ms"]
    return offsets


def packet_check(
    setup, variant: str, seed: int, watch: AwayWatch, microphone: Microphone, keep: Callable
) -> int | None:
    """How many packets old the sound in a frame of Mumble is. None if this cannot be told."""
    usual_period(setup.route, watch)
    try:
        with microphone.open("packet check", LONGEST_CHECK):
            answer = packetcheck.run(setup, variant, np.random.default_rng(seed), watch)
    except (Unclear, Invalid) as reason:
        print(f"packet check: no answer, {reason}")
        keep({"packet_check": str(reason)})
        return None
    print(f"packet check: {json.dumps(answer)}")
    keep({"packet_check": answer})
    return answer["packets_old"]


def report(results: list[dict], offsets: dict[int, float], packets_old: int | None, seed: int) -> str:
    known = PROCESSING_PACKETS if packets_old is None else packets_old
    totals = [corrected(result, offsets, known) for result in results]
    faulty = sum(bool(result.get("clients", {}).get("faults")) for result in results)
    lines = [
        injected.summary(totals),
        injected.paired(totals, _both(results), np.random.default_rng(seed)),
        f"runs of Brmble with a fault in the sound or the connection: {faulty}",
    ]
    if packets_old is None:
        lines.append("the packet check gave no answer: Mumble may be 10 ms slower than this says, not faster")
    return "\n".join(lines)


def _both(results: list[dict]) -> list[str]:
    """Mumble first, so that a positive difference means that Brmble is faster."""
    return sorted({result["variant"] for result in results}, key=lambda name: name == brmble.VARIANT)


def _measure(arguments: argparse.Namespace, setup, folder: Path, watch: AwayWatch) -> int:
    def keep(entry: dict) -> None:
        with (folder / "runs.jsonl").open("a", encoding="utf-8") as file:
            file.write(json.dumps(entry) + "\n")

    setup = dataclasses.replace(setup, volume=VOLUME)
    if setup.brmble is None or not setup.brmble.exists():
        raise Refused("local.toml names no Brmble client; build it with `cargo build --release` in brmble/")
    rng = np.random.default_rng(arguments.seed)
    microphone = Microphone(folder / "microphone.jsonl", stop=watch.release)
    route, against, packets_old = setup.route, arguments.against, None
    results: list[dict] = []
    offsets = loopback_offsets(route, watch, signal(rng), keep)
    try:
        packets_old = packet_check(setup, against, arguments.seed, watch, microphone, keep)
        # The same order as `plan` prints.
        order = orders(arguments.pairs, np.random.default_rng(arguments.seed), against)
        with Server(limit_seconds=7200, gated=True) as server:

            def run(variant: str) -> dict:
                wait_for_quiet(watch, 300, injected.HIGHEST_START_LOAD, 3)
                usual_period(route, watch)
                with microphone.open(variant, LONGEST_RUN):
                    result = injected.run_once(setup, server, variant, signal(rng), rng, watch)
                shown = {
                    key: result[key] for key in ("delay_ms", "clear", "bursts", "failed") if key in result
                }
                print(f"{variant}: {shown}, microphone {microphone.used:.0f} s")
                return result

            def room() -> float:
                return min(microphone.room, arguments.end - time.monotonic())

            for pair in compare(order, room, run, keep):
                results += pair
    finally:
        print(f"the microphone was open for {microphone.used:.0f} s")
        print(report(results, offsets, packets_old, arguments.seed))
    again = loopback_offsets(route, watch, signal(rng), keep)
    if any(abs(again[frames] - offsets[frames]) > SAME_OFFSET_MS for frames in offsets):
        raise Refused(f"the loopback changed during the session: {offsets} and then {again}")
    return 0


def dry_run(seconds: float = 6.0) -> int:
    """The conversation of a run, with Brmble on imagined devices. Shows that the rules let it through."""
    values = tomllib.loads(CONFIG.read_text(encoding="utf-8"))
    ca.initialise_com()
    route = Route("", values["injected_mic"], values["injected_sink"])
    setup = injected.InjectedSetup(
        route, Path(values["client"]), Path(values["plugin"]), Path(values["brmble"]), VOLUME, imagined=True
    )
    streams: set[str] = set()

    @contextlib.contextmanager
    def nobody(_: Route) -> Iterator[None]:
        streams.update(_streams_of(watch.ours))
        yield None

    # Without devices there is no owner to disturb, so input of the owner is no reason to stop.
    watch, samples = DefaultsWatch(), signal(np.random.default_rng(1))
    with Server(limit_seconds=300, gated=True) as server:
        run = injected.converse(setup, server, brmble.VARIANT, samples, seconds / 2, watch, nobody)
    if "failed" in run:
        raise Refused(run["failed"])
    if streams:
        raise Refused("the dry run opened a real device")
    logs, handled = run["logs"], run["handled"]
    facts = {
        "frames_replaced": len(handled),
        "frames_per_second": round(len(handled) / float(handled[-1] - handled[0]), 2),
        "udp_per_second": run["packets"],
        "faults": brmble.faults(logs[mumble.TALKER], logs[mumble.LISTENER]),
        "clients": logs,
    }
    print(json.dumps(facts, indent=1))
    return 0


def _streams_of(pids: set[int]) -> list[str]:
    return [device for device in ca.active_ids() for pid, _ in ca.sessions(device) if pid in pids]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m m1win.side", description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=("plan", "dry-run", "check", "run"))
    parser.add_argument("--pairs", type=int, default=16)
    parser.add_argument("--against", choices=OPPONENTS, default="tuned")
    parser.add_argument("--minutes", type=float, default=60, help="for everything, also without microphone")
    parser.add_argument("--seed", type=int, default=20261227)
    parser.add_argument("--quiet-file", type=Path, help="exists while we measure, for other agents")
    parser.add_argument("--owner-agreed", action="store_true", help="the owner agreed to this use")
    arguments = parser.parse_args(argv)
    if arguments.command == "plan":
        print(plan(arguments.pairs, arguments.seed, arguments.against))
        return 0
    if arguments.command == "dry-run":
        return reporting_failures(dry_run)
    return injected.guarded(arguments, "side", arguments.minutes, _measure)


if __name__ == "__main__":
    sys.exit(main())
