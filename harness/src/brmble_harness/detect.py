"""Signal measures: what is wrong with a recording, and when. See docs/research/03, section 2.

Every detector compares the output with the input it belongs to, so a plosive or a pause in the speech
itself is not an event. Raw scores are computed here; the limits that turn a score into an event come from
config/limits.json, which is made from calibration material only (calibrate.py).

Event times are seconds in the output.
"""

import dataclasses
import functools
from dataclasses import dataclass, field

import numpy as np
from scipy.fft import irfft, next_fast_len, rfft
from scipy.ndimage import maximum_filter1d, median_filter, minimum_filter1d, uniform_filter1d
from scipy.signal import butter, firwin, oaconvolve, sosfiltfilt

from . import delay, opus
from .signals import CHIRP_SECONDS, SR, active_level, db, frame_power, no_rumble, runs

MS = SR // 1000
STOPBAND = 20400  # decoded Opus holds nothing above 20 kHz
# Digital silence is not a level to compare with: below these, rounding to 16 bits decides.
RESIDUAL_FLOOR, STOPBAND_FLOOR = -80.0, -105.0
SILENCE = -90.0  # dBFS. Rounding to 16 bits alone gives about -101


NEAR_JUMP = 0.06  # s, as far as delay.align() has two candidates


@dataclass
class Aligned:
    """Two signals with everything the detectors share."""

    ref: np.ndarray
    deg: np.ndarray
    chirps: list
    sliding: list
    segs: list
    jumps: list
    near: np.ndarray = None  # input as expected at each output sample
    far: np.ndarray = None  # the same with the other delay candidate near a jump
    level: float = -np.inf  # active speech level of the input
    ignore: list = field(default_factory=list)  # output intervals (s) taken by chirps
    other_mode: list = field(default_factory=list)  # output intervals (s) that a chirp makes Opus code otherwise
    alone: dict = field(default_factory=dict)  # per band and ms, the match that Opus alone gives there at worst
    ref16: np.ndarray = None
    deg16: np.ndarray = None
    speech: np.ndarray = None  # the input without chirps

    @property
    def inputs(self):
        """The candidates for the expected input. There is only one when the delay never jumped."""
        return (self.near,) if len(self.segs) < 2 else (self.near, self.far)

    @functools.cached_property
    def small(self):
        """How the delay moves by less than what makes a new segment: (samples per block, steps, moves that are either).

        Both lists hold (second, samples). See delay.small_changes().

        Around a new segment there are two candidates for the input, and small_moves() has the step. So nothing small
        is looked for there, and the input stays as it is: what is wrong there must not be explained away.
        """
        lag, *moves = delay.small_changes(self.near, self.deg)
        moves = [[(k * delay.SLOWLY / SR, samples) for k, samples in x] for x in moves]
        for at, _ in self.jumps:
            a, b = (int(np.clip((at + by) * SR / delay.SLOWLY, 0, len(lag) - 1)) for by in (-NEAR_JUMP, NEAR_JUMP))
            lag[a : b + 1] = 0
            moves = [[(t, samples) for t, samples in x if abs(t - at) > NEAR_JUMP] for x in moves]
        return lag, *moves

    @functools.cached_property
    def followed(self):
        """The candidates again, and each also as it follows those small changes. For comparing the waveform itself.

        Those that do not follow stay, because the path can be a sample beside the best place. So following explains
        more, and never less.
        """
        return *self.inputs, *(delay.moved(x, self.small[0]) for x in self.inputs)

    def small_moves(self, jump_ms):
        """(steps, moves that a cut and a slide explain equally well), of everything that is no delay jump yet.

        A change of more than 1 ms makes a new segment, but a jump is an event only from `jump_ms`. What is in between
        belongs here too. Between two segments there is a pause, or nothing. If there is time for a slide in it, nobody
        can tell which of the two it was.
        """
        _, steps, either = self.small
        steps, either = list(steps), list(either)
        for (t, ms), before, after in zip(self.jumps, self.segs[:-1], self.segs[1:], strict=True):
            if abs(ms) < jump_ms:
                slid = abs(ms) / 1000 * delay.SLOWLY <= after.start - before.end
                (either if slid else steps).append((float(t), -round(ms * SR / 1000)))
        return sorted(steps), sorted(either)

    @property
    def seconds(self):
        return len(self.deg) / SR - sum(e - s for s, e in self.ignore)


def prepare(ref, deg, jump_cost=6.0):
    # An output that stops early is silent from there on. Cutting the input to the same length would hide that.
    n = max(len(ref), len(deg))
    ref, deg = (np.pad(np.asarray(x, np.float64), (0, n - len(x))) for x in (ref, deg))
    chirps = delay.chirp_delays(ref, deg)
    speech = delay.chirp_free(ref, [t for t, _ in chirps])
    ref16, deg16 = delay.coarse_16k(speech, deg)
    sliding = delay.sliding_delay(ref16, deg16)
    return _along(Aligned(ref, deg, chirps, sliding, [], [], speech=speech, ref16=ref16, deg16=deg16), jump_cost)


def follow_clicks(a, limits):
    """The same signals along a path that knows where the waveform breaks.

    A cut of 10 ms just after Mumble moved its buffer by as much the other way leaves too little speech to see two
    jumps in. The click tells where to look, and the delay still has to fit better there.
    """
    clicks = [e["at_s"] for e in discontinuities(a, limits)]
    return _along(dataclasses.replace(a, ignore=[]), limits["jump_cost"], clicks) if clicks and a.segs else a


def _along(a, jump_cost, clicks=()):
    """`a` with the path of its delay, and the input as that path puts it in the output."""
    n, chirps, speech = len(a.ref), a.chirps, a.speech
    p = delay.path(a.ref16, a.deg16, a.sliding, jump_cost, also=[d for _, d in chirps], clicks=clicks)
    segs = a.segs = delay.segments(*p) if p else []
    a.jumps = delay.jumps(segs, n / SR)
    # Output that holds nothing of the input has no delay. It must still count as missing speech, so it is
    # compared at the delay of the chirps, or at none.
    known = [d for _, d in chirps if d is not None]
    guess = float(np.median(known)) if known else 0.0
    a.near, a.far = delay.align(speech, segs or [delay.Segment(0.0, n / SR, guess, guess)], n)
    a.level = active_level(speech)[0]
    for t, d in chirps:
        shift = (d if d is not None else _delay_at(segs, t)) / 1000
        # The codec rings after a chirp for up to 0.1 s.
        a.ignore.append((t + shift - 0.02, t + shift + CHIRP_SECONDS + 0.12))
    return a


def _delay_at(segs, t):
    if not segs:
        return 0.0
    s = min(segs, key=lambda s: max(s.start - t, t - s.end, 0))
    return (s.first_ms + s.last_ms) / 2


def _ignored(a, t):
    return any(s <= t <= e for s, e in a.ignore)


# --- gaps -----------------------------------------------------------------------------------------------


LOWEST_GAIN = -40.0  # dB. Output this far below its input is as good as missing
GAIN_RANGE = 25.0  # dB that automatic gain may move away from its median


def gap_scores(a, active_db, frame_ms=5):
    """How far the output lies below the expected level, per ms, where speech is expected.

    Returns (deficit in dB, active) per 1 ms hop with 5 ms frames.
    """
    size = frame_ms * MS
    out = db(frame_power(a.deg, size, MS))
    # Microphones pick up rumble below speech, which every codec removes. Only the input side is filtered,
    # so this can lower an expectation but never fill a gap.
    want = np.min([db(frame_power(no_rumble(x), size, MS)) for x in a.inputs], axis=0)
    want = minimum_filter1d(want, 5)  # the exact position is known to about 2 ms
    active = want > a.level - active_db
    diff = out - want
    # Local gain: Mumble's automatic gain moves the level by many dB, slowly. Speech that is missing may not
    # count as low gain, or a long dropout would explain itself.
    overall = max(float(np.median(diff[active])), LOWEST_GAIN) if active.any() else 0.0
    present = active & (diff > overall - GAIN_RANGE)
    gain = np.full(len(diff), overall)
    block = 1000
    centres, values = [], []
    for s in range(0, len(diff), block // 2):
        d = diff[s : s + block][present[s : s + block]]
        if len(d) >= 50:
            centres.append(s + block / 2)
            values.append(np.median(d))
    if centres:
        gain = np.interp(np.arange(len(diff)), centres, values)
    return gain - diff, active


def gaps(a, deficit, active, limit_db, min_ms=2):
    hit = active & (deficit > limit_db)
    out = []
    for s, e in _merge(runs(hit), 5):
        t, length = float(s / 1000), (e - s - 1) + 5
        if e - s >= min_ms and not _ignored(a, t):
            out.append(
                {
                    "kind": "gap",
                    "at_s": t,
                    "ms": int(length),
                    "depth_db": float(np.max(deficit[s:e])),
                }
            )
    return out


def _merge(intervals, distance):
    out = []
    for s, e in intervals:
        if out and s - out[-1][1] <= distance:
            out[-1][1] = e
        else:
            out.append([s, e])
    return out


# --- discontinuities ------------------------------------------------------------------------------------


def _residual_peak(x, order=24):
    """Peak of the prediction error per ms, in dB above its local median: a click is unpredictable."""
    win, hop = 20 * MS, 10 * MS
    pad = np.pad(x, (hop, win))
    frames = np.lib.stride_tricks.sliding_window_view(pad, win)[::hop] * np.hanning(win)
    nfft = 2048
    spec = np.abs(np.fft.rfft(frames, nfft)) ** 2
    ac = np.fft.irfft(spec, nfft)[:, : order + 1]
    ac[:, 0] = ac[:, 0] * (1 + 1e-5) + 1e-9
    coef = np.zeros((len(ac), order + 1))
    coef[:, 0] = 1
    err = ac[:, 0].copy()
    for i in range(1, order + 1):
        k = -np.sum(coef[:, :i] * ac[:, i:0:-1], axis=1) / err
        coef[:, 1 : i + 1] += k[:, None] * coef[:, i - 1 :: -1][:, :i] if i > 1 else k[:, None]
        err *= np.maximum(1 - k**2, 1e-9)
    n = len(x) // hop * hop
    blocks = np.lib.stride_tricks.sliding_window_view(np.concatenate([np.zeros(order), x[:n]]), order + 1)
    blocks = blocks.reshape(n // hop, hop, order + 1)[:, :, ::-1]
    res = np.abs(np.einsum("fhk,fk->fh", blocks, coef[: n // hop])).reshape(-1)
    peak = res[: n // MS * MS].reshape(-1, MS).max(1)
    level = 20 * np.log10(peak + 1e-7)
    return level - np.maximum(median_filter(level, 41, mode="nearest"), RESIDUAL_FLOOR), level


def _stopband(x):
    """Level above 20.4 kHz per ms, in dBFS, and how far it exceeds its local median."""
    taps = firwin(193, STOPBAND, fs=SR, pass_zero=False, window=("kaiser", 9.0))
    y = oaconvolve(x, taps, "same")
    level = db(frame_power(y, MS, MS))
    return level - np.maximum(median_filter(level, 101, mode="nearest"), STOPBAND_FLOOR), level


def click_scores(a):
    """Two scores per ms: prediction error and stopband energy, each beyond what the input shows there."""
    n = len(a.deg) // MS
    out = {}
    for name, f in (("residual", _residual_peak), ("stopband", _stopband)):
        rise, level = f(a.deg)
        same = np.maximum(f(a.near)[0], 0)
        expected = maximum_filter1d(same, 11)
        out[name] = (rise[:n] - expected[:n], level[:n])
    return out


def discontinuities(a, limits):
    """Moments where the waveform breaks: splices, gap edges, concealment that does not connect."""
    scores = click_scores(a)
    n = min(len(s) for s, _ in scores.values())
    hit = np.zeros(n, bool)
    why = np.zeros(n, "<U8")
    for name, (score, level) in scores.items():
        h = (score[:n] > limits[name + "_db"]) & (level[:n] > limits[name + "_floor_dbfs"])
        why[h & ~hit] = name
        hit |= h
    out = []
    for s, e in _merge(runs(hit), 5):
        t = float(s + np.argmax(np.max([sc[s:e] for sc, _ in scores.values()], axis=0))) / 1000
        if not _ignored(a, t):
            peak = {k: float(np.max(v[0][s:e])) for k, v in scores.items()}
            out.append(
                {
                    "kind": "discontinuity",
                    "at_s": t,
                    "by": str(why[s:e][why[s:e] != ""][0]),
                    "score_db": peak,
                }
            )
    return out


# --- waveform match ------------------------------------------------------------------------------------

# Codecs keep the waveform itself in these bands; concealment, swaps and splices do not.
# (from Hz, to Hz, judged when the input is within this many dB of the active speech level)
MATCH_BANDS = {"low": (80, 1200, 15), "mid": (1200, 3000, 25)}
MATCH_MS = 20


def _frame_sum(x, size):
    c = np.concatenate([[0.0], np.cumsum(x)])
    start = np.arange(0, len(x) - size + 1, MS)
    return c[start + size] - c[start]


def _correlation(x, y, size):
    return _frame_sum(x * y, size) / np.sqrt(_frame_sum(x * x, size) * _frame_sum(y * y, size) + 1e-9)


def match_scores(a, follow=True):
    """Correlation of output and input over 20 ms, per band and per ms. 1 where the input is too quiet."""
    size, out = MATCH_MS * MS, {}
    for name, (lo, hi, down) in MATCH_BANDS.items():
        sos = butter(4, [lo, hi], "bandpass", fs=SR, output="sos")
        d, *inputs = (sosfiltfilt(sos, x) for x in (a.deg, *(a.followed if follow else a.inputs)))
        match = np.max([_correlation(d, r, size) for r in inputs], axis=0)
        level = db(np.min([_frame_sum(r * r, size) for r in inputs], axis=0) / size)
        out[name] = np.where(level > a.level - down, match, 1.0)
    return out


def _looks_swapped(a, at_ms, block_ms):
    """Correlation around `at_ms` with an input whose neighbouring blocks changed places."""
    b, best = block_ms * MS, -1.0
    for t in range(max(0, at_ms - 5), at_ms + MATCH_MS + 5, 2):
        i = t * MS
        d, r = a.deg[i : i + 2 * b], a.followed[len(a.inputs)][i : i + 2 * b]
        if len(d) == 2 * b:
            s = np.concatenate([r[b:], r[:b]])
            best = max(best, float(d @ s / np.sqrt((d @ d) * (s @ s) + 1e-9)))
    return best


def other_mode(a, bitrate, frame_ms, mode=None):
    """Output intervals (s) that Opus codes in another mode only because of a chirp, which it takes for music.

    They follow from the input alone, and never from a score: the packets whose mode differs from that of the same
    input without chirps. Document 03, section 8.4, question C.
    """
    if not a.chirps:
        return []
    quiet = a.ref.copy()
    for t, _ in a.chirps:
        quiet[max(0, int((t - 0.01) * SR)) : int((t + CHIRP_SECONDS + 0.02) * SR)] = 0
    with_chirps, without = (opus.modes(x, bitrate, frame_ms, mode) for x in (a.ref, quiet))
    differs = with_chirps != without
    known = [d for _, d in a.chirps if d is not None]
    lag = (float(np.median(known)) if known else 0.0) / 1000
    # The window of the detector lies before the stretch, and behind it the decoder blends two modes.
    return [(s * frame_ms / 1000 + lag - 0.02, e * frame_ms / 1000 + lag + 0.04) for s, e in runs(differs)]


# Where the packets may begin, in ms of the 20 after which Opus repeats itself. Behind our own codec that is 0. In a
# recording nobody knows it, so there are eight more, and what Opus breaks at any of them is no fault.
KNOWN_PLACE = (0,)
PLACES = (0, 1.25, 3.75, 6.25, 8.75, 11.25, 13.75, 16.25, 18.75)


@functools.lru_cache(maxsize=4)
def _alone(ref, chirps, stretches, bitrate, frame_ms, mode, places):
    """The worst match of the waveform that Opus alone gives, per band and per ms of the input. See opus_alone()."""
    ref = np.frombuffer(ref)
    look = opus.lookahead(bitrate, mode)
    speech = delay.chirp_free(ref, chirps)
    near = np.concatenate([np.zeros(look), speech[:-look]])
    level, worst = active_level(speech)[0], {}
    end = min(len(ref), int((max(e for _, e in stretches) + 0.1) * SR))  # Opus knows nothing of what comes later
    for k in (int(ms * MS) for ms in places):
        out = opus.roundtrip(ref[k:end], bitrate, frame_ms, mode)
        deg = np.concatenate([np.zeros(k), out])
        b = Aligned(ref[:end], deg, [], [], [], [], near=near[:end], far=near[:end], level=level)
        for band, v in match_scores(b, follow=False).items():
            v = v[look // MS :]
            worst[band] = np.minimum(worst[band], v) if band in worst else v
    return worst


def opus_alone(a, bitrate, frame_ms, mode=None, places=PLACES):
    """The worst match that Opus alone gives in the stretches of other_mode(), per band and per ms of the output.

    A stretch lasts half a second or longer, but only at a few moments in it Opus itself makes another waveform.
    Only those are no fault. It follows from the input alone. 1 outside the stretches.
    """
    if not a.other_mode:
        return {}
    known = [d for _, d in a.chirps if d is not None]
    lag = float(np.median(known)) if known else 0.0
    sent = tuple((s - lag / 1000, e - lag / 1000) for s, e in a.other_mode)
    chirps = tuple(t for t, _ in a.chirps)
    out, n = {}, len(a.deg) // MS
    t = np.arange(n) / 1000
    inside = np.any([(t >= s) & (t <= e) for s, e in a.other_mode], axis=0)
    for band, v in _alone(a.ref.tobytes(), chirps, sent, bitrate, frame_ms, mode, places).items():
        at = np.arange(n) - round(lag)
        moved = np.where((at >= 0) & (at < len(v)), v[np.clip(at, 0, len(v) - 1)], 1.0)
        out[band] = np.where(inside, minimum_filter1d(moved, 2 * MATCH_MS + 1), 1.0)
    return out


def wrong_waveform(a, scores, limits):
    """Per ms: whether a band falls below its limit where Opus alone does not. `limits` holds one per band.

    What Opus breaks in one band says nothing about the other, so there a fault still counts.
    """
    n = min(map(len, scores.values()))
    wrong = np.zeros(n, bool)
    for band, v in scores.items():
        low = v[:n] < limits[band]
        if band in a.alone:
            low &= a.alone[band][:n] >= limits[band]
        wrong |= low
    return wrong


def mismatches(a, limits, follow=True):
    """Stretches where the output holds a different waveform: swapped, concealed, spliced or replaced.

    A small change of the delay is no other waveform, if the client slid there. A step is a fault, and an event. If the
    waveform is wrong at the same place, the two are one event, but every other step there is one more.
    Without `follow` all speech behind such a change is another waveform.
    """
    scores = match_scores(a, follow)
    hit = wrong_waveform(a, scores, {k: limits[f"match_{k}"] for k in scores})
    out = []
    for s, e in _merge(runs(hit), MATCH_MS):
        t = float(s + MATCH_MS / 2) / 1000  # about half of the first window is damaged
        if _ignored(a, t):
            continue
        event = {
            "kind": "mismatch",
            "at_s": t,
            "ms": int(e - s),
            "match": {k: float(v[s:e].min()) for k, v in scores.items()},
        }
        swapped = max(_looks_swapped(a, int((s + e) / 2), b) for b in (10, 20)) if e - s < 100 else 0.0
        if swapped > max(0.6, min(event["match"].values()) + 0.3):
            event["looks_like"] = "swapped packets"
        out.append(event)
    waveform = list(out)
    for t, samples in a.small_moves(limits["jump_ms"])[0] if follow else ():
        if _ignored(a, t) or any(s <= t <= e for s, e in a.other_mode):
            continue
        what = f"{abs(samples)} samples {'repeated' if samples < 0 else 'cut out'}"
        if beside := [e for e in waveform if e["at_s"] - 0.05 <= t <= e["at_s"] + e["ms"] / 1000 + 0.05]:
            beside[0].setdefault("looks_like", what)
            waveform.remove(beside[0])
        else:
            out.append({"kind": "mismatch", "at_s": t, "ms": 0, "match": {}, "looks_like": what})
    return sorted(out, key=lambda e: e["at_s"])


# --- clipping, start of speech --------------------------------------------------------------------------


def _flat_tops(x, min_run):
    """[(start, end, height, highest around)] of runs of equal 16-bit samples at a local maximum that were cut off.

    The top of a slow wave also stays within one 16-bit step for a while. A parabola that rounds to n equal
    samples falls by at most ((n + 6) / n)^2 steps three samples further on, so that is no clipping: at most
    about one step can be missing there. At full scale every run counts.
    """
    y = np.round(x * 32768)
    size = np.abs(y)
    at_top, at_peak = (size >= maximum_filter1d(size, w) for w in (20 * MS, 2 * MS))
    equal = np.concatenate([[False], y[1:] == y[:-1]])
    out = []
    for s, e in runs(equal & at_peak):
        s -= 1  # the first sample of a run has no equal one before it
        n, height = e - s, size[s]
        # A short run may be chance, so it must be at the highest peak around it.
        if n < min_run or height <= 328 or (n < LONG_RUN and not at_top[s]):  # 328 is -40 dBFS
            continue
        falls = height - min(size[max(0, s - 3)], size[min(len(size) - 1, e + 2)])
        if height >= FULL_SCALE or falls > ((n + 6) / n) ** 2 + 1:
            out.append((s, e, height, bool(at_top[s])))
    return out


FULL_SCALE = 32766
# Chance made 107 flat tops in 3.1 hours of good calibration speech: 99 of 3 samples, 8 of 4 and none longer.
LONG_RUN = 5
# Beside a higher peak within 10 ms it also made 12 of 5 samples and one of 7.
LONG_RUN_BESIDE = 8


def clipping(a, min_run=3):
    """Runs of 3 or more equal samples at a local maximum that the input does not have.

    Speech holds a run of 3 or 4 by chance about once in two minutes. So a run counts if it is longer, if it
    sits at full scale, or if another run within a second has the same height, as a ceiling makes them.
    """
    found, given = _flat_tops(a.deg, min_run), _flat_tops(a.near, min_run)
    starts = np.array([s for s, *_ in given])
    out = []
    for i, (s, e, h, highest) in enumerate(found):
        twins = [q for q in found[max(0, i - 50) : i + 51] if q[0] != s and abs(q[0] - s) < SR and abs(q[2] - h) <= 1]
        long = e - s >= (LONG_RUN if highest else LONG_RUN_BESIDE)
        if not (h >= FULL_SCALE or long or twins) or _ignored(a, s / SR):
            continue
        # Speech can be clipped at the source. Only a run that is longer than that of the input was added.
        near = given[slice(*np.searchsorted(starts, [s - 2 * MS, e + 2 * MS]))] if given else []
        if not any(q - p >= e - s - 1 for p, q, *_ in near):
            out.append({"kind": "clip", "at_s": float(s / SR), "samples": int(e - s)})
    return out


def cut_off_peaks(a):
    """Where the output is at full scale and its input is not: a voice made so loud that its peaks are cut off.

    Often that is one or two samples, too few for clipping(). Outside our chirps.
    """
    full, given = (np.round(np.abs(x) * 32768) >= FULL_SCALE for x in (a.deg, a.near))
    return [{"at_s": float(s / SR), "samples": int(e - s)} for s, e in runs(full & ~given) if not _ignored(a, s / SR)]


# One packet of default Mumble. Output that is shorter is a scrap, not speech that has begun.
BEGUN_MS = 20


def onsets(a, active_db=25, quiet_ms=150, floor_db=20):
    """For every start of speech: how many ms of it are missing in the output."""
    size = 5 * MS
    want, have = db(frame_power(no_rumble(a.near), size, MS)), db(frame_power(a.deg, size, MS))
    active = want > a.level - active_db
    for s, e in a.ignore:  # a chirp is no speech, so speech may start right after one
        active[max(0, int(s * 1000)) : int(e * 1000)] = False
    gain = np.median((have - want)[active]) if active.any() else 0.0
    out = []
    for s, e in _merge(runs(active), quiet_ms):
        if s < quiet_ms or active[s - quiet_ms : s].any() or _ignored(a, s / 1000):
            continue
        w = slice(s, min(s + 200, e))  # what is missing after the next pause belongs to the next start
        missing = active[w] & (have[w] - want[w] - gain < -floor_db)
        # Lost from the start: missing speech before the output is first present for a whole packet.
        present = runs(active[w] & ~missing)
        first = next((p for p, q in present if q - p >= BEGUN_MS), len(missing))
        out.append({"at_s": float(s / 1000), "lost_ms": int(np.count_nonzero(missing[:first]))})
    return out


# --- level, spectrum, noise ----------------------------------------------------------------------------

BANDS = [
    (100, 300),
    (300, 1000),
    (1000, 3000),
    (3000, 6000),
    (6000, 9000),
    (9000, 12000),
    (12000, 16000),
    (16000, 20000),
    (STOPBAND, 24000),
]


def levels(a):
    """Gain, band energy and noise floor."""
    size = 5 * MS
    want, have = db(frame_power(a.near, size, size)), db(frame_power(a.deg, size, size))
    active = want > a.level - 20
    # Without output there is no gain and no spectrum to judge, only missing speech.
    heard = active.any() and db(np.mean(10 ** (have[active] / 10))) > SILENCE
    out = {"gain_db": float(np.median((have - want)[active])) if heard else None}
    speech = np.array(a.deg)
    for s, e in a.ignore:
        speech[max(0, int(s * SR)) : int(e * SR)] = 0
    out["level_change_db"] = active_level(speech)[0] - a.level if heard else None
    bands = {}
    starts = np.flatnonzero(active) * size
    starts = starts[starts + WINDOW <= len(a.deg)]
    pr, pd = _psd(a.near, starts), _psd(a.deg, starts)
    f = np.fft.rfftfreq(WINDOW, 1 / SR)
    for lo, hi in BANDS:
        m = (f >= lo) & (f < hi)
        # Relative to all energy of the same signal, so gain does not show here.
        bands[f"{lo}-{hi}"] = {
            "output_db": float(db(pd[m].sum() / pd.sum())) if heard else None,
            "change_db": float(db(pd[m].sum() / pd.sum()) - db(pr[m].sum() / pr.sum())) if heard else None,
        }
    out["bands"] = bands
    # A volume control that moves makes one part of the speech louder than another. If that part has less treble, all
    # of it together seems duller. So here every window counts as loud as the input is there.
    n = VOLUME_MS * MS // size
    moved = [uniform_filter1d(frame_power(x, size, size), n) + 1e-12 for x in (a.near, a.deg)]
    even = _psd(a.deg, starts, (moved[0] / moved[1])[(starts + WINDOW // 2) // size])
    treble, above = ((f >= lo) & (f < hi) for lo, hi in (TREBLE, BANDS[-1]))
    out["treble_change_db"] = (
        float(db(even[treble].sum() / even.sum()) - db(pr[treble].sum() / pr.sum())) if heard else None
    )
    # A peak cut off at full scale is loud above 20.4 kHz too. It is counted by itself, see trials.run_alarms().
    peaks = cut_off_peaks(a)
    touched = np.zeros(len(starts), bool)
    for p in peaks:
        k = round(p["at_s"] * SR)
        touched |= (starts < k + p["samples"]) & (starts + WINDOW > k)
    clean = _psd(a.deg, starts[~touched])
    out["stopband_beside_peaks_db"] = (
        float(db(clean[above].sum() / clean.sum())) if heard and not touched.all() else None
    )
    out["cut_off_peaks"] = peaks
    out["noise_floor_dbfs"] = _noise_floor(a)
    return out


WINDOW = 2048  # samples of one spectrum
VOLUME_MS = 400  # the volume at a moment is that of the 400 ms around it. 200 and 800 give nearly the same
TREBLE = (9000, 12000)


def _psd(x, starts, weight=None):
    """Mean power spectrum over the windows that begin at these samples, each times its weight."""
    total = np.zeros(WINDOW // 2 + 1)
    if not len(starts):
        return total + 1e-20
    view = np.lib.stride_tricks.sliding_window_view(x, WINDOW)
    for i in np.array_split(np.arange(len(starts)), max(1, len(starts) // 2000)):
        power = np.abs(np.fft.rfft(view[starts[i]] * np.hanning(WINDOW))) ** 2
        total += np.sum(power if weight is None else power * weight[i, None], axis=0)
    return total / len(starts) + 1e-20


def _noise_floor(a):
    """Output level where the input is digital silence for at least 100 ms around. None without silence."""
    size = 10 * MS
    silent = frame_power(a.near, size, size) < 1e-11
    silent &= frame_power(a.far, size, size) < 1e-11
    quiet = minimum_filter1d(silent.astype(np.uint8), 21, mode="constant", cval=0).astype(bool)
    have = db(frame_power(a.deg, size, size))
    t = np.arange(len(quiet)) * size / SR
    for s, e in a.ignore:
        quiet[: len(t)] &= (t < s - 0.02) | (t > e + 0.05)
    return float(np.median(have[quiet])) if quiet.sum() >= 5 else None


# --- several talkers ----------------------------------------------------------------------------------


TALKER_BLOCK = delay.R // 4  # a step of the delay is looked for between blocks of 0.25 s
TALKER_NEAR = 480  # 30 ms: so far a step may go, and so much around a talker belongs to him


def _with_a_step(blocks):
    """(score, delays) of the best match when the delay may step once. `blocks`: the match per block and delay."""
    stay, sums = np.zeros(blocks.shape[1]), []
    for row in blocks:
        stay = stay + row
        sums.append(stay)
    rest, best = np.zeros(blocks.shape[1]), (float(stay.max()), (int(stay.argmax()),))
    for before, row in zip(sums[-2::-1], blocks[:0:-1], strict=True):  # the step lies between the two
        rest = rest + row
        both = before + maximum_filter1d(rest, 2 * TALKER_NEAR + 1, mode="constant", cval=-np.inf)
        i = int(both.argmax())
        if both[i] > best[0]:
            s = max(0, i - TALKER_NEAR)
            best = float(both[i]), (i, s + int(rest[s : i + TALKER_NEAR + 1].argmax()))
    return best


def _step_ratio(blocks):
    """As the peak ratio, in dB, for a delay that may step once. What it is compared with may do the same."""
    (top, at), sign = max(((_with_a_step(s * blocks), s) for s in (1, -1)), key=lambda x: x[0][0])
    away = np.ones(blocks.shape[1], bool)
    for i in at:
        away[max(0, i - TALKER_NEAR) : i + TALKER_NEAR + 1] = False
    others = max(_with_a_step(np.where(away, s * blocks, -1e6))[0] for s in (sign, -sign))
    return 20 * float(np.log10(max(top, 1e-12) / max(others, 1e-12)))


def talkers(refs, deg, max_delay=delay.MAX_DELAY):
    """Presence and delay of every known talker in a mix.

    Each input is searched in the output by its own waveform. `peak_ratio` compares the best match with the
    rest of the search range, in dB: a talker who is not there has no match that stands out. When Mumble moves its
    buffer within the clip the match falls apart in two, and then `step_ratio` sees him.
    """
    out = []
    d = delay._emphasis(delay.to_16k(deg))
    n = len(d)
    size = next_fast_len(n + int(max_delay * delay.R))
    spec = rfft(d, size)
    for r in refs:
        x = delay._emphasis(delay.to_16k(r))[:n]
        # Half-whitened, so voiced speech gives one narrow peak instead of a comb.
        weight = spec / np.sqrt(np.abs(rfft(x, size)) * np.abs(spec) + 1e-9)
        parts = np.zeros((-(-len(x) // TALKER_BLOCK), len(x)))
        for k, part in enumerate(parts):
            part[k * TALKER_BLOCK : (k + 1) * TALKER_BLOCK] = x[k * TALKER_BLOCK : (k + 1) * TALKER_BLOCK]
        blocks = irfft(np.conj(rfft(parts, size, axis=1)) * weight, size, axis=1)[:, : int(max_delay * delay.R)]
        c = blocks.sum(axis=0)
        i = int(np.argmax(np.abs(c)))
        # Tuned Mumble steps by 10 ms, which splits the peak. Both halves belong to the talker.
        rest = np.abs(np.delete(c, np.arange(max(0, i - TALKER_NEAR), min(len(c), i + TALKER_NEAR + 1))))
        out.append(
            {
                "delay_ms": 1000 * i / delay.R,
                "peak_ratio_db": 20 * float(np.log10(abs(c[i]) / (np.max(rest) + 1e-12))),
                "step_ratio_db": _step_ratio(blocks),
            }
        )
    return out
