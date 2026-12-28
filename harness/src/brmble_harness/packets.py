"""Which sound of the microphone is in the first packets of an utterance?

The second listener of harness/mute has no buffer and writes down every packet. A number in a packet only claims where
its sound is from, so this looks at the sound: it makes the same packets again from the microphone. The program begins
an utterance with silence up to some sample and fades the microphone in. If it looked back, it is behind, and leaves
pieces out at the begin of packets until it no longer is. Whoever knows these few numbers gets the same out of Opus,
bit for bit. So a search for them says to the sample where the sound starts, and that nothing else is in the packets.
"""

import itertools
from dataclasses import dataclass, field

import numpy as np
from scipy.signal import correlate, fftconvolve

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
BEHIND = 7200  # samples: more than the program can be behind when it sends the first packet of an utterance
TRIED = 3000  # starts that are tried with Opus. In 50 made-up ones the right one was among the first 1200
FOLLOWED = 40  # starts of which more than the first packet is tried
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
    sent: int = 0  # about the sample that the microphone gave when the first packet was sent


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

    @property
    def begin(self):
        """Where the utterance would begin without silence and without cuts."""
        return self.sample - self.silent + sum(self.cuts.values())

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


def _without_cut(utterance, mic):
    if utterance.begin is None:
        return None
    best = (SAME, None)
    for begin in range(max(0, utterance.begin - 1), utterance.begin + 2):
        for silent in range(FRAME):
            start = Start(begin + silent, silent)
            # The first packet alone can have next to no sound.
            error = start.error(mic, utterance, min(3, len(utterance.sound) // FRAME)).max()
            if error < best[0]:
                best = (error, start)
    return best[1]


def _slide(sound, kernel):
    """The sum of the kernel times what comes from every place of the sound on."""
    return fftconvolve(sound, kernel[::-1], "valid")


def _emphasized(sound, times=2):
    """Without the low sound, of which Opus leaves out a part, and which is most of a pause."""
    for _ in range(times):
        sound = np.convolve(sound, [1, -0.95])[: len(sound)]
    return sound


def _by_likeness(utterance, mic):
    """Every start of the first packet that can be, the one that looks most like it first: (place, cut, silence).

    An utterance begins with silence, if something forbade the sound up to there, or with a cut, if the program looked
    back and is behind. The sound says nothing about which: before and after a cut it is nearly the same, and in a pause
    with a hum every place is like every other. So this weighs each place with each cut and with each silence. That
    is quick, because how like it a start is splits into a part of the place, one of the place after the cut, and one of
    both."""
    held, low = opus.lookahead(64000), max(0, utterance.sent - BEHIND)
    count = utterance.sent + FRAME - low
    x = np.zeros(count + LONGEST + FRAME)
    near = mic[low : low + len(x)]
    x[: len(near)] = near
    x, came = _emphasized(x), _emphasized(utterance.sound[: held + FRAME])[held:]
    squares, fade_in = x**2, np.append(_rise(FADE_IN), np.ones(FRAME + LONGEST))
    likes = np.full((LONGEST + FRAME, count), -np.inf, dtype=np.float32)

    def after(cut):
        fade = min(FADE, cut)
        rise = np.append(_rise(fade), np.ones(FRAME - fade)) if cut else np.ones(FRAME)
        old, new = (1 - rise) * fade_in[:FRAME], rise * fade_in[cut : cut + FRAME]
        parts = [_slide(x, came * old), _slide(squares, old**2), _slide(x, came * new), _slide(squares, new**2)]
        return *parts, (old * new)[:FADE]

    for cut in range(LONGEST + 1):
        if cut <= FADE:
            # A longer cut has the same fade.
            old, old_power, new, new_power, both = after(cut)
        product = x[: count + FADE - 1] * x[cut : cut + count + FADE - 1]
        power = old_power[:count] + new_power[cut : cut + count] + 2 * _slide(product, both)
        likes[cut] = (old[:count] + new[cut : cut + count]) / np.sqrt(np.maximum(power, 1e-15))
    for silent in range(1, FRAME):
        shape = np.append(np.zeros(silent), fade_in)[:FRAME]
        power = _slide(squares, shape**2)[:count]
        likes[LONGEST + silent] = _slide(x, came * shape)[:count] / np.sqrt(np.maximum(power, 1e-15))
    best = np.argpartition(-likes, TRIED, axis=None)[:TRIED]
    best = best[np.argsort(-likes.ravel()[best])]
    for row, place in zip(*np.unravel_index(best, likes.shape), strict=True):
        yield low + int(place), min(int(row), LONGEST), max(0, int(row) - LONGEST)


def _looking_back(utterance, mic):
    """All starts that give the first packet. More than one can: what differs in the fade is too soft to be sent, and
    only a later packet tells."""
    new = opus.Coder(utterance.bitrate)
    for place, cut, silent in _by_likeness(utterance, mic):
        start = Start(place + silent, silent, {0: cut} if cut else {})
        if _error(utterance.sound[:FRAME], new.copy().step(start.samples(mic, 1))) < SAME:
            yield start


def _anywhere(utterance, mic, earliest):
    """All starts from any place since then that give the first packet, whatever comes after it, and also without a
    fade. Old sound can have those."""
    held, new, tried = opus.lookahead(64000), opus.Coder(utterance.bitrate), set()
    sound = np.append(mic[earliest : utterance.sent + 2 * FRAME], np.zeros(FRAME))
    for fade_in in (FADE_IN, 0):
        shape = np.append(_rise(fade_in), np.ones(FRAME - fade_in))
        # In a pause the low sound hides everything else. But a start without a fade is a jump, and that hides
        # everything if the low sound is gone. So both count.
        for times in (0, 1, 2):
            x, came = _emphasized(sound, times), _emphasized(utterance.sound[: held + FRAME], times)[held:]
            likes = _slide(x, came * shape) / np.sqrt(np.maximum(_slide(x**2, shape**2), 1e-15))
            for place in np.argsort(-likes)[: TRIED // 6].tolist():
                if (place, fade_in) in tried:
                    continue
                tried.add((place, fade_in))
                start = Start(earliest + place, fade_in=fade_in)
                if _error(utterance.sound[:FRAME], new.copy().step(start.samples(mic, 1))) < SAME:
                    yield start


def explain(utterance, mic, earliest):
    """The numbers that make the packets again from the microphone, or None. `earliest` is the first sample from which
    the first one can be. Of all starts that give the first packet this takes the one that gives the most of them."""

    def starts():
        yield _without_cut(utterance, mic)
        yield from itertools.islice(_looking_back(utterance, mic), FOLLOWED)
        yield from itertools.islice(_anywhere(utterance, mic, earliest), FOLLOWED)

    best = None
    for start in filter(None, starts()):
        _follow(start, utterance, mic)
        if best is None or start.same > best.same:
            best = start
        if best.end is not None:
            break
    return best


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
            cut = min(range(1, LONGEST + 1), key=lambda cut: left(with_cut(cut)))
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
