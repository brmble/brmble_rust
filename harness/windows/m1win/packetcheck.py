"""The packet check: which packet of the microphone is in which frame of Mumble?

`bursts.match` works with times only. If Mumble always were one packet behind, every delay would be 10 ms
wrong. The first check of this needed a sound in the room. This one does not: our plugin gives each packet a
part of a known signal at the moment that Mumble takes it from Windows, and then looks which part is in the
frame that goes to the encoder (`plugin/src/check.rs`).

Only the talker runs, and it never gets a connection. Nothing plays, and the plugin would silence it. The
sound of the microphone does not even get into Mumble. It takes about 15 s of open microphone.
"""

from __future__ import annotations

import contextlib
import dataclasses
import mmap
import os
import secrets
import struct
import time
from collections.abc import Callable, Iterator
from pathlib import Path

import numpy as np
from scipy.signal import butter, sosfilt

from . import mumble
from .away import AwayWatch
from .bursts import PROCESSING_PACKETS, Unclear, match
from .guard import Refused, Sandbox
from .link import Gate
from .server import HOST, free_port
from .session import remove_profiles, require_no_crash_reports, temporary_folder, watch_clients
from .streams import COUNTER_FREQUENCY, PacketClock
from .timeline import RATE

MAGIC = struct.unpack("<Q", b"M1WIN-P1")[0]
HEADER_BYTES, CAPACITY = 64, 100 * 60  # packets and frames: one minute
STATE, PACKETS, FRAMES, REFUSED, ERROR = 24, 32, 40, 48, 56  # offsets in the header, see check.rs
PACKET = np.dtype([("stamp", "<i8"), ("taken", "<i8")])
FRAME_NOTE = np.dtype(
    [
        ("handled", "<i8"),
        ("packets", "<u8"),
        ("older", "<u4"),
        ("best", "<f4"),
        ("second", "<f4"),
        ("", "<u4"),
    ]
)
STEPS = {
    2: "the list of devices",
    3: "the microphone",
    4: "its audio client",
    5: "its format",
    6: "opening it",
    7: "its capture client",
    8: "the table of functions",
}

SECONDS = 8  # of frames that count
SETTLE_FRAMES = 200  # the gain control of Mumble starts anew each time
# Fixed on 2026-12-27, before the first check with a real client. Tried with the speexdsp.dll of that client.
ALIKE, APART = 0.8, 0.4  # the right packet, and its distance to the next best
CLEAR_SHARE = 0.98
SAME_STAMP_SECONDS = 0.003  # two streams of one microphone get nearly the same time stamp for a packet


def noise(rng: np.random.Generator) -> np.ndarray:
    """One second of noise at -30 dBFS in the band of speech, different in every packet. Nobody hears it."""
    sound = sosfilt(butter(4, (200, 6000), "bandpass", fs=RATE, output="sos"), rng.standard_normal(2 * RATE))
    sound = sound[RATE:]
    return np.round(sound / sound.std() * 32768 * 10 ** (-30 / 20)).astype(np.int16)


class CheckMemory:
    """The block that the plugin shares with us, only in memory."""

    def __init__(self, samples: np.ndarray) -> None:
        self.name = f"Local\\m1win-check-{os.getpid()}-{secrets.token_hex(8)}"
        sound = np.asarray(samples, "<i2").tobytes()
        self._notes = HEADER_BYTES + CAPACITY * (PACKET.itemsize + FRAME_NOTE.itemsize)
        self._map = mmap.mmap(-1, self._notes + len(sound), tagname=self.name)
        self._map[self._notes :] = sound
        self._map[:HEADER_BYTES] = struct.pack("<8Q", MAGIC, CAPACITY, len(samples), 0, 0, 0, 0, 0)

    def number(self, offset: int) -> int:
        return struct.unpack_from("<Q", self._map, offset)[0]

    def packets(self) -> np.ndarray:
        return self._read(HEADER_BYTES, PACKET, self.number(PACKETS))

    def frames(self) -> np.ndarray:
        return self._read(HEADER_BYTES + CAPACITY * PACKET.itemsize, FRAME_NOTE, self.number(FRAMES))

    def _read(self, first: int, kind: np.dtype, count: int) -> np.ndarray:
        return np.frombuffer(self._map[first : first + count * kind.itemsize], kind)

    def close(self) -> None:
        self._map.close()

    def __enter__(self) -> CheckMemory:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()


def verdict(packets: np.ndarray, frames: np.ndarray, refused: int) -> dict:
    """How many packets old the sound in a frame is. `Unclear` if the frames do not agree."""
    frames = frames[SETTLE_FRAMES:]
    if len(frames) < 100 * SECONDS // 2:
        raise Unclear(f"only {len(frames)} frames")
    if refused:
        raise Unclear(f"{refused} packets or frames could not be used")
    clear = (frames["best"] >= ALIKE) & (frames["best"] - frames["second"] >= APART)
    if clear.mean() < CLEAR_SHARE:
        raise Unclear(f"only {clear.mean():.1%} of the frames show their packet")
    older = np.unique(frames["older"][clear])
    if len(older) != 1:
        raise Unclear(f"the sound is not always equally old: {older.tolist()} packets")
    taken = packets["taken"][frames["packets"] - 1]
    lag = 1000 * (frames["handled"] - taken) / COUNTER_FREQUENCY
    return {
        "packets_old": int(older[0]),
        "of_processing": PROCESSING_PACKETS,
        "error_packets": int(older[0]) - PROCESSING_PACKETS,
        "frames": len(frames),
        "clear": round(float(clear.mean()), 4),
        "alike": round(float(np.median(frames["best"])), 3),
        "next_best": round(float(np.median(frames["second"])), 3),
        "frame_after_packet_ms": round(float(np.median(lag)), 3),
    }


def stamp_age(packets: np.ndarray) -> dict:
    """How old the time stamp is when Mumble takes the packet. That of a first sample is over 10 ms old."""
    age = 1000 * (packets["taken"] / COUNTER_FREQUENCY - packets["stamp"] / 1e7)
    return {name: round(float(np.percentile(age, share)), 3) for name, share in (("p1", 1), ("median", 50))}


def agreement(packets: np.ndarray, frames: np.ndarray, arrived: np.ndarray, stamps: np.ndarray) -> float:
    """The share of frames for which `match`, as in a run, finds the last packet that Mumble really had.

    Both sides name a packet by the time stamp of Windows, so this compares the same packet in two streams.
    """
    chosen, used, _ = match(frames["handled"] / COUNTER_FREQUENCY, arrived)
    really = packets["stamp"][frames["packets"][chosen] - 1] / 1e7
    return float(np.mean(np.abs(really - stamps[used]) < SAME_STAMP_SECONDS))


@contextlib.contextmanager
def environment(plugin: Path, shared: str, device: str) -> Iterator[None]:
    values = {"MUMBLE_VERSION_ROOT": str(plugin.parents[1]), "M1WIN_CHECK": shared, "M1WIN_DEVICE": device}
    os.environ.update(values)
    try:
        yield
    finally:
        for name in values:
            os.environ.pop(name, None)


def _wait(what: str, reached: Callable[[], bool], watch: AwayWatch, seconds: float) -> None:
    deadline = time.monotonic() + seconds
    while not reached():
        if time.monotonic() > deadline:
            raise Unclear(f"{what} did not happen within {seconds:g} s")
        watch.pause(0.05)


@dataclasses.dataclass(frozen=True)
class Seen:
    packets: np.ndarray
    frames: np.ndarray
    refused: int
    clock: PacketClock


def run(setup, variant: str, rng: np.random.Generator, watch: AwayWatch) -> dict:
    """The answer. `Refused` if the harness itself cannot tell which packet Mumble had."""
    seen = observe(setup, variant, rng, watch)
    answer = verdict(seen.packets, seen.frames, seen.refused)
    share = agreement(seen.packets, seen.frames, np.array(seen.clock.arrived), np.array(seen.clock.stamps))
    answer |= {"harness_finds_the_same_packet": round(share, 4), "stamp_age_ms": stamp_age(seen.packets)}
    if share < CLEAR_SHARE:
        raise Refused(f"the harness finds another packet than Mumble had in {1 - share:.1%} of the frames")
    return answer


def observe(setup, variant: str, rng: np.random.Generator, watch: AwayWatch, hooked: str = "") -> Seen:
    """Starts only the talker, behind a gate that stays shut. `hooked` is another device, for a test."""
    route, port, profiles = setup.route, free_port(), temporary_folder()
    gate = Gate(HOST, port, (HOST, port))  # nobody ever opens it
    try:
        with CheckMemory(noise(rng)) as memory:
            with environment(setup.plugin, memory.name, hooked or route.mic), Sandbox() as sandbox:
                folder = profiles / mumble.TALKER
                mumble.write_profile(
                    folder,
                    mumble.TALKER,
                    variant,
                    route.mic,
                    route.sink,
                    HOST,
                    port,
                    "0" * 40,
                    plugin=setup.plugin,
                )
                command = mumble.arguments(
                    str(setup.client), str(folder), mumble.TALKER, HOST, port, secrets.token_hex(8)
                )
                child = sandbox.start(command, setup.client.parent, profiles / "check.out")
                children = {mumble.TALKER: child}
                watch.ours.add(child.pid)
                _wait("the start of the plugin", lambda: memory.number(STATE) != 0, watch, 20)
                if (state := memory.number(STATE)) != 1:
                    step, error = STEPS.get(state, f"step {state}"), memory.number(ERROR)
                    raise Unclear(f"the plugin failed at {step} (0x{error:08x})")
                _wait("the first sound", lambda: memory.number(FRAMES) >= SETTLE_FRAMES, watch, 10)
                require_no_crash_reports(children)
                before = memory.number(REFUSED)  # it needs five packets before it can compare
                with PacketClock(route.mic) as clock:
                    for _ in range(SECONDS):
                        watch.pause(1.0)
                        watch_clients(sandbox, children, route, watch)
                # The frames first: Mumble goes on, and each frame points at a packet that must be there.
                frames = memory.frames()
                packets = memory.packets()
                refused = memory.number(REFUSED) - before
    finally:
        gate.close()
        remove_profiles(profiles)
    return Seen(packets, frames, refused, clock)
