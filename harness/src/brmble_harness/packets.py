"""Which sound of the microphone is in the first packets of an utterance?

The second listener of harness/mute has no buffer and writes down every packet. A number in a packet only claims where
its sound is from, so this looks at the sound: it makes the same packets again from the microphone. The program begins
an utterance with silence up to some sample and fades the microphone in. If it looked back, it is behind, and leaves
pieces out at the begin of packets until it no longer is. Whoever knows these few numbers gets the same out of Opus,
bit for bit. So a search for them says to the sample where the sound starts, and that nothing else is in the packets.
"""

from dataclasses import dataclass, field

import numpy as np
from scipy.signal import correlate

from . import opus
from .delay import R, _emphasis, _vertex
from .signals import SR, frame_power, to_16k

FRAME = SR // 100
# As in capture/seam.rs, dsp/fifo.rs and capture/tape.rs of the program. If one of them changes, no packet can be made
# again, and nothing is judged.
FADE_IN, FADE, LONGEST = 120, 240, 576  # samples
CHECKED = 30  # packets
# dB: a packet that was made again is the same from here on. The right numbers give no difference at all.
SAME = -60
FOUND = 0.93  # the same as LATER in mute.py
MISSING = 10  # packets: the most that can miss in the middle of an utterance


def _likeness(piece, sound):
    """Normalised correlation of a piece with every place of a sound."""
    if len(sound) < len(piece):
        return np.zeros(1)
    energy = frame_power(sound, len(piece), 1) * len(piece)
    return correlate(sound, piece, "valid", method="fft") / np.sqrt(np.sum(piece**2) * energy + 1e-7)


def _rise(n):
    return 0.5 - 0.5 * np.cos(np.pi * (np.arange(n) + 0.5) / n)


@dataclass
class Utterance:
    """From the first packet to the last, decoded without a buffer."""

    sound: np.ndarray
    bitrate: int
    came: float  # seconds on the clock of the second listener: when the first packet came
    begin: int | None = None  # the sample of the microphone at which it would begin without silence and without cuts


@dataclass
class Start:
    """The numbers that make the first packets again."""

    sample: int  # of the microphone: the first one in the packets
    silent: int = 0  # samples of silence before it
    cuts: dict = field(default_factory=dict)  # packet -> samples that are left out at its begin
    fade_in: int = FADE_IN
    same: int = 0  # packets that are the same then

    def samples(self, mic, count):
        """What the encoder gets for the first packets."""
        x = np.zeros(count * FRAME + sum(self.cuts.values()) + FADE)
        spoken = mic[self.sample : self.sample + len(x) - self.silent]
        x[self.silent : self.silent + len(spoken)] = spoken
        x[self.silent : self.silent + self.fade_in] *= _rise(self.fade_in)
        parts, at = [], 0
        for packet in range(count):
            if cut := self.cuts.get(packet, 0):
                fade = min(FADE, cut)
                old, new = x[at : at + fade].copy(), x[at + cut : at + cut + fade]
                x[at + cut : at + cut + fade] = old + (new - old) * _rise(fade)
                at += cut
            parts.append(x[at : at + FRAME])
            at += FRAME
        return np.concatenate(parts)

    def error(self, mic, utterance, count):
        """How much every packet differs from what came, in dB."""
        made = opus.decode(opus.encode(self.samples(mic, count), utterance.bitrate, as_float=True))
        made = made.reshape(count, FRAME)
        came = utterance.sound[: count * FRAME].reshape(count, FRAME)
        return 10 * np.log10(np.sum((came - made) ** 2, 1) / (np.sum(came**2, 1) + 1e-9) + 1e-16)


def utterances(received, name="A"):
    """The packets of one speaker, from the records of the second listener."""
    groups, before = [], None
    for packet in received:
        if packet["name"] != name:
            continue
        gap = before and packet["sequence"] - before["sequence"]
        if before is None or before["last"] or packet["session"] != before["session"] or not 0 < gap <= MISSING:
            groups.append([])
        groups[-1].append(packet)
        before = packet
    found = []
    for group in groups:
        sent = [None] * (group[-1]["sequence"] - group[0]["sequence"] + 1)
        for packet in group:
            sent[packet["sequence"] - group[0]["sequence"]] = bytes.fromhex(packet["opus"])
        # The last packet can be empty: then it only says that it is the last.
        sent = sent if sent[-1] else sent[:-1]
        if sent:
            found.append(Utterance(opus.decode(sent), 800 * len(sent[0]), group[0]["at_us"] / 1e6))
    return found


def place(sound, mic, mic16):
    """The sample of the microphone at which an utterance would begin without silence and without cuts, or None."""
    sound16 = _emphasis(to_16k(sound[:SR]))
    # Not from the first packets: they can have silence, or something else.
    for start in np.arange(0.03, 0.5, 0.1):
        a, b = int(start * R), int((start + 0.3) * R)
        piece = sound16[a:b]
        if len(piece) < 0.2 * R:
            return None
        like = _likeness(piece, mic16)
        i = int(np.argmax(like))
        if like[i] > FOUND:
            first = a * SR // R
            about = max(0, round((i + _vertex(like, i)) / R * SR) - 9)
            piece = sound[first : b * SR // R]
            exact = about + int(np.argmax(_likeness(piece, mic[about : about + 18 + len(piece)])))
            # The decoder is behind by what the encoder looks ahead.
            return exact - first + opus.lookahead(64000)
    return None


def _search(error, numbers):
    """The number with the smallest error. First every second one, and then around the best of those."""
    rough = sorted((error(n), n) for n in numbers[::2])[:16]
    near = {m for _, n in rough for m in (n - 1, n, n + 1) if m in numbers}
    return min((error(n), n) for n in near)


def _without_cut(utterance, mic):
    best = (SAME, None)
    for begin in range(max(0, utterance.begin - 1), utterance.begin + 2):
        for silent in range(FRAME):
            start = Start(begin + silent, silent)
            # The first packet alone can have next to no sound.
            error = start.error(mic, utterance, min(3, len(utterance.sound) // FRAME)).max()
            if error < best[0]:
                best = (error, start)
    return best[1]


def _peaks(piece, mic, earliest, latest):
    """The samples between these two that are most like this piece, the best one first."""
    like = _likeness(piece, mic[earliest : latest + len(piece)])
    peaks = np.flatnonzero((like[1:-1] >= like[:-2]) & (like[1:-1] > like[2:])) + 1
    return [earliest + int(i) for i in sorted(peaks, key=lambda i: -like[i])[:20]]


def _anywhere(utterance, mic, earliest):
    """The first packet can have sound from any place, whatever comes after it, and also without a fade."""
    held = opus.lookahead(64000)
    for fade_in in (FADE_IN, 0):
        piece = utterance.sound[fade_in + held : FRAME]
        places = _peaks(piece, mic, earliest, utterance.begin + FRAME)
        for place in places:
            near = [Start(max(0, place - fade_in + off), fade_in=fade_in) for off in range(-2, 3)]
            error, start = min(((s.error(mic, utterance, 1)[0], s) for s in near), key=lambda found: found[0])
            if error < SAME:
                return start
    return None


def _with_cut(utterance, mic, earliest):
    """The first packet can begin with a cut. Then what comes after the fade is from the place after the cut."""
    held = opus.lookahead(64000)
    # Without more cuts the place after this one is known.
    places = {utterance.begin: None}
    # The second piece begins in the fade. It is longer, so less is like it by chance.
    for first in (FADE + held, FADE):
        for place in _peaks(utterance.sound[first : FRAME + held], mic, earliest, utterance.begin + FRAME):
            places[place - first + held] = None
    for place in places:
        found = []
        # One sample off can be nearly the same. So the best of them counts, and not the first that is good enough.
        for begin in range(max(0, place - 2), place + 3):

            def left(cut, begin=begin):
                return Start(begin - cut, 0, {0: cut}).error(mic, utterance, 1)[0]

            error, cut = _search(left, range(min(begin, LONGEST) + 1))
            found.append((error, begin, cut))
        error, begin, cut = min(found)
        if error < SAME:
            return Start(begin - cut, 0, {0: cut})
    return None


def explain(utterance, mic, earliest):
    """The numbers that make the first packets again from the microphone, or None. `earliest` is the first sample from
    which they can be."""
    count = min(CHECKED, len(utterance.sound) // FRAME)
    found = _without_cut(utterance, mic) or _anywhere(utterance, mic, earliest) or _with_cut(utterance, mic, earliest)
    while found:
        differ = np.flatnonzero(found.error(mic, utterance, count) > SAME)
        found.same = int(differ[0]) if len(differ) else count
        packet = found.same
        if packet == count or packet in found.cuts:
            break

        def more(cut, found=found, packet=packet):
            return Start(found.sample, found.silent, found.cuts | {packet: cut}, found.fade_in)

        def left(cut, more=more, packet=packet):
            return more(cut).error(mic, utterance, packet + 1)[packet]

        error, cut = _search(left, range(1, LONGEST + 1))
        if error > SAME:
            break
        found = more(cut)
    return found
