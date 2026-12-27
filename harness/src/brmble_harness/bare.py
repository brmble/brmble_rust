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

SR = 48000
STEP = SR // 100  # one packet of 10 ms
# A packet of the recording is the same if what differs is this far below it. DB_SEEN. One changed packet gives more
# than -10 dB (tests/test_bare.py).
SAME_DB = -30.0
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
    most that a packet differs}

    The microphone cuts the speech into packets at a place that differs per call, and Opus gives something else for
    another place. So first all 480 places are tried on a short piece of loud speech.
    """
    codec = rig.codec(rig.clients(variant)[0])

    def alone(x):
        return opus.roundtrip(x, *codec)

    size = SR * codec[1] // 1000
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
    for place in range(size):
        y = alone(ref[at - before - place : at + want])[before + place :]
        for shift in (lag - 1, lag, lag + 1):
            x = deg[at + shift : at + shift + want]
            best = min(best, (float(np.sum((x - y[: len(x)]) ** 2)), place, shift))
    _, place, shift = best
    first = (at - before - place) % size
    y = alone(ref[first:])
    far = _far(deg[first + shift :], y)
    other = np.flatnonzero(far > SAME_DB)
    return {
        "packets": int(np.isfinite(far).sum()),
        "other": [(round((first + shift + i * STEP) / SR, 2), round(float(far[i]), 1)) for i in other],
        "worst_db": round(float(far.max()), 1),
    }


def from_opus(event_s, other, near_s=0.05):
    """Whether everything around this moment is what Opus alone makes."""
    return all(abs(s - event_s) > near_s for s, _ in other)
