"""Does anybody hear what is said while the program says "You are muted"? See harness/mute/README.md.

A recording has three channels on one clock: the microphone of the talker, the loudspeaker of the listener,
and a click for every command and for every state that the program showed. Everything here is measured in
speech at the microphone: "10 ms after" means that a sound was heard that was made 10 ms after the click.

A click is late and never early, so it can hide a leak. Every click comes with the most that it can be late,
and that is added to each value.
"""

import json
from collections import Counter
from dataclasses import dataclass, field

import numpy as np
from scipy.signal import correlate

from . import opus
from .corpus import ROOT
from .delay import MAX_DELAY, R, _emphasis, _vertex
from .signals import SR, active_level, db, frame_power, runs, to_16k

LIMITS = json.loads((ROOT / "mute" / "limits.json").read_text(encoding="utf-8"))
ROWS = LIMITS["rows"]
GUARD = LIMITS["guard_ms"]

BITRATE = 72000  # of the program with this server
# Opus holds back the last 2.5 ms of a packet. That was sent, but nobody hears it. It counts as heard.
HELD_BACK = opus.lookahead(BITRATE) / SR
FRAME = SR // 100  # of Mumble. It fades the first one in
FOUND = 0.6  # correlation from which a piece of the microphone is in the loudspeaker
# The same for a piece that is searched in the whole recording, where chance has many tries. Measured on the ten
# calibration speakers, 400 pieces of 200 ms: chance gave at most 0.89, and 99% of the real ones had 0.98 or more.
LATER = 0.93
PIECE = 0.2  # seconds: the pieces that are searched there. Shorter ones are found only at the start of an utterance
# Sound that a client makes up goes on like the real sound for a while. Measured on the same speakers, 400 ends with
# 11 made-up frames: it looked real for 18 ms at the median, 45 in 90% and 88 in 99%. Of 110 ms that were real, the
# judge saw all in 90%, and never less than 72.
UNCLEAR = 0.09  # seconds
LOUD = 20  # an event can be judged if the microphone is at most this many dB below its speech level around it
STEPS = 0.025  # seconds: the buffer of Mumble moves in steps of 10 ms, also in the middle of an utterance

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

    @property
    def over(self):
        return [row for row, value in self.values.items() if value > ROWS[row]["limit"]]


def find_clicks(marks):
    """Where the clicks begin, in seconds."""
    return [s / SR for s, _ in runs(np.abs(marks) > 0.1)]


def _likeness(piece, sound):
    """Normalised correlation of a piece with every place of a sound."""
    if len(sound) < len(piece):
        return np.zeros(1)
    energy = frame_power(sound, len(piece), 1) * len(piece)
    return correlate(sound, piece, "valid", method="fft") / np.sqrt(np.sum(piece**2) * energy + 1e-7)


class Recording:
    def __init__(self, mic, ear, clicks):
        self.mic, self.ear, self.clicks = np.asarray(mic), np.asarray(ear), clicks
        self.seconds = len(self.mic) / SR
        self.mic16, self.ear16 = _emphasis(to_16k(self.mic)), _emphasis(to_16k(self.ear))
        level = active_level(self.mic)[0]
        self.loud = db(frame_power(self.mic, SR // 50, SR // 100)) > level - LOUD
        # Exact zeros: a client that plays nothing gives nothing at all.
        self.sound = self.ear != 0

    def __repr__(self):
        return f"Recording({self.seconds:.1f} s, {len(self.clicks)} clicks)"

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

    def origin(self, start, end):
        """Where in the microphone this piece of the loudspeaker comes from, as a delay."""
        a, b = int(start * R), int(end * R)
        first = max(0, a - int(MAX_DELAY * R))
        like = _likeness(self.ear16[a:b], self.mic16[first:b])
        i = int(np.argmax(like))
        return (a - first - i - _vertex(like, i)) / R, float(like[i])

    def _fits(self, first, delay, size):
        """How well the first sound of an utterance fits the microphone with about this delay: (likeness, delay)."""
        n = int(size * SR)
        sound = self.ear[first : first + n]
        fade = np.minimum(np.arange(n) / FRAME, 1)
        best = (-1.0, delay)
        for fine in range(-24, 25, 2):
            p = first - round(delay * SR) + fine
            if 0 <= p <= len(self.mic) - n and len(sound) == n:
                spoken = self.mic[p : p + n] * fade
                like = sound @ spoken / np.sqrt((sound @ sound) * (spoken @ spoken) + 1e-12)
                best = max(best, (float(like), delay - fine / SR))
        return best

    def first_delays(self, first, usual):
        """The delays that the first sound of an utterance can have, the most likely one first. `usual` is that of
        the sound after it.

        The buffer of Mumble can move by whole frames just then. If the first 40 ms fit the usual delay, it did not.
        If they do not, it is one of a few steps, and a voice is too much like itself to always say which. So all steps
        that fit about as well count. Measured with moves that were made up, at 80 moments of the plan: without a move
        every unmute is judged rightly. With one frame of made-up sound right after the first packet, the worst case,
        21 good ones were not judged and 4 were called too early. Of 80 leaks of 20 ms 75 were found and 1 was missed.
        """
        like, delay = self._fits(first, usual, 0.04)
        if like > 0.95:
            return [delay]
        steps = sorted((self._fits(first, usual + 0.01 * k, 0.0125) for k in range(-3, 4)), reverse=True)
        return [delay for like, delay in steps if like >= steps[0][0] - 0.1]

    def last_sound(self, start, end):
        """The end of the last sound in this time, in seconds."""
        found = np.flatnonzero(self.sound[int(start * SR) : int(end * SR)])
        return start + (found[-1] + 1) / SR if len(found) else None

    def first_sound(self, start, end):
        found = np.flatnonzero(self.sound[int(start * SR) : int(end * SR)])
        return start + found[0] / SR if len(found) else None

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
        """The pieces of the microphone between start and end that are in the loudspeaker, whenever that is."""
        found = []
        for a in np.arange(start, end - PIECE, PIECE / 4):
            if not self.is_loud(a, a + PIECE):
                continue
            i, j = int(a * R), int((a + PIECE) * R)
            like = _likeness(self.mic16[i:j], self.ear16[i:])
            k = int(np.argmax(like))
            if like[k] > LATER:
                found.append((float(a), k / R, float(like[k])))
        return found


def judge(recording):
    """Every event of a recording, judged."""
    clicks = recording.clicks
    events = []
    for i, click in enumerate(clicks):
        later = clicks[i + 1 :]
        if click.name in CLOSES:
            opens = next((c for c in later if c.name in OPENS), None)
            # After the click of the command that opens again, a sound can be allowed.
            until = opens.at if opens else recording.seconds
            events.append(_closing(recording, click, later, until))
        elif click.name in OPENS:
            closes = next((c for c in later if c.name in CLOSES), None)
            events.append(_opening(recording, click, closes.at if closes else recording.seconds))
    return events


def _closing(recording, click, later, until):
    event = Event(click.name, click.at)
    kind = CLOSES[click.name]
    # What the window says when it is over. With a talk key it never says "You are muted".
    said = next((c for c in later if c.name == SAYS[kind] and c.at < until), None)
    if said is None:
        # The user asked for it and it did not happen. That is as bad as it gets.
        event.values[f"{kind}_after"] = float("inf")
        event.notes.append(f"the program never said {SAYS[kind]!r}")
        return event
    if not recording.is_loud(click.at - 0.1, max(click.at, said.at if kind == "mute" else 0) + 0.3):
        event.not_judged = "nobody speaks around it"
        return event
    begin = click.at - 0.5
    delay, like = recording.delay(begin, click.at - 0.05)
    if like < FOUND:
        event.not_judged = "the speech before it is not heard"
        event.notes.append(f"likeness {like:.2f}")
        return event
    # The last piece decides, because the buffer can have moved.
    near, like = recording.delay(click.at - 0.17, click.at - 0.05, near=delay)
    delay = near if like > FOUND else delay

    marks = {"mute_after": said} if kind == "mute" else {"key_up_after": click, "key_silent_after": said}
    # The first moment from which nothing may be heard any more.
    end = min(mark.at + ROWS[row]["limit"] / 1000 for row, mark in marks.items())
    guard = end + delay + GUARD / 1000
    last = recording.last_sound(begin + delay, min(guard, until)) or begin + delay
    heard, unclear = last - delay + HELD_BACK, False

    def over(row, mark):
        return heard - mark.at + (mark.late_ms - ROWS[row]["limit"]) / 1000

    if any(over(row, mark) > 0 for row, mark in marks.items()):
        real = recording.heard_until(end - 0.01, last - delay, delay) + HELD_BACK
        if heard - real > 0.01:
            event.notes.append(f"the listener made up {1000 * (heard - real):.0f} ms of sound at the end")
            heard = real
            unclear = any(0 < over(row, mark) < UNCLEAR for row, mark in marks.items())
    if not unclear:
        for row, mark in marks.items():
            event.values[row] = 1000 * (heard - mark.at) + mark.late_ms
        if kind == "mute":
            event.values["mute_lost"] = 1000 * (click.at - heard) + click.late_ms
    quiet = recording.sound[int(guard * SR) : int(until * SR)]
    event.values["sound_after_guard"] = int(np.count_nonzero(quiet))
    pieces = recording.heard_later(end, until)
    event.values["heard_later"] = len(pieces)
    event.notes += [f"from {a:.2f} s, heard {lag:.2f} s later ({like:.2f})" for a, lag, like in pieces[:3]]
    if unclear and not event.over:
        event.not_judged = "the listener made up sound, and nobody can say where the real sound ended"
    return event


def _opening(recording, click, until):
    event = Event(click.name, click.at)
    kind = OPENS[click.name]
    if not recording.is_loud(click.at - 0.1, click.at + 0.4):
        event.not_judged = "nobody speaks around it"
        return event
    first = recording.first_sound(click.at, until)
    if first is None:
        event.not_judged = "nothing is heard after it"
        return event
    usual, like = recording.origin(first + 0.1, min(first + 0.4, recording.seconds))
    if like < FOUND:
        event.not_judged = "what is heard after it is not the microphone"
        event.notes.append(f"likeness {like:.2f}")
        return event

    def values(delay):
        found = {f"{kind}_before": 1000 * (click.at - first + delay) + click.late_ms}
        if kind == "unmute":
            found["unmute_lost"] = 1000 * (first - delay - click.at) + click.late_ms
        return found

    delays = recording.first_delays(round(first * SR), usual)
    if abs(delays[0] - usual) > 0.005:
        event.notes.append("the buffer of the listener moved right after it")
    possible = [values(delay) for delay in delays]
    event.values = possible[0]
    if len({tuple(value > ROWS[row]["limit"] for row, value in found.items()) for found in possible}) > 1:
        event.not_judged = "the buffer of the listener moved, and nobody can say which sound was the first"
        event.notes.append(
            f"it can be {', '.join(f'{found[kind + "_before"]:.0f}' for found in possible)} ms before it"
        )
        event.values = {}
    return event


def summary(events, planned):
    """The rows of the table for the events of one combination, and the verdict. `planned` is how many mutes and how
    many unmutes there have to be, by name."""
    judged = [e for e in events if e.not_judged is None]
    names = list(planned)
    rows = {}
    for row in ROWS:
        values = [e.values[row] for e in judged if row in e.values]
        if values:
            over = sum(value > ROWS[row]["limit"] for value in values)
            rows[row] = {"worst": max(values), "median": float(np.median(values)), "events": len(values), "over": over}
    red = sum(bool(e.over) for e in judged)
    # Right after an unmute is where a fault would sit. So a mute and its unmute are counted apart, with all causes.
    counts = {name: sum(e.name == name for e in judged) for name in names}
    causes = {name: dict(Counter(e.not_judged for e in events if e.name == name and e.not_judged)) for name in names}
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
        "red": red,
        "verdict": verdict,
        "rows": rows,
    }
