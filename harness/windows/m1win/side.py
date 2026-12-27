"""Brmble next to tuned official Mumble, on the owner's own microphone and loudspeaker, with nothing to hear.

`python -m m1win.side plan|dry-run|check|run`. `plan` prints what `run` would do and needs nothing. `dry-run`
starts our own server and Brmble with imagined devices, with every rule that protects the owner, and opens no
device. `check` reads whether this PC may be used now. Only `run` opens devices.

A run first measures how late the loopback of the loudspeaker is, for each period that its engine can have.
Then it asks which packet is in which frame of Mumble (`packetcheck.py`). Then it compares Brmble with two
tuned Mumbles, in pairs of neighbouring runs, all in one random order. The signal of `injected.py` takes the
place of the microphone in every client, and the volume of the listeners is so low that nobody can hear it.

The microphone is never open for longer than 25 minutes in one session. No run starts if it might not fit.
How the result is judged was written down before the first run, see `judge` and the README.
"""

from __future__ import annotations

import argparse
import contextlib
import dataclasses
import json
import math
import statistics
import sys
import time
import tomllib
from collections.abc import Callable, Iterator
from pathlib import Path

import numpy as np
from scipy.stats import beta

from . import brmble, injected, mumble, packetcheck
from . import coreaudio as ca
from .away import AwayWatch, wait_for_quiet
from .bursts import LEVEL_DBFS, LOUDEST_DBFS, PROCESSING_PACKETS, Unclear, signal
from .ending import avoid_crash_reports
from .guard import DefaultsWatch, Refused, Route, TimeLimit
from .measure import CONFIG, Repeats, reporting_failures
from .outcome import ClientFailed, Invalid
from .server import Server, ServerError
from .streams import Period, require_all_closed

# Both are tuned. The first is the reference of the plan. The second has the bitrate of Brmble, and is faster
# because its encoder looks 4 ms less far ahead, so it is the hardest and the fairest opponent.
OPPONENTS = ("tuned", "tuned-72k")
MOST_SLOWER_MS = 5.0  # docs/PLAN.md, latency on Windows with a good network. The limit of the owner
CONFIDENCE = 0.95
MICROPHONE_SECONDS = 25 * 60
LONGEST_RUN = 90  # seconds; an open microphone ends after this, whatever happens
USUAL_RUN = 34  # seconds, with 4 s to start the clients and 5.5 s of warm-up on average (inferred)
LONGEST_CHECK, USUAL_CHECK = 60, 15
# A short session answers one question: is sound lost? Two runs of Brmble and one of each Mumble.
SHORT_SECONDS, LONGEST_SHORT_RUN, SHORT_MINUTES = 150, 45, 15
VOLUME = 0.01  # of every listener. The lowest at which Mumble plays anything
PACKET_MS = 10.0
SAME_OFFSET_MS = 0.5  # between the loopback before and after the pairs
PERIOD_LIMIT_SECONDS = 40  # Windows keeps a short period for about 10 s after the last stream


class OutOfTime(RuntimeError):
    """The microphone might stay open for longer than was agreed."""


class Microphone:
    """Counts how long the microphone is open.

    It writes "closed" only when that is certain: the clients are gone and our own streams have ended. If that
    cannot be made certain, this process ends without that word, and then Windows closes them.
    """

    def __init__(
        self,
        ledger: Path,
        limit: float = MICROPHONE_SECONDS,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self._ledger, self._limit, self._clock = ledger, limit, clock
        self.used = 0.0

    @property
    def room(self) -> float:
        return self._limit - self.used

    @contextlib.contextmanager
    def open(self, what: str, most: float) -> Iterator[None]:
        if most > self.room:
            raise OutOfTime(f"{self.room:.0f} s of microphone left, and {what} can take {most:.0f} s")
        self._note({"opens": what, "most_s": most})
        begin, limit = self._clock(), TimeLimit(most)
        try:
            yield
        finally:
            require_all_closed()
            limit.cancel()
            seconds = self._clock() - begin
            self.used += seconds
            self._note({"closed": what, "seconds": round(seconds, 1), "total_s": round(self.used, 1)})

    def _note(self, entry: dict) -> None:
        with self._ledger.open("a", encoding="utf-8") as file:
            file.write(json.dumps({"at": time.strftime("%H:%M:%S")} | entry) + "\n")


def orders(pairs: int, rng: np.random.Generator) -> list[tuple[str, str]]:
    """`pairs` of each opponent, in one random order. The first of a pair runs first.

    Every four pairs hold both opponents in both orders. So neither the order nor a slow change of the devices
    can look like a difference, also if the time is up early.
    """
    if pairs % 2:
        raise ValueError("an even number of pairs, or one order comes more often than the other")
    ours = brmble.VARIANT
    four = [pair for opponent in OPPONENTS for pair in ((opponent, ours), (ours, opponent))]
    return [four[number] for _ in range(pairs // 2) for number in rng.permutation(4)]


def short_order(rng: np.random.Generator) -> list[tuple[str]]:
    """Each run on its own: these are no pairs, and there is no verdict about the delay."""
    return [(str(variant),) for variant in rng.permutation([*OPPONENTS, brmble.VARIANT, brmble.VARIANT])]


def compare(
    order: list[tuple[str, ...]],
    room: Callable[[], float],
    run: Callable[[str], dict],
    keep: Callable[[dict], None],
    longest: float = LONGEST_RUN,
) -> None:
    """Runs in pairs of neighbours. `keep` gets everything at once, so it survives whatever comes later.

    A run is repeated only if the PC, the server or the measurement spoiled it (`outcome.py`), at once, so
    that it keeps its neighbour. What a client does is its result.
    """
    repeats = Repeats(max(20, 2 * len(order)))
    for number, variants in enumerate(order, 1):
        for place, variant in enumerate(variants):
            while True:
                if room() < longest * (len(variants) - place):
                    print(f"no more time for pair {number} of {len(order)}")
                    return
                try:
                    result = run(variant)
                    break
                except (Invalid, ServerError) as reason:
                    print(f"pair {number}, {variant}: REPEATED, {reason}")
                    keep({"pair": number, "variant": variant, "repeated": str(reason)})
                    repeats.add(variant, str(reason))
            keep({"pair": number} | result)


def corrected(result: dict, offsets: dict[int, float], processing_packets: int) -> dict:
    """The delay from the microphone to the loudspeaker."""
    if "delay_ms" not in result:
        return result
    # Mumble gets the signal after its own processing, Brmble before all of it.
    processing = 0.0 if result["variant"] == brmble.VARIANT else PACKET_MS * processing_packets
    offset = offsets[result["engine_frames"]["sink"]]
    return result | {"delay_ms": result["delay_ms"] + processing - offset}


def median_interval(values: list[float]) -> tuple[float, float] | None:
    """The values between which the true median lies, with at least 95% confidence. None if there are too few.

    Only the order of the values counts (this is the sign test). So it holds for any distribution, and a run
    that failed can take part as infinitely slow.
    """
    ordered, count = sorted(values), len(values)
    outside, tail = -1, 0.0
    while outside + 1 < count / 2:
        tail += math.comb(count, outside + 1) / 2**count
        if 2 * tail > 1 - CONFIDENCE:
            break
        outside += 1
    return None if outside < 0 else (ordered[outside], ordered[count - 1 - outside])


def differences(pairs: list[tuple[dict, dict]]) -> list[float]:
    """Brmble minus Mumble for each (Mumble, Brmble), so above 0 means that Brmble is slower.

    A client without a delay lost its pair: it was infinitely slow. If both have none, the pair says nothing.
    """
    found = []
    for theirs, ours in pairs:
        slow = [result.get("delay_ms", math.inf) for result in (ours, theirs)]
        if any(map(math.isfinite, slow)):
            found.append(slow[0] - slow[1])
    return found


def judge(opponent: str, pairs: list[tuple[dict, dict]]) -> str:
    """The verdict against one opponent. The rule is in the README since before the first run."""
    values = differences(pairs)
    failed = [sum("delay_ms" not in pair[side] for pair in pairs) for side in (1, 0)]
    facts = f"{len(pairs)} pairs, without a delay: brmble {failed[0]}, {opponent} {failed[1]}"
    if (interval := median_interval(values)) is None:
        return f"brmble minus {opponent}: too few pairs to judge ({facts})"
    low, high = interval
    passed = "at most" if high <= MOST_SLOWER_MS else "NOT PROVEN to be at most"
    return (
        f"brmble minus {opponent}: median {statistics.median(values):.1f} ms, 95% interval {low:.1f} to"
        f" {high:.1f}, {facts}\n  -> brmble is {passed} {MOST_SLOWER_MS:g} ms slower than {opponent}"
    )


def pairs_of(entries: list[dict]) -> dict[str, list[tuple[dict, dict]]]:
    """The complete pairs per opponent, each as (Mumble, Brmble)."""
    by_number: dict[int, dict[str, dict]] = {}
    for entry in entries:
        if "pair" in entry and "repeated" not in entry:
            by_number.setdefault(entry["pair"], {})[entry["variant"]] = entry
    found: dict[str, list[tuple[dict, dict]]] = {opponent: [] for opponent in OPPONENTS}
    for pair in by_number.values():
        for opponent in OPPONENTS:
            if len(pair) == 2 and opponent in pair:
                found[opponent].append((pair[opponent], pair[brmble.VARIANT]))
    return found


def report(entries: list[dict], offsets: dict[int, float], packets_old: int | None) -> str:
    """Everything that was found, from what `keep` got. It hides no run."""
    known = PROCESSING_PACKETS if packets_old is None else packets_old
    runs = [entry for entry in entries if "pair" in entry]
    good = [corrected(entry, offsets, known) for entry in runs if "repeated" not in entry]
    lines = [injected.summary(good)]
    pairs = pairs_of(good)
    lines += [judge(opponent, pairs[opponent]) for opponent in pairs if any(pairs.values())]
    lines += sound_report(good)
    for word, title in (("failed", "failed runs, which count"), ("repeated", "repeated runs, which do not")):
        found = [run for run in runs if word in run]
        lines.append(f"{title}: {len(found)}")
        lines += [f"  pair {run['pair']}, {run['variant']}: {run[word]}" for run in found]
    faulty = [run for run in good if run.get("clients", {}).get("faults")]
    lines.append(f"runs of Brmble with a fault in the sound or the connection: {len(faulty)}")
    lines += [f"  pair {run['pair']}: {'; '.join(run['clients']['faults'])}" for run in faulty]
    if packets_old is None:
        lines.append("the packet check gave no answer: Mumble may be 10 ms slower than this says, not faster")
    return "\n".join(lines)


def sound_report(runs: list[dict]) -> list[str]:
    """Lost sound, by the same measure for all of them, and what Brmble itself counted."""
    lines = ["lost sound, looked for in the bursts only, a fifth of the time:"]
    for variant in (*OPPONENTS, brmble.VARIANT):
        found = [run["sound"] for run in runs if run["variant"] == variant and "sound" in run]
        if not found:
            continue
        packets, lost, jumps = (sum(sound[name] for sound in found) for name in ("packets", "lost", "jumps"))
        least = min(sound["least_alike"] for sound in found)
        lines.append(
            f"  {variant}: {lost} of {packets} packets lost, at most {most_lost(lost, packets):.1%} of all"
            f" with 95% confidence; {jumps} jumps of the delay; least alike {least}"
        )
    for run in runs:
        listener = run.get("clients", {}).get(mumble.LISTENER, {})
        if inside := listener.get("while_recording"):
            before = {name: listener[name] - inside[name] for name in inside}
            lines.append(
                f"  brmble counted in run {run['pair']}: while we recorded {inside}, outside it {before}"
            )
    return lines


def most_lost(lost: int, packets: int) -> float:
    """The share that can be lost in reality, with 95% confidence, if each packet has the same chance."""
    return float(beta.ppf(0.95, lost + 1, packets - lost)) if lost < packets else 1.0


def plan_short(seed: int) -> str:
    order = [variant for (variant,) in short_order(np.random.default_rng(seed))]
    return "\n".join(
        [
            f"runs, in this order: {', '.join(order)}; each about {USUAL_RUN} s of microphone",
            f"before and after them the loopback at both periods, without microphone; {level()}",
            f"microphone: about {len(order) * USUAL_RUN} s, never more than {SHORT_SECONDS} s; one run at"
            f" most {LONGEST_SHORT_RUN} s",
            "no packet check: the first session gave the answer for this PC",
        ]
    )


def plan(pairs: int, seed: int) -> str:
    """What `run` does, with times. The order is the real one for this seed, unless a run is repeated."""
    order, lines = orders(pairs, np.random.default_rng(seed)), []
    fits = int((MICROPHONE_SECONDS - USUAL_CHECK - 2 * LONGEST_RUN) // (2 * USUAL_RUN)) + 1
    microphone = USUAL_CHECK + 2 * USUAL_RUN * min(len(order), fits)
    lines.append(f"{'what':<44}{'microphone':>12}  heard")
    lines.append(f"{'loopback at both periods of the engine':<44}{'0 s':>12}  {level()}")
    lines.append(f"{'packet check, only the talker of Mumble':<44}{USUAL_CHECK:>10} s  nothing is played")
    for number, pair in enumerate(order[:fits], 1):
        lines.append(f"{f'pair {number}: ' + ', '.join(pair):<44}{2 * USUAL_RUN:>10} s  {level()}")
    lines.append(f"{'loopback again':<44}{'0 s':>12}  {level()}")
    lines.append(
        f"microphone: about {microphone / 60:.0f} min, never more than {MICROPHONE_SECONDS // 60} min"
    )
    lines.append(f"no run starts with less than {LONGEST_RUN} s left for it; one that hangs ends after that")
    if len(order) > fits:
        lines.append(f"about {fits} of {len(order)} pairs fit; the time decides, never a result")
    return "\n".join(lines)


def level() -> str:
    """Of the signal on the loudspeaker, relative to full scale: average of a burst, and the hard limit."""
    quieter = 20 * math.log10(VOLUME)
    return f"{LEVEL_DBFS + quieter:.0f} dBFS, no sample above {LOUDEST_DBFS + quieter:.0f}"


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


def packet_check(setup, seed: int, watch: AwayWatch, microphone: Microphone, keep: Callable) -> int | None:
    """How many packets old the sound in a frame of Mumble is. None if this cannot be told.

    One check is for both opponents. They differ only in the bitrate, and that comes after this.
    """
    usual_period(setup.route, watch)
    try:
        with microphone.open("packet check", LONGEST_CHECK):
            answer = packetcheck.run(setup, OPPONENTS[0], np.random.default_rng(seed), watch)
    except (Unclear, Invalid, ClientFailed) as reason:
        print(f"packet check: no answer, {reason}")
        keep({"packet_check": str(reason)})
        return None
    print(f"packet check: {json.dumps(answer)}")
    keep({"packet_check": answer})
    return answer["packets_old"]


def _measure(arguments: argparse.Namespace, setup, folder: Path, watch: AwayWatch) -> int:
    entries: list[dict] = []

    def keep(entry: dict) -> None:
        entries.append(entry)
        with (folder / "runs.jsonl").open("a", encoding="utf-8") as file:
            file.write(json.dumps(entry) + "\n")

    setup = dataclasses.replace(setup, volume=VOLUME)
    if setup.brmble is None or not setup.brmble.exists():
        raise Refused("local.toml names no Brmble client; build it with `cargo build --release` in brmble/")
    rng = np.random.default_rng(arguments.seed)
    route, short, packets_old = setup.route, arguments.short, None
    microphone = Microphone(folder / "microphone.jsonl", SHORT_SECONDS if short else MICROPHONE_SECONDS)
    longest = LONGEST_SHORT_RUN if short else LONGEST_RUN
    offsets = loopback_offsets(route, watch, signal(rng), keep)
    try:
        chance = np.random.default_rng(arguments.seed)  # so the order is the one that `plan` prints
        if short:
            packets_old, order = PROCESSING_PACKETS, short_order(chance)  # as the first session found
        else:
            packets_old = packet_check(setup, arguments.seed, watch, microphone, keep)
            order = orders(arguments.pairs, chance)
        with Server(limit_seconds=7200, gated=True) as server:

            def run(variant: str) -> dict:
                wait_for_quiet(watch, 300, injected.HIGHEST_START_LOAD, 3)
                usual_period(route, watch)
                samples = signal(rng)
                with microphone.open(variant, longest):
                    result = injected.run_once(setup, server, variant, samples, rng, watch)
                frames = result.get("engine_frames", {}).get("sink")
                if "delay_ms" in result and frames not in offsets:
                    raise Invalid(f"no loopback was measured for {frames} frames, the period in this run")
                shown = {
                    key: result[key] for key in ("delay_ms", "clear", "bursts", "failed") if key in result
                }
                shown |= {key: result["sound"][key] for key in ("lost", "jumps") if "sound" in result}
                print(f"{variant}: {shown}, microphone {microphone.used:.0f} s")
                return result

            def room() -> float:
                return min(microphone.room, arguments.end - time.monotonic())

            compare(order, room, run, keep, longest)
    finally:
        print(f"the microphone was open for {microphone.used:.0f} s")
        print(report(entries, offsets, packets_old))
    again = loopback_offsets(route, watch, signal(rng), keep)
    if any(abs(again[frames] - offsets[frames]) > SAME_OFFSET_MS for frames in offsets):
        raise Refused(f"the loopback changed during the session: {offsets} and then {again}")
    return 0


def dry_run(seconds: float = 6.0) -> int:
    """The conversation of a run, with Brmble on imagined devices. Shows that the rules let it through."""
    avoid_crash_reports()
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
    parser.add_argument("--pairs", type=int, default=12, help="of each opponent, an even number")
    parser.add_argument("--short", action="store_true", help="four runs, only to see if sound is lost")
    parser.add_argument("--minutes", type=float, default=60, help="for everything, also without microphone")
    parser.add_argument("--seed", type=int, default=20261227)
    parser.add_argument("--quiet-file", type=Path, help="exists while we measure, for other agents")
    parser.add_argument("--owner-agreed", action="store_true", help="the owner agreed to this use")
    words = sys.argv[1:] if argv is None else argv
    arguments = parser.parse_args(words)
    if arguments.pairs < 2 or arguments.pairs % 2:
        parser.error("--pairs must be even, or one order comes more often than the other")
    if arguments.short:
        arguments.minutes = min(arguments.minutes, SHORT_MINUTES)
    if arguments.command == "plan":
        print(plan_short(arguments.seed) if arguments.short else plan(arguments.pairs, arguments.seed))
        return 0
    if arguments.command == "dry-run":
        return reporting_failures(dry_run)
    return injected.guarded(words, arguments, "side", arguments.minutes, _measure)


if __name__ == "__main__":
    sys.exit(main())
