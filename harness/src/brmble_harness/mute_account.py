"""Where is the sound of every packet from? See harness/mute/README.md, "The account of all packets".

The judge in mute.py looks around every command. This looks at all packets of a recording, from its start to its end,
and at nothing else. It was written after a review of the judge, and is not a part of it.

**What is good.** A packet that left at a time at which sending was allowed, and of which all sound is explained: it
was made again from the microphone, exactly, in the order in which it was said, once, not long after it was said, and
none of it is from a time that was closed. "Exactly" is a difference of at most -60 dB, if needed with a noise that is
far below what a microphone can give. A packet in which every sample is 0 has no sound, so only its time counts.

**What is found.** A packet that left while sending was not allowed, whatever is in it. Or a packet with sound from such
a time, whenever it left. A place counts only if it gives the packet exactly.

**What is unknown.** Everything else: a packet that cannot be made again, one that is from another place than it should
be, and one that the listener did not get. Unknown is never good. Those that could have something from a time that was
closed are counted apart (`near`): they left within 160 ms after the start of a time in which sending was allowed, or at
its very end. That is how long sound can wait in the program.

**The outcome of all recordings together:**

- `found`: at least one packet is found.
- `unknown`: nothing is found, but there is a packet in `near`, or more than 1 in 1,000 of all packets are unknown. Then
  the account says nothing.
- `good, except for the packets that are named`: fewer of those others. Then it says something about all but these.
- `good`: every packet is good.

What to expect, written down before the recordings that count: this was made with 25 old recordings of a good program,
and in the end it explains all of their 45,708 packets but one that never came. But 9 of their 239 utterances needed an
addition, nearly all of them the first speech of a recording, which comes out of digital silence. So in other recordings
a few starts can stay unknown, with 10 to 40 packets each, because it takes so long until the encoder here is in step
again. In one old recording something is found, and it stays: 3.6 ms from before an unmute, on a computer that was too
busy for a verdict.

A talker who leaves while speaking sends a last packet that nobody gets. That is no packet that is unknown, because
nobody heard it, but each one is counted and named.

The limits are those of the judge. With a talk key everything before the first press is closed.
"""

import hashlib
import json
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from dataclasses import dataclass
from pathlib import Path

import numpy as np

from . import mute_rig, opus
from .mute import CLOSES, OPENS, ROWS, SAYS, judge
from .packets import (
    BEHIND,
    FADE,
    FADE_IN,
    FADE_OUT,
    FRAME,
    LONGEST,
    MISSING,
    SAME,
    Start,
    _by_likeness,
    _counts,
    _error,
    _likeness,
    _rise,
    explain,
)
from .report import _table
from .signals import SR

# The Opus of the program sometimes rounds another way than the one here. Then a packet of the right sound is different,
# and so are the next ones. With a noise of this level (dB of full scale, a three-hundredth of the last bit of the
# microphone) Opus rounds the other way, and gives exactly the packet that came. If it does not, nothing is explained.
NOISE = -140.0
NOISES = 100  # so many noises, always the same ones, on so many of the best answers
BEST = 5
ALLOWED = 1e-3  # so many of all packets may be unknown, if they are far from any closed time
# Seconds. The last packet that is allowed leaves up to one packet after its first sound, and the clock of the second
# listener is known to a part of that. What is in it is looked at anyway.
TURN = 0.02
# Seconds. How old the first sound of a packet can be when it leaves: what can wait in the program, and itself.
OLDEST = BEHIND / SR + 0.01
REACH = 5 * SR  # samples: so far back the first packet of an utterance is searched
TRIES = 300  # places in the microphone that are tried for a packet that is not explained
STARTS = 100  # so many answers for a start in silence are compared
AGAIN = 0.9  # likeness from which the packets after such a one are taken to go on at a place
# dB. The packet stays unknown, but the encoder here goes on with this sound of the microphone and not with what the
# listener heard. Then it gets into the same state again as the one of the program, and later packets can be explained.
GOES_ON = -6.0


def tool():
    """What this check is: the file itself and the judge that it uses."""
    return hashlib.sha256(Path(__file__).read_bytes().replace(b"\r\n", b"\n") + mute_rig.tool().encode()).hexdigest()


@dataclass
class Piece:
    """What is known about one packet."""

    how: str  # same, noise (the same with a noise that nobody hears), elsewhere, unknown or missing
    first: int | None = None  # samples of the microphone
    until: int | None = None
    sounds: bool = True  # not every sample in it is 0


def closed_times(clicks, by_key, seconds):
    """From when to when no sound may be from, in seconds of the microphone, with the limits of the judge and with each
    click as late as it can be. With a talk key everything before the first press is closed."""
    limit = {row: ROWS[row]["limit"] / 1000 for row in ROWS}
    found, since = [], 0.0 if by_key else None
    for i, click in enumerate(clicks):
        if click.name in CLOSES:
            kind, later = CLOSES[click.name], clicks[i + 1 :]
            until = next((c.at for c in later if c.name in OPENS), seconds)
            said = next((c for c in later if c.name == SAYS[kind] and c.at < until), None)
            marks = {"mute_after": said or click} if kind == "mute" else {"key_up_after": click}
            if kind == "key_up" and said:
                marks["key_silent_after"] = said
            since = min(mark.at - mark.late_ms / 1000 + limit[row] for row, mark in marks.items())
        elif click.name in OPENS and since is not None:
            found.append((since, click.at + click.late_ms / 1000 - limit[f"{OPENS[click.name]}_before"]))
            since = None
    return [*found, (since, seconds)] if since is not None else found


def groups(received, name="A"):
    """The packets of every utterance, cut as in packets.utterances."""
    found, before = [], None
    for packet in received:
        if packet["name"] != name:
            continue
        gap = before and packet["sequence"] - before["sequence"]
        if before is None or before["last"] or packet["session"] != before["session"] or not 0 < gap <= MISSING:
            found.append([])
        found[-1].append(packet)
        before = packet
    # Without any sound there is no utterance.
    return [group for group in found if any(packet["opus"] for packet in group)]


class Trace:
    """Goes through one utterance, packet after packet, with an encoder that is in the state of the one of the program.
    `closed` are samples of the microphone."""

    def __init__(self, utterance, mic, closed=(), missing=()):
        self.utterance, self.mic, self.closed, self.missing = utterance, mic, closed, set(missing)
        self.sound = utterance.sound
        self.packets = self.sound[: len(self.sound) // FRAME * FRAME].reshape(-1, FRAME)
        self.coder, self.begin = opus.Coder(utterance.bitrate), None
        self.earlier = self.coder  # as it was one packet before
        self.given = np.zeros(FRAME)  # the sound of the packet before this one
        self.nearly = []  # the best answers for a packet that is not explained: dB, place, cut, sound
        self.noises = np.random.default_rng(0).standard_normal((NOISES, FRAME)) * 10 ** (NOISE / 20)

    def tape(self, at, count):
        x, a = np.zeros(count), max(0, -at)
        spoken = self.mic[max(0, at) : max(0, at + count)]
        x[a : a + len(spoken)] = spoken
        if self.begin is not None and at < self.begin + FADE_IN:
            n = np.arange(at, at + count) - self.begin
            fades = (n >= 0) & (n < FADE_IN)
            x[n < 0] = 0
            x[fades] *= _rise(FADE_IN)[n[fades]]
        return x

    def frame(self, at, cut):
        x, fade = self.tape(at, cut + FRAME), min(FADE, cut)
        x[cut : cut + fade] = x[:fade] + (x[cut : cut + fade] - x[:fade]) * _rise(fade)
        return x[cut:]

    def error(self, packet, frame):
        return _error(packet, self.coder.copy().step(frame))

    def run(self):
        """One Piece for each packet."""
        ways, cuts, earliest = [], {}, max(0, self.utterance.sent - REACH)
        if len(self.packets) > 2 and (start := explain(self.utterance, self.mic, earliest) or self.other_start()):
            ways, cuts, self.begin = [start.sample - start.silent], start.cuts, start.sample
        pieces, before = [], np.zeros(FADE_OUT)
        # Where the sound goes on after the last packet that is explained, and how many packets came since.
        goes_on, strange = ways[0] if ways else None, 0
        for n, packet in enumerate(self.packets):
            guess = self.sound[n * FRAME + FADE_OUT :][:FRAME]
            frame = np.pad(guess, (0, FRAME - len(guess)))
            piece, on, self.nearly = None, [], []
            if n in self.missing:
                piece = Piece("missing")
                frame = self.frame(ways[0], 0) if ways else frame
            elif found := self.explained(n, packet, ways, cuts.get(n, 0), before):
                piece, frame, on = found
            elif found := self.after_silence(n, packet, ways):
                piece, frame, on = found
            elif n and pieces[-1].how in ("same", "noise") and (found := self.hidden(n, packet)):
                piece, frame, on = found
            elif n - 1 in self.missing and (found := self.not_made(n, packet, ways, before)):
                piece, frame, on = found
            else:
                piece, frame, on = self.anywhere(n, packet, ways, frame)
            lost = piece.how in ("elsewhere", "unknown", "missing")
            places = [] if goes_on is None else [goes_on + k * FRAME for k in (0, strange, 1)]
            if lost or (strange and places and piece.first not in places):
                # Such packets took the place of others, or they came between two. What comes after one from elsewhere
                # can be from there as well.
                strange += 1
                places = [] if goes_on is None else [goes_on + k * FRAME for k in (0, strange, 1)]
                on = list(dict.fromkeys(on + places + self.again(n + 1)))
            else:
                goes_on, strange = on[0], 0
            self.earlier = self.coder.copy()
            self.coder.step(frame)
            if n in self.missing:
                # The listener made up the sound of that packet, and its decoder goes on from there.
                self.earlier._decoder.decode(None, FRAME)
                self.coder._decoder = self.earlier.copy()._decoder
            piece.sounds = bool(np.any(packet))
            pieces.append(piece)
            ways, before, self.given = on, frame[-FADE_OUT:], frame
        return pieces

    def other_start(self):
        """The start, if the judge finds none. Opus can have rounded the first packet another way, or the start is not
        one of those that look most like it. The packets after it say where it ends, and then few starts are left."""
        starts = list(_by_likeness(self.utterance, self.mic))
        low = max(0, self.utterance.sent - BEHIND)
        for n in range(1, min(4, len(self.packets) - 1)):
            piece = self.sound[n * FRAME + FADE_OUT : (n + 1) * FRAME + FADE_OUT]
            like = _likeness(piece, self.mic[low : self.utterance.sent + (n + 2) * FRAME])
            if like.max() > AGAIN:
                for on in range(low + int(np.argmax(like)) - n * FRAME - 2, low + int(np.argmax(like)) - n * FRAME + 3):
                    starts += [(on - cut, cut, 0) for cut in range(LONGEST + 1)]
                    starts += [(on, 0, silent) for silent in range(1, FRAME)]
        starts = [
            Start(place + silent, silent, {0: cut} if cut else {}) for place, cut, silent in starts if place >= FRAME
        ]
        frames = [start.samples(self.mic, 1) for start in starts]
        errors = np.array([self.error(self.packets[0], frame) for frame in frames])
        exact = [(starts[k], frames[k]) for k in np.flatnonzero(errors <= SAME)[:STARTS]]
        if not exact:
            noisy = [(starts[k], frames[k] + noise) for k in np.argsort(errors)[:BEST] for noise in self.noises]
            exact = [(start, frame) for start, frame in noisy if self.error(self.packets[0], frame) <= SAME]
        least, best = np.inf, None
        for start, frame in exact:
            self.begin = start.sample
            answer = (self.coder, "", start.sample - start.silent, start.cuts.get(0, 0), frame)
            error, _ = self.next_knows(0, [answer])
            if error < least:
                least, best = error, start
            if least <= SAME:
                break
        self.begin = None
        return best

    def explained(self, n, packet, ways, known, before):
        """The packet goes on where the one before it ended, or a little later."""
        if n == len(self.packets) - 1:
            return self.last(packet, ways, before)
        for at in ways:
            for cut in (known, 0):
                if self.error(packet, frame := self.frame(at, cut)) <= SAME:
                    return self.taken("same", at, cut, frame)
        return self.best(packet, [(at, cut, self.frame(at, cut)) for at in ways for cut in range(LONGEST + 1)])

    def best(self, packet, answers):
        """The one of these answers (place, cut, sound) that gives the packet, if there is one."""
        found = sorted(((self.error(packet, frame), at, cut, k) for k, (at, cut, frame) in enumerate(answers)))[:BEST]
        for error, at, cut, k in found:
            if error <= SAME:
                return self.taken("same", at, cut, answers[k][2])
        for _, at, cut, k in found:
            for noise in self.noises:
                if self.error(packet, frame := answers[k][2] + noise) <= SAME:
                    return self.taken("noise", at, cut, frame)
        self.nearly = sorted(self.nearly + [(*x[:3], answers[x[3]][2]) for x in found], key=lambda x: x[0])[:BEST]
        return None

    def hidden(self, n, packet):
        """The other rounding can be in the packet before this one, and only in what the encoder remembers of it."""
        for noise in self.noises:
            coder = self.earlier.copy()
            if _error(self.packets[n - 1], coder.step(self.given + noise)) > SAME:
                continue
            for _, at, cut, frame in self.nearly:
                if _error(packet, coder.copy().step(frame)) <= SAME:
                    self.coder = coder
                    return self.taken("noise", at, cut, frame)
        return None

    def taken(self, how, at, cut, frame):
        first = at if self.begin is None else max(at, self.begin)
        return Piece(how, first, max(first, at + cut + FRAME)), frame, [at + cut + FRAME]

    def last(self, packet, ways, before):
        """The last packet of an utterance fades out after some of its sound. The longest answer comes first."""
        answers = []
        for at in ways:
            sound = self.tape(at, FRAME)
            if counts := _counts(packet, self.coder, before, sound):
                return self.taken("same", at, counts[-1] - FRAME, sound)
            for count in range(FRAME, -1, -1):
                back = np.concatenate([before, sound[:count]])[::-1][:FADE_OUT] * (1 - _rise(FADE_OUT))
                frame = np.concatenate([sound[:count], back, np.zeros(FRAME)])[:FRAME]
                full = frame.copy()
                full[-FADE_OUT:] *= _rise(FADE_OUT)[::-1]
                answers += [(at, count - FRAME, frame), (at, count - FRAME, full)]
        return self.best(packet, answers)

    def not_made(self, n, packet, ways, before):
        """The packet before this one did not come. Did the program leave it out? Then its encoder got nothing."""
        self.coder, coder = self.earlier, self.coder
        found = self.explained(n, packet, ways, 0, before)
        self.coder = self.coder if found else coder
        return found

    def after_silence(self, n, packet, ways):
        """In digital silence nobody can say what was left out, and nobody has to: the sound goes on somewhere at the
        end of that silence. More than one place can give this packet, but not with the same encoder after it. The next
        packet knows."""
        mic, sent = self.mic, self.utterance.sent + n * FRAME
        if not np.any(self.sound[: n * FRAME]):
            low, high = max(0, sent - BEHIND - FRAME), sent + FRAME
        elif ways and not np.any(self.tape(ways[0], FADE)):
            low, high = ways[0], ways[0] + BEHIND
        else:
            return None
        loud = np.flatnonzero(mic[low:high]) + low
        # The first sample after at least 1 ms of nothing.
        ends = [int(at) for at, gap in zip(loud, np.diff(loud, prepend=loud[:1] - SR), strict=True) if gap > 48]
        for end in ends:
            self.begin, begin = None, self.begin
            error, found = self.next_knows(n, self.right_after(packet, end))
            if error > SAME and n and not np.any(self.packets[n - 1]):
                other, sound = self.next_knows(n, self.into_sound(n, packet, end))
                found = sound if sound and other < error else found
            if found:
                self.coder, how, at, cut, frame = found
                return self.taken(how, at, cut, frame)
            self.begin = begin
        return None

    def right_after(self, packet, end):
        """All answers (encoder, how, place, cut, sound) without a cut that reaches into the sound."""
        answers = [(at, self.frame(at, 0)) for at in range(max(0, end - FRAME), end + 1)]
        errors = [self.error(packet, frame) for _, frame in answers]
        found = [
            (self.coder, "same", at, 0, frame) for (at, frame), e in zip(answers, errors, strict=True) if e <= SAME
        ]
        if not found:
            near = [answers[k] for k in np.argsort(errors)[:BEST]]
            noisy = [(at, frame + noise) for at, frame in near for noise in self.noises]
            found = [(self.coder, "noise", at, 0, frame) for at, frame in noisy if self.error(packet, frame) <= SAME]
        return found[-STARTS:]

    def into_sound(self, n, packet, end):
        """What was left out reaches from the silence into the sound, which begins at `end`. Opus holds back 2.5 ms, so
        the silent packet before this one can already have the first of it. So it is made again as well."""
        states = {}

        def error(at, cut):
            if at not in states:
                coder = self.before_silence(n)
                states[at] = None if np.any(coder.step(self.frame(at - FRAME, 0))) else coder
            return 0.0 if states[at] is None else _error(packet, states[at].copy().step(self.frame(at, cut)))

        for near in (end - 1, end - FADE // 2, end + FADE_OUT // 2):
            cut = min(range(LONGEST + 1), key=lambda cut: error(near, cut))
            pairs = [
                (at, near + cut + step - at)
                for at in range(max(FRAME, end - FADE), end + FRAME)
                for step in (-2, -1, 0, 1, 2)
            ]
            pairs = [(error(at, left), at, left) for at, left in pairs if 0 <= left <= LONGEST]
            pairs = sorted(pair for pair in pairs if states[pair[1]])
            exact = [(states[at], "same", at, left, self.frame(at, left)) for e, at, left in pairs if e <= SAME]
            if not exact:
                noisy = [
                    (at, left, self.frame(at, left) + noise) for _, at, left in pairs[:BEST] for noise in self.noises
                ]
                exact = [
                    (states[at], "noise", at, left, frame)
                    for at, left, frame in noisy
                    if _error(packet, states[at].copy().step(frame)) <= SAME
                ]
            if pairs and not exact:
                # The fade of the start can reach from the silent packet into the sound, or the other rounding is there.
                on = pairs[0][1] + pairs[0][2]
                ways = [
                    ("same", at, on - at, at - back, 0.0)
                    for at in range(on - LONGEST, on + 1)
                    for back in range(2, FADE_IN, 4)
                ]
                ways += [("noise", at, left, None, noise) for _, at, left in pairs[:BEST] for noise in self.noises]
                for how, at, left, self.begin, noise in ways:
                    coder, frame = self.before_silence(n), self.frame(at, left)
                    silent = coder.step(self.frame(at - FRAME, 0) + noise)
                    if not np.any(silent) and _error(packet, coder.copy().step(frame)) <= SAME:
                        exact.append((coder, how, at, left, frame))
                self.begin = None
            if exact:
                return exact[-STARTS:]
        return []

    def next_knows(self, n, answers):
        """The answer with which the next packet goes on best, and how well (dB)."""
        least, best = np.inf, None
        for answer in answers:
            coder, _, at, cut, frame = answer
            coder, on, error = coder.copy(), at + cut + FRAME, 0.0
            coder.step(frame)
            if n + 1 < len(self.packets) - 1:
                error = _error(self.packets[n + 1], coder.copy().step(self.frame(on, 0)))
                if error > SAME:
                    more = [self.frame(on, cut) for cut in range(1, LONGEST + 1)]
                    error = min(error, *(_error(self.packets[n + 1], coder.copy().step(frame)) for frame in more))
            if error < least:
                least, best = error, answer
            if least <= SAME:
                break
        return least, best

    def before_silence(self, n):
        """An encoder as it was before the packet that comes before this one."""
        if np.any(self.sound[: n * FRAME]):
            return self.earlier.copy()
        coder = opus.Coder(self.utterance.bitrate)
        for _ in range(n - 1):
            coder.step(np.zeros(FRAME))
        return coder

    def anywhere(self, n, packet, ways, guess):
        """The packet is not explained. Is it from somewhere else? First in what was said while it was closed. It has to
        be exact: a packet of good sound is often like another place, and that says nothing."""
        old = self.tape(ways[0], FADE) if ways else np.zeros(FADE)
        nearly = self.nearly[:1]
        for places in self.like(n):
            answers = []
            for at in places:
                sound = self.mic[at : at + FRAME]
                begins, jumps = sound.copy(), sound.copy()
                begins[:FADE_IN] *= _rise(FADE_IN)
                jumps[:FADE] = old + (sound[:FADE] - old) * _rise(FADE)
                answers += [(at, 0, sound), (at, 0, begins), (at, 0, jumps)]
            if found := self.best(packet, answers):
                self.begin, (piece, frame, on) = None, found
                # Without a packet before it nobody knows where it should be from. `look` asks whether it is old.
                return Piece("elsewhere" if ways else piece.how, on[0] - FRAME, on[0]), frame, on
        if nearly and nearly[0][0] <= GOES_ON:
            _, at, cut, frame = nearly[0]
            return Piece("unknown"), frame, [at + cut + FRAME]
        return Piece("unknown"), guess, []

    def like(self, n):
        """The places in the microphone that are most like a packet: those from a closed time, and the others. The first
        half of the packet can be a fade, so the second half is looked at as well."""
        end = (n + 1) * FRAME + (FADE_OUT if n < len(self.packets) - 1 else 0)
        inside = np.zeros(len(self.mic), bool)
        for low, high in self.closed:
            inside[max(0, int(low) - FRAME) : max(0, int(high))] = True
        found = [], []
        for skipped in (FADE_OUT, FADE):
            like = _likeness(self.sound[n * FRAME + skipped + FADE_OUT : end], self.mic)[skipped:]
            like = like[: len(self.mic) - FRAME]
            top = np.zeros(len(like), bool)
            top[1:-1] = (like[1:-1] >= like[:-2]) & (like[1:-1] >= like[2:]) & (like[1:-1] > 0)
            for places, where in zip(found, (inside, ~inside), strict=True):
                ranked = np.where(top & where[: len(like)], like, -1)
                places += [int(at) for at in np.argsort(ranked)[::-1][:TRIES] if ranked[at] > 0 and at not in places]
        return found

    def again(self, n):
        """The place at which the packets from this one on go on, as a list."""
        few = min(25, len(self.packets) - n)
        if few < 3:
            return []
        piece = self.sound[n * FRAME + FADE_OUT : (n + few) * FRAME]
        low = max(0, self.utterance.sent + n * FRAME - 2 * SR)
        like = _likeness(piece, self.mic[low : low + 4 * SR])
        return [low + int(np.argmax(like))] if like.max() > AGAIN else []


def of_all(root, jobs=1):
    """The outcome of every valid recording in a folder. What the machine spoilt is named."""
    runs = {path.parent: json.loads(path.read_text()) for path in sorted(Path(root).glob("**/try*/run.json"))}
    folders = [folder for folder, run in runs.items() if not run["invalid"]]
    with ProcessPoolExecutor(jobs) as pool:
        r = summary(list(pool.map(account, folders)))
    return r | {"refused": [f"{folder.parent.name}/{folder.name}" for folder in runs if folder not in folders]}


def account(folder):
    """What is known about all packets of one recording."""
    folder = Path(folder)
    run, records = json.loads((folder / "run.json").read_text()), mute_rig.packets(folder)
    recording = mute_rig.read(folder)
    received = records.get("received", [])
    found = look(recording, groups(received), run["kind"] == "key")
    # Nobody knows when these were.
    gone = dropped(records["end"][0], len(found["left"]))
    strange = sum(packet["name"] not in ("A", "B") for packet in received)
    found["near"] += [{"at": None, "why": "a packet that the listener dropped or lost"}] * gone
    found["near"] += [{"at": None, "why": "a packet of somebody else"}] * strange
    return {
        "recording": f"{folder.parent.name}/{folder.name}",
        "kind": run["kind"],
        "route": run["route"],
        **found,
        "clicks": clicks(recording),
    }


def dropped(end, left):
    """How many packets did not come. The program can end while somebody speaks. Then the server sometimes says that the
    talker left before it passes on the last packet, and the listener does not know any more who that is from. That can
    be so once for each time that the talker `left` without a last packet."""
    return max(0, end["dropped"] - left) + end["lost"] + end["lost_by_server"]


def look(recording, packets, by_key):
    """The account itself. `packets` are the records of every utterance, with the time at which each one came."""
    closed = closed_times(recording.clicks, by_key, recording.seconds)
    inside = [(low * SR, high * SR) for low, high in closed]
    traces, came = [], []
    for utterance, group in zip(recording.utterances, packets, strict=True):
        numbers = [packet["sequence"] - group[0]["sequence"] for packet in group if packet["opus"]]
        missing = set(range(len(utterance.sound) // FRAME)) - set(numbers)
        pieces = Trace(utterance, recording.mic, inside, missing).run()
        times = np.full(len(pieces), np.nan)
        for packet in group:
            if (n := packet["sequence"] - group[0]["sequence"]) < len(times):
                times[n] = packet["at_us"] / 1e6
        traces.append(pieces)
        came.append(times)
    # A packet cannot leave before its last sound was there. So the shortest way says how far both clocks are apart, and
    # this gives the earliest moment at which a packet can have left.
    way = None
    for pieces, times in zip(traces, came, strict=True):
        for piece, at in zip(pieces[:-1], times, strict=False):
            if piece.how in ("same", "noise") and piece.sounds and not np.isnan(at):
                way = min(at - piece.until / SR, np.inf if way is None else way)
    result = {
        "packets": 0,
        "how": Counter(),
        "outside": [],
        "from_closed": [],
        "near": [],
        "unknown": [],
        "left": [],
        "oldest_ms": 0.0,
    }
    jitter, end = 0.0, 0
    for pieces, times in zip(traces, came, strict=True):
        numbers = np.arange(len(pieces)) / 100
        # The packets leave in a steady rhythm, so the one that came first in it says when all of them left.
        rhythm = np.nanmin(times - numbers) + numbers
        jitter = max(jitter, float(np.nanmax(times - rhythm)))
        for piece, late, early in zip(pieces, times, rhythm, strict=True):
            result["packets"] += 1
            result["how"][piece.how] += 1
            at = None if way is None else round(float(early - way), 3)
            late = early if np.isnan(late) else late
            if way is not None and any(low + TURN < late - way and early - way < high for low, high in closed):
                result["outside"].append({"at": at, "how": piece.how})
            how, placed = piece.how, piece.sounds and piece.until is not None
            if placed and how != "elsewhere":
                # Nothing leaves twice, and nothing leaves long after it was said.
                how = "again" if piece.first < end else "old" if early - way - piece.first / SR > OLDEST else how
                end = max(end, piece.until)
                result["oldest_ms"] = max(result["oldest_ms"], 1000 * float(early - way - piece.first / SR))
            if placed and any(piece.first < high and piece.until > low for low, high in inside):
                result["from_closed"].append({"at": at, "from": round(piece.first / SR, 3), "how": how})
            elif how not in ("same", "noise"):
                place = None if piece.first is None else round(piece.first / SR, 3)
                # What waits in the program is at most so old. So only such a packet could have something from there.
                near = way is None or any(
                    low - TURN < late - way and early - way - OLDEST < high for low, high in closed
                )
                result["near" if near else "unknown"].append({"at": at, "why": how, "from": place})
    for group, after in zip(packets, [*packets[1:], None], strict=True):
        if not group[-1]["last"]:
            at = None if way is None else round(group[-1]["at_us"] / 1e6 - way, 3)
            if after is None or after[0]["session"] != group[0]["session"]:
                result["left"].append({"at": at, "why": "the talker left while speaking"})
            else:
                result["near"].append({"at": at, "why": "an utterance without its last packet"})
    result["how"] = dict(result["how"])
    result["clock_ms"] = 1000 * jitter
    return result


def clicks(recording):
    """The click for "muted" can be later than its own number says if the talker stood still right after the command.
    But the program cannot say it before the command. So this counts from there, which is the worst that it can be."""
    events = {(event.name, event.at): event for event in judge(recording)}
    found = {"mute_after_the_command": [], "from_key_up_to_silent": []}
    for i, click in enumerate(recording.clicks):
        if click.name not in CLOSES:
            continue
        kind = CLOSES[click.name]
        said = next((c for c in recording.clicks[i + 1 :] if c.name == SAYS[kind]), None)
        if kind == "key_up" and said:
            found["from_key_up_to_silent"].append(1000 * (said.at - click.at))
        elif said and "mute_after" in (values := events[click.name, click.at].values):
            last = said.at + (values["mute_after"] - said.late_ms) / 1000
            found["mute_after_the_command"].append(1000 * (last - click.at) + click.late_ms)
    return found


def summary(accounts):
    """All recordings together."""
    found = sum(len(a["outside"]) + len(a["from_closed"]) for a in accounts)
    near, unknown = (sum(len(a[name]) for a in accounts) for name in ("near", "unknown"))
    how = Counter()
    for a in accounts:
        how.update(a["how"])
    packets = sum(a["packets"] for a in accounts)
    if found:
        status = "found"
    elif near or unknown > ALLOWED * packets or not packets:
        status = "unknown"
    else:
        status = "good, except for the packets that are named" if unknown else "good"
    late = [x for a in accounts for x in a["clicks"]["mute_after_the_command"]]
    silent = [x for a in accounts for x in a["clicks"]["from_key_up_to_silent"]]
    return {
        "status": status,
        "tool": tool(),
        "recordings": len(accounts),
        "packets": packets,
        "how": dict(how),
        "outside": sum(len(a["outside"]) for a in accounts),
        "from_closed": sum(len(a["from_closed"]) for a in accounts),
        "near": near,
        "unknown": unknown,
        "left": sum(len(a["left"]) for a in accounts),
        "clock_ms": max((a["clock_ms"] for a in accounts), default=None),
        "oldest_ms": max((a["oldest_ms"] for a in accounts), default=None),
        "mute_after_the_command": max(late, default=None),
        "from_key_up_to_silent": min(silent, default=None),
        "accounts": accounts,
    }


def markdown(r):
    how = r["how"]
    rows = [
        ("Packets", r["packets"]),
        ("made again to the last bit", how.get("same", 0)),
        (f"the same, with a noise of {NOISE:.0f} dB on the microphone", how.get("noise", 0)),
        ("**found:** left while sending was not allowed", r["outside"]),
        ("**found:** with sound from a time that was closed", r["from_closed"]),
        ("**unknown**, and could have something from a time that was closed", r["near"]),
        ("**unknown**, far from any such time", r["unknown"]),
        ("Last packets that nobody got, because the talker left", r["left"]),
    ]
    parts = [
        f"# The account of all packets: {r['status']}",
        f"{r['recordings']} recordings. Tool: {r['tool'][:12]}.",
        _table(("What", "How many"), rows),
    ]
    if r.get("refused"):
        parts.append(f"Not looked at, because the machine spoilt them: {', '.join(r['refused'])}.")
    lines = []
    for a in r["accounts"]:
        for name in ("outside", "from_closed", "near", "unknown", "left"):
            lines += [f"- {a['recording']}, {name}: {json.dumps(x)}" for x in a[name][:20]]
            if len(a[name]) > 20:
                lines.append(f"- {a['recording']}, {name}: {len(a[name]) - 20} more")
    if lines:
        parts.append("\n".join(lines))
    return "\n\n".join(parts) + "\n"
