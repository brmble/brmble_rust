"""Everything that can have been said if an utterance gave these packets. See harness/mute/README.md.

`packets.explain` finds one history of an utterance: where it began, what was left out, and where it ended. But another
one can give the very same packets, every byte, if the sound there is too soft to be sent. If that one has sound from a
time that was closed, nobody can say that the packets are good. So this follows all of them, from every start that can
give the first packet to the end of the last one, and asks whether any of them has such sound.

It never says that something is good because it did not look. If it had to stop early, it says so (`lost`), and then
nothing is known about the utterance.

**What it does not try.** There are about eight million starts, and trying them all takes minutes for each utterance. A
start or a cut of which the sound does not look like that of the history that is known cannot give the same packet, and
is skipped. `Sift` says what "does not look like it" is, counts what it skips, and keeps how close the closest one was.
How that border was chosen and tried is in the README.
"""

from dataclasses import dataclass, field

import numpy as np
from scipy.signal import fftconvolve

from .packets import (
    BEHIND,
    FADE,
    FADE_IN,
    FADE_OUT,
    FRAME,
    LONGEST,
    Maker,
    Start,
    Way,
    _counts,
    _different,
    _in_nothing,
    _piece,
    _rise,
    is_from,
)

BORDER = 0.3  # see Sift
BUDGET = 1_000_000  # packets that are made for one utterance, about a minute. Ten that are skipped count as one
EMPHASIS = 0.85  # of CELT, at 48 kHz


def _coded():
    """What CELT writes down of a packet, as a matrix: from the end of the packet before it and the packet itself to 480
    numbers. That is the emphasis, and the fold of the MDCT at both ends, where the window of Opus rises and falls. The
    cosines after that only turn the numbers around, so angles and lengths stay as they are here."""
    size = FADE_OUT + FRAME
    emphasis = np.eye(size) - EMPHASIS * np.eye(size, k=-1)
    window = np.sin(np.pi / 2 * np.sin(np.pi / 2 * (np.arange(FADE_OUT) + 0.5) / FADE_OUT) ** 2)
    fold, half = np.zeros((FRAME, size)), FADE_OUT // 2
    k = np.arange(half)
    fold[k, half + k], fold[k, half - 1 - k] = window[half + k], -window[half - 1 - k]
    flat = np.arange(half, FRAME - half)
    fold[flat, flat + half] = 1
    end = np.arange(FRAME - half, FRAME)
    fold[end, FRAME + half - 1 - k], fold[end, FRAME + half + k] = window[half + k], window[half - 1 - k]
    return fold @ emphasis


class Sift:
    """How much a packet looks like the one that is known, 1 if it is the same and about 0 if it has nothing to do with
    it: its part in the direction of the known one, as CELT sees both. The same bytes mean the same loudness in every
    band and the same shape, so two sounds that give them cannot be far apart."""

    def __init__(self, known, border=None):
        """`known` has for each packet the end of the one before it and the packet, or None."""
        coded = _coded()
        self.border, self.kernels = BORDER if border is None else border, []
        for pair in known:
            sound = np.zeros(FADE_OUT + FRAME) if pair is None else np.concatenate(pair).astype(float)
            power = np.sum((coded @ sound) ** 2)
            self.kernels.append(coded.T @ (coded @ sound) / power if power else None)
        self.skipped, self.closest = np.zeros(len(known), int), np.full(len(known), -np.inf)

    def skips(self, n, before, frame):
        kernel = self.kernels[n]
        if kernel is None:
            return False
        like = float(kernel[:FADE_OUT] @ before + kernel[FADE_OUT:] @ frame)
        if like >= self.border:
            return False
        self.note(n, 1, like)
        return True

    def note(self, n, count, closest):
        self.skipped[n] += count
        self.closest[n] = max(self.closest[n], closest)

    def starts(self, x, count):
        """How much the first packet looks like it for every start: a row for each cut, and then one for each silence,
        as in packets._by_likeness, and a column for each place."""
        kernel = self.kernels[0][FADE_OUT:]
        fade_in = np.append(_rise(FADE_IN), np.ones(FRAME + LONGEST)).astype(float)
        likes = np.zeros((LONGEST + FRAME, count), np.float32)

        def slide(weights):
            return fftconvolve(x, (kernel * weights)[::-1], "valid")

        for cut in range(LONGEST + 1):
            if cut <= FADE:
                # A longer cut has the same fade.
                rise = np.ones(FRAME)
                rise[:cut] = _rise(cut)
                old, new = slide((1 - rise) * fade_in[:FRAME]), slide(rise * fade_in[cut : cut + FRAME])
            likes[cut] = old[:count] + new[cut : cut + count]
        for silent in range(1, FRAME):
            likes[LONGEST + silent] = slide(np.append(np.zeros(silent), fade_in)[:FRAME])[:count]
        return likes


@dataclass
class Histories:
    closed: bool = False  # one of them has sound from a closed time
    lost: str | None = None  # why nobody knows all of them
    tried: int = 0  # packets that were made
    skipped: list = field(default_factory=list)  # for each packet, what was not tried because it is not like it
    closest: list = field(default_factory=list)  # and how much the closest of those is like it


class _Lost(Exception):
    pass


def histories(utterance, mic, known, shut, root=None, until=None, border=None):
    """All histories of an utterance, or of a part of it: from the way `root` on, or up to packet `until`.

    `known` are the packets of the history that was found, as for Sift. `shut` says how many samples with sound from a
    closed time there are before each sample of the microphone."""
    make, sift = Maker(utterance, mic), Sift(known, border)
    make.shut, make.sift = shut, sift
    gave_up, utterance.gave_up = utterance.gave_up, False
    found = Histories()
    try:
        found.closed = _any_closed(make, sift, root, until)
        if utterance.gave_up:
            raise _Lost("the search was broken off")
    except _Lost as lost:
        found.lost = str(lost)
    utterance.gave_up = gave_up
    seen = sift.skipped > 0
    found.tried = make.tried
    found.skipped, found.closest = sift.skipped.tolist(), np.where(seen, sift.closest, 0).round(3).tolist()
    return found


def reach(utterance, mic):
    """From where to where in the microphone the sound of an utterance can be at all: samples."""
    low, high = utterance.sent - BEHIND, utterance.sent + (len(utterance.packets) + 2) * FRAME
    return max(0, min(low, len(mic))), max(0, min(high, len(mic)))


def _any_closed(make, sift, root, until):
    last, whole = len(make.packets) - 1, until is None
    until, end = last if whole else until, reach(make.utterance, make.mic)[1]

    def check(ways):
        if not ways:
            # The history that is known is always among them, so this is a fault in here. It is never good.
            raise _Lost("the known history was lost")
        if make.tried + sift.skipped.sum() / 10 > BUDGET:
            raise _Lost("there are too many histories")
        return ways

    if root:
        ways = [root]
    elif make.zeros[:-1].all() and not make.zeros[-1]:
        raise _Lost("only the last packet has sound")
    elif last == 0:
        return False  # one packet of nothing
    else:
        ways = []
        for start, way in _starts(make, sift, check):
            make.start = start
            if until == 1:
                ways += _ends(make, [way]) if whole else [way]
            else:
                ways += make._on([way], 1)
            make.start = None
            check([way])
        if until == 1:
            return any(way.closed for way in check(ways))
        ways = _different(check(ways), make.mic)
    for n in range(ways[0].n, until):
        if all(way.closed for way in ways):
            return True  # the known one is among these, so one of them goes on to the end
        if not any(way.closed for way in ways) and make.shut[end] == make.shut[min(end, *(way.low for way in ways))]:
            return False  # and there is no such sound any more
        ways = _different(check(list(make._on(ways, n))), make.mic)
    return any(way.closed for way in (check(_ends(make, ways)) if whole else ways))


def _ends(make, ways):
    """Those that give the last packet as well, with how much of the sound can be in it."""
    found, last = [], len(make.packets) - 1
    for way in ways:
        for place in make._last_places(way):
            make.tried += 2 * FRAME
            if counts := _counts(make.packets[last], way.coder, way.before, make.tape(place, FRAME)):
                closed = way.closed or make.is_shut(place, place + counts[-1])
                found.append(Way(last + 1, way.coder, way.before, 0, 0, way, place, closed=closed))
    return found


def _starts(make, sift, check):
    """Every start that gives the first packet, as (start, the way to the second packet)."""
    utterance, mic, new = make.utterance, make.mic, make.coder
    seen, packets = {}, {}
    for start in _in_nothing(utterance, mic) if make.zeros[0] else _like(utterance, mic, sift):
        frame = start.samples(mic, 1)
        if (sound := frame.tobytes()) not in packets:
            make.tried += 1
            packets[sound] = is_from(make.packets[0], new.would(frame))
            check([start])
        if not packets[sound]:
            continue
        cut, on = start.cuts.get(0, 0), start.sample - start.silent + start.cuts.get(0, 0) + FRAME
        parts = (start.sample, start.sample + min(FADE, cut)), (max(start.sample, on - FRAME), on)
        closed = any(make.is_shut(*part) for part in parts)
        # A fade that is not over yet goes on in the next packet.
        key = sound, on, start.spread, start.sample if start.silent > FRAME - FADE_IN else None
        if key not in seen:
            coder = new.copy()
            coder.step(frame)
            seen[key] = start, Way(1, coder, frame[-FADE_OUT:], on, on + start.spread)
        seen[key][1].closed |= closed
    return list(seen.values())


def _like(utterance, mic, sift):
    """Every start of which the first packet looks like the one that is known."""
    low = max(0, utterance.sent - BEHIND)
    count = utterance.sent + FRAME - low
    if sift.kernels[0] is None or count <= 0:
        raise _Lost("the first packet has nothing to compare with")
    likes = sift.starts(_piece(mic, low, count + LONGEST + FRAME).astype(float), count)
    good = likes >= sift.border
    sift.note(0, int(np.sum(~good)), float(np.max(likes[~good], initial=-np.inf)))
    for row, place in np.argwhere(good).tolist():
        cut, silent = (row, 0) if row <= LONGEST else (0, row - LONGEST)
        yield Start(low + place + silent, silent, {0: cut} if cut else {})


def shut(mic, inside):
    """For `histories`: how many samples with sound from the closed times are before each sample."""
    closed = np.zeros(len(mic), bool)
    for low, high in inside:
        closed[max(0, int(np.ceil(low))) : max(0, int(np.ceil(high)))] = True
    return np.append(0, np.cumsum(closed & (np.asarray(mic) != 0)))
