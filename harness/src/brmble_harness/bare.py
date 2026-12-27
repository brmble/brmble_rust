"""Is a recording from Brmble to Brmble exactly what Opus alone makes of the same speech?

In a good network it has to be, because Brmble changes nothing: every packet arrives and is played at the same speed.
So a difference is a fault of ours, however small, and an alarm of the detectors at a place without a difference comes
from Opus itself. This decides nothing, and it changes no limit (docs/research/03, section 8.4, question D).

It stops being true as soon as Brmble changes the voice on purpose: from milestone 6 (docs/PLAN.md) it will have a
volume control and noise suppression. Then this comparison has to go, or to run with those switched off. It also says
nothing about a bad network, where Brmble repairs packets and changes its speed. See `holds_for`.
"""

import numpy as np

from . import opus, rig
from .signals import runs

SR = 48000
STEP = SR // 100  # one packet of 10 ms
# Opus looks at the kind of sound in steps of 20 ms (inferred). So with packets of 10 ms it also matters whether a sound
# starts in an even or an odd packet: with the wrong one, half of all packets are different.
PERIOD = SR // 50
# A packet of the recording is the same if what differs is this far below it. In the first 40 recordings (calibration
# speech, 82,464 packets with sound) 99.1% were, and most of them to the last bit or two. Of ten texts
# that were recorded twice, 145 of the 190 others are at the same place both times. So most do not come from the call.
# Another build of the same Opus may do it (inferred).
SAME_DB = -30.0
# One changed or lost packet differs more than this (tests/test_bare.py). In those recordings 3 packets did.
CLEARLY_DB = -10.0
# Below this nothing is compared: the rounding to 16 bits is as loud there.
FLOOR = 10 ** (-60 / 20)
TOO_MANY = 0.5  # with a larger share of other packets than this, Brmble changes the voice, and the comparison is over
SEARCH_S, BEFORE_S = 0.3, 0.3  # the speech that finds the place of the packets, and what the encoder hears before it


def holds_for(variant, network):
    """Only Brmble on both sides, and only without a network that loses, delays or changes packets."""
    return not network and all(map(rig.is_brmble, rig.clients(variant)))


def _far(x, y):
    """How far each packet of y is from that of x, in dB. x and y begin at the same moment."""
    n = min(len(x), len(y)) // STEP * STEP
    x, y = x[:n].reshape(-1, STEP), y[:n].reshape(-1, STEP)
    loud = np.mean(x**2, 1)
    far = 10 * np.log10((np.mean((x - y) ** 2, 1) + 1e-12) / (loud + 1e-12))
    return np.where(np.maximum(loud, np.mean(y**2, 1)) > FLOOR**2, far, -np.inf)


def _loudest(x, seconds):
    n = int(seconds * SR)
    power = np.add.reduceat(x**2, np.arange(0, len(x), n))[: len(x) // n]
    first = int(BEFORE_S // seconds) + 1
    return (first + int(np.argmax(power[first:-1]))) * n


def compare(ref, deg, variant):
    """{"packets": how many had sound, "other": [(second, dB)] of those that Opus alone would not give, "worst_db": the
    most that a packet differs, "compared": [(start, end)] in seconds, where packets had sound}

    The microphone cuts the speech into packets at a place that differs per call, and Opus gives something else for
    another place. So first all places within one PERIOD are tried on a short piece of loud speech.
    """
    codec = rig.codec(rig.clients(variant)[0])

    def alone(x):
        return opus.roundtrip(x, *codec)

    at = _loudest(ref, SEARCH_S)
    before, want = int(BEFORE_S * SR), int(SEARCH_S * SR)
    # How much later the recording is than Opus alone. That is the same wherever the packets begin.
    y = alone(ref[at - before : at + want])[before:]
    room = SR // 2
    long = deg[at : at + want + room]
    n = len(long) + len(y)
    match = np.fft.irfft(np.fft.rfft(long, n) * np.fft.rfft(y, n).conj(), n)[:room]
    lag = int(np.argmax(match))

    best = (np.inf, 0, 0)
    for place in range(PERIOD):
        y = alone(ref[at - before - place : at + want])[before + place :]
        for shift in (lag - 1, lag, lag + 1):
            x = deg[at + shift : at + shift + want]
            best = min(best, (float(np.sum((x - y[: len(x)]) ** 2)), place, shift))
    _, place, shift = best
    # On a short piece the wrong kind of packet, even or odd, can win by chance. Over the whole recording it cannot.
    starts = [(at - before - place + half) % PERIOD for half in (0, STEP)]
    whole = [_far(deg[first + shift :], alone(ref[first:])) for first in starts]
    first, far = min(zip(starts, whole, strict=True), key=lambda x: np.sum(x[1] > SAME_DB))
    other = np.flatnonzero(far > SAME_DB)
    compared = runs(np.isfinite(far)) * STEP + first + shift
    return {
        "packets": int(np.isfinite(far).sum()),
        "other": [(round((first + shift + i * STEP) / SR, 2), round(float(far[i]), 1)) for i in other],
        "worst_db": round(float(far.max()), 1),
        "compared": [(round(float(s), 2), round(float(e), 2)) for s, e in compared / SR],
    }


def from_opus(event_s, result, near_s=0.05):
    """Whether everything around this moment is what Opus alone makes. None if nothing around it was compared."""
    if any(abs(s - event_s) <= near_s for s, _ in result["other"]):
        return False
    return True if any(s - near_s <= event_s <= e + near_s for s, e in result["compared"]) else None
