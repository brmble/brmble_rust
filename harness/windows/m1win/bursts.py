"""The known test signal of the plugin route, and the delay between two places where it appears.

Pure computation. The signal is short noise bursts that never repeat, so a wrong match by one packet of 10 ms
is impossible. A burst only counts if its best delay stands out clearly from every other delay.
"""

from __future__ import annotations

import ctypes
import dataclasses
from pathlib import Path

import numpy as np
from scipy.ndimage import uniform_filter1d
from scipy.signal import butter, correlate, sosfilt

from .timeline import RATE, Block

FRAME = 480  # samples per frame of Mumble and per packet of the audio engine
BURST_FRAMES, PERIOD_FRAMES, PERIODS = 40, 200, 60  # 0.4 s of sound every 2 s, repeated after 2 minutes
LEVEL_DBFS = -70.0  # of a burst, as an average (RMS)
LOUDEST_DBFS = -50.0  # no single sample goes beyond this. Every client and stream has it as a hard limit
BAND = (300.0, 6000.0)
EARLIEST, LATEST = -0.06, 0.6  # seconds
SAME_PEAK = 0.0015  # seconds around the best delay that belong to the same peak
CLEAR = 2.0  # how much higher the best delay must be than any other
CLEAR_SHARE = 0.75  # of the bursts that must have a clear delay
PROCESSING_PACKETS = 1  # Mumble's own processing holds the sound back by 10 ms (`processing_delay`)
SMOOTHING = 5  # packets; only faster changes count, since slow ones look the same one packet later
QUIET = 2.0  # mean square in 16 bits; below this Mumble hears hardly more than rounding noise
SAME_SHAPE, MARGIN = 0.6, 0.2  # correlation that the best shift needs, and its lead over the second
HEARD = 0.5  # how much 10 ms of the recording must be like a packet that was heard, see `sound_lost`
AROUND = 576  # samples; so far from its place in the burst a packet is still looked for: 12 ms
JUMP = 144  # samples; a packet that is only heard farther than this from the last one jumped: 3 ms
MOST_LAG = 0.004  # seconds between a packet and its frame; more could mean the packet before it


class Unclear(RuntimeError):
    """The frames cannot be matched to packets of the microphone, so no delay may be derived."""


@dataclasses.dataclass(frozen=True)
class Found:
    start: float  # seconds since the start of the recording
    delay_ms: float
    contrast: float

    @property
    def clear(self) -> bool:
        return self.contrast >= CLEAR


def signal(rng: np.random.Generator) -> np.ndarray:
    """16-bit samples; frame `n` of the talker gets the samples from `480 * n`."""
    whole = np.zeros((PERIODS, PERIOD_FRAMES * FRAME))
    length = BURST_FRAMES * FRAME
    band = butter(4, BAND, "bandpass", fs=RATE, output="sos")
    edge = np.minimum(1, np.minimum(np.arange(length), np.arange(length)[::-1]) / 480)
    for period in whole:
        noise = sosfilt(band, rng.standard_normal(length))
        period[:length] = noise / noise.std() * edge * 10 ** (LEVEL_DBFS / 20) * 32768
    return np.round(whole.ravel()).astype("<i2")


def match(handled: np.ndarray, arrived: np.ndarray) -> tuple[np.ndarray, np.ndarray, dict]:
    """Which packet of the microphone became which frame. Both arguments are moments in seconds.

    Mumble takes every waiting packet at each event of the audio engine and makes one frame of it, so frames
    and packets differ by one constant number. A frame is handled just after its packet became available.
    Returns frame numbers, packet numbers and the lag between them.
    """
    if len(arrived) < 100:
        raise Unclear("too few packets of the microphone")
    frames = np.flatnonzero((handled > arrived[20]) & (handled < arrived[-20]))
    if len(frames) < 50:
        raise Unclear("too few frames of the talker")
    middle = frames[len(frames) // 2]
    guess = int(np.searchsorted(arrived, handled[middle])) - 1 - middle
    lags = {}
    for constant in range(guess - 3, guess + 4):
        packets = frames + constant
        inside = (packets >= 0) & (packets < len(arrived))
        lags[constant] = float(np.median(handled[frames[inside]] - arrived[packets[inside]]))
    constant = min(lags, key=lambda number: abs(lags[number] - 0.001))
    packets = frames + constant
    inside = (packets >= 0) & (packets < len(arrived))
    frames, packets = frames[inside], packets[inside]
    lag = handled[frames] - arrived[packets]
    parts = [float(np.median(part)) for part in np.array_split(lag, 8)]
    if not -0.002 <= min(parts) <= max(parts) <= MOST_LAG:
        raise Unclear(
            f"frames do not follow the packets: lag {1000 * min(parts):.1f} to {1000 * max(parts):.1f} ms"
        )
    facts = {
        "median_ms": round(1000 * float(np.median(lag)), 2),
        "p95_ms": round(1000 * float(np.percentile(lag, 95)), 2),
        "parts_ms": [round(1000 * min(parts), 2), round(1000 * max(parts), 2)],
    }
    return frames, packets, facts


def packets_between(
    processed: np.ndarray, observed: np.ndarray, frames: np.ndarray, packets: np.ndarray
) -> int:
    """How many packets older the sound in a frame is than the packet that `match` gave it.

    `match` works with times only. If Mumble always were one packet behind, every delay would be 10 ms wrong,
    and no time could show it. The sound can: `processed` is the level of each frame in Mumble just before the
    plugin replaces it, `observed` that of each packet as we saw it. Both go up and down together at exactly
    one shift. That shift is the processing of Mumble itself plus any error of `match`, so whatever it is,
    adding it to the measured delay gives the delay of real sound.

    It needs a microphone that hears something, and works best without noise suppression.
    """
    if len(frames) < 200 or np.median(observed[packets]) < QUIET:
        raise Unclear("the microphone is too quiet to show which packet is in which frame")

    def shape(levels: np.ndarray) -> np.ndarray:
        logs = np.log(levels + 1)
        return logs - uniform_filter1d(logs, SMOOTHING, mode="nearest")

    ours, theirs, alike = shape(observed), shape(processed[frames]), {}
    for older in range(-5, 6):
        index = packets - older
        inside = (index >= 0) & (index < len(ours))
        a, b = theirs[inside], ours[index[inside]]
        alike[older] = float(np.corrcoef(a, b)[0, 1]) if a.std() > 0 and b.std() > 0 else 0.0
    second, best = sorted(alike, key=alike.get)[-2:]
    if alike[best] < SAME_SHAPE or alike[best] - alike[second] < MARGIN:
        raise Unclear("the sound of the microphone does not show which packet is in which frame")
    return best


def as_recorded(
    frames: np.ndarray, packets: np.ndarray, recorded: list[Block], samples: np.ndarray
) -> list[Block]:
    """The signal at the times at which the microphone would have recorded it."""
    blocks = []
    for frame, packet in zip(frames, packets, strict=True):
        source, first = recorded[packet], frame * FRAME % len(samples)
        sound = samples[first : first + FRAME].astype(np.float32) / 32768
        blocks.append(dataclasses.replace(source, samples=sound))
    return blocks


def delays(source: np.ndarray, result: np.ndarray) -> list[Found]:
    """How much later `result` holds every complete burst of `source`. Both on one time line."""
    before, after, near = (int(seconds * RATE) for seconds in (-EARLIEST, LATEST, SAME_PEAK))
    loud = np.flatnonzero(np.abs(source) > 1e-6)
    if len(loud) == 0:
        return []
    found = []
    for part in np.split(loud, np.flatnonzero(np.diff(loud) > RATE // 4) + 1):
        first, last = int(part[0]), int(part[-1]) + 1
        whole = last - first > 0.95 * BURST_FRAMES * FRAME
        if not whole or first < before or last + after > len(result):
            continue
        strength = np.abs(correlate(result[first - before : last + after], source[first:last], "valid"))
        best = int(np.argmax(strength))
        others = np.delete(strength, slice(max(0, best - near), best + near + 1))
        shift = 0.0
        if 0 < best < len(strength) - 1:  # the top of the parabola through three points
            left, top, right = strength[best - 1 : best + 2]
            shift = 0.5 * (left - right) / (left - 2 * top + right) if left - 2 * top + right else 0.0
        contrast = float(strength[best] / others.max()) if others.max() > 0 else 0.0
        found.append(Found(first / RATE, 1000 * (best + shift - before) / RATE, contrast))
    return found


def sound_lost(source: np.ndarray, result: np.ndarray, found: list[Found], look_ahead: int) -> dict:
    """Which packets of the bursts were not heard. The same rule for every client.

    A decoder makes 10 ms of sound from a packet, `look_ahead` samples later than the encoder got it. So each
    such piece belongs to exactly one packet, and it is like the source if that packet was there. Concealment
    is not: it cannot know noise that never repeats. The limit was fixed with losses made on purpose, before
    any real recording, see the README.

    It sees only the bursts, a fifth of the time. A jump is a change of the delay between two packets: sound
    was put in between or left out. A burst with a jump has no single delay, but its packets were heard. What
    comes more than `AROUND` from its place counts as lost.
    """
    times, jumps, least, packets = [], 0, 1.0, 0
    for burst in found:
        first, before = round(burst.start * RATE), None
        middle = round(burst.delay_ms * RATE / 1000)
        for number in range(1, BURST_FRAMES):
            at = first + number * FRAME - look_ahead
            low, high = at + middle - AROUND, at + middle + FRAME + AROUND
            if at < 0 or low < 0 or high > len(result):
                continue
            packets += 1
            piece, place = result[low:high].astype(float), source[at : at + FRAME].astype(float)
            energy = np.concatenate([[0.0], np.cumsum(piece**2)])
            power = np.sqrt(np.maximum(energy[FRAME:] - energy[:-FRAME], 0)) * np.linalg.norm(place)
            strength = np.abs(correlate(piece, place, "valid")) / np.maximum(power, 1e-15)
            best = int(np.argmax(strength))
            alike = float(strength[best])
            least = min(least, alike)
            if alike < HEARD:
                times.append(round(at / RATE, 2))
                continue
            if before is not None:
                # Concealment repeats sound. So a packet can be there twice, and then it did not jump.
                near = slice(max(0, before - JUMP), before + JUMP + 1)
                if strength[near].max() >= HEARD:
                    best = near.start + int(np.argmax(strength[near]))
                else:
                    jumps += 1
            before = best
    return {
        "packets": packets,
        "lost": len(times),
        "jumps": jumps,
        "least_alike": round(least, 3),
        "at_s": times,
    }


def describe(found: list[Found]) -> dict:
    """Numbers of one recording. Without enough clear bursts there is no delay."""
    clear = [burst for burst in found if burst.clear]
    facts = {
        "bursts": len(found),
        "clear": len(clear),
        "contrast": round(float(np.median([burst.contrast for burst in found])), 1) if found else 0.0,
    }
    if len(found) < 3 or len(clear) < CLEAR_SHARE * len(found):
        return facts
    values = np.array([burst.delay_ms for burst in clear])
    return facts | {
        "delay_ms": round(float(np.median(values)), 2),
        "min": round(float(values.min()), 2),
        "max": round(float(values.max()), 2),
        "delays": [round(float(value), 2) for value in values],
    }


def through_processing(client: Path, sound: np.ndarray, suppression: bool) -> np.ndarray:
    """What Mumble makes of 16-bit microphone sound before the plugin and the encoder get it.

    Uses speexdsp.dll of the released client with the settings of `AudioInput::resetAudioProcessor`.
    """
    library = ctypes.CDLL(str(client.parent / "speexdsp.dll"))
    library.speex_preprocess_state_init.restype = ctypes.c_void_p
    state = ctypes.c_void_p(library.speex_preprocess_state_init(FRAME, RATE))

    def control(request: int, value: int) -> int:
        number = ctypes.c_int(value)
        if library.speex_preprocess_ctl(state, request, ctypes.byref(number)):
            raise RuntimeError(f"speexdsp refuses request {request}")
        return number.value

    # denoise, VAD, AGC, dereverb, AGC target, AGC highest gain, AGC decrement (speex_preprocess.h)
    for request, value in ((0, int(suppression)), (4, 1), (2, 1), (8, 1), (46, 30000), (30, 29), (28, -60)):
        control(request, value)
    result = sound.astype(np.int16)
    for first in range(0, len(result) - FRAME + 1, FRAME):
        if suppression:
            control(18, -30 - control(35, 0))  # strength minus the present gain, as in AudioInput.cpp:898
        library.speex_preprocess_run(state, result[first:].ctypes.data_as(ctypes.POINTER(ctypes.c_int16)))
    library.speex_preprocess_state_destroy(state)
    return result


def processing_delay(client: Path, suppression: bool, rng: np.random.Generator) -> dict:
    """Delay of the sound processing that Mumble does before the plugin, measured on its own library."""
    noise = sosfilt(butter(4, BAND, "bandpass", fs=RATE, output="sos"), rng.standard_normal(6 * RATE))
    loudness = 1000 * (1 + np.sin(2 * np.pi * 3 * np.arange(len(noise)) / RATE))  # comes and goes, as speech
    sound = np.round(noise / noise.std() * loudness).astype(np.int16)
    result = through_processing(client, sound, suppression)
    piece = sound[2 * RATE : 4 * RATE].astype(float)
    strength = np.abs(correlate(result[2 * RATE - 480 : 4 * RATE + 2400].astype(float), piece, "valid"))
    best = int(np.argmax(strength))
    others = np.delete(strength, slice(max(0, best - 72), best + 73))
    return {
        "delay_ms": round(1000 * (best - 480) / RATE, 3),
        "contrast": round(float(strength[best] / others.max()), 1),
    }
