"""Which sound of the microphone is in the first packets of an utterance?

The second listener of harness/mute has no buffer and writes down every packet. A number in a packet only claims where
its sound is from, so this looks at the sound: it makes the same packets again from the microphone. The program begins
an utterance with silence up to some sample and fades the microphone in. If it looked back, it is behind, and leaves
pieces out at the begin of packets until it no longer is. Whoever knows these few numbers gets the same out of Opus,
bit for bit. So a search for them says to the sample where the sound starts, and that nothing else is in the packets.
"""

from dataclasses import dataclass, field

import numpy as np
from scipy.ndimage import minimum_filter1d
from scipy.signal import correlate

from . import opus
from .delay import R, _emphasis, _vertex
from .signals import SR, frame_power, to_16k

FRAME = SR // 100
# As in capture/seam.rs, dsp/fifo.rs and capture/tape.rs of the program. If one of them changes, no packet can be made
# again, and nothing is judged.
FADE_IN, FADE, LONGEST = 120, 240, 576  # samples
FADE_OUT = 120  # samples, after the last sound of an utterance: that sound once more, backwards
CHECKED = 30  # packets
# dB: a packet that was made again is the same from here on. The right numbers give no difference at all.
SAME = -60
EXACT = -100  # dB: nothing else can be better than this
REACH = 10 * LONGEST  # samples: the most that is left out in the first packets together
CUT = 0.05  # how much more like it another place has to be, before that counts as a cut and not as chance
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
    end: int | None = None  # of the microphone: the sample after the last one in the packets, if all are the same
    unsure: int = 0  # samples: the end can be so much earlier as well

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


def _search(error, numbers, rough=True):
    """The number with the smallest error. `rough` takes half the time: first every second one, and then around the best
    of those. In noise one off can be as bad as any other, so that can miss it."""
    if not rough:
        return min((error(n), n) for n in numbers)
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


def _ways(utterance, mic):
    """Where the first packet and the second one can be from, seen from all packets together: the best places for the
    first one, and the best one for the second. As the sample at which the utterance would begin without earlier cuts.

    The program leaves out whole pitch periods, so before and after a cut the sound is nearly the same. One packet alone
    cannot tell. But every packet is from the same place as the next one, or up to LONGEST before it, and the places of
    the later ones are known. So this finds the way through all of them that fits best."""
    held, spare = opus.lookahead(64000), 2
    lowest = utterance.begin - REACH
    before = max(0, -lowest)
    x = np.concatenate([np.zeros(before), mic[max(0, lowest) : utterance.begin + (CHECKED + 2) * FRAME]])
    # How badly each place fits, and the best way from there on. In the end it is the place that is known.
    total = np.full(REACH + spare + 1, np.inf)
    total[-1 - 2 * spare :] = 0
    second = total
    for packet in range(min(CHECKED, len(utterance.sound) // FRAME - 1) - 1, -1, -1):
        first = packet * FRAME + FADE
        piece = utterance.sound[first + held : first + held + FRAME - FADE]
        like = _likeness(piece, x[first : first + REACH + spare + len(piece)])
        after = np.append(total[1:], np.inf)
        cut = minimum_filter1d(after, LONGEST, mode="constant", cval=np.inf, origin=-(LONGEST // 2))
        second, total = total, np.minimum(total, CUT + cut)
        total[: len(like)] += 1 - like
        total[len(like) :] = np.inf
    edge = np.concatenate([[np.inf], total, [np.inf]])
    low = np.flatnonzero((total <= edge[:-2]) & (total < edge[2:]))
    best = sorted(low, key=lambda i: total[i])[:20]
    return [max(0, lowest + int(i)) for i in best], max(0, lowest + int(np.argmin(second)))


def _with_cut(utterance, mic, earliest):
    """The first packet can begin with a cut. Then what comes after the fade is from the place after the cut."""
    held = opus.lookahead(64000)
    places = [utterance.begin, *_ways(utterance, mic)[0]]
    # The second piece begins in the fade. It is longer, so less is like it by chance.
    for first in (FADE + held, FADE):
        found = _peaks(utterance.sound[first : FRAME + held], mic, earliest, utterance.begin + FRAME)
        places += [max(0, place - first + held) for place in found]
    tried = {}
    for number, place in enumerate(places):
        # One sample off can be nearly the same. So the best of all counts, and not the first that is good enough.
        for begin in range(max(0, place - 2), place + 3):
            if begin not in tried:

                def left(cut, begin=begin):
                    return Start(begin - cut, 0, {0: cut}).error(mic, utterance, 1)[0]

                tried[begin] = _search(left, range(min(begin, LONGEST) + 1), rough=number > 3)
        if min(tried.values())[0] < EXACT:
            break
    begin, (error, cut) = min(tried.items(), key=lambda found: found[1])
    return Start(begin - cut, 0, {0: cut}) if error < SAME else None


def _everywhere(utterance, mic):
    """In a pause with a steady hum every place is like every other. So this tries all that the next packets leave, with
    every cut and every silence: first in steps, and then around the best ones."""
    latest = _ways(utterance, mic)[1]

    def start(begin, cut, silent):
        return Start(max(0, begin - cut + silent), silent, {0: cut} if cut else {})

    def error(numbers):
        return start(*numbers).error(mic, utterance, 1)[0], numbers

    begins = range(max(0, latest - LONGEST), latest + 1, 5)
    ways = [(cut, 0) for cut in range(0, LONGEST + 1, 5)] + [(0, silent) for silent in range(5, FRAME, 5)]
    rough = sorted(error((begin, *way)) for begin in begins for way in ways)[:12]
    near = set()
    for _, (begin, cut, silent) in rough:
        for a in range(-3, 4):
            for b in range(-3, 4):
                near.add((begin + a, cut, max(0, silent + b)) if silent else (begin + a, max(0, cut + b), 0))
    best, numbers = min(map(error, near))
    return start(*numbers) if best < SAME else None


def explain(utterance, mic, earliest):
    """The numbers that make the packets again from the microphone, or None. `earliest` is the first sample from which
    the first one can be."""
    found = (
        _without_cut(utterance, mic)
        or _anywhere(utterance, mic, earliest)
        or _with_cut(utterance, mic, earliest)
        or _everywhere(utterance, mic)
    )
    if found:
        _follow(found, utterance, mic)
    return found


def _follow(found, utterance, mic):
    """Goes on after the first packet, as far as the packets can be made again, and finds the cuts and the end."""
    at, coder, before = found.sample - found.silent, opus.Coder(utterance.bitrate), np.zeros(FADE_OUT)
    packets = utterance.sound[: len(utterance.sound) // FRAME * FRAME].reshape(-1, FRAME)

    def tape(start, count):
        """The microphone after the silence and the fade at the start."""
        x = np.zeros(count)
        spoken = mic[max(0, start) : start + count]
        x[: len(spoken)] = spoken
        x[: max(0, found.sample - start)] = 0
        if (done := start - found.sample) < found.fade_in:
            a = max(0, -done)
            fade = _rise(found.fade_in)[max(0, done) :][: count - a]
            x[a : a + len(fade)] *= fade
        return x

    def with_cut(cut):
        x, fade = tape(at, cut + FRAME), min(FADE, cut)
        x[cut : cut + fade] = x[:fade] + (x[cut : cut + fade] - x[:fade]) * _rise(fade)
        return x[cut:]

    def left(frame):
        return _error(packets[found.same], coder.copy().step(frame))

    for number in range(len(packets) - 1):
        cut = found.cuts.get(number, 0)
        frame = with_cut(cut)
        if left(frame) > SAME and not cut:
            _, cut = _search(lambda cut: left(with_cut(cut)), range(1, LONGEST + 1), rough=False)
            frame = with_cut(cut)
        if left(frame) > SAME:
            return
        if cut:
            found.cuts[number] = cut
        coder.step(frame)
        at, before, found.same = at + cut + FRAME, frame[-FADE_OUT:], number + 1
    if counts := _counts(packets[-1], coder, before, tape(at, FRAME)):
        found.same, found.end = len(packets), at + counts[-1]
        found.unsure = counts[-1] - counts[0]


def _counts(packet, coder, before, sound):
    """With how many samples of sound the last packet of an utterance is the same as the one that came."""
    counts = set()
    for count in range(FRAME + 1):
        # The key ends the sound in the microphone's own time, and then the packet, which is full, fades out as well. A
        # mute only fades out after what there is.
        back = np.concatenate([before, sound[:count]])[::-1][:FADE_OUT] * (1 - _rise(FADE_OUT))
        frame = np.concatenate([sound[:count], back, np.zeros(FRAME)])[:FRAME]
        full = frame.copy()
        full[-FADE_OUT:] *= _rise(FADE_OUT)[::-1]
        if any(_error(packet, coder.copy().step(way)) < SAME for way in (frame, full)):
            counts.add(count)
    return sorted(counts)


def ending(utterance, mic, after, until):
    """The sample of the microphone after the last one in the packets, and how many samples earlier it can be as well,
    or None. That last sample is between `after` and `until`.

    An encoder that begins in the middle is after some packets in the same state as the one of the program. How many
    that are differs, because some of what it remembers goes back for seconds. So it is tried from many places."""
    count = len(utterance.sound) // FRAME
    packets = utterance.sound[: count * FRAME].reshape(-1, FRAME)
    few = min(count - 1, 25)
    if few < 10:
        return None
    piece = packets[-1 - few : -1].ravel()
    first = max(0, after - len(piece) - FRAME)
    near = mic[first : until + FRAME]
    like = _likeness(piece, near)
    last = first + int(np.argmax(like)) + opus.lookahead(64000) + few * FRAME
    if like.max() < FOUND or last + FRAME > len(mic):
        return None
    most = min(count - 1, last // FRAME)
    for back in sorted({min(back, most) for back in (100, 60, 40, 25, *range(20, 400, 9))}, key=lambda n: abs(n - 60)):
        coder = opus.Coder(utterance.bitrate)
        for n in range(back, 0, -1):
            error = _error(packets[-1 - n], coder.step(mic[last - n * FRAME : last - (n - 1) * FRAME]))
        if error < SAME and (
            counts := _counts(packets[-1], coder, mic[last - FADE_OUT : last], mic[last : last + FRAME])
        ):
            return last + counts[-1], counts[-1] - counts[0]
    return None


def _error(came, made):
    """How much a packet differs from what came, in dB."""
    return 10 * np.log10(np.sum((came - made) ** 2) / (np.sum(came**2) + 1e-9) + 1e-16)
