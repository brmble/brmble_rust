"""Known faults, put into known-good audio at known times. See docs/research/03, sections 8.1 and 8.2.

A fault works on a Case: the input, the output and when speech occurs. The same faults go into offline
codec output and into recordings of official Mumble. Each returns the damaged output and its marks: where
the damage is, in seconds of the output. Which measure has to find it is decided in selftest.py.

Not covered, because they need parts that do not exist yet: see NOT_COVERED.
"""

from dataclasses import dataclass
from functools import cached_property

import numpy as np
from scipy.signal import firwin, oaconvolve

from . import detect, opus, swaps
from .signals import SR, active_level, db, frame_power, no_rumble

MS = SR // 1000

NOT_COVERED = {
    "D7 speech lost when push-to-talk is pressed again": "needs a rig that switches transmission on and off",
    "D13 speech lost at the start of push-to-talk": "needs a rig that switches transmission on and off; "
    "the effect alone is covered by onset_60ms",
    "engine mutations (section 8.2, item 5)": "needs our own engine, from milestone 3",
}


@dataclass
class Case:
    ref: np.ndarray
    deg: np.ndarray
    clips: list  # (start, end) of speech in the output, seconds
    rng: np.random.Generator
    bitrate: int = 40000
    frame_ms: int = 10
    live: bool = False  # a rig recording: no packets, so codec faults are spliced in
    mode: int | None = None  # of Opus, if it is not the one that Mumble picks

    @property
    def codec(self):
        return self.bitrate, self.frame_ms, self.mode

    @property
    def places(self):
        """Where the packets may begin, see detect.PLACES."""
        return detect.PLACES if self.live else detect.KNOWN_PLACE

    @property
    def second(self):
        """Whether the second detector for swapped packets counts here, see swaps.py."""
        return swaps.used(self.codec, self.live)

    @cached_property
    def voice(self):
        """The undamaged output without microphone rumble: faults belong in speech."""
        return no_rumble(self.deg)

    @cached_property
    def voice_dbfs(self):
        return active_level(np.concatenate([self.voice[int(s * SR) : int(e * SR)] for s, e in self.clips]))[0]

    def pick(self, count, length_ms, below_db=20, spacing=1.0, after=0.3, before=0.3, avoid=(), leave_s=0.0):
        """Random moments where the output holds speech within `below_db` of its active level all the time."""
        if not np.isfinite(self.voice_dbfs):
            raise ValueError("no speech in this output")
        level = db(frame_power(self.voice, 5 * MS, MS))
        # The quietest 5 ms decide: damage in a pause between syllables is no damage.
        more = max(0, int(length_ms) - 5)
        level = np.lib.stride_tricks.sliding_window_view(np.pad(level, (0, more), constant_values=-200), more + 1).min(
            axis=1
        )
        ok = level > self.voice_dbfs - below_db
        t = np.arange(len(level)) / 1000
        ok &= np.any([(t > s + after) & (t < e - before) for s, e in self.clips], axis=0)
        ok &= t < t[-1] - leave_s
        for a in avoid:
            ok &= abs(t - a) > spacing
        # Random places can leave no room for the last one, so try again a few times.
        for _ in range(20):
            left_over, found = ok.copy(), []
            while left_over.any() and len(found) < count:
                k = int(self.rng.choice(np.flatnonzero(left_over)))
                found.append(k)
                left_over &= abs(t - k / 1000) > spacing
            if len(found) == count:
                return sorted(k * MS for k in found)
        raise ValueError("no room for another fault in this case")

    def level_at(self, k, length_ms):
        """Level of the damaged passage relative to active speech, to see what is easy and what is hard."""
        return float(db(np.mean(self.voice[k : k + length_ms * MS] ** 2))) - self.voice_dbfs


def _mark(k, **extra):
    return {"at_s": k / SR, **extra}


def _gap(case, count, ms, below_db=20, avoid=()):
    """Zeros where there was speech."""
    y, marks = case.deg.copy(), []
    for k in case.pick(count, ms, below_db, avoid=avoid):
        marks.append(_mark(k, ms=ms, level_db=case.level_at(k, ms)))
        y[k : k + ms * MS] = 0
    return y, marks


def none(case, avoid=()):
    return case.deg.copy(), []


def gap_10ms(case, avoid=()):
    return _gap(case, 1, 10, avoid=avoid)


def gap_10ms_x5(case, avoid=()):
    return _gap(case, 5, 10, avoid=avoid)


def dropout_2s(case, avoid=()):
    """The output is silent for two seconds. Long enough to be mistaken for the normal level."""
    y = case.deg.copy()
    k = case.pick(1, 10, after=1.0, before=3.5, avoid=avoid, spacing=2.5)[0]
    level = db(frame_power(case.voice[k : k + 2 * SR], 5 * MS, MS))
    y[k : k + 2 * SR] = 0
    return y, [_mark(k, ms=2000, speech_ms=int(np.count_nonzero(level > case.voice_dbfs - 20)))]


def dead_output(case, avoid=()):
    """Nothing comes out at all."""
    return np.zeros(len(case.deg)), []


def skip_10ms(case, avoid=()):
    k = case.pick(1, 10, after=2.0, before=1.0, avoid=avoid)[0]  # after=2: clips can start with a pause
    return np.concatenate([case.deg[:k], case.deg[k + 10 * MS :], np.zeros(10 * MS)]), [_mark(k, ms=-10)]


def delay_20ms(case, avoid=()):
    return np.concatenate([np.zeros(20 * MS), case.deg[: -20 * MS]]), []


def step_20ms(case, avoid=()):
    """20 ms of silence pushed in halfway: everything after it is late."""
    k = case.pick(1, 20, after=2.0, before=1.0, avoid=avoid)[0]
    return np.concatenate([case.deg[:k], np.zeros(20 * MS), case.deg[k : -20 * MS]]), [_mark(k, ms=20)]


def _drift(case, ppm):
    n = len(case.deg)
    # Output played slower than it was sent: the delay grows by `ppm`.
    return np.interp(np.arange(n) * (1 - ppm * 1e-6), np.arange(n), case.deg), []


def drift_plus_200ppm(case, avoid=()):
    return _drift(case, 200)


def drift_minus_200ppm(case, avoid=()):
    return _drift(case, -200)


def bad_resampler(case, avoid=()):
    """48 to 44.1 kHz and back by repeating the nearest sample."""
    n = len(case.deg)
    low = case.deg[np.arange(n * 441 // 480) * 480 // 441]
    return low[np.minimum(np.arange(n) * 441 // 480, len(low) - 1)], []


def treble_lost(case, avoid=()):
    """Everything above 8 kHz gone, as after a 16 kHz path. ViSQOL and PLCMOS cannot hear this."""
    taps = firwin(255, 8000, fs=SR)
    return oaconvolve(case.deg, taps, "same"), []


CLIP_ABOVE_DB = 8


def clipping(case, avoid=()):
    """All speech against a ceiling 8 dB above its active level.

    That cuts about 2% of the samples of this material, as much as the first trial did (document 03, section
    8.1: median 2.1%). Its fixed ceiling of 0.25 would cut 0.1% here, because this speech is not as loud.
    """
    y = case.deg.copy()
    for s, e in case.clips:
        part = slice(int(s * SR), int(e * SR))
        top = 10 ** ((active_level(case.voice[part])[0] + CLIP_ABOVE_DB) / 20)
        y[part] = np.clip(y[part], -top, top)
    return y, []


def _clip_word(case, down_db, avoid):
    """Only the peaks of 200 ms around a loud moment hit a ceiling, `down_db` below the highest of them."""
    k = case.pick(1, 20, below_db=10, avoid=avoid)[0]
    y, word = case.deg.copy(), slice(k - 100 * MS, k + 100 * MS)
    top = np.abs(y[word]).max() * 10 ** (-down_db / 20)
    y[word] = np.clip(y[word], -top, top)
    cut = np.flatnonzero(y != case.deg)
    return y, [_mark(cut[0], end_s=cut[-1] / SR, samples=len(cut), top_dbfs=20 * np.log10(top))]


def clipping_word_2db(case, avoid=()):
    return _clip_word(case, 2, avoid)


def clipping_word_1db(case, avoid=()):
    return _clip_word(case, 1, avoid)


def clipping_word_half_db(case, avoid=()):
    return _clip_word(case, 0.5, avoid)


def quiet_6db(case, avoid=()):
    return case.deg * 0.5, []


def quiet_4db(case, avoid=()):
    return case.deg * 10 ** (-4 / 20), []


def quiet_3db(case, avoid=()):
    return case.deg * 10 ** (-3 / 20), []


def quiet_2db(case, avoid=()):
    return case.deg * 10 ** (-2 / 20), []


def loud_2db(case, avoid=()):
    return np.clip(case.deg * 10 ** (2 / 20), -1, 1), []


def loud_1db(case, avoid=()):
    return np.clip(case.deg * 10 ** (1 / 20), -1, 1), []


def noise_minus_50dbfs(case, avoid=()):
    return case.deg + case.rng.normal(0, 10 ** (-50 / 20), len(case.deg)), []


def _swap(case, count, avoid):
    """Two neighbouring packets change places.

    Offline the packets themselves are swapped before decoding. In a recording the decoded audio is.
    """
    ms, marks = case.frame_ms, []
    n = ms * MS
    y, packets = case.deg.copy(), None if case.live else opus.encode(case.ref, case.bitrate, ms)
    for k in case.pick(count, 2 * ms, avoid=avoid):
        if case.live:
            y[k : k + 2 * n] = np.concatenate([case.deg[k + n : k + 2 * n], case.deg[k : k + n]])
        else:
            i = k // n
            packets[i], packets[i + 1] = packets[i + 1], packets[i]
            k = i * n
        marks.append(_mark(k, ms=ms, level_db=case.level_at(k, 2 * ms)))
    return (y if case.live else opus.decode(packets, ms)[: len(y)]), marks


def swapped_packets_once(case, avoid=()):
    return _swap(case, 1, avoid)


def swapped_packets_x5(case, avoid=()):
    return _swap(case, 5, avoid)


def onset_60ms(case, avoid=()):
    """The first 60 ms of speech after a pause are not transmitted.

    Speech starts where the output rises above 30 dB below its active level, after at least 200 ms below that.
    A start counts when at least 40 of the 60 ms are within 20 dB of the active level: speech, not a lip smack.
    """
    size, start = 5 * MS, []
    level = db(frame_power(case.voice, size, MS)) - case.voice_dbfs
    for k in np.flatnonzero((level[200:-60] > -30) & (level[199:-61] <= -30)) + 200:
        at = k + size // MS - 1  # the last millisecond of the frame made it louder
        t = at / 1000
        if (
            (level[k - 200 : k] <= -30).all()
            and np.count_nonzero(level[at : at + 60] > -20) >= 40
            and any(s - 0.05 <= t <= e - 0.3 for s, e in case.clips)
            and all(abs(t - a) > 1 for a in avoid)
        ):
            start.append(at * MS)
    if not start:
        raise ValueError("no clean start of speech in this case")
    k = int(case.rng.choice(start))
    y = case.deg.copy()
    y[k : k + 60 * MS] = 0
    return y, [_mark(k, end_s=k / SR + 0.06, ms=60, level_db=case.level_at(k, 60))]


def _stall(case, back_after_s, avoid):
    # Two seconds of normal speech before it, and recovery is judged after 5 s.
    k = case.pick(1, 20, after=3.0, avoid=avoid, leave_s=7.0)[0]
    n = 160 * MS
    if back_after_s is None:
        y = np.concatenate([case.deg[:k], np.zeros(n), case.deg[k:-n]])
    else:
        m = k + int(back_after_s * SR)
        y = np.concatenate([case.deg[:k], np.zeros(n), case.deg[k:m], case.deg[m + n :], np.zeros(n)])[: len(case.deg)]
    return y, [_mark(k, ms=160)]


def stall_delay_stays(case, avoid=()):
    """D2: after one 200 ms stall the buffer holds 11 packets instead of 3 and never shrinks: +160 ms."""
    return _stall(case, None, avoid)


def stall_delay_recovers(case, avoid=()):
    """The counterpart of D2 that must pass the recovery rule: the delay is back after 3 seconds."""
    return _stall(case, 3.0, avoid)


def callback_silence(case, avoid=()):
    """D5: the player hands out whole 20 ms frames and fills the rest of each callback with zeros.

    Simulated with the callback sizes measured in document 01, a start buffer of 3 packets and the cap of
    25 packets, after which the oldest audio is dropped.
    """
    n, start = 960, int(case.clips[0][0] * SR)
    frames = [case.deg[i : i + n] for i in range(start, len(case.deg) - n + 1, n)]
    out, marks, have, queue, fed, played = [case.deg[:start]], [], 3.0, [], 0, start
    while played < len(case.deg):
        size = int(case.rng.choice([2400, 1920, 2880]))
        while fed < min(len(frames), int(have)):
            queue.append(frames[fed])
            fed += 1
        have += size / n
        queue = queue[-25:]
        take, queue = queue[: size // n], queue[size // n :]
        block = np.concatenate([*take, np.zeros(size - n * len(take))])
        silent = size - n * len(take)
        if silent:
            before = block[: n * len(take)][-5 * MS :]
            level = float(db(np.mean(before**2))) - case.voice_dbfs if len(before) else -200.0
            marks.append(_mark(played + n * len(take), ms=silent // MS, level_db=level))
        out.append(block)
        played += size
    return np.concatenate(out)[: len(case.deg)], [m for m in marks if m["at_s"] < len(case.deg) / SR - 0.1]


def _conceal(packets, lost, per_call):
    """Decode 20 ms packets. Each lost one is concealed with a call for `per_call` samples; 20 ms is played."""
    dec, out = opus.Decoder(), []
    for i, p in enumerate(packets):
        out.append(dec.decode(None, per_call)[:960] if i in lost else dec.decode(p))
    return opus.to_float(np.concatenate(out))


def _loss(case, per_call, avoid, lose=True, count=5):
    """Two packets in a row are lost, at `count` places."""
    places = case.pick(count, 40, after=0.5, avoid=avoid)
    if not case.live:
        first = [k // 960 for k in places]
        packets = opus.encode(case.ref, case.bitrate, 20)
        lost = {i + n for i in first for n in (0, 1)} if lose else set()
        return _conceal(packets, lost, per_call)[: len(case.deg)], [_mark(i * 960, ms=40) for i in first]
    y, marks = case.deg.copy(), []
    for k in places:
        marks.append(_loss_in_recording(case.deg, y, k, per_call, lose))
    return y, marks


def _loss_in_recording(deg, y, k, per_call, lose):
    # A recording has no packets. Recode one second around the moment at a high rate, lose two packets
    # there, and blend only the damaged stretch into the recording.
    rate, a = 128000, k - 25 * 960
    lag = opus.lookahead(rate)
    packets = opus.encode(deg[a : a + 60 * 960], rate, 20)
    part = _conceal(packets, {25, 26} if lose else set(), per_call)[lag:]
    first, last = 25 * 960 - lag, 27 * 960 - lag + 20 * MS
    ramp = np.linspace(0, 1, 5 * MS)
    w = np.zeros(len(part))
    w[first - 6 * MS : first - MS] = ramp
    w[first - MS : last] = 1
    w[last : last + 5 * MS] = ramp[::-1]
    y[a : a + len(part)] = (1 - w) * y[a : a + len(part)] + w * part
    return _mark(a + first, ms=40)


def plc_restarts(case, avoid=()):
    """D6: every lost packet asks the decoder for 120 ms of concealment and plays the first 20 ms."""
    return _loss(case, 5760, avoid)


def plc_correct(case, avoid=()):
    """The same loss, concealed properly. Shows what the detector says about sound concealment."""
    return _loss(case, 960, avoid)


def plc_procedure_only(case, avoid=()):
    """The splice of `plc_restarts` without any loss: must be silent, or the splice itself is found."""
    return _loss(case, 960, avoid, lose=False)


FAULTS = {
    f.__name__: f
    for f in (
        none, gap_10ms, gap_10ms_x5, dropout_2s, dead_output, skip_10ms, delay_20ms, step_20ms,
        drift_plus_200ppm, drift_minus_200ppm,
        bad_resampler, treble_lost, quiet_6db, quiet_4db, quiet_3db, quiet_2db, loud_2db, loud_1db,
        clipping, clipping_word_2db, clipping_word_1db, clipping_word_half_db, noise_minus_50dbfs, swapped_packets_once,
        swapped_packets_x5, onset_60ms,
        stall_delay_stays, stall_delay_recovers, callback_silence, plc_restarts, plc_correct, plc_procedure_only,
    )
}  # fmt: skip


# --- several talkers. These work on a list of (input, output) pairs, one per talker ----------------------


def mix(pairs):
    n = min(min(len(r), len(d)) for r, d in pairs)
    return [r[:n] for r, _ in pairs], np.sum([d[:n] for _, d in pairs], axis=0)


def talker_missing(pairs, rng):
    """One talker is not in the mix."""
    gone = int(rng.integers(len(pairs)))
    refs, deg = mix(pairs)
    return refs, deg - pairs[gone][1][: len(deg)], gone


PACKET_MS = (10, 20, 40, 60)


def packets_buffered_by_count(pairs):
    """D15: the start buffer waits for three packets, so a 60 ms sender starts 150 ms later than a 10 ms one.

    Without an engine the effect is applied as extra delay per talker. The packet length itself also delays
    a talker; that part is unavoidable and not added here.
    """
    return mix([
        (r, np.concatenate([np.zeros(3 * (ms - 10) * MS), d])) for (r, d), ms in zip(pairs, PACKET_MS, strict=False)
    ])  # fmt: skip
