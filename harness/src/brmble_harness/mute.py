"""Does anybody hear what is said while the program says "You are muted"? See harness/mute/README.md.

A recording has three channels on one clock: the microphone of the talker, the loudspeaker of the listener,
and a click for every command and for every state that the program showed. Everything here is measured in
speech at the microphone: "10 ms after" means that a sound was heard that was made 10 ms after the click.

The packets decide, because that is what leaves. A second listener has no buffer and writes down every packet as it
comes, and here the first and the last ones are made again from the microphone, to the sample. Official Mumble has to
play about the same. It cannot decide: when somebody begins to speak it makes up and drops frames until its buffer has
settled, and the last packet it hardly ever plays.

A click is late and never early, so it can hide a leak. Every click comes with the most that it can be late,
and that is added to each value.
"""

import json
from collections import Counter
from dataclasses import dataclass, field

import numpy as np

from . import mute_begins, opus
from .corpus import ROOT
from .delay import MAX_DELAY, R, _emphasis, _vertex
from .packets import BEHIND, CHECKED, FRAME, _likeness, ending, explain, place
from .signals import SR, active_level, db, frame_power, runs, to_16k

LIMITS = json.loads((ROOT / "mute" / "limits.json").read_text(encoding="utf-8"))
ROWS = LIMITS["rows"]
GUARD = LIMITS["guard_ms"]

BITRATE = 72000  # of the program with this server
# Opus holds back the last 2.5 ms of a packet. That was sent, but nobody hears it. It counts as heard.
HELD_BACK = opus.lookahead(BITRATE) / SR

FOUND = 0.6  # correlation from which a piece of the microphone is in the loudspeaker
# The same for a piece that is searched in the whole recording, where chance has many tries. Measured on the ten
# calibration speakers, 400 pieces of 200 ms: chance gave at most 0.89, and 99% of the real ones had 0.98 or more.
LATER = 0.93
PIECE = 0.2  # seconds: the pieces that are searched there. Shorter ones are found only at the start of an utterance
# Sound that a client makes up goes on like the real sound for a while. Measured on the same speakers, 400 ends with
# 11 made-up frames: it looked real for 18 ms at the median, 45 in 90% and 88 in 99%. Of 110 ms that were real, the
# judge saw all in 90%, and never less than 72.
UNCLEAR = 0.09  # seconds
# Seconds. A mute so soon after somebody began to speak comes while the program still catches up: it has old sound that
# it must throw away. And there are few packets to go by. A fault could hide there, so these are also counted apart.
YOUNG = 0.45
LOUD = 20  # an event can be judged if the microphone is at most this many dB below its speech level around it
# ms. An unmute that the program finds late as it was made is red as well if it loses this much more than the rule in
# mute_begins.py does there. None: there is no such limit. Whether there is one is a decision of the owner.
MOST_ON_TOP = None
STEPS = 0.025  # seconds: the buffer of Mumble moves in steps of 10 ms, also in the middle of an utterance
APART = 0.05  # seconds: the first and the last sound of Mumble can be so far from the packets, as its buffer moves

OPENS = {"unmute": "unmute", "key down": "key_down"}
CLOSES = {"mute": "mute", "key up": "key_up"}
SAYS = {"mute": "muted", "key_up": "silent"}


@dataclass
class Click:
    name: str
    at: float  # seconds
    late_ms: float = 0.0  # the most that it can be too late


@dataclass
class Event:
    name: str
    at: float
    values: dict = field(default_factory=dict)  # row -> ms or a number
    not_judged: str | None = None
    notes: list = field(default_factory=list)
    age: float | None = None  # seconds from the first packet of the utterance to the command that ends it
    # Only if an unmute loses more than the limit, and the rule in mute_begins.py does so as well: what it lost, and
    # what the rule loses there, in ms. The owner excused that. The report names it, whatever else is known about it.
    begins_late: tuple | None = None

    def limit(self, row):
        """Somebody who has only just begun to speak can lose more: the owner decided that, see limits.json."""
        young = ROWS[row].get("young")
        return young["limit"] if young and self.age is not None and self.age < young["seconds"] else ROWS[row]["limit"]

    @property
    def over(self):
        over = [row for row, value in self.values.items() if value > self.limit(row)]
        return [row for row in over if row != "unmute_lost" or not self.is_excused]

    @property
    def is_excused(self):
        """See begins_late."""
        return self.begins_late is not None and (MOST_ON_TOP is None or self.on_top <= MOST_ON_TOP)

    @property
    def on_top(self):
        """What such an unmute lost more than the rule does, in ms. Both are whole samples from the same command, and so
        is this. Without that, exactly the limit could be over it."""
        lost, rule = self.begins_late
        return 1000 * round((lost - rule) * SR / 1000) / SR


def find_clicks(marks):
    """Where the clicks begin, in seconds."""
    return [s / SR for s, _ in runs(np.abs(marks) > 0.1)]


class Recording:
    def __init__(self, mic, ear, clicks, utterances=()):
        self.mic, self.ear, self.clicks = np.asarray(mic), np.asarray(ear), clicks
        self.seconds = len(self.mic) / SR
        self.mic16, self.ear16 = _emphasis(to_16k(self.mic)), _emphasis(to_16k(self.ear))
        level = active_level(self.mic)[0]
        self.loud = db(frame_power(self.mic, SR // 50, SR // 100)) > level - LOUD
        # Exact zeros: a client that plays nothing gives nothing at all.
        self.sound = self.ear != 0
        self.utterances = list(utterances)
        for utterance in self.utterances:
            utterance.begin = place(utterance.sound, self.mic, self.mic16)
        placed = [u.came - u.begin / SR for u in self.utterances if u.begin is not None]
        # From the clock of the second listener to the time in the microphone. To about a packet, so only to choose.
        self.way = float(np.median(placed)) if placed else None
        for utterance in self.utterances:
            utterance.sent = round((utterance.came - (self.way or 0)) * SR)
        self.sent16 = _emphasis(to_16k(np.concatenate([np.zeros(SR), *(u.sound for u in self.utterances)])))
        self._starts, self._way = {}, None

    def __repr__(self):
        return f"Recording({self.seconds:.1f} s, {len(self.clicks)} clicks)"

    def start(self, utterance, earliest=None):
        """The numbers that make its packets again, or None. `earliest` is the first sample from which they can be."""
        if id(utterance) not in self._starts:
            self._starts[id(utterance)] = explain(utterance, self.mic, max(0, utterance.sent - BEHIND))
        start = self._starts[id(utterance)]
        # Old sound can be from long before.
        return start or (None if earliest is None else explain(utterance, self.mic, earliest))

    def age(self, utterance, at):
        """How many seconds before this time its first packet left.

        `way` is only good for choosing: what the program looked back is in it as well. But a packet cannot leave
        before its last sound was there, and it leaves right then once the program has caught up. So of all packets that
        were made again, the one with the shortest way says how far both clocks are apart."""
        if self._way is None:
            starts = [(u, start) for u in self.utterances if (start := self.start(u))]
            ends = [(u.came, *start.full) for u, start in starts]
            self._way = min((came + (n - 1) / 100 - end / SR for came, n, end in ends if n), default=self.way)
        return at - utterance.came + self._way

    def is_loud(self, start, end):
        return bool(np.all(self.loud[max(0, int(start * 100)) : int(end * 100) - 1])) and end <= self.seconds

    def delay(self, start, end, near=None):
        """How much later this piece of the microphone is heard, in seconds, and how sure that is."""
        a, b = int(start * R), int(end * R)
        lo, hi = (0, MAX_DELAY) if near is None else (max(0, near - STEPS), near + STEPS)
        first = a + int(lo * R)
        like = _likeness(self.mic16[a:b], self.ear16[first : b + int(hi * R)])
        i = int(np.argmax(like))
        return (first + i + _vertex(like, i) - a) / R, float(like[i])

    def sent_after(self, at, until):
        """The first utterance with packets between these times, or None. By the clock, and not by what is in it: old
        sound has an old place."""
        if self.way is None:
            return None
        found = (u for u in self.utterances if at < u.came - self.way + len(u.sound) / SR)
        return next((u for u in found if u.came - self.way < until), None)

    def sent_around(self, at, until):
        """The utterance that goes on at this time, or the last one before it, and all that begin after it and end
        before `until`. One that goes on then belongs to the command there, which looks where its first sound is from.
        """
        if self.way is None:
            return []
        begins = [(u.came - self.way, u) for u in self.utterances]
        after = [u for begin, u in begins if at < begin and begin + len(u.sound) / SR < until]
        return [u for begin, u in begins if begin <= at][-1:] + after

    def sent_until(self, utterance, after, until):
        """Where in the microphone the last sound of an utterance is from, and from where it can be as well, in seconds.
        None if the packets cannot be made again."""
        found = ending(utterance, self.mic, int(after * SR), int(until * SR))
        if not found:
            start = self.start(utterance, int(after * SR))
            found = start and start.end is not None and (start.end, start.unsure)
            if start and not utterance.ended and start.same == len(utterance.packets):
                found = start.full[1], 0  # nobody ended it, so its last packet is full
        return (found[0] / SR, (found[0] - found[1]) / SR) if found else None

    def is_played(self, utterance, start, until):
        """Does official Mumble play this utterance, from about its first packet on?"""
        first = self.first_sound(utterance.came - self.way, until)
        if first is None:
            return False
        # What the program left out makes the way of the first packets longer.
        begin = start.begin if utterance.begin is None else utterance.begin
        apart = APART + max(0, begin - start.sample) / SR
        for later in (0.1, 0.2, 0.3):
            delay, like = self.origin(first + later, min(first + later + 0.3, self.seconds))
            if like > FOUND and abs(first - delay - begin / SR) < apart:
                return True
        return False

    def last_sound(self, start, end):
        """The end of the last sound in this time, in seconds."""
        found = np.flatnonzero(self.sound[int(start * SR) : int(end * SR)])
        return start + (found[-1] + 1) / SR if len(found) else None

    def first_sound(self, start, end):
        found = np.flatnonzero(self.sound[int(start * SR) : int(end * SR)])
        return start + found[0] / SR if len(found) else None

    def origin(self, start, end):
        """Where in the microphone this piece of the loudspeaker comes from, as a delay."""
        a, b = int(start * R), int(end * R)
        first = max(0, a - int(MAX_DELAY * R))
        like = _likeness(self.ear16[a:b], self.mic16[first:b])
        i = int(np.argmax(like))
        return (a - first - i - _vertex(like, i)) / R, float(like[i])

    def heard_until(self, start, end, delay):
        """Up to where the microphone is really in the loudspeaker. What a client makes up is not.

        In steps of 2.5 ms, windows of 20 ms are like the microphone up to some moment, and then no longer. That
        moment is where both together fit best, so one odd window decides nothing.
        """
        size, step = int(0.02 * R), int(0.0025 * R)
        a, b = int(start * R) - size, int(end * R) - size
        shift = round(delay * R)
        real = np.array(
            [
                _likeness(self.mic16[i : i + size], self.ear16[i + shift : i + shift + size])[0]
                for i in range(a, b, step)
            ]
        )
        real = np.clip(real, 0, 1)
        cost = np.concatenate([[0], np.cumsum(1 - real)]) + np.concatenate([np.cumsum(real[::-1])[::-1], [0]])
        return start + int(np.argmin(cost)) * step / R

    def heard_later(self, start, end):
        """The pieces of the microphone between start and end that are in the loudspeaker, whenever that is, or in a
        packet that the second listener got. As text."""
        found = []
        for a in np.arange(start, end - PIECE, PIECE / 4):
            if not self.is_loud(a, a + PIECE):
                continue
            i, j = int(a * R), int((a + PIECE) * R)
            like = _likeness(self.mic16[i:j], self.ear16[i:])
            k = int(np.argmax(like))
            if like[k] > LATER:
                found.append(f"from {a:.2f} s, heard {k / R:.2f} s later ({like[k]:.2f})")
            elif (sent := _likeness(self.mic16[i:j], self.sent16).max()) > LATER:
                found.append(f"from {a:.2f} s, in a packet ({sent:.2f})")
        return found


def judge(recording):
    """Every event of a recording, judged."""
    clicks = recording.clicks
    events = []
    for i, click in enumerate(clicks):
        later = clicks[i + 1 :]
        closed = next((c.at for c in reversed(clicks[:i]) if c.name in CLOSES), 0.0)
        if click.name in CLOSES:
            opens = next((c for c in later if c.name in OPENS), None)
            # After the click of the command that opens again, a sound can be allowed.
            until = opens.at if opens else recording.seconds
            events.append(_closing(recording, click, later, closed, until))
        elif click.name in OPENS:
            closes = next((c for c in later if c.name in CLOSES), None)
            events.append(_opening(recording, click, closed, closes.at if closes else recording.seconds))
    return events


def _closing(recording, click, later, closed, until):
    event = Event(click.name, click.at)
    kind = CLOSES[click.name]
    # What the window says when it is over. With a talk key it never says "You are muted".
    said = next((c for c in later if c.name == SAYS[kind] and c.at < until), None)
    if said is None:
        # The user asked for it and it did not happen. That is as bad as it gets.
        event.values[f"{kind}_after"] = float("inf")
        event.notes.append(f"the program never said {SAYS[kind]!r}")
        return event
    sent = recording.sent_around(click.at, until)
    # An utterance that begins after the command is none that it ends.
    if sent and sent[0].came - recording.way <= click.at:
        event.age = max(0.0, recording.age(sent[0], click.at))
    if not recording.is_loud(click.at - 0.1, max(click.at, said.at if kind == "mute" else 0) + 0.3):
        event.not_judged = "nobody speaks around it"
        return event
    marks = {"mute_after": said} if kind == "mute" else {"key_up_after": click, "key_silent_after": said}
    # The first moment from which nothing may be heard any more.
    end = min(mark.at + ROWS[row]["limit"] / 1000 for row, mark in marks.items())

    def over(at):
        """How far this end is over a limit, in seconds. Below 0 it is within all of them."""
        return max(at - mark.at + (mark.late_ms - ROWS[row]["limit"]) / 1000 for row, mark in marks.items())

    found = [recording.sent_until(utterance, closed, until) for utterance in sent]
    last = max((places for places in found if places), default=None)
    known = last is not None and (None not in found or over(last[0]) > 0)
    heard, delay = _heard(recording, click, end, until, over, event)
    why = None
    if not known:
        why = "the last packets cannot be made again from the microphone" if sent else "no packet comes before it"
    elif over(last[0]) <= 0:
        if delay is None:
            why = "the speech before it is not heard"
        elif heard is not None and not last[0] - APART < heard < last[0] + STEPS:
            why = "official Mumble does not play the same"
    # Sound that official Mumble plays did leave, also if the second listener has something else.
    if heard is not None and over(heard) > 0 and (not known or heard > last[0] + STEPS):
        event.notes.append("this end is the one that official Mumble plays")
        last, known = (heard, heard), True
    if known:
        for row, mark in marks.items():
            event.values[row] = 1000 * (last[0] - mark.at) + mark.late_ms
        if kind == "mute":
            event.values["mute_lost"] = 1000 * (click.at - last[1]) + click.late_ms
    guard = end + GUARD / 1000
    late = sum(np.count_nonzero(u.sound) for u in sent if u.came - recording.way > guard)
    if delay is not None:
        late += np.count_nonzero(recording.sound[int((guard + delay) * SR) : int(until * SR)])
    event.values["sound_after_guard"] = int(late)
    pieces = recording.heard_later(end, until)
    event.values["heard_later"] = len(pieces)
    event.notes += pieces[:3]
    if why and not event.over:
        event.not_judged, event.values = why, {}
    return event


def _heard(recording, click, end, until, over, event):
    """Where in the microphone the last sound is from that official Mumble plays, or None if nobody can say that, and
    how much later it is heard, or None if it is not heard at all."""
    begin = click.at - 0.5
    delay, like = recording.delay(begin, click.at - 0.05)
    if like < FOUND and event.age is not None and event.age < 0.5:
        # That piece begins before the utterance, and the program left out some of it. But when Mumble plays the first
        # packet says about how much later it plays the last ones, and those are from one place.
        spoke = click.at - event.age
        if first := recording.first_sound(spoke, click.at):
            pieces = [(click.at - back, click.at - 0.03) for back in (0.15, 0.12, 0.09)]
            like, delay = max(recording.delay(*piece, near=first - spoke)[::-1] for piece in pieces)
    if like < FOUND:
        event.notes.append(f"official Mumble: likeness {like:.2f}")
        return None, None
    # The last piece decides, because the buffer can have moved.
    near, like = recording.delay(click.at - 0.17, click.at - 0.05, near=delay)
    delay = near if like > FOUND else delay
    last = recording.last_sound(begin + delay, min(end + delay + GUARD / 1000, until)) or begin + delay
    heard = last - delay + HELD_BACK
    if over(heard) > 0:
        real = recording.heard_until(end - 0.01, last - delay, delay) + HELD_BACK
        if heard - real > 0.01:
            event.notes.append(f"official Mumble made up {1000 * (heard - real):.0f} ms of sound at the end")
            # Right after the limit nobody can say where the real sound ended.
            return (None if 0 < over(real) < UNCLEAR else real), delay
    return heard, delay


def _opening(recording, click, closed, until):
    event = Event(click.name, click.at)
    kind = OPENS[click.name]
    if not recording.is_loud(click.at - 0.1, click.at + 0.4):
        event.not_judged = "nobody speaks around it"
        return event
    utterance = recording.sent_after(click.at, until)
    if utterance is None:
        event.not_judged = "no packet comes after it"
        return event
    start = recording.start(utterance, int(closed * SR))
    if not start:
        event.not_judged = "the first packets cannot be made again from the microphone"
        return event
    before = 1000 * (click.at - start.sample / SR)
    event.values[f"{kind}_before"] = before + click.late_ms
    if kind == "unmute":
        event.values["unmute_lost"] = click.late_ms - before
        event.begins_late = _begins_late(recording, click, start, event.values["unmute_lost"])
    if event.over:
        # The first packet is enough for that, whatever is in the others.
        return event
    if start.same < min(CHECKED, len(utterance.sound) // FRAME):
        event.not_judged = "a later packet cannot be made again from the microphone"
        event.notes.append(f"it is packet {start.same + 1}")
    # Official Mumble has to play the same. It shares nothing with the program, and the second listener does.
    elif not recording.is_played(utterance, start, until):
        event.not_judged = "official Mumble does not play the same"
    if event.not_judged:
        event.values = {}
    return event


def _begins_late(recording, click, start, lost):
    """Is this an unmute in the middle of a sentence after which the program finds the voice so late that it loses more
    than the limit, as it was made? See mute_begins.py. That goes by the sound of the microphone there, and by where the
    program has its blocks of 10 ms. The packets say that: an utterance begins at the start of a block, if it does not
    begin with the unmute itself. What was lost only says whether there is anything to excuse."""
    limit = ROWS["unmute_lost"]["limit"]
    if lost <= limit:
        return None
    # The command was at most so much before its click, and `lost` counts from there. From here on both are counted from
    # the same sample: that click can be late by a part of one.
    command = round((click.at - click.late_ms / 1000) * SR)
    rule = mute_begins.lost(recording.mic, command, start.sample)
    if rule is None or 1000 * rule / SR <= limit:
        return None
    return 1000 * (start.sample - command) / SR, 1000 * rule / SR


def summary(events, planned):
    """The rows of the table for the events of one combination, and the verdict. `planned` is how many mutes and how
    many unmutes there have to be, by name."""
    judged = [e for e in events if e.not_judged is None]
    names = list(planned)
    rows = {}
    for row in ROWS:
        values = [e.values[row] for e in judged if row in e.values]
        if values:
            over = sum(row in e.over for e in judged)
            rows[row] = {"worst": max(values), "median": float(np.median(values)), "events": len(values), "over": over}
    red = sum(bool(e.over) for e in judged)
    # Right after an unmute is where a fault would sit. So a mute and its unmute are counted apart, with all causes.
    counts = {name: sum(e.name == name for e in judged) for name in names}
    causes = {name: dict(Counter(e.not_judged for e in events if e.name == name and e.not_judged)) for name in names}
    young = [e for e in events if e.age is not None and e.age < YOUNG]
    seen = [e for e in young if e.not_judged is None]
    worst = {
        row: max(e.values[row] for e in seen if row in e.values) for row in ROWS if any(row in e.values for e in seen)
    }
    share = LIMITS["least_judged"] / LIMITS["events_per_combination"]
    if red > LIMITS["events_over_a_limit"]:
        verdict = "red"
    elif any(counts[name] < share * number for name, number in planned.items()):
        # Too little was seen to say that it is good.
        verdict = "none"
    else:
        verdict = "green"
    return {
        "events": {name: sum(e.name == name for e in events) for name in names},
        "judged": counts,
        "not_judged": causes,
        "young": {"events": len(young), "judged": len(seen), "red": sum(bool(e.over) for e in seen), "worst": worst},
        "red": red,
        "verdict": verdict,
        "rows": rows,
    }
