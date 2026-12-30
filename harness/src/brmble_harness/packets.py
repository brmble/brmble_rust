"""Which sound of the microphone is in the first packets of an utterance?

The second listener of harness/mute has no buffer and writes down every packet. A number in a packet only claims where
its sound is from, so this looks at the sound: it makes the same packets again from the microphone. The program begins
an utterance with silence up to some sample and fades the microphone in. If it looked back, it is behind, and leaves
pieces out at the begin of packets until it no longer is. Whoever knows these few numbers gets the same out of Opus,
bit for bit. So a search for them says to the sample where the sound starts, and that nothing else is in the packets.
"""

import itertools
from dataclasses import dataclass, field, replace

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
# The starts that are tried before the others are put in order. In the end every one is tried, about eight million of
# them, because the right one can be anywhere in the list. harness/mute/README.md says where it stood in thousands of
# starts of the real engine.
FIRST = 100_000
MOST = None  # The tests of other things stop after so many, see tests/conftest.py.
VOTES = 12  # so many packets after the first one say where that one ends

BLOCK = 15  # bytes that are zero in a block of 16 that the encryption changes

LOUDER = 100  # times the power, which is 20 dB: such a sound is no candidate for a packet
A_CUT = 10  # so much better a start with one more cut has to fit. One packet of speech is worth hundreds
PATIENCE = 300_000  # packets that it makes then for each of three kinds of cuts, which takes some seconds
SURE = 8  # packets with sound: so many have to be the same before a place counts as the only one
SOFTEST = 2.0**-24  # Opus takes a packet for digital silence if no sample is over this
TRIED_ALONE = 200  # starts for an utterance of which only the last packet has sound: three numbers have to be found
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


def _size(number):
    """Bytes of a number, 7 bits in each. In the format of before this holds for less than 2^28."""
    return max(1, -(-number.bit_length() // 7))


# What a packet of UDP has before and after its sound, in bytes. Only our own program talks in a recording, and only the
# official server passes it on. Both choose the format by the version of the other side. The table in
# crates/brmble-testkit/tests/headers.txt holds this against what they write.


def _talker(number, session, last, length):
    """Brmble in the format of Mumble 1.5: the type, for whom, the number and the size, and "this is the last one"."""
    return 1 + 2 + 1 + _size(number) + 1 + _size(length), 3 * last


def _server(number, session, last, length):
    """The server in that format. It leaves out a number that is 0, and says after the sound how it was sent."""
    return 1 + 1 + _size(session) + (number > 0) * (1 + _size(number)) + 1 + _size(length), 3 * last + 2


def _old_talker(number, session, last, length):
    """The format of before has the last one as a bit of the size."""
    return 1 + _size(number) + _size(length | last << 13), 0


def _old_server(number, session, last, length):
    return 1 + _size(session) + _size(number) + _size(length | last << 13), 0


FORMATS = {"new": (_talker, _server), "old": (_old_talker, _old_server)}


def _changed(packet, header, end):
    """What the encryption of UDP makes of a packet with so many bytes before and after it. If the second to last block
    of 16 bytes has nothing but zeros before its last byte, its first bit goes over, against the attack of section 4.1
    of https://eprint.iacr.org/2019/311. See `ocb_encrypt` in crates/brmble-proto/src/crypt.rs. Mumble does the same. So
    this is for a packet of digital silence, and nobody can hear it."""
    at = ((header + len(packet) + end - 1) // 16 - 1) * 16 - header
    # What is before and after the packet is never zero, so a block that has some of it does not change.
    if at < 0 or at + BLOCK > len(packet) or any(packet[at : at + BLOCK]):
        return packet
    return packet[:at] + b"\1" + packet[at + 1 :]


class Came(bytes):
    """A packet as it came, and `made`: what else it can have been when it was made.

    The number of a packet, its session and whether it is the last one say what is before and after it, and that says
    which bit the encryption changes. So nothing is forgiven but that very bit, in each format one. `hops` is how many
    of the two ways can have been by UDP: 0 for a recording through the tunnel, where no bit changes at all, 1 for the
    way to the server, and 2 if the listener got the packet by UDP as well."""

    made: tuple = ()

    @classmethod
    def as_it_is(cls, packet, number, session, last, hops):
        came = cls(packet)
        if BLOCK * b"\0" in packet.replace(b"\1", b"\0"):
            came.made = tuple(cls._before(packet, number, session, last, hops))
        return came

    @staticmethod
    def _before(packet, number, session, last, hops):
        for ways in FORMATS.values():
            headers = [way(number, session, last, len(packet)) for way in ways[:hops]]
            # The bits that can have gone over: back to zero, and then forward again to see that it gives this packet.
            ones = {at for at in range(len(packet)) if packet[at] == 1}
            ones &= {((header + len(packet) + end - 1) // 16 - 1) * 16 - header for header, end in headers}
            for some in itertools.chain.from_iterable(itertools.combinations(sorted(ones), n + 1) for n in range(2)):
                made = bytearray(packet)
                for at in some:
                    made[at] = 0
                made = bytes(made)
                for encrypted in (headers[:1], headers[1:], headers):
                    on = made
                    for header, end in encrypted:
                        on = _changed(on, header, end)
                    if encrypted and on == packet:
                        yield made
                        break


def is_from(came, made):
    """Did the packet that came leave as this one?"""
    return came == made or made in getattr(came, "made", ())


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
    # Without it nobody ended the utterance, as if the talker leaves while speaking. The last packet that came is one
    # like all others then: it is full, and something can be left out before it.
    ended: bool = True
    gave_up: bool = False  # a search in it ran out of PATIENCE, so there can be ways that nobody tried
    sound: np.ndarray = field(init=False, repr=False)  # decoded without a buffer

    def __post_init__(self):
        self.sound = opus.decode(self.packets)
        self.bitrate = 800 * max(len(packet) for packet in self.packets if packet)

    @property
    def last(self):
        """The number of the packet that ends it. If nobody did, that is one that never came."""
        return len(self.packets) - self.ended


@dataclass
class Start:
    """The numbers that make the first packets again."""

    sample: int  # of the microphone: the first one in the packets
    silent: int = 0  # samples of silence before it
    cuts: dict = field(default_factory=dict)  # packet -> samples that are left out at its begin
    fade_in: int = FADE_IN
    spread: int = 0  # it can begin so many samples later as well, because the microphone gives nothing but zeros there
    same: int = 0  # packets that are the same then
    end: int | None = None  # of the microphone: the sample after the last one in the packets, if all are the same
    unsure: int = 0  # samples: the end can be so much earlier as well
    tried: int = 0  # its place in the list of all starts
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


def utterances(received, route, name="A"):
    """The packets of one speaker, from the records of the second listener. `route` is that of the recording."""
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
            hops = {"tunnel": 0, "udp": 1 + packet.get("udp", False)}[route]
            about = *(packet[key] for key in ("sequence", "session", "last")), hops
            sent[packet["sequence"] - group[0]["sequence"]] = Came.as_it_is(bytes.fromhex(packet["opus"]), *about)
        # The last packet can be empty: then it only says that it is the last.
        sent = sent if sent[-1] else sent[:-1]
        if sent:
            # They leave in a steady rhythm, so the one that was held up least says when all of them left.
            came = min(packet["at_us"] / 1e6 - (packet["sequence"] - group[0]["sequence"]) / 100 for packet in group)
            found.append(Utterance(sent, came, ended=group[-1]["last"]))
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
    last = utterance.last
    votes = min(VOTES, len(utterance.packets) - 1)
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
    if last == 1 or not votes:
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


def _first_sound(utterance):
    """What comes out of the first packet. Its end only comes out together with the next one. If the talker left before
    that one came, the decoder makes it up. That is good enough here, because the bytes say in the end what is right."""
    size = opus.lookahead(64000) + FRAME
    sound = utterance.sound if len(utterance.sound) >= size else opus.decode([*utterance.packets, None])
    return sound[:size]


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
    x, came = _emphasized(x), _emphasized(_first_sound(utterance))[held:]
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
    parts = np.argpartition(-likes, FIRST, axis=None)
    for part in (parts[:FIRST], parts[FIRST:MOST]):
        best = part[np.argsort(-likes.ravel()[part])]
        for row, place in zip(*np.unravel_index(best, likes.shape), strict=True):
            # Either a cut or silence, never both.
            yield low + int(place), int(row) if row <= LONGEST else 0, max(0, int(row) - LONGEST)


@dataclass(eq=False)
class Way:
    """One of the ways in which the packets before packet `n` can have been made. The microphone goes on somewhere from
    `low` to `high`. That is one place, except where it gives nothing but zeros: nobody can say what was left out in
    there, and nobody has to."""

    n: int
    coder: opus.Coder
    before: np.ndarray  # the end of what the packet before it got
    low: int
    high: int
    came: "Way | None" = None  # the way to the packet before it
    place: int = 0  # of that packet, before its cut
    cut: int = 0
    same: tuple = ()  # the ways that this one stands for, if it is more than one

    def back(self, at):
        """The way to the packet before this one, its place and its cut, if the microphone goes on at `at` here."""
        if not self.came:
            return None  # the search began here
        for way in self.same or (self,):
            if way.low == way.high == at:
                return way.came, way.place, way.cut
            place = min(way.came.high, at - FRAME)
            if way.low <= at <= way.high and place >= max(way.came.low, at - FRAME - LONGEST):
                return way.came, place, at - FRAME - place
        return None


class Maker:
    """Makes packets again, one after the other. Its encoder is in the state of the one of the program as long as every
    packet was made from the right sound, because it is the same encoder."""

    def __init__(self, utterance, mic, start=None):
        self.utterance, self.sound, self.mic, self.start = utterance, utterance.sound, mic, start
        self.packets, self.last = utterance.packets, utterance.last
        self.coder = opus.Coder(utterance.bitrate)
        # Such a one was made from nothing but zeros, so it says next to nothing about where it is from. If the sound is
        # only too soft to hear, its bytes still tell.
        nothing = self.coder.would(np.zeros(FRAME, np.float32))
        self.zeros = np.array([is_from(packet, nothing) for packet in self.packets])
        self.earlier = self.coder  # as it was one packet before
        self.before = np.zeros(FADE_OUT, np.float32)  # the end of what the packet before got
        self.past = []  # the ways to all packets that got sound
        self.open = {}  # from one of those: all ways to a later packet that nothing speaks against yet
        self.skipped = set()  # those from which cuts at the far end of a long silence were not tried
        if start:
            self.begin(start)
        self.listener = None  # a packet, and a decoder that heard all before it

    def begin(self, start):
        self.start, low = start, start.sample - start.silent
        self.past.append(Way(0, self.coder.copy(), self.before, low, low + start.spread))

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

    def step(self, frame, n=0, at=None):
        """Goes on with the sound of packet n, which was at this place before its cut. Without a place it is a guess,
        and then there is no way back to before it."""
        self.earlier = self.coder.copy()
        if at is None:
            self.past.clear()
        elif n and np.any(frame):
            self.past.append(Way(n, self.earlier, self.before, at, at))
        self.before = frame[-FADE_OUT:]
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

    def another_way(self, n):
        """The path to packet n, if it does not go on where the one before it ended: (packet, place, cut) for each
        packet from the first one on that is different, up to n. Or None.

        More than one cut can give the very same packet, if the sound there is softer than what Opus sends, and then a
        later packet tells which one it was. That can be one much later, because only what the encoder remembers is
        different then. After digital silence nobody knows how much of it was left out. So this goes back to a packet
        with sound, takes every way from there, and is on the right one after it: first from the last packet, then from
        twice as far back each time, and in the end from the start."""
        roots, count = self.past, len(self.past)
        backs = [*(2**k for k in range(count.bit_length()) if 2**k < count), count] if count else []
        self.open = {key: ways for key, ways in self.open.items() if key[0] in roots}
        self.skipped &= set(roots)
        # Where the search was before, it goes on.
        before = [root for root, _ in self.open]
        roots = list(dict.fromkeys([*before, *(roots[-back] for back in backs)]))
        for all_cuts in (False, True):
            for root in roots:
                if all_cuts and root not in self.skipped:
                    continue  # that was all
                ways = self.open.get((root, all_cuts), [root])
                while ways and ways[0].n < n:
                    ways = _different(self._on(ways, ways[0].n, None if all_cuts else root), self.mic)
                self.open[root, all_cuts] = ways
                on = map(self._last, ways) if n == self.last else self._on(ways, n)
                if last := next(filter(None, on), None):
                    return self._take(last)
        return None

    def _on(self, ways, n, root=None):
        """All ways in which packet n goes on from these, the likely ones first.

        With a `root`, a way through a long silence that goes on without a cut is not tried with every cut at the sound
        after it. That takes ten seconds for each packet, and is only needed if no way leads on later."""
        silence, tapes, found = np.zeros(FRAME, np.float32), [], False

        def after(way, frame, low, high, old, cut):
            coder = way.coder.copy()
            coder.step(frame)
            return Way(n + 1, coder, frame[-FADE_OUT:], low, high, way, way.low + old, cut)

        for way in ways:
            spread = way.high - way.low
            tape = self.tape(way.low, spread + LONGEST + FRAME)
            loud = np.append(np.flatnonzero(tape), len(tape))
            quiet = loud[np.searchsorted(loud, np.arange(len(tape)))] - np.arange(len(tape))  # zeros from there on
            tapes.append((tape, quiet))
            # Where nothing but zeros goes in: every place at which it can go on after that, as one way.
            news = np.flatnonzero(quiet[: spread + LONGEST + 1] >= FRAME)
            least, most = np.minimum(news, spread), np.maximum(0, news - LONGEST)
            by_least, by_most = (quiet[old] >= np.minimum(FADE, news - old) for old in (least, most))
            olds, news = np.where(by_least, least, most)[by_least | by_most], news[by_least | by_most]
            if len(news) and self.is_same(n, silence, way.coder):
                edges = [0, *(np.flatnonzero(np.diff(news) > 1) + 1).tolist(), len(news)]
                for a, b in itertools.pairwise(edges):
                    new, old = int(news[a]), int(olds[a])
                    low, high = way.low + new + FRAME, way.low + int(news[b - 1]) + FRAME
                    found = True
                    yield after(way, silence, low, high, old, new - old)
        if self.zeros[n]:
            return
        for cuts in (_plain_cuts, _cuts_in_nothing, _cuts_in_sound):
            patience = PATIENCE
            for way, (tape, quiet) in zip(ways, tapes, strict=True):
                if patience < 0:
                    self.utterance.gave_up = True
                    break
                if root and found and cuts is not _plain_cuts and way.high - way.low > LONGEST:
                    self.skipped.add(root)
                    continue
                for old, cut in cuts(quiet, way.high - way.low):
                    frame = _left_out(tape[old : old + cut + FRAME].copy(), cut)
                    if self.is_same(n, frame, way.coder):
                        found = True
                        on = way.low + old + cut + FRAME
                        yield after(way, frame, on, on, old, cut)
                    patience -= 1

    def _last(self, way):
        """The same for the last packet: nothing is left out before it, and it ends somewhere."""
        n = self.last
        for place in self._last_places(way):
            if _counts(self.packets[n], way.coder, way.before, self.tape(place, FRAME)):
                return Way(n + 1, way.coder, way.before, 0, 0, way, place)
        return None

    def latest(self):
        """How far each of the last packets can reach: {packet: sample}, over all ways that give the very same packets.
        For after the last packet, if that one is the same. Another way can only be here if nothing after it tells."""
        last, found = self.last, {}
        ways = [self.past[-min(SURE, len(self.past))]] if self.past else []
        while ways and ways[0].n < last:
            ways = _different(self._on(ways, ways[0].n), self.mic)
        for way in ways:
            if self.utterance.ended:
                for place in reversed(self._last_places(way)):
                    if counts := _counts(self.packets[last], way.coder, way.before, self.tape(place, FRAME)):
                        break
                else:
                    continue
                found[last] = max(found.get(last, 0), place + counts[-1])
            else:
                place = way.high  # where the packet after the last one that came would go on
            while step := way.back(place):
                found[way.n - 1] = max(found.get(way.n - 1, 0), place)
                way, place, _ = step
        return found

    def _last_places(self, way):
        """Where the last packet can begin on this way. Nothing but zeros is one place, whatever is left out of it."""
        spread = way.high - way.low
        loud = np.flatnonzero(self.tape(way.low, spread + FRAME))
        first = min(spread, max(0, (int(loud[0]) if len(loud) else spread + FRAME) - FRAME))
        return range(way.low + first, way.high + 1)

    def _take(self, way):
        """Goes to right before the last packet of this way, and gives the path to it."""
        path, way = [(way.n - 1, way.place, way.cut)], way.came
        self.coder, self.before = way.coder.copy(), way.before
        while step := way.back(path[-1][1]):
            path.append((way.n - 1, *step[1:]))
            way = step[0]
            if len(path) == 2:
                self.earlier = way.coder.copy()
        while self.past[-1] is not way:
            self.past.pop()
        path.reverse()
        return path


def _different(ways, mic):
    """Those with the same encoder and nothing but zeros between their places are one way."""
    alike, found = {}, []
    for way in ways:
        alike.setdefault((way.coder.state(), way.before.tobytes()), []).append(way)
    for some in alike.values():
        some.sort(key=lambda way: (way.low, way.high))
        group = [some[0]]
        for way in [*some[1:], None]:
            high = max(one.high for one in group)
            if way and way.low <= high + 1 and not np.any(_piece(mic, high, max(0, way.low - high))):
                group.append(way)
                continue
            first = group[0]
            found.append(first if len(group) == 1 else replace(first, high=high, same=tuple(group)))
            group = [way]
    return found


# Every (place, cut) that gives another packet, in samples of a tape. The packet before it ended at a sample from 0 to
# `spread`, and there is nothing but zeros between those. `quiet` says how many zeros there are from each sample on. If
# there is nothing before a cut, only the place after it counts, and how long the fade is. There are three kinds.


def _plain_cuts(quiet, spread):
    """No cut, or one in nothing with a fade that has only zeros. Then it goes on as if there was none."""
    for new in np.flatnonzero(quiet[: spread + LONGEST + 1] < FRAME).tolist():
        cuts = np.arange(max(0, new - spread), min(LONGEST, new) + 1)
        fades = np.minimum(FADE, cuts)
        plain = cuts[np.minimum(quiet[new - cuts], quiet[new]) >= fades]
        if len(plain):
            yield new - int(plain[0]), int(plain[0])


def _cuts_in_nothing(quiet, spread):
    """There is nothing before the cut, and sound in the fade after it."""
    for new in np.flatnonzero(quiet[: spread + LONGEST + 1] < FADE).tolist():
        cuts = np.arange(max(1, new - spread), min(LONGEST, new) + 1)
        fades = np.minimum(FADE, cuts)
        good = (quiet[new - cuts] >= fades) & (quiet[new] < fades)
        for first in np.unique(fades[good], return_index=True)[1]:
            cut = int(cuts[good][first])
            yield new - cut, cut


def _cuts_in_sound(quiet, spread):
    """There is sound before the cut."""
    olds = np.flatnonzero(quiet[: spread + 1] < FADE)
    for cut in range(1, LONGEST + 1):
        for old in olds[quiet[olds] < min(FADE, cut)].tolist():
            yield old, cut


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


def _in_nothing(utterance, mic):
    """All starts of an utterance of which the first packet got nothing but zeros.

    If the microphone gives nothing for longer than the fade, the utterance begins somewhere in there. That is one
    start, because zeros do not say where. If it begins closer to the sound than that, the fade tells. The packet has
    silence up to its last samples then, and those are zero, or so soft at the start of the fade that Opus takes them
    for it."""
    make, low = Maker(utterance, mic), max(0, utterance.sent - BEHIND)
    x = _piece(mic, low, utterance.sent + 2 * FRAME - low)
    edges = np.concatenate([[-1], np.flatnonzero(x), [len(x)]])
    for a, b in reversed(list(itertools.pairwise(edges.tolist()))):
        if b - a > FADE_IN:
            yield Start(low + a + 1, FRAME - 1, spread=b - a - 2)
    if make.last != 1 and (len(make.packets) < 2 or make.zeros[1]):
        return
    for sample in reversed(range(len(x) - FRAME)):
        loud = np.flatnonzero(np.abs(x[sample : sample + FADE_IN]) * _rise(FADE_IN) > SOFTEST)
        for heard in range(1, int(loud[0]) + 1 if len(loud) else 1):
            start, coder = Start(low + sample, FRAME - heard), make.coder.copy()
            frames = start.samples(mic, 2)
            coder.step(frames[:FRAME])
            # The last packet fades out, so that one tells in _follow.
            if make.last == 1 or make.is_same(1, frames[FRAME:], coder):
                yield start


def _looking_back(utterance, mic):
    """All starts that give the first two packets, and then the first one that gives only the first. More than one can
    give that: what differs in the fade is too soft to be sent, and only the next packet tells."""
    new, make = opus.Coder(utterance.bitrate), Maker(utterance, mic)
    weak = None
    for number, (place, cut, silent) in enumerate(_by_likeness(utterance, mic), 1):
        start = Start(place + silent, silent, {0: cut} if cut else {}, tried=number)
        if not make.is_same(0, frame := start.samples(mic, 1), new):
            continue
        # The last packet fades out, so that one tells in _follow.
        if make.last < 2:
            yield start
            continue
        coder = new.copy()
        coder.step(frame)
        # What begins with silence is not behind.
        for more in [0] if silent else range(LONGEST + 1):
            both = Start(start.sample, silent, start.cuts | ({1: more} if more else {}), tried=number)
            if make.is_same(1, both.samples(mic, 2)[FRAME:], coder):
                yield both
                break
        weak = weak or start
    if weak:
        yield weak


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
            x, came = _emphasized(sound, times), _emphasized(_first_sound(utterance), times)[held:]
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
    if len(zeros) == 1 and zeros[0]:
        return None  # there is nothing in it, so nothing says where it is from
    if zeros[:-1].all() and not zeros[-1] and utterance.ended:
        alone = _alone(utterance, mic)
        if alone or len(zeros) == 1:
            return alone  # one packet has too little for the other searches

    def starts():
        if zeros[0]:
            yield from _in_nothing(utterance, mic)
        else:
            yield from _looking_back(utterance, mic)
            yield from _anywhere(utterance, mic, earliest)

    best = None
    for number, start in enumerate(starts(), 1):
        start.followed = number
        _follow(start, utterance, mic)
        if start.same and (best is None or start.same > best.same):
            best = start
        if start.same == len(zeros):
            break
    return best


def earliest(utterance, mic, start):
    """The first sample that can be in the packets, if another start gives the very same ones. The packets after the
    first one say where that one ends, so only what is before that can differ: silence, or more that was left out."""
    count, new = min(utterance.last, start.same, SURE), opus.Coder(utterance.bitrate)
    if count < 1 or is_from(utterance.packets[0], new.would(np.zeros(FRAME, np.float32))):
        return start.sample  # before such a packet there is nothing but zeros
    on, cuts = start.sample - start.silent + start.cuts.get(0, 0), {n: cut for n, cut in start.cuts.items() if n}
    for sample in range(max(0, on - LONGEST), start.sample):
        first = {0: on - sample} if sample < on else {}
        frames = Start(sample, max(0, sample - on), first | cuts, start.fade_in).samples(mic, count)
        coder = new.copy()
        if all(is_from(utterance.packets[n], coder.step(frames[n * FRAME :][:FRAME])) for n in range(count)):
            return sample
    return start.sample


def _change(found, path, silent):
    """Puts a start on another path. The first `silent` packets got nothing but zeros."""
    found.cuts = {n: cut for n, cut in found.cuts.items() if n < path[0][0]}
    for n, place, cut in path:
        more = place - (found.sample - found.silent + n * FRAME + sum(found.cuts.values()))
        if n <= silent and more:
            # It began somewhere in there, and not before the zeros did.
            at = found.sample - found.silent + more
            found.sample = max(found.sample, at)
            found.silent = found.sample - at
        elif more:
            # Left out somewhere in the silence before it.
            found.cuts[n - 1] = found.cuts.get(n - 1, 0) + more
        if cut:
            found.cuts[n] = cut


def _follow(found, utterance, mic):
    """Goes on from a start as far as the packets can be made again, and finds the cuts and the end."""
    make, at = Maker(utterance, mic, found), found.sample - found.silent
    last, silent = make.last, int(np.argmin(np.append(make.zeros, False)))
    for n in range(last):
        cut = make.cut(n, at, found.cuts.get(n, 0))
        if cut is None:
            if not (path := make.another_way(n)):
                return
            _change(found, path, silent)
            _, at, cut = path[-1]
        if cut:
            found.cuts[n] = cut
        else:
            found.cuts.pop(n, None)
        make.step(make.frame(at, cut), n, at)
        at, found.same = at + cut + FRAME, n + 1
    if not utterance.ended:
        return
    counts = make.ends(at)
    if not counts and (path := make.another_way(last)):
        _change(found, path, silent)
        at = path[-1][1]
        counts = make.ends(at)
    if counts:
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
            same = is_from(packets[-1 - n], coder.step(mic[last - n * FRAME : last - (n - 1) * FRAME]))
        before, sound = (np.float32(mic[a:b]) for a, b in ((last - FADE_OUT, last), (last, last + FRAME)))
        if same and (counts := _counts(packets[-1], coder, before, sound)):
            return last + counts[-1], counts[-1] - counts[0]
    return None
