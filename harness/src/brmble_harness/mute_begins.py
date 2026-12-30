"""Where does the program begin again when somebody speaks on through a mute? See harness/mute/README.md, "An unmute
in the middle of a sentence".

With voice activation the program sends after an unmute as soon as speech stands out clearly for four blocks of 10 ms,
and it looks back at most 110 ms from there. If the voice is soft right after the unmute, that comes so late that some
speech is lost. The owner decided that this stays as it is.

So this is a second writing of that rule, from `crates/brmble-engine/src/capture/detector.rs` at the moment of that
decision. It only gets the microphone, the unmute, and where the blocks of 10 ms begin. **It is not the program:** a
fault in the program is not in here, and does not become an excuse. `crates/brmble-testkit/tests/begins.txt` has what
the program really does, and a test on each side fails if one of the two differs from it.
"""

import numpy as np
from scipy.signal import lfilter

from .packets import FRAME
from .signals import SR

# Lowest and highest frequency in Hz, and how far noise goes above its own quietest moment, in dB.
BANDS = ((100, 350, 6), (350, 900, 5), (900, 2200, 4), (2200, 5000, 3), (5000, 11_000, 3))
LOWEST = 1e-10
SMOOTH = 0.25
PARTS, PART = 10, 20  # the quietest moment is remembered for so many parts, of so many blocks
MOST = 15.0
ABOVE_NOISE = 5.0  # dB, the choice "Normal" of the program
IN_A_ROW, AVERAGE, EACH = 4, 10.0, 8.0
MARGIN, BEGAN, BACK = 2, 4.0, 10
BEFORE = 300  # blocks of silence before the recording: the talker waits for the sound


def lost(mic, at, first):
    """How many samples of speech this rule loses after an unmute at the sample `at`, if a block of 10 ms begins at
    `first`. None if it finds no beginning any more.

    The program remembers the noise in parts of 200 ms, and nothing here says where those begin. So this tries every
    place and takes the one that loses the least. What is late then is late in any case."""
    found = [lost_of(*heard(mic, first % FRAME, part), at) for part in range(PART)]
    return None if None in found else min(found)


def lost_of(ends, back, at):
    """The same, if it is known what is heard."""
    sure = sure_at(ends, back, at)
    return None if sure is None else max(0, int(ends[sure] - (back[sure] + 1) * FRAME) - at)


def sure_at(ends, back, at):
    """The number of the block after which the program is sure and begins to send, or None."""
    found = np.flatnonzero((ends > at) & (back >= 0))
    return int(found[0]) if len(found) else None


def heard(mic, phase, part=0):
    """For every block of 10 ms the sample at which it ends, and how many blocks before it speech began, or -1. The
    parts of the noise begin so many blocks earlier."""
    silence = (BEFORE + part) * FRAME - phase
    x = np.concatenate([np.zeros(silence), np.asarray(mic, float)])
    blocks = len(x) // FRAME
    x = x[: blocks * FRAME]
    stands_out, opens = np.zeros(blocks), np.zeros(blocks)
    for low, high, usual in BANDS:
        power = _power(x, low, high)
        above = np.clip(10 * np.log10(power / _quietest(power)) - usual, 0, MOST)
        stands_out += above
        opens += np.maximum(above - ABOVE_NOISE, 0)
    back = np.full(blocks, -1)
    for n in range(BEFORE, blocks):
        row = opens[n - IN_A_ROW + 1 : n + 1]
        if row.mean() > AVERAGE and row.min() > EACH:
            soft = np.flatnonzero(stands_out[n - BACK : n][::-1] <= BEGAN)
            back[n] = min((soft[0] if len(soft) else BACK) + MARGIN, BACK)
    return (np.arange(blocks) + 1) * FRAME - silence, back


def _power(x, low, high):
    """Mean power of every block in a band."""
    turn = 2 * np.pi * np.sqrt(low * high) / SR
    alpha = np.sin(turn) * (high - low) / (2 * np.sqrt(low * high))
    y = lfilter([alpha, 0, -alpha], [1 + alpha, -2 * np.cos(turn), 1 - alpha], x)
    return (y**2).reshape(-1, FRAME).mean(axis=1) + LOWEST


def _quietest(power):
    """The quietest moment of the last two seconds, for every block."""
    smooth = lfilter([SMOOTH], [1, SMOOTH - 1], power, zi=[(1 - SMOOTH) * power[0]])[0]
    parts = [smooth[n : n + PART] for n in range(0, len(smooth), PART)]
    least, found = [part.min() for part in parts], []
    for n, part in enumerate(parts):
        before = min(least[max(0, n - PARTS + 1) : n], default=np.inf)
        found.append(np.minimum(np.minimum.accumulate(part), before))
    return np.concatenate(found)
