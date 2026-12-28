"""Recordings of mutes that never happened, with real Opus: what the listener gets is known to the sample."""

import numpy as np
from synth import syllable

from brmble_harness import opus
from brmble_harness.mute import BITRATE, Click, Recording
from brmble_harness.packets import FADE_OUT, FRAME, Start, Utterance
from brmble_harness.signals import SR

PATH = 0.05  # seconds from the microphone to the loudspeaker, without the 2.5 ms of Opus
MUTE, MUTED, UNMUTE = 2.0, 2.008, 5.0


def voices(seconds, seed=0):
    """Speech-like sound without a pause: long voiced pieces, each with another pitch."""
    rng, parts, n = np.random.default_rng(seed), [], 0
    while n < seconds * SR:
        parts.append(syllable(rng, rng.uniform(0.5, 0.9), True))
        n += len(parts[-1])
    x = np.concatenate(parts)
    # Without the fades between the pieces, so that every moment can be judged.
    edges = np.cumsum([len(p) for p in parts])[:-1]
    for e in edges:
        x[e - 800 : e + 800] += syllable(rng, 1600 / SR, True) * np.hanning(1600)
    return x[: int(seconds * SR)]


def sent(mic, pieces, silent_ms=0, cuts=None, twice=False):
    """The packets of one utterance: silence, and these pieces (start, end) of the microphone after each other. If the
    last packet is not full, it fades out as in the program. After a talk key the packet itself does that as well, so
    that part of the fade fades `twice`."""
    spoken = np.concatenate([mic[round(a * SR) : round(b * SR)] for a, b in pieces])
    silent, cuts = round(silent_ms * SR / 1000), cuts or {}
    count, rest = divmod(silent + len(spoken) - sum(cuts.values()), FRAME)
    # A mute leaves room for the fade and throws the rest away.
    rest = rest if twice else min(rest, FRAME - FADE_OUT)
    x = Start(0, silent, cuts).samples(spoken, count + (rest > 0))
    if rest:
        end = count * FRAME + rest
        back = x[end - FADE_OUT : end][::-1] * (0.5 + 0.5 * np.cos(np.pi * (np.arange(FADE_OUT) + 0.5) / FADE_OUT))
        x[end:] = 0
        x[end : end + FADE_OUT] = back[: len(x) - end]
        if twice:
            x[-FADE_OUT:] *= 0.5 + 0.5 * np.cos(np.pi * (np.arange(FADE_OUT) + 0.5) / FADE_OUT)

    return opus.encode(x, BITRATE, as_float=True)


def heard(packets, made_up=0):
    """What Mumble plays of one utterance.

    `made_up` frames are filled in at the end, as Mumble does if the last packet does not say that it is the last.
    """
    sound = opus.decode(packets + [None] * made_up)
    fade = np.linspace(0, 1, FRAME, endpoint=False)
    sound[:FRAME] *= fade
    sound[-FRAME:] *= fade[::-1]
    return np.round(sound * 32768) / 32768


def recording(utterances, clicks, mic=None, seconds=8, made_up=(), **last):
    """`utterances`: (when it is heard, [pieces]), the first number in seconds at the microphone. `last` is how the last
    one begins, see `sent`."""
    mic = voices(seconds) if mic is None else mic
    ear, found = np.zeros(len(mic)), []
    for i, (start, pieces) in enumerate(utterances):
        packets = sent(mic, pieces, **(last if i == len(utterances) - 1 else {}))
        sound = heard(packets, dict(made_up).get(i, 0))
        at = round((start + PATH) * SR)
        ear[at : at + len(sound)] = sound[: max(0, len(ear) - at)]
        # The clock of the second listener began at another moment.
        found.append(Utterance(opus.decode(packets), BITRATE, start + 3.21))
    return Recording(mic, ear, clicks, found)


def mute(leak_ms=-8.0, before_ms=0.0, late=None, made_up=0, late_ms=0.0, mic=None, start_ms=0.0, **last):
    """Speech, a mute of three seconds, and speech. The last sound that leaves is from `leak_ms` after "muted"."""
    end = MUTED + leak_ms / 1000
    begin = UNMUTE + (start_ms - before_ms) / 1000
    pieces = [(begin, 8.0)] if late is None else [(begin, 6.0), late, (6.0, 8.0)]
    clicks = [Click("mute", MUTE, late_ms), Click("muted", MUTED, late_ms), Click("unmute", UNMUTE, late_ms)]
    # The first packet begins so that the last one ends exactly there.
    start = end - int((end - 0.1) * 100) / 100
    utterances = [(start, [(start, end)]), (begin, pieces)]
    return recording(utterances, clicks, mic, made_up=[(0, made_up)], **last)


def key(up_ms=150.0, before_ms=20.0, says_ms=None):
    """A talk key that is held from 1 to 3 seconds and from 5 seconds on. `says_ms` after it goes up, the window no
    longer says that it sends. Without it that is when the last sound leaves."""
    first = 1.0 - before_ms / 1000
    end = first + round((3.0 + up_ms / 1000 - first) * 100) / 100
    says = 3.0 + (up_ms if says_ms is None else says_ms) / 1000
    clicks = [Click("key down", 1.0), Click("key up", 3.0), Click("silent", says), Click("key down", 5.0)]
    return recording([(first, [(first, end)]), (5.0 - before_ms / 1000, [(5.0 - before_ms / 1000, 8.0)])], clicks)
