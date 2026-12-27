"""Put recordings of different devices on one clock.

Every block from WASAPI says when its first sample was recorded, on the performance counter that all devices
share. A straight line through those times gives the exact start and speed of each stream; both streams are
then read out at the same moments. The result is one stereo recording, aligned to a fraction of a sample.
"""

from __future__ import annotations

import dataclasses

import numpy as np

RATE = 48000
_TAPS = 32
# Both limits were fixed on 2026-12-26, before the first recording on a real device.
TIMING_BUDGET_MS = 1.0  # 95% of the time stamps must be this close to the fitted clock
RATE_LIMIT_PPM = 500


class ClockError(RuntimeError):
    """The recording cannot be placed in time, so no delay may be derived from it."""


@dataclasses.dataclass(frozen=True)
class Block:
    time: float  # seconds
    samples: np.ndarray
    position: int  # of the first sample, as counted by the device
    discontinuity: bool = False
    bad_time: bool = False


class FirstSample:
    """Tells when the first sample of a microphone packet was recorded.

    Windows documents its time stamp as exactly that. On the USB microphone of the first series it was the
    time of the *end* (measured on 2026-12-27, see the README). Another driver can do what is documented, so
    the stamps themselves have to show it: no sample was recorded after its packet arrived. A stamp of the
    first sample is at least one packet old, and one of the end can be new. The client uses the same fact
    (`capture.rs` in `crates/brmble-device`), but lets no sound out before it knows. Here a wrong time in the
    first packets does no harm, because `bursts.match` leaves out the first 20.

    Not for a loopback recording: that is made before the sound is played.
    """

    def __init__(self) -> None:
        self.of_end = False  # once seen, it holds: a thread that is late sees only old stamps

    def __call__(self, stamp: float, arrived: float, length: float) -> float:
        self.of_end = self.of_end or stamp + length / 2 > arrived
        return min(stamp - length if self.of_end else stamp, arrived - length)


@dataclasses.dataclass(frozen=True)
class Placement:
    """One stream on the shared clock: sample `n` was recorded at `start + n / rate`."""

    samples: np.ndarray
    start: float
    rate: float
    gaps: int
    timing_error_ms: float

    @property
    def drift_ppm(self) -> float:
        return 1e6 * (self.rate / RATE - 1)

    @property
    def end(self) -> float:
        return self.start + (len(self.samples) - 1) / self.rate


def place(blocks: list[Block]) -> Placement:
    """Put every block at the position the device gave it, and fit the clock through the reliable times.

    Lost audio shows as a jump of the device position. Times are never used to guess how much was lost.
    """
    blocks = [block for block in blocks if len(block.samples)]
    good = np.array([not block.bad_time for block in blocks], bool)
    if good.sum() < 10:
        raise ClockError(f"only {good.sum()} blocks with a reliable time")
    if (~good).sum() > len(blocks) / 100:
        raise ClockError("the device reports unreliable times")
    counts = np.array([block.position - blocks[0].position for block in blocks], float)
    lengths = np.array([len(block.samples) for block in blocks])
    missing = counts[1:] - (counts[:-1] + lengths[:-1])
    if (missing < 0).any():
        raise ClockError("the device position runs backwards")
    moments = np.array([block.time for block in blocks])
    elapsed = moments[good][-1] - moments[good][0]
    if counts[good][-1] - counts[good][0] > (elapsed * 1.01 + 0.1) * RATE:
        raise ClockError("the device position runs ahead of the time")
    flagged = np.array([block.discontinuity for block in blocks[1:]], bool)  # the first one always is
    samples = np.zeros(int(counts[-1]) + lengths[-1], np.float32)
    for first, block in zip(counts.astype(int), blocks, strict=True):
        samples[first : first + len(block.samples)] = block.samples
    times, places, offset = moments[good], counts[good], moments[good][0]
    keep = np.ones(len(times), bool)
    for _ in range(3):  # leave out single late time stamps
        slope, begin = np.polyfit(places[keep], times[keep] - offset, 1)
        error = times - offset - (begin + slope * places)
        keep = np.abs(error) <= max(4 * np.median(np.abs(error[keep])), 1e-5)
    residual = 1000 * float(np.percentile(np.abs(error), 95))
    if residual > TIMING_BUDGET_MS:
        raise ClockError(f"the times are {residual:.1f} ms off, more than {TIMING_BUDGET_MS} ms")
    if abs(slope * RATE - 1) > RATE_LIMIT_PPM / 1e6:
        raise ClockError(f"the device runs at {1 / slope:.0f} Hz instead of {RATE}")
    gaps = int(np.count_nonzero((missing > 0) | flagged))
    return Placement(samples, offset + begin, 1 / slope, gaps, residual)


def read_at(placement: Placement, start: float, count: int) -> np.ndarray:
    """`count` samples at the standard rate from the moment `start`, by windowed-sinc interpolation."""
    where = (start - placement.start + np.arange(count) / RATE) * placement.rate
    base = np.floor(where).astype(np.int64)
    fraction = where - base
    offsets = np.arange(-_TAPS // 2 + 1, _TAPS // 2 + 1)
    padded = np.concatenate([np.zeros(_TAPS), placement.samples, np.zeros(_TAPS)])
    result = np.empty(count, np.float32)
    for first in range(0, count, RATE):
        part = slice(first, min(first + RATE, count))
        distance = fraction[part, None] - offsets
        window = 0.5 + 0.5 * np.cos(np.pi * np.clip(distance / (_TAPS / 2), -1, 1))
        weights = np.sinc(distance) * window
        index = np.clip(base[part, None] + offsets + _TAPS, 0, len(padded) - 1)
        result[part] = np.sum(padded[index] * weights, axis=1)
    return result


def align(left: list[Block], right: list[Block]) -> tuple[np.ndarray, dict]:
    """Stereo recording (left, right) on one clock, plus what is known about its quality."""
    placed = []
    for name, blocks in (("left", left), ("right", right)):
        try:
            placed.append(place(blocks))
        except ClockError as error:
            raise ClockError(f"{name} stream: {error}") from error
    a, b = placed
    start, end = max(a.start, b.start), min(a.end, b.end)
    count = int((end - start) * RATE)
    if count < RATE:
        raise ClockError("the two recordings overlap for less than a second")
    facts = {
        "seconds": round(count / RATE, 2),
        "gaps": [a.gaps, b.gaps],
        "drift_ppm": [round(a.drift_ppm, 1), round(b.drift_ppm, 1)],
        "timing_error_ms": [round(a.timing_error_ms, 3), round(b.timing_error_ms, 3)],
    }
    return np.stack([read_at(a, start, count), read_at(b, start, count)], axis=1), facts
