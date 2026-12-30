"""Where is the sound of every packet from? See harness/mute/README.md, "The account of all packets".

The judge in mute.py looks around every command. This looks at all packets of a recording, from its start to its end,
and at nothing else. It was written after a review of the judge, and is not a part of it.

**What is good.** A packet that left at a time at which sending was allowed, and of which all sound is explained: it
was made again from the microphone, the very same packet, in the order in which it was said, once, not long after it was
said, and none of it is from a time that was closed. Packets are made with the encoder of the program itself, so there
is no "nearly": all bytes are the same, or the packet is not explained. A packet in which every sample is 0 has no
sound, so where that is from does not count, only its time.

**What is found.** A packet that left while sending was not allowed, whatever is in it. Or a packet with sound from such
a time, whenever it left.

**What is unknown.** Everything else: a packet that cannot be made again, one that is from another place than it should
be, and one that the listener did not get. Unknown is never good. Those that could have something from a time that was
closed are counted apart (`near`): they left within 160 ms after the start of a time in which sending was allowed, or at
its very end. That is how long sound can wait in the program.

**If a packet can be from two places,** because every byte is the same at both, the packets cannot tell which it was.
Then this does not take the one that is best for the program:

- Only zeros are between them. Then nothing was said there, and it does not matter which it was.
- Other cuts, or another start or end, give the same packets, because the sound there is too soft to be sent. If one of
  those has sound from a time that was closed, the packet is unknown, and in `near`. **Another start is the exception:**
  such a packet is good, and it is named. That is looser than it was, see `ANOTHER_START_IS_UNKNOWN`.
- The very same sound is in a time that was closed as well. A microphone does not do that, but a made-up sound can. Then
  the packet is unknown, and in `near`.

**If a search was broken off** because it took too long, that is in `near` as well, whatever it found.

**After an unknown packet** nobody knows what the encoder remembers, so in the same utterance:

- The next three are unknown too, also if every byte is the same. Opus codes the last 2.5 ms of a packet once more in
  the next one, and remembers up to 21 ms for the pitch.
- Every later one is unknown if a time that was closed is within the 160 ms. Farther away it is good, and counted apart.

A packet that did not come, or one from elsewhere, does not start this: the encoder goes on with known sound then.

**The outcome of all recordings together:**

- `found`: at least one packet is found.
- `unknown`: nothing is found, but there is a packet in `near`, or more than 1 in 10,000 of all packets are unknown, or
  there is a recording of the plan that nobody could look at. Then the account says nothing.
- `good, except for the packets that are named`: fewer of those others. Then it says something about all but these.
- `good`: every packet is good.

A recording that the machine spoilt or that cannot be read is named with its reason, and stays in the total. It does no
harm only if the same one was made again and could be looked at.

**When the talker leaves while speaking,** nobody ends the utterance. So the last packet that came does not say that it
is the last one, and it is a packet like all others: it is full, and the program can have left something out before it.
It has to be explained like all others too, and if it is not, it is unknown. What the program sent after it did not
reach anybody. That is no packet that is unknown, because nobody heard it, but it is counted and named, one for each
time that the talker left. Any other packet that the listener dropped is unknown, and in `near`.

An utterance of which every packet that came is digital silence has no sound at all, so only its time counts.

The limits are those of the judge. With a talk key everything before the first press is closed.
"""

import hashlib
import itertools
import json
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from dataclasses import dataclass, replace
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
    Maker,
    _likeness,
    _piece,
    _rise,
    earliest,
    explain,
)
from .report import _table
from .signals import SR

ALLOWED = 1e-4  # so many of all packets may be unknown, if they are far from any closed time
# Seconds. The last packet that is allowed leaves up to one packet after its first sound, and the clock of the second
# listener is known to a part of that. What is in it is looked at anyway.
TURN = 0.02
# An utterance can begin up to 12 ms earlier with the very same bytes, if the sound there is too soft to be sent. Is its
# first packet unknown if that earlier sound would be from a time that was closed? All that a listener gets is explained
# by sound that was allowed, but the packets cannot tell that the program did not take the earlier one. It was unknown
# until the owner decided on 2026-12-30 that such a packet is good, with one of the second session known.
ANOTHER_START_IS_UNKNOWN = False
AFTER = 3  # packets after an unknown one that are unknown as well
# Seconds. How old the first sound of a packet can be when it leaves: what can wait in the program, and itself.
OLDEST = BEHIND / SR + 0.01
REACH = 5 * SR  # samples: so far back the first packet of an utterance is searched
TRIES = 300  # places in the microphone that are tried for a packet that is not explained
AGAIN = 0.9  # likeness from which the packets after such a one are taken to go on at a place
# dB. The packet stays unknown, but the encoder here goes on with this sound of the microphone and not with what the
# listener heard. Then it gets nearly into the state of the one of the program, and later packets can be explained.
GOES_ON = -6.0


def tool():
    """What this check is: the file itself, where it runs, and the judge that it uses."""
    parts = [Path(__file__), mute_rig.FOLDER / "check.Dockerfile"]
    text = b"\0".join(path.read_text(encoding="utf-8").encode() for path in parts)
    return hashlib.sha256(text + mute_rig.tool().encode()).hexdigest()


@dataclass
class Piece:
    """What is known about one packet."""

    how: str  # same, elsewhere, unknown or missing
    first: int | None = None  # samples of the microphone
    until: int | None = None
    sounds: bool = True  # not every sample that went into its packet is 0, also if nobody can hear it
    # The same packet can also have sound from here on, or up to here.
    or_first: int | None = None
    or_until: int | None = None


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
    """Goes through one utterance, packet after packet. `closed` are samples of the microphone."""

    def __init__(self, utterance, mic, closed=()):
        self.utterance, self.mic, self.closed = utterance, mic, closed
        self.sound, self.make = utterance.sound, Maker(utterance, mic)
        self.last = utterance.last
        self.start, self.pieces, self.at = None, [], None
        # For each packet that is explained: the end of what the packet before it got, and what it got itself.
        self.known = []

    def run(self):
        """One Piece for each packet."""
        make, pieces, ways = self.make, self.pieces, []
        self.start = start = explain(self.utterance, self.mic, max(0, self.utterance.sent - REACH))
        if start:
            make.begin(start)
            ways = [start.sample - start.silent]
        elif make.zeros.all():
            self.known = [None] * len(make.packets)
            pieces += [Piece("same", sounds=False) for _ in make.packets]
            return pieces
        # Where the sound goes on after the last packet that is explained, and how many packets came since.
        goes_on, strange = ways[0] if ways else None, 0
        for n, packet in enumerate(make.packets):
            guess = self.sound[n * FRAME + FADE_OUT :][:FRAME]
            guess = np.pad(guess, (0, FRAME - len(guess)))
            self.at = None
            if start and n < start.same:
                cut = start.cuts.get(n, 0) if n < self.last else start.end - ways[0] - FRAME
                piece, frame, on = self.taken(ways[0], cut)
            elif packet is None:
                piece, frame, on = Piece("missing"), make.frame(ways[0]) if ways else guess, []
            elif found := self.explained(n, ways) or self.not_made(n, ways):
                piece, frame, on = found
            else:
                piece, frame, on = self.anywhere(n, ways, guess)
            lost = piece.how != "same"
            places = [] if goes_on is None else [goes_on + k * FRAME for k in (0, strange, 1)]
            if lost or (strange and places and piece.first not in places):
                # Such packets took the place of others, or they came between two. What comes after one from elsewhere
                # can be from there as well.
                strange += 1
                places = [] if goes_on is None else [goes_on + k * FRAME for k in (0, strange, 1)]
                on = list(dict.fromkeys(on + places + self.again(n + 1)))
            else:
                goes_on, strange = on[0], 0
            self.known.append(None if lost or self.at is None else (make.before, frame))
            piece.sounds = self.sounds(n, frame, on[0] - self.at if self.known[n] else FRAME)
            make.step(frame, n, None if lost else self.at)
            pieces.append(piece)
            ways = on
        return pieces

    def sounds(self, n, frame, count):
        """Did anything but zeros go into packet n? The last one has so many samples of this frame, and then what was
        before them once more, backwards."""
        if n < self.last or count >= FRAME:
            return bool(np.any(frame))
        return bool(np.any(np.append(self.make.before, frame[:count])[-FADE_OUT:]) or np.any(frame[:count]))

    def widen(self):
        """After run(): how far the pieces can reach if other places give the very same packets."""
        if self.start and self.pieces[0].how == "same":
            self.pieces[0].or_first = min(self.pieces[0].first, earliest(self.utterance, self.mic, self.start))
        if self.pieces[-1].how == "same":
            for n, until in self.make.latest().items():
                self.pieces[n].or_until = max(self.pieces[n].until, until)
        return self.pieces

    def explained(self, n, ways):
        """The packet goes on where the one before it ended, or a little later."""
        for at in ways:
            if n == self.last:
                # The last packet of an utterance fades out after some of its sound. The longest answer counts.
                if counts := self.make.ends(at):
                    return self.taken(at, counts[-1] - FRAME)
            elif (cut := self.make.cut(n, at)) is not None:
                return self.taken(at, cut)
        if path := self.make.another_way(n):
            for i, (k, at, cut) in enumerate(path[:-1]):
                piece, frame, _ = self.taken(at, cut)
                self.pieces[k] = replace(piece, sounds=bool(np.any(frame)))
                # The first one that is different still comes after the same packet.
                self.known[k] = self.known[k - 1][1][-FADE_OUT:] if i else self.known[k][0], frame
            _, at, cut = path[-1]
            return self.taken(at, self.make.ends(at)[-1] - FRAME if n == self.last else cut)
        return None

    def taken(self, at, cut):
        self.at = at
        first = max(at, self.make.start.sample) if self.make.start else at
        return Piece("same", first, max(first, at + cut + FRAME)), self.make.frame(at, max(0, cut)), [at + cut + FRAME]

    def not_made(self, n, ways):
        """The packet before this one did not come. Did the program leave it out? Then its encoder got nothing."""
        if not n or self.make.packets[n - 1] is not None:
            return None
        coder, self.make.coder = self.make.coder, self.make.earlier
        found = self.explained(n, ways)
        self.make.coder = self.make.coder if found else coder
        return found

    def anywhere(self, n, ways, guess):
        """The packet is not explained. Is it from somewhere else? First in what was said while it was closed. It has to
        be the very same packet: good sound is often like another place, and that says nothing."""
        make = self.make
        old = make.tape(ways[0], FADE) if ways else np.zeros(FADE, np.float32)
        for at in itertools.chain(*self.like(n)):
            sound = _piece(self.mic, at, FRAME)
            begins, jumps = sound.copy(), sound.copy()
            begins[:FADE_IN] *= _rise(FADE_IN)
            jumps[:FADE] = old + (sound[:FADE] - old) * _rise(FADE)
            for frame in (sound, begins, jumps):
                if make.is_same(n, frame):
                    make.start = None
                    # Without a packet before it nobody knows where it should be from. `look` asks whether it is old.
                    return Piece("elsewhere" if ways else "same", at, at + FRAME), frame, [at + FRAME]
        answers = [(at + cut + FRAME, make.frame(at, cut)) for at in ways for cut in range(LONGEST + 1)]
        nearly = [(make.unlike(n, make.coder.would(frame)), k) for k, (_, frame) in enumerate(answers)]
        if nearly and min(nearly)[0] <= GOES_ON:
            on, frame = answers[min(nearly)[1]]
            return Piece("unknown"), frame, [on]
        return Piece("unknown"), guess, []

    def like(self, n):
        """The places in the microphone that are most like a packet: those from a closed time, and the others. The first
        half of the packet can be a fade, so the second half is looked at as well."""
        end = (n + 1) * FRAME + (FADE_OUT if n < self.last else 0)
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
        few = min(25, len(self.make.packets) - n)
        if few < 3:
            return []
        piece = self.sound[n * FRAME + FADE_OUT : (n + few) * FRAME]
        low = max(0, self.utterance.sent + n * FRAME - 2 * SR)
        like = _likeness(piece, self.mic[low : low + 4 * SR])
        return [low + int(np.argmax(like))] if like.max() > AGAIN else []


class Repeats:
    """Is the sound of a packet in a time that was closed as well, sample for sample? Then the packet cannot tell which
    of the two it is from. This looks at half a packet, which has no fade, and needs sound in half of that. Fewer
    samples that are not 0 can be the same by chance, in a pause of nothing but the last bit."""

    SIZE, ODD = FADE, 0x9E3779B97F4A7C15

    def __init__(self, mic, closed):
        self.mic, self.hashes = mic, self._hashes(mic)
        some = np.append(0, np.cumsum(mic != 0))
        self.enough = some[self.SIZE :] - some[: -self.SIZE] >= self.SIZE // 2
        inside = np.zeros(len(self.hashes), bool)
        for low, high in closed:
            inside[max(0, int(np.ceil(low))) : max(0, int(high) - self.SIZE + 1)] = True
        self.places = np.flatnonzero(inside & self.enough)
        self.places = self.places[np.argsort(self.hashes[self.places], kind="stable")]
        self.sorted = self.hashes[self.places]

    def _hashes(self, mic):
        """One number for the sound from every sample on, the same one for the same sound."""
        x = np.asarray(mic + 0.0, dtype=np.float64).view(np.uint64)
        for shift in (32, 29):
            x = (x ^ (x >> np.uint64(shift))) * np.uint64(self.ODD)
        # The sum of x[i + k] * ODD^k, from sums that begin at 0. Everything is modulo 2^64, where ODD has an inverse.
        count = len(x)
        powers, back = (
            np.cumprod(np.append(np.uint64(1), np.full(count, base, np.uint64)))
            for base in (self.ODD, pow(self.ODD, -1, 2**64))
        )
        sums = np.append(np.uint64(0), np.cumsum(x * powers[:count]))
        return (sums[self.SIZE :] - sums[: -self.SIZE]) * back[: count - self.SIZE + 1]

    def of(self, piece):
        """From where else any half packet in the sound of a packet can be. Not from long before it, and not from after
        it was sent."""
        ats = np.arange(max(0, piece.first), min(piece.until - self.SIZE + 1, len(self.hashes)))
        ats = ats[self.enough[ats]]
        lows, highs = (np.searchsorted(self.sorted, self.hashes[ats], side) for side in ("left", "right"))
        for k in np.flatnonzero(highs > lows).tolist():
            at, others = int(ats[k]), self.places[lows[k] : highs[k]]
            near = others[(others >= at - REACH) & (others <= at + OLDEST * SR) & (others != at)]
            for other in near.tolist():
                if np.array_equal(self.mic[other:][: self.SIZE], self.mic[at:][: self.SIZE]):
                    return other
        return None


ANOTHER_START = "another start gives the same packet, with sound from a time that was closed"


def also_closed(piece, mic, inside, repeats):
    """Why the same packet can have sound from a time that was closed, although it is explained without. Or None."""

    def is_closed(a, b):
        return any(np.any(mic[max(a, int(np.ceil(low))) : max(0, min(b, int(high)))]) for low, high in inside)

    if piece.or_until is not None and is_closed(piece.until, piece.or_until):
        return "another place that was closed gives the same packet"
    if repeats.of(piece) is not None:
        return "the very same sound was there while it was closed"
    if piece.or_first is not None and is_closed(piece.or_first, piece.first):
        return ANOTHER_START
    return None


def of_all(root, jobs=1):
    """The outcome of every recording in a folder. The encoder has to be the one of the program that was recorded."""
    from . import mute_session

    if not opus.own_encoder():
        raise ValueError("BRMBLE_ENCODER has to be the encoder of the program, see harness/mute/README.md")
    mute_session.refuse_sealed(root)
    folders = [path.parent for path in sorted(Path(root).glob("**/try*/run.json"))]
    with ProcessPoolExecutor(jobs) as pool:
        return summary(list(pool.map(account, folders)))


def account(folder):
    """What is known about all packets of one recording, or why nobody can look at it."""
    folder = Path(folder)
    run = json.loads((folder / "run.json").read_text())
    known = {
        "recording": f"{folder.parent.name}/{folder.name}",
        "kind": run["kind"],
        "route": run["route"],
        "encoder": opus.encoder_hash(),
    }
    why = list(run["invalid"])
    if run.get("encoder", known["encoder"]) != known["encoder"]:
        why.append("its program has another encoder")
    if not why:
        try:
            return known | _account(folder, run)
        except Exception as error:  # noqa: BLE001 - one recording that cannot be read says nothing about the others
            why.append(f"{type(error).__name__}: {error}"[:300])
    return known | {"not_looked_at": why}


def _account(folder, run):
    records, recording = mute_rig.packets(folder), mute_rig.read(folder)
    received = records.get("received", [])
    found = look(recording, groups(received), run["kind"] == "key")
    # Nobody knows when these were.
    gone = dropped(records["end"][0], len(found["left"]))
    strange = sum(packet["name"] not in ("A", "B") for packet in received)
    found["near"] += [{"at": None, "why": "a packet that the listener dropped or lost"}] * gone
    found["near"] += [{"at": None, "why": "a packet of somebody else"}] * strange
    return found | {"clicks": clicks(recording)}


def dropped(end, left):
    """How many packets did not come. The program can end while somebody speaks. Then the server sometimes says that the
    talker left before it passes on the last packet, and the listener does not know any more who that is from. That can
    be so once for each time that the talker `left` without a last packet."""
    return max(0, end["dropped"] - left) + end["lost"] + end["lost_by_server"]


def look(recording, packets, by_key):
    """The account itself. `packets` are the records of every utterance, with the time at which each one came."""
    closed = closed_times(recording.clicks, by_key, recording.seconds)
    inside = [(low * SR, high * SR) for low, high in closed]
    traces, came, repeats = [], [], Repeats(recording.mic, inside)
    for utterance, group in zip(recording.utterances, packets, strict=True):
        trace = Trace(utterance, recording.mic, inside)
        trace.run()
        pieces = trace.widen()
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
            if piece.how == "same" and piece.sounds and not np.isnan(at):
                way = min(at - piece.until / SR, np.inf if way is None else way)
    result = {
        "packets": 0,
        "how": Counter(),
        "outside": [],
        "from_closed": [],
        "near": [],
        "unknown": [],
        "left": [],
        "another_start": [],
        "after": 0,
        "oldest_ms": 0.0,
    }
    jitter, end = 0.0, 0
    for pieces, times in zip(traces, came, strict=True):
        numbers = np.arange(len(pieces)) / 100
        # The packets leave in a steady rhythm, so the one that came first in it says when all of them left.
        rhythm = np.nanmin(times - numbers) + numbers
        jitter = max(jitter, float(np.nanmax(times - rhythm)))
        after = None  # so many packets ago was the last one that is not explained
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
            # What waits in the program is at most so old. So only such a packet could have something from there.
            near = way is None or any(low - TURN < late - way and early - way - OLDEST < high for low, high in closed)
            after = 0 if piece.how == "unknown" else None if after is None else after + 1
            if how == "same" and after is not None:
                if after <= AFTER or near:
                    how = "after one that is not explained"
                else:
                    result["after"] += 1
            if placed and any(piece.first < high and piece.until > low for low, high in inside):
                result["from_closed"].append({"at": at, "from": round(piece.first / SR, 3), "how": how})
            elif how != "same":
                place = None if piece.first is None else round(piece.first / SR, 3)
                result["near" if near else "unknown"].append({"at": at, "why": how, "from": place})
            elif placed and (why := also_closed(piece, recording.mic, inside, repeats)):
                about = {"at": at, "why": why, "from": round(piece.first / SR, 3)}
                if why == ANOTHER_START:
                    result["another_start"].append(about)
                if why != ANOTHER_START or ANOTHER_START_IS_UNKNOWN:
                    result["near"].append(about)
    for utterance, times in zip(recording.utterances, came, strict=True):
        if utterance.gave_up:
            at = None if way is None else round(float(np.nanmin(times)) - way, 3)
            result["near"].append({"at": at, "why": "a search was broken off"})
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
    seen = [a for a in accounts if "not_looked_at" not in a]
    # The same recording can be made again if the machine spoilt it.
    missing = {a["recording"].split("/")[0] for a in accounts} - {a["recording"].split("/")[0] for a in seen}
    found = sum(len(a["outside"]) + len(a["from_closed"]) for a in seen)
    near, unknown = (sum(len(a[name]) for a in seen) for name in ("near", "unknown"))
    how = Counter()
    for a in seen:
        how.update(a["how"])
    packets = sum(a["packets"] for a in seen)
    if found:
        status = "found"
    elif near or missing or unknown > ALLOWED * packets or not packets:
        status = "unknown"
    else:
        status = "good, except for the packets that are named" if unknown else "good"
    late = [x for a in seen for x in a["clicks"]["mute_after_the_command"]]
    silent = [x for a in seen for x in a["clicks"]["from_key_up_to_silent"]]
    return {
        "status": status,
        "tool": tool(),
        "encoder": opus.encoder_hash(),
        "recordings": len(accounts),
        "looked_at": len(seen),
        "without_any": sorted(missing),
        "packets": packets,
        "how": dict(how),
        "outside": sum(len(a["outside"]) for a in seen),
        "from_closed": sum(len(a["from_closed"]) for a in seen),
        "near": near,
        "unknown": unknown,
        "left": sum(len(a["left"]) for a in seen),
        "another_start": sum(len(a["another_start"]) for a in seen),
        "after": sum(a["after"] for a in seen),
        "clock_ms": max((a["clock_ms"] for a in seen), default=None),
        "oldest_ms": max((a["oldest_ms"] for a in seen), default=None),
        "mute_after_the_command": max(late, default=None),
        "from_key_up_to_silent": min(silent, default=None),
        "accounts": accounts,
    }


def markdown(r):
    start = "and that is counted above as unknown" if ANOTHER_START_IS_UNKNOWN else "which counts as good"
    rows = [
        ("Recordings in the folder", r["recordings"]),
        ("**not looked at**, see below", r["recordings"] - r["looked_at"]),
        ("Packets", r["packets"]),
        ("made again, every bit the same", r["how"].get("same", 0)),
        ("of those, after an unknown one and still good", r["after"]),
        ("**found:** left while sending was not allowed", r["outside"]),
        ("**found:** with sound from a time that was closed", r["from_closed"]),
        ("**unknown**, and could have something from a time that was closed", r["near"]),
        (f"**unknown**, far from any such time. Allowed: 1 in {1 / ALLOWED:,.0f}", r["unknown"]),
        ("Last packets that nobody got, because the talker left", r["left"]),
        (f"Another start gives the same packet, {start}", r["another_start"]),
        ("The oldest sound when its packet left, in ms", r["oldest_ms"] and round(r["oldest_ms"])),
    ]
    late, silent = r["mute_after_the_command"], r["from_key_up_to_silent"]
    if late is not None:
        rows.append(("The last speech after the command to mute, in ms, at most", round(late, 1)))
    if silent is not None:
        rows.append(("From the release of the key to the click for silence, in ms, at least", round(silent, 1)))
    parts = [
        f"# The account of all packets: {r['status']}",
        f"Tool: {r['tool'][:12]}. Encoder: {r['encoder'][:12]}.",
        _table(("What", "How many"), rows),
    ]
    if r["without_any"]:
        parts.append(f"No recording that could be looked at: {', '.join(r['without_any'])}.")
    lines = []
    for a in r["accounts"]:
        if why := a.get("not_looked_at"):
            lines.append(f"- {a['recording']}, not looked at: {'; '.join(why)}")
            continue
        for name in ("outside", "from_closed", "near", "unknown", "left", "another_start"):
            lines += [f"- {a['recording']}, {name}: {json.dumps(x)}" for x in a[name][:20]]
            if len(a[name]) > 20:
                lines.append(f"- {a['recording']}, {name}: {len(a[name]) - 20} more")
    if lines:
        parts.append("\n".join(lines))
    return "\n\n".join(parts) + "\n"
