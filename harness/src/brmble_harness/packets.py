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
from scipy.ndimage import maximum_filter1d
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

BEHIND = 7200  # samples: more than the program can be behind when it sends the first packet of an utterance
# Starts that are tried with Opus, for an utterance with more packets than have a vote. For a shorter one every start is
# tried, more than four million of them, because so few votes can put the right one anywhere in the list.
# harness/mute/README.md says at which place it stood in thousands of starts of the real engine.
TRIED = 100_000
FOLLOWED = 40  # starts of which more than the first packet is tried, for an utterance of that length as well
VOTES = 12  # so many packets after the first one say where that one ends

BLOCK = 15  # bytes that are zero in a block of 16 that the encryption changes
HEADERS = range(
    3, 7
)  # bytes before a packet of Opus: the type, perhaps who speaks, its number (1 or 2) and its size (1 or 2)

LOUDER = 100  # times the power, which is 20 dB: such a sound is no candidate for a packet
A_CUT = 10  # so much better a start with one more cut has to fit. One packet of speech is worth hundreds
SECONDS = 200  # starts of which the second packet is tried with every cut, for such an utterance
LIKELY = 20  # places in each of two ways where the sound can go on after digital silence. Every cut of them is tried
TRIED_ALONE = 200  # the same for an utterance of one packet, of which three numbers have to be found
ELSEWHERE = 500  # places anywhere in the microphone that are tried in each of six ways, for sound that is old
FOUND = 0.93  # the same as LATER in mute.py
MISSING = 10  # packets: the most that can miss in the middle of an utterance


def _likeness(piece, sound):
    """Normalised correlation of a piece with every place of a sound."""
    if len(sound) < len(piece):
        return np.zeros(1)
    energy = frame_power(sound, len(piece), 1) * len(piece)
    return correlate(sound, piece, "valid", method="fft") / np.sqrt(np.sum(piece**2) * energy + 1e-7)


_rise = opus.rise  # the weights of a fade of so many samples


def _left_out(x, cut):
    """The sound after a cut at its begin, which has a cross-fade. In 32 bits, step for step as the program does it: one
    bit of difference in here can be another packet."""
    fade = min(FADE, cut)
    old, new = x[:fade], x[cut : cut + fade]
    x[cut : cut + fade] = old + (new - old) * _rise(fade)
    return x[cut:]


def comes_as(packet):
    """The forms in which a packet can come: as it was made, or with the bit that the encryption of UDP changes. If the
    second to last block of 16 bytes has nothing but zeros before its last byte, its first bit goes over, against the
    attack of section 4.1 of https://eprint.iacr.org/2019/311. See `ocb_encrypt` in crates/brmble-proto/src/crypt.rs.
    Mumble does the same. So this is for a packet of digital silence, and nobody can hear it."""
    forms = [packet]
    if BLOCK * b"\0" in packet:
        for header in HEADERS:
            at = ((header + len(packet) - 1) // 16 - 1) * 16 - header
            if at >= 0 and not any(packet[at : at + BLOCK]):
                forms.append(packet[:at] + b"\1" + packet[at + 1 :])
    return forms


def is_from(came, made):
    """Did the packet that came leave as this one?"""
    return came == made or (came is not None and BLOCK * b"\0" in made and came in comes_as(made))


def endings(before, sound, count):
    """The two ways in which a last packet with so many samples of sound ends. `before` came before it. A mute fades
    out after what there is. The key ends the sound in the microphone's own time, and then the packet is full, so its
    own end fades out."""
    frame = np.zeros(FRAME, np.float32)
    frame[:count] = sound[:count]
    ending = np.zeros(FADE_OUT, np.float32)
    old = np.concatenate([before, sound[:count]])[::-1][:FADE_OUT]
    ending[: len(old)] = old
    ending *= 1 - _rise(FADE_OUT)
    frame[count : count + FADE_OUT] = ending[: FRAME - count]
    full = frame.copy()
    full[-FADE_OUT:] *= _rise(FADE_OUT)[::-1]
    return frame, full


@dataclass
class Utterance:
    """From the first packet to the last."""

    packets: list  # of bytes, or None for one that did not come
    came: float  # seconds on the clock of the second listener: when the first packet came, if none was held up
    begin: int | None = None  # the sample of the microphone at which it would begin without silence and without cuts
    sent: int = 0  # about the sample that the microphone gave when the first packet was sent
    sound: np.ndarray = field(init=False, repr=False)  # decoded without a buffer

    def __post_init__(self):
        self.sound = opus.decode(self.packets)
        self.bitrate = 800 * max(len(packet) for packet in self.packets if packet)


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
    tried: int = 0  # its place in the list of TRIED
    followed: int = 0  # and among those of which more was tried

    @property
    def begin(self):
        """Where the utterance would begin without silence and without cuts."""
        return self.sample - self.silent + sum(self.cuts.values())

    @property
    def full(self):
        """How many packets are the same and have sound up to their end, and the sample of the microphone after the last
        of them."""
        count = self.same - (self.end is not None)
        return count, self.begin + count * FRAME

    def samples(self, mic, count):
        """What the encoder gets for the first packets."""
        x = np.zeros(count * FRAME + sum(self.cuts.values()) + FADE, np.float32)
        spoken = mic[self.sample : self.sample + len(x) - self.silent]
        x[self.silent : self.silent + len(spoken)] = spoken
        x[self.silent : self.silent + self.fade_in] *= _rise(self.fade_in)
        parts = []
        for packet in range(count):
            x = _left_out(x, self.cuts.get(packet, 0))
            parts.append(x[:FRAME])
            x = x[FRAME:]
        return np.concatenate(parts)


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
            # They leave in a steady rhythm, so the one that was held up least says when all of them left.
            came = min(packet["at_us"] / 1e6 - (packet["sequence"] - group[0]["sequence"]) / 100 for packet in group)
            found.append(Utterance(sent, came))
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


def _slide(sound, kernel):
    """The sum of the kernel times what comes from every place of the sound on."""
    return fftconvolve(sound, kernel[::-1], "valid")


def _emphasized(sound, times=1):
    """With less of the low sound, which is most of a pause and is like itself everywhere. More than once is worse: Opus
    makes up the high sound of a soft packet, so that is not like the microphone at all."""
    for _ in range(times):
        sound = np.convolve(sound, [1, -0.95])[: len(sound)]
    return sound


def _fits(product, power, energy, samples):
    """How well a piece fits, from its products with the sound: the logarithm of how likely that is, if what differs is
    noise. It can be added for pieces that have nothing to do with each other."""
    like = np.clip(product, 0, None) ** 2 / np.maximum(power * energy, 1e-24)
    # Opus keeps how loud a sound is. After the sound its decoder rings for a while, and that is like any low sound.
    like[(power > LOUDER * energy) | (energy > LOUDER * power)] = 0
    return -samples / 2 * np.log(1.001 - np.minimum(like, 1))


def _goes_on(utterance, mic, low, count):
    """How well the packets after the first one go on from every place from `low` on at which that one can begin: with a
    cut before any of them, and without any.

    The first packet of an utterance is often so soft that thousands of places are more like it than the right one. But
    a packet begins where the one before it ended, or up to LONGEST samples later. So the packets after it have a vote:
    this goes from the last one back to the first, and keeps for every place the best way to go on."""
    last = len(utterance.sound) // FRAME - 1
    votes = min(VOTES, last)
    held, half = opus.lookahead(64000), FRAME - FADE  # the first half of a packet can be a fade
    x = np.zeros(count + (votes + 1) * FRAME)
    near = mic[low : low + len(x)]
    x[: len(near)] = near
    behind, straight = np.zeros(count), np.zeros(count)

    def fits_from(a, size):
        return _fits_at(utterance.sound, held + a, size, x, a, count)

    for packet in range(votes, 0, -1):
        if packet == last:
            # Nothing is left out before the last packet, and nobody knows yet where its sound ends.
            behind = straight = np.maximum(*(fits_from(packet * FRAME, size) for size in (FRAME // 4, FRAME * 5 // 8)))
            continue
        fits = fits_from(packet * FRAME + FADE, half)
        # `behind` is about the place after the cut, and the cut can be anything. If all is the same, there is none.
        if packet + 1 < last:
            behind = np.maximum(behind, _best_from(behind, LONGEST) - A_CUT)
        behind, straight = behind + fits, straight + fits
    if last == 1:
        return behind, straight
    return np.maximum(behind, _best_from(behind, LONGEST) - A_CUT), straight


def _fits_at(came, a, size, x, first, count):
    """How well so many samples from `a` on fit at each of so many places of `x`, from `first` on."""
    piece = _emphasized(came[a - 1 : a + size])[1:]
    size, sound = len(piece), _emphasized(x[first - 1 : first + len(piece) + count - 1])[1:]
    return _fits(_slide(sound, piece), _slide(sound**2, np.ones(size)), np.sum(piece**2), size)


def _best_from(values, further):
    """The largest of each value and so many after it."""
    size = further + 1
    padded = np.append(values, np.full(further, -np.inf))
    return maximum_filter1d(padded, size, origin=-(size // 2), mode="nearest")[: len(values)]


def _by_likeness(utterance, mic):
    """Every start of the first packet that can be, the one that looks most like it first: (place, cut, silence).

    An utterance begins with silence, if something forbade the sound up to there, or with a cut, if the program looked
    back and is behind. The sound says nothing about which: before and after a cut it is nearly the same, and in a pause
    with a hum every place is like every other. So this weighs each place with each cut and with each silence, and how
    well the next packets go on after it. That is quick, because how like it a start is splits into a part of the
    place, one of the place after the cut, and one of both.

    What begins with silence begins with the newest sound that there is, so nothing is left out after it."""
    held, low = opus.lookahead(64000), max(0, utterance.sent - BEHIND)
    count = utterance.sent + FRAME - low
    behind, straight = _goes_on(utterance, mic, low, count + LONGEST)
    x = np.zeros(count + LONGEST + FRAME)
    near = mic[low : low + len(x)]
    x[: len(near)] = near
    x, came = _emphasized(x), _emphasized(utterance.sound[: held + FRAME])[held:]
    squares, fade_in, energy = x**2, np.append(_rise(FADE_IN), np.ones(FRAME + LONGEST)), np.sum(came**2)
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
        likes[cut] = _fits(old[:count] + new[cut : cut + count], power, energy, FRAME) + behind[cut : cut + count]
        likes[cut] -= A_CUT * (cut > 0)
    for silent in range(1, FRAME):
        shape = np.append(np.zeros(silent), fade_in)[:FRAME]
        power = _slide(squares, shape**2)[:count]
        likes[LONGEST + silent] = _fits(_slide(x, came * shape)[:count], power, energy, FRAME) + straight[:count]
    parts = np.argpartition(-likes, TRIED, axis=None)
    for part in (parts[:TRIED], parts[TRIED:]):
        best = part[np.argsort(-likes.ravel()[part])]
        for row, place in zip(*np.unravel_index(best, likes.shape), strict=True):
            # Either a cut or silence, never both.
            yield low + int(place), int(row) if row <= LONGEST else 0, max(0, int(row) - LONGEST)
        if not _is_short(utterance):
            return


class Maker:
    """Makes packets again, one after the other. Its encoder is in the state of the one of the program as long as every
    packet was made from the right sound, because it is the same encoder."""

    def __init__(self, utterance, mic, start=None):
        self.sound, self.mic, self.start = utterance.sound, mic, start
        self.packets = utterance.packets
        # Nobody hears anything of such a packet.
        self.silent = ~np.any(self.sound[: len(self.packets) * FRAME].reshape(-1, FRAME), 1)
        self.coder = opus.Coder(utterance.bitrate)
        # And such a one was made from nothing but zeros, so it says next to nothing about where it is from. If the
        # sound is only too soft to hear, its bytes still tell.
        nothing = self.coder.would(np.zeros(FRAME, np.float32))
        self.zeros = np.array([is_from(packet, nothing) for packet in self.packets])
        self.earlier = self.coder  # as it was one packet before
        self.before = np.zeros(FADE_OUT, np.float32)  # the end of what the packet before got
        self.nothing = 0  # so many packets before this one got nothing but zeros
        self.listener = None  # a packet, and a decoder that heard all before it

    def tape(self, at, count):
        """The microphone from this sample on, with the silence and the fade at the start of the utterance."""
        x = _piece(self.mic, at, count)
        if self.start and at < self.start.sample + self.start.fade_in:
            begin, fade_in = self.start.sample, self.start.fade_in
            x[: max(0, begin - at)] = 0
            n = np.arange(max(at, begin), min(at + count, begin + fade_in))
            x[n - at] *= _rise(fade_in)[n - begin]
        return x

    def frame(self, at, cut=0):
        return _left_out(self.tape(at, cut + FRAME), cut)

    def is_same(self, n, frame, coder=None):
        """Is this packet n, every bit of it?"""
        return is_from(self.packets[n], (coder or self.coder).would(frame))

    def unlike(self, n, packet):
        """How much the sound of another packet differs from the one that came, in dB."""
        if self.listener is None or self.listener[0] != n:
            self.listener = n, opus.Decoder()
            for before in self.packets[:n]:
                self.listener[1].decode(before, FRAME if before is None else 5760)
        made = opus.to_float(self.listener[1].copy().decode(packet))
        came = self.sound[n * FRAME : (n + 1) * FRAME]
        return 10 * np.log10(np.sum((came - made) ** 2) / (np.sum(came**2) + 1e-9) + 1e-16)

    def step(self, frame):
        self.earlier, self.before = self.coder.copy(), frame[-FADE_OUT:]
        self.nothing = 0 if np.any(frame) else self.nothing + 1
        self.coder.step(frame)

    def cut(self, n, at, known=0):
        """With how many samples left out packet n goes on at this place, or None."""
        for cut in dict.fromkeys((known, *range(LONGEST + 1))):
            if self.is_same(n, self.frame(at, cut)):
                return cut
        return None

    def ends(self, at):
        """With how many samples of sound the last packet is the same."""
        return _counts(self.packets[-1], self.coder, self.before, self.tape(at, FRAME))

    def after_silence(self, n, at):
        """Packet n, if those before it got nothing but zeros, because there is nothing else in the microphone. Nobody
        can say what was left out in there, and nobody has to. The sound goes on somewhere at the end of that silence.
        The packet before it is made again as well: Opus holds back 2.5 ms, so that one can have the first of the sound
        and still be silent. Gives the place of packet n, its cut, and the encoder before it, or None."""
        if not self.nothing:
            return None
        # If nothing was heard at all, nobody knows where the utterance begins either.
        low, high = (at - BEHIND, at + BEHIND) if self.nothing == n else (at, at + self.nothing * LONGEST)
        real = _piece(self.mic, low - FRAME, high - low + 5 * FRAME)
        for end in _begins(real[FRAME : high - low + 2 * FRAME], low):
            first, last = max(low, end - FRAME + 1), min(high, end + FADE_OUT) + LONGEST
            likely = []
            # The first half can be a fade.
            for half in (0, FADE):
                a, at_first = n * FRAME + FADE_OUT + half, first - low + FRAME + half
                fits = _fits_at(self.sound, a, FRAME - half, real, at_first, last - first + 1)
                likely += np.argsort(-fits)[:LIKELY].tolist()
            coders, found = {}, []
            for behind in dict.fromkeys(likely):
                for cut in range(LONGEST + 1):
                    place = first + behind - cut
                    if not low <= place <= min(high, end + FADE_OUT):
                        continue
                    late = max(place, end)
                    if late not in coders:
                        coder = self.earlier.copy()
                        same = is_from(self.packets[n - 1], coder.step(real[late - low : late - low + FRAME]))
                        coders[late] = self.coder if late == end else coder if same else None
                    sound = real[place - low + FRAME :][: cut + FRAME].copy()
                    if coders[late] and self.is_same(n, _left_out(sound, cut), coders[late]):
                        found.append((place, cut, coders[late]))
            for place, cut, coder in found:
                if self._and_the_next(n, place, cut, coder):
                    return place, cut, coder
        return None

    def _and_the_next(self, n, place, cut, coder):
        """More than one place can give a packet, but then the encoder is not in the same state. The next one tells."""
        if n + 1 >= len(self.packets) - 1:
            return True
        bare = Maker.__new__(Maker)
        bare.__dict__ |= self.__dict__ | {"start": None, "coder": coder.copy()}
        bare.coder.step(bare.frame(place, cut))
        return bare.cut(n + 1, place + cut + FRAME) is not None


def _counts(packet, coder, before, sound):
    """With how many samples of sound the last packet of an utterance is the same as the one that came."""
    ways = ((count, frame) for count in range(FRAME + 1) for frame in endings(before, sound, count))
    return sorted({count for count, frame in ways if is_from(packet, coder.would(frame))})


def _piece(mic, at, count):
    """The microphone from this sample on, and nothing where there is none."""
    x, a = np.zeros(count, np.float32), max(0, -at)
    spoken = mic[max(0, at) : max(0, at + count)]
    x[a : a + len(spoken)] = spoken
    return x


def _begins(sound, at):
    """Where sound begins after at least 1 ms of nothing. `at` is the sample of the microphone where it starts."""
    loud = np.flatnonzero(sound)
    return [at + int(k) for k, gap in zip(loud, np.diff(loud, prepend=0), strict=True) if gap > SR // 1000]


def _in_silence(utterance, mic):
    """Starts for an utterance of which the first packets have no sound at all: right before every place near it where
    something begins after nothing. What is left out there is found by Maker.after_silence."""
    heard = np.flatnonzero(~Maker(utterance, mic).zeros)
    if len(heard) and heard[0]:
        low = max(0, utterance.sent - BEHIND)
        for end in _begins(mic[low : utterance.sent + (heard[0] + 1) * FRAME], low):
            yield Start(end - 1, int(heard[0]) * FRAME - 1)


def _looking_back(utterance, mic):
    """All starts that give the first two packets, and then the first one that gives only the first. More than one can
    give that: what differs in the fade is too soft to be sent, and only the next packet tells. If the first packet has
    no sound at all, hundreds can."""
    new, make = opus.Coder(utterance.bitrate), Maker(utterance, mic)
    weak, tried, most = None, 0, np.inf if _is_short(utterance) else SECONDS
    for number, (place, cut, silent) in enumerate(_by_likeness(utterance, mic), 1):
        start = Start(place + silent, silent, {0: cut} if cut else {}, tried=number)
        if not make.is_same(0, frame := start.samples(mic, 1), new):
            continue
        # The last packet fades out, so that one tells in _follow.
        if len(make.packets) < 3:
            yield start
            continue
        coder = new.copy()
        coder.step(frame)
        # What begins with silence is not behind.
        cuts = [0] if silent or tried >= most else range(LONGEST + 1)
        tried += len(cuts) > 1
        for more in cuts:
            both = Start(start.sample, silent, start.cuts | ({1: more} if more else {}), tried=number)
            if make.is_same(1, both.samples(mic, 2)[FRAME:], coder):
                yield both
                break
        # Without sound a packet says nothing about where it is from.
        weak = weak or (None if make.zeros[0] else start)
    if weak:
        yield weak


def _is_short(utterance):
    """Does it have no more packets than have a vote? Then nothing is left out in the search."""
    return len(utterance.packets) <= VOTES + 1


def _equal(one, other):
    """How many bytes of two packets are the same, up to the first one that is not."""
    return next((n for n, (a, b) in enumerate(zip(one, other, strict=False)) if a != b), len(one))


def _alone(utterance, mic):
    """The start of an utterance of which only the last packet has sound: silence, a piece of the microphone with its
    fades, and silence. Nothing is left out, because nothing comes after it that could be heard sooner."""
    make = Maker(utterance, mic)
    count = len(make.packets)
    held, low, before = opus.lookahead(64000), max(0, utterance.sent - BEHIND), (count - 1) * FRAME
    # A packet begins with the last 2.5 ms of what the packet before it got, and those can be sound as well.
    x = _piece(mic, low - held, utterance.sent - low + 3 * FRAME).astype(float)
    squares, came = _emphasized(x) ** 2, _emphasized(utterance.sound[before : before + FRAME])
    energy, twice = np.sum(came**2), np.append(came - 0.95 * np.append(came[1:], 0), np.zeros(held + FADE_OUT))
    fade_in, likes = np.append(_rise(FADE_IN), np.ones(2 * FRAME)), []

    def fits(silent, end):
        """How well every place fits with this silence and this end."""
        shape = np.zeros(held + FRAME)
        shape[held + silent : held + end] = fade_in[: end - silent]
        # After its end the sound goes on backwards, and in a short one that is most of it.
        product, power, stop = shape * twice[: len(shape)], shape**2, held + end
        back, size = 1 - _rise(FADE_OUT), min(FADE_OUT, FRAME - stop)
        if size > 0:
            last = slice(stop - size, stop)
            product[last] += (shape[last][::-1] * back[:size] * twice[stop : stop + size])[::-1]
            power[last] += (shape[last][::-1] * back[:size])[::-1] ** 2
        return _fits(_slide(x, product[:FRAME]), _slide(squares, power[:FRAME]), energy, FRAME)

    for silent in range(-held if before else 0, FRAME - 20, 20):
        for end in range(0 if silent < 0 else silent + 20, FRAME + 1, 20):
            here = fits(silent, end)
            for place in np.argsort(-here)[:3].tolist():
                likes.append((-here[place], low + place - before, before + silent, before + end))

    def error(place, silent, end):
        """How far the packets are from those that came, the least of both ways in which the last one can fade out: in
        dB, and less for every byte that is the same up to the first other one. -inf if they are the same."""
        if not (max(0, before - FRAME) <= silent < end <= before + FRAME and end >= before and place + silent >= 0):
            return np.inf
        sound, coder = np.zeros(before + FRAME, np.float32), opus.Coder(utterance.bitrate)
        spoken = mic[place + silent : place + end]
        sound[silent : silent + len(spoken)] = spoken * fade_in[: len(spoken)]
        made = [coder.step(sound[n * FRAME : (n + 1) * FRAME]) for n in range(count - 1)]
        ending = np.append(np.zeros(FADE_OUT, np.float32), sound[:before])[-FADE_OUT:]
        least = np.inf
        for way in endings(ending, sound[before:], end - before):
            last = coder.would(way)
            if all(map(is_from, make.packets, [*made, last])):
                return -np.inf
            equal = sum(_equal(a, b) for a, b in zip([*made, last], make.packets, strict=True))
            least = min(least, make.unlike(count - 1, last) - equal)
        return least

    for _, *start in sorted(likes)[:TRIED_ALONE]:
        least = error(*start)
        for step in (8, 4, 2, 1, 1, 1):
            # Each of the three numbers by itself, and both edges together.
            for change in ((0, 1, 0), (0, 0, 1), (0, 1, 1), (1, 0, 0), (1, -1, -1)):
                for way in (-step, step):
                    while (other := error(*(new := [a + way * b for a, b in zip(start, change, strict=True)]))) < least:
                        start, least = new, other
            if least == -np.inf:
                place, silent, end = start
                return Start(place + silent, silent, same=count, end=place + end)
    if before:
        # All sound can be in the packet before it, less than 2.5 ms, and then this one only has its end. Such a sound
        # says so little that every place is tried.
        coder, frame = opus.Coder(utterance.bitrate), np.zeros(FRAME, np.float32)
        for _ in range(count - 2):
            coder.step(frame)
        here = np.array([fits(silent, 0) for silent in range(-held, 0)])
        for row, place in zip(*np.unravel_index(np.argsort(-here, None), here.shape), strict=True):
            size, at = held - int(row), low + int(place)
            frame[:-size] = 0
            frame[-size:] = _piece(mic, at - size, size) * fade_in[:size]
            if is_from(make.packets[-2], coder.would(frame)) and error(at - before, before - size, before) == -np.inf:
                return Start(at - size, before - size, same=count, end=at)
    return None


def _anywhere(utterance, mic, earliest):
    """All starts from any place since then that give the first packet, whatever comes after it, and also without a
    fade. Old sound can have those."""
    held, new, tried = opus.lookahead(64000), opus.Coder(utterance.bitrate), set()
    sound, make = np.append(mic[earliest : utterance.sent + 2 * FRAME], np.zeros(FRAME)), Maker(utterance, mic)
    if make.zeros[0]:
        return
    for fade_in in (FADE_IN, 0):
        shape = np.append(_rise(fade_in), np.ones(FRAME - fade_in))
        # In a pause the low sound hides everything else. But a start without a fade is a jump, and that hides
        # everything if the low sound is gone. So both count.
        for times in (0, 1, 2):
            x, came = _emphasized(sound, times), _emphasized(utterance.sound[: held + FRAME], times)[held:]
            likes = _slide(x, came * shape) / np.sqrt(np.maximum(_slide(x**2, shape**2), 1e-15))
            for place in np.argsort(-likes)[:ELSEWHERE].tolist():
                if (place, fade_in) in tried:
                    continue
                tried.add((place, fade_in))
                start = Start(earliest + place, fade_in=fade_in)
                if make.is_same(0, start.samples(mic, 1), new):
                    yield start


def explain(utterance, mic, earliest):
    """The numbers that make the packets again from the microphone, or None. `earliest` is the first sample from which
    the first one can be. Of all starts this takes the first one that gives all packets, or else the one that gives the
    most of them."""
    zeros = Maker(utterance, mic).zeros
    if zeros[:-1].all() and not zeros[-1]:
        return _alone(utterance, mic)
    if len(zeros) == 1:
        return None  # there is nothing in it, so nothing says where it is from

    def starts():
        yield from _in_silence(utterance, mic)
        yield from itertools.islice(_looking_back(utterance, mic), None if _is_short(utterance) else FOLLOWED)
        yield from itertools.islice(_anywhere(utterance, mic, earliest), FOLLOWED)

    best = None
    for number, start in enumerate(starts(), 1):
        start.followed = number
        _follow(start, utterance, mic)
        if start.same and (best is None or start.same > best.same):
            best = start
        if start.end is not None:
            break
    return best


def _follow(found, utterance, mic):
    """Goes on from a start as far as the packets can be made again, and finds the cuts and the end."""
    make, at = Maker(utterance, mic, found), found.sample - found.silent
    last = len(make.packets) - 1
    for n in range(last):
        cut = make.cut(n, at, found.cuts.get(n, 0))
        if cut is None:
            if not (over := make.after_silence(n, at)):
                return
            place, cut, make.coder = over
            if make.nothing == n:
                found.sample, found.silent, found.cuts = place - n * FRAME, 0, {}
            else:
                found.cuts[n - 1] = found.cuts.get(n - 1, 0) + place - at
            at = place
        if cut:
            found.cuts[n] = cut
        else:
            found.cuts.pop(n, None)
        make.step(make.frame(at, cut))
        at, found.same = at + cut + FRAME, n + 1
    if counts := make.ends(at):
        found.same, found.end = last + 1, at + counts[-1]
        found.unsure = counts[-1] - counts[0]


def ending(utterance, mic, after, until):
    """The sample of the microphone after the last one in the packets, and how many samples earlier it can be as well,
    or None. That last sample is between `after` and `until`.

    An encoder that begins in the middle is after some packets in the same state as the one of the program. How many
    that are differs, because some of what it remembers goes back for seconds. So it is tried from many places."""
    packets = utterance.packets
    count = len(packets)
    few = min(count - 1, 25)
    if few < 10:
        return None
    piece = utterance.sound[(count - 1 - few) * FRAME : (count - 1) * FRAME]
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
            same = coder.step(mic[last - n * FRAME : last - (n - 1) * FRAME]) == packets[-1 - n]
        before, sound = (np.float32(mic[a:b]) for a, b in ((last - FADE_OUT, last), (last, last + FRAME)))
        if same and (counts := _counts(packets[-1], coder, before, sound)):
            return last + counts[-1], counts[-1] - counts[0]
    return None
