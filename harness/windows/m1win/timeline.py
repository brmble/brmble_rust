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
_NEAR = 10  # blocks
FLAGGED_GAP, UNFLAGGED_GAP = 0.003, 0.02  # seconds of missing audio that count as a gap


class ClockError(RuntimeError):
    """The recording cannot be placed in time, so no delay may be derived from it."""


@dataclasses.dataclass(frozen=True)
class Block:
    time: float  # seconds
    samples: np.ndarray
    discontinuity: bool = False
    bad_time: bool = False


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
    """Join the blocks, fill real gaps with silence, and fit the clock."""
    blocks = [block for block in blocks if len(block.samples)]
    if len(blocks) < 10:
        raise ClockError(f"only {len(blocks)} blocks recorded")
    if sum(block.bad_time for block in blocks) > len(blocks) / 100:
        raise ClockError("the device reports unreliable times")
    offset = blocks[0].time
    # How much later each block came than the audio before it accounts for. A late stamp raises one value,
    # missing audio raises all that follow; so compare the lowest values before and after.
    expected = np.cumsum([0, *(len(block.samples) for block in blocks[:-1])])
    late = np.array([(block.time - offset) * RATE for block in blocks]) - expected
    parts, index, times, positions, gaps = [], 0, [], [], 0
    for number, block in enumerate(blocks):
        if 0 < number <= len(blocks) - 3:
            missing = round(late[number : number + _NEAR].min() - late[max(0, number - _NEAR) : number].min())
            if missing > (FLAGGED_GAP if block.discontinuity else UNFLAGGED_GAP) * RATE:
                parts.append(np.zeros(missing, np.float32))
                index += missing
                late[number:] -= missing
                gaps += 1
        if not block.bad_time:
            times.append(block.time)
            positions.append(index)
        parts.append(block.samples)
        index += len(block.samples)
    moments, counts = np.array(times), np.array(positions, float)
    keep = np.ones(len(moments), bool)
    for _ in range(3):  # leave out single late time stamps
        slope, start = np.polyfit(counts[keep], moments[keep] - offset, 1)
        error = moments - offset - (start + slope * counts)
        keep = np.abs(error) <= max(4 * np.median(np.abs(error[keep])), 1e-5)
    if abs(slope * RATE - 1) > 0.002:
        raise ClockError(f"the device runs at {1 / slope:.0f} Hz instead of {RATE}")
    return Placement(
        np.concatenate(parts), offset + start, 1 / slope, gaps, 1000 * float(np.percentile(np.abs(error), 95))
    )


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
