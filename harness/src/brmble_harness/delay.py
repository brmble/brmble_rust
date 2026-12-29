"""Delay between two signals on one clock: per chirp, over time, and as a path with exact jumps.

Sign: positive delay means the output is later than the input. Event times are times in the output.
"""

from dataclasses import dataclass

import numpy as np
from scipy.fft import irfft, next_fast_len, rfft
from scipy.ndimage import uniform_filter1d
from scipy.signal import butter, correlate, hilbert, sosfiltfilt

from .signals import CHIRP_SECONDS, SR, active_level, chirp_template, frame_power, runs, to_16k, undb

R = 16000  # rate for speech correlation
HOP = R // 100  # one path step per 10 ms
WIN = 640  # 40 ms
MAX_DELAY = 0.7
# Sound cannot come out before it went in. Offline a cut can still make the output early, by its own length.
EARLIEST = -0.025
# Opus at 40 kb/s bends chirps. Measured on 393 per setting: above this likeness the delay is exact to 0.06 ms
# with 10 ms packets, and to 0.7 ms in 99% with 20 ms packets. Weaker ones were up to 5.7 ms off, or worse.
# Few chirps are clear with 20 ms packets, so speech gives the main delay and chirps confirm it.
CLEAR_CHIRP = 0.5
SPEECH_FOUND = 0.3  # correlation of a 2 s window above which its own input is in the output
WINDOW = 2.0


@dataclass
class Segment:
    """A stretch of input time with one delay (which may creep, see drift)."""

    start: float  # input time, seconds
    end: float
    first_ms: float  # delay at the start and at the end
    last_ms: float
    # The first and the last moment at which the output really had this delay. Around it there can be soft speech that
    # the client left out, and there nobody can tell the delay. None if there was no such moment.
    heard: tuple | None = None


def _chirp_likeness(x):
    """0 to 1 per start sample: how much the next 40 ms look like the chirp, whatever their level."""
    tpl = chirp_template()
    c = correlate(x, tpl, "valid", method="fft")
    envelope = np.abs(hilbert(c, next_fast_len(len(c))))[: len(c)]
    energy = np.maximum(frame_power(x, len(tpl), 1), 1e-6) * len(tpl)
    return envelope / np.sqrt(energy * np.sum(tpl**2))


def chirp_delays(ref, deg):
    """[(input time, delay in ms or None if no clear chirp came out)]."""
    a, b = _chirp_likeness(ref), _chirp_likeness(deg)
    out, last = [], -SR
    for s, e in runs(a > 0.8):
        i = s + int(np.argmax(a[s:e]))
        w = b[i : i + int(MAX_DELAY * SR)]
        if i - last < SR // 2 or len(w) < SR // 10:
            continue
        last = i
        j = int(np.argmax(w))
        out.append((float(i / SR), float(1000 * j / SR) if w[j] > CLEAR_CHIRP else None))
    return out


# At 40 kb/s Opus hardly follows the waveform of a low voice below 300 Hz: there the output can match an
# earlier pitch period better than its own input. From 300 to 4000 Hz it stays coherent.
_SPEECH_BAND = butter(4, [300, 4000], "bandpass", fs=R, output="sos")


def _emphasis(x):
    """The part of the spectrum whose waveform survives the codec."""
    return sosfiltfilt(_SPEECH_BAND, x)


def _correlation(ref, deg, starts, win, lo, hi):
    """Normalised correlation of input windows with the output at lags lo..hi (samples at R)."""
    n_lags = hi - lo + 1
    nfft = next_fast_len(win + n_lags)
    pad = np.concatenate([np.zeros(max(0, -lo)), deg, np.zeros(max(0, hi) + win)])
    base = max(0, -lo) + lo
    r = np.lib.stride_tricks.sliding_window_view(np.concatenate([ref, np.zeros(win)]), win)[starts]
    d = np.lib.stride_tricks.sliding_window_view(np.concatenate([pad, np.zeros(nfft)]), win + n_lags - 1)[starts + base]
    num = irfft(np.conj(rfft(r, nfft)) * rfft(d, nfft), nfft)[:, :n_lags]
    c = np.cumsum(np.pad(d**2, ((0, 0), (1, 0))), axis=1)
    ed = np.maximum(c[:, win:] - c[:, :-win], 0)
    er = np.sum(r**2, axis=1, keepdims=True)
    return num / np.sqrt(er * ed + 1e-7)


def sliding_delay(ref16, deg16, window=WINDOW, step=0.5, active_dbfs=-60.0):
    """[(input time of the window centre, delay ms, correlation)] on speech, 2 s windows every 0.5 s."""
    a, b = _emphasis(ref16), _emphasis(deg16)
    win = int(window * R)
    starts = np.arange(0, max(1, len(a) - win + 1), int(step * R))
    level = 10 * np.log10(np.array([np.mean(ref16[s : s + win] ** 2) for s in starts]) + 1e-20)
    starts = starts[level > active_dbfs]
    out = []
    for block in np.array_split(starts, max(1, len(starts) // 16)):
        if not len(block):
            continue
        lo = -int(0.05 * R)
        c = _correlation(a, b, block, win, lo, int(MAX_DELAY * R))
        k = np.argmax(c, axis=1)
        for s, row, i in zip(block, c, k, strict=True):
            out.append(((s + win / 2) / R, 1000 * (lo + i + _vertex(row, i)) / R, float(row[i])))
    return out


def _vertex(row, i):
    """Offset of the true maximum from sample i, from a parabola through three points."""
    if i == 0 or i == len(row) - 1:
        return 0.0
    a, b, c = row[i - 1], row[i], row[i + 1]
    return 0.0 if a - 2 * b + c >= 0 else float(0.5 * (a - c) / (a - 2 * b + c))


HEARD = 0.5  # correlation of a 40 ms step above which its delay is certain
PAUSE = 10  # steps, so 100 ms without speech


def _costs(active, jump_cost, clicks, delay_s):
    """What a jump costs at every step: half in the first step after a pause, and half at a click.

    A buffer changes its length in pauses, and a cut in speech clicks. With less than half, false jumps appeared on
    calibration speech.
    """
    n, quiet = np.arange(len(active)), np.r_[0, np.cumsum(~active)]
    cheap = active & (n >= PAUSE) & (quiet[n] - quiet[np.maximum(0, n - PAUSE)] == PAUSE)
    for t in clicks:
        i = int(round((t - delay_s) * R / HOP))
        cheap[max(0, i - 5) : max(0, i + 3)] = True
    return np.where(cheap, jump_cost / 2, jump_cost)


def path(ref16, deg16, coarse, jump_cost, active_db=25.0, margin=0.1, also=(), clicks=()):
    """Follow the delay in 10 ms steps with dynamic programming.

    Staying costs nothing, creeping by one sample (1/16 ms) costs little, and any other change costs
    `jump_cost`, so a jump is only taken when it explains the audio better for a while. `also` holds other
    delays that were seen, so that a short stretch with its own delay lies inside the search range. `clicks` are
    moments in the output where the waveform breaks: a jump costs less there, see _costs().
    Returns (delay per step in samples at R, correlation per step, active per step).
    """
    found = [d for _, d, c in coarse if c > SPEECH_FOUND]
    if not found:
        return None  # chirps can come through while all speech is gone, so they are no evidence of speech
    middle = float(np.median(found)) / 1000
    found += [d for d in also if d is not None]
    lo = int(max(min(found) / 1000 - margin, EARLIEST) * R)
    hi = int((max(found) / 1000 + margin) * R)
    a, b = _emphasis(ref16), _emphasis(deg16)
    starts = np.arange(0, max(1, len(a) - WIN + 1), HOP)
    level = 10 * np.log10(frame_power(np.pad(ref16, (0, WIN)), WIN, HOP)[: len(starts)] + 1e-20)
    active = level > active_level(ref16, R)[0] - active_db
    corr = np.zeros((len(starts), hi - lo + 1), np.float32)
    for block in np.array_split(np.flatnonzero(active), max(1, int(active.sum()) // 500)):
        if len(block):
            corr[block] = _correlation(a, b, starts[block], WIN, lo, hi)
    gain = np.maximum(corr, 0)
    score = np.zeros(corr.shape[1], np.float32)
    # The start is not free either: speech whose first syllable is cut off looks late for as long as the cut is.
    # So the path starts at the delay of the first long window that matches well, or pays for a jump.
    clear = [d for _, d, c in coarse if c > 0.5]
    if clear:
        score -= jump_cost
        i = int(round(clear[0] * R / 1000)) - lo
        score[max(0, i - R // 1000) : i + R // 1000 + 1] = 0
    back = np.zeros(corr.shape, np.int16)
    here = np.arange(corr.shape[1])
    creep = 0.05
    cost = _costs(active, jump_cost, clicks, middle).astype(np.float32)
    for t in range(len(starts)):
        if active[t]:
            best = int(np.argmax(score))
            prev, move = score.copy(), here.copy()
            left = np.concatenate([[-np.inf], score[:-1]]) - creep
            right = np.concatenate([score[1:], [-np.inf]]) - creep
            for cand, idx in ((left, here - 1), (right, here + 1)):
                better = cand > prev
                prev[better], move[better] = cand[better], idx[better]
            better = score[best] - cost[t] > prev
            prev[better], move[better] = score[best] - cost[t], best
            score, back[t] = prev + gain[t], move
        else:
            back[t] = here
    lag = np.empty(len(starts), int)
    i = int(np.argmax(score))
    for t in range(len(starts) - 1, -1, -1):
        lag[t] = i
        i = int(back[t, i])
    return lag + lo, corr[np.arange(len(starts)), lag], active


def segments(lag, corr, active, tolerance_ms=1.0):
    """Split the path where it jumps by more than creep can explain."""
    tol = tolerance_ms * R / 1000
    at = np.flatnonzero(np.abs(np.diff(lag)) > tol) + 1
    out = []
    for s, e in zip(np.r_[0, at], np.r_[at, len(lag)], strict=True):
        inside = np.flatnonzero(active[s:e])
        if len(inside):
            i, j = s + inside[0], s + inside[-1]
            sure = s + np.flatnonzero(active[s:e] & (corr[s:e] > HEARD))
            heard = (sure[0] * HOP / R, (sure[-1] * HOP + WIN) / R) if len(sure) else None
            out.append(Segment(i * HOP / R, (j * HOP + WIN) / R, 1000 * lag[i] / R, 1000 * lag[j] / R, heard))
    return out


def jumps(segs, ref_len_s):
    """[(output time, size ms)] between neighbouring segments."""
    out = []
    for a, b in zip(segs[:-1], segs[1:], strict=True):
        t = (a.end + b.start) / 2 + max(a.last_ms, b.first_ms) / 1000
        out.append((min(t, ref_len_s), b.first_ms - a.last_ms))
    return out


def drift_ppm(ref16, deg16, segs, window=1.0, step=0.25):
    """Slope of the delay inside segments, so jumps do not count. Returns (ppm, seconds of evidence).

    Positive means that the delay grows. Every segment gets its own offset; the slope is shared.
    """
    a, b = _emphasis(ref16), _emphasis(deg16)
    win = int(window * R)
    t_all, d_all, seconds = [], [], 0.0
    for s in segs:
        starts = np.arange(int(s.start * R), int(s.end * R) - win, int(step * R))
        if len(starts) < 4:
            continue
        lo = int(min(s.first_ms, s.last_ms) * R / 1000) - 24
        hi = int(max(s.first_ms, s.last_ms) * R / 1000) + 24
        c = _correlation(a, b, starts, win, lo, hi)
        k = np.argmax(c, axis=1)
        ok = c[np.arange(len(k)), k] > 0.5
        if ok.sum() < 4:
            continue
        d = np.array([1000 * (lo + i + _vertex(row, i)) / R for row, i in zip(c, k, strict=True)])[ok]
        t = (starts[ok] + win / 2) / R
        t_all.append(t - t.mean())
        d_all.append(d - np.median(d))
        seconds += t[-1] - t[0]
    if not t_all:
        return None, 0.0
    t, d = np.concatenate(t_all), np.concatenate(d_all)
    keep = np.ones(len(t), bool)
    slope = 0.0
    for _ in range(4):  # least squares, then again without outliers
        slope = float(np.sum(t[keep] * d[keep]) / max(1e-9, np.sum(t[keep] ** 2)))
        res = np.abs(d - slope * t)
        keep = res <= max(0.05, 4 * np.median(res))
    return 1000 * slope, seconds


def chirp_free(ref, chirps):
    """The input with its chirps removed, for measures that must look at speech only."""
    out = ref.copy()
    for t in chirps:
        i = int(t * SR)
        out[max(0, i - 48) : i + int(CHIRP_SECONDS * SR) + 48] = 0
    return out


def align(ref, segs, length):
    """The input as it should sound at each output sample, following the path. 48 kHz.

    Returns (aligned input, second candidate). Near a jump the two differ: one follows the old delay and
    the other the new one, because the exact moment of the jump is known only to about 20 ms.
    """
    first, second = np.zeros(length), np.zeros(length)
    if not segs:
        return first, second
    near = int(0.06 * SR)
    lags = [int(round((s.first_ms + s.last_ms) / 2 * SR / 1000)) for s in segs]
    cuts = [0]
    for i in range(len(segs) - 1):
        middle = (segs[i].end + segs[i + 1].start) / 2
        cuts.append(int(middle * SR) + max(lags[i], lags[i + 1]))
    cuts.append(length)
    for i, s in enumerate(segs):
        a, b = min(cuts[i], length), min(cuts[i + 1], length)
        creep = (s.last_ms - s.first_ms) / 1000 * SR / max(1e-3, (s.end - s.start) * SR)
        _copy(ref, first, a, b, lags[i], creep, (s.start + s.end) / 2 * SR)
        second[a:b] = first[a:b]
    for i in range(1, len(segs)):
        a, b = max(0, cuts[i] - near), min(length, cuts[i] + near)
        _copy(ref, second, a, min(cuts[i], b), lags[i], 0.0, 0.0)
        _copy(ref, second, max(a, cuts[i]), b, lags[i - 1], 0.0, 0.0)
    return first, second


# Changes of the delay that segments() takes for one delay. Found in blocks, as the likeliest path.
SMALL = 64  # samples to each side
SLOWLY = 200  # samples. One sample per block is 0.5%: a client that plays 0.4% faster or slower slides, a cut does not
# What a step, and one sample of sliding, has to explain. These numbers were chosen on 40 calibration pieces and 103
# recordings. With a price of 30 clean speech had two false steps. With 40 it had none, and one was left in a recording.
STEP, SLIDE = 40.0, 0.3
PAUSED = 5  # blocks. A slide that rests longer is two slides
LEAST = 5  # samples. Below that the path moves by itself
SURE = 10.0  # how much better than a slide a cut must explain it. With 3 there were two false cuts, with 10 none
SMALL_BAND = (300, 5000)  # Hz, where Opus keeps the waveform and a few samples make a difference
AT_BEST = 0.01  # noise of the codec against the speech, at least
FITS = 0.5  # and at most. A stretch that fits worse is another waveform, and says nothing about the delay


def small_changes(expected, deg):
    """How the delay moves within its segments: (samples per block, steps, moves of which nobody can tell how).

    Both lists hold (block, samples).

    A client that plays a bit faster or slower moves its delay by a few tenths of a millisecond, and nobody hears it.
    A cut or a repeat of as many samples is a fault. So every block may slide by one sample, and a step has a price.
    In a pause the two cannot be told apart, if there is time for a slide. Those moves are in the last list.
    """
    count = len(deg) // SLOWLY
    if count < 10:
        return np.zeros(max(count, 1), int), [], []
    sos = butter(4, SMALL_BAND, "bandpass", fs=SR, output="sos")
    x, y = (sosfiltfilt(sos, v) for v in (expected, deg))
    power_x, power_y = (uniform_filter1d(v * v, SR // 10) for v in (x, y))
    x = x * np.sqrt(np.clip(power_y / (power_x + 1e-12), 1e-3, 1e3))  # a client may change the level
    y = y[: count * SLOWLY]

    def per_block(v):
        return (v * v).reshape(count, SLOWLY).sum(1)

    wide = np.pad(x, SMALL)
    err = np.array([per_block(y - wide[k : k + len(y)]) for k in range(2 * SMALL + 1)]).T
    left, power = uniform_filter1d(err, 9, axis=0).min(1), uniform_filter1d(per_block(y), 9)
    noise = np.maximum(left, power * AT_BEST)
    independent = 2 * (SMALL_BAND[1] - SMALL_BAND[0]) / SR  # samples of a band say less than samples of everything
    cost = err / (noise / SLOWLY + 1e-8)[:, None] * independent / 2
    cost[left > power * FITS] = 0
    way, here = np.zeros(cost.shape, np.int16), np.arange(cost.shape[1])
    total = cost[0] + SLIDE * abs(here - SMALL)  # where nothing is said at all, the delay is the known one
    for t in range(1, count):
        later, sooner = np.append(np.inf, total[:-1]) + SLIDE, np.append(total[1:], np.inf) + SLIDE
        best = np.minimum(np.minimum(total, later), sooner)
        come = np.where(best == total, here, np.where(best == later, here - 1, here + 1))
        k = int(np.argmin(total))
        step = total[k] + STEP < best
        way[t] = np.where(step, k, come)
        total = np.where(step, total[k] + STEP, best) - total[k] + cost[t]
    at = np.empty(count, int)
    at[-1] = np.argmin(total)
    for t in range(count - 1, 0, -1):
        at[t - 1] = way[t, at[t]]
    unsure = _cut_or_slide(cost, at)
    moved = np.diff(at)
    return at - SMALL, [(int(t) + 1, int(moved[t])) for t in np.flatnonzero(np.abs(moved) > 1)], unsure


def _cut_or_slide(cost, at):
    """Repairs the path `at` where it moves: a cut that looks like a slide, and a step that leads nowhere.

    The price of a step keeps a moment of bad sound from looking like two cuts. But a slide moved the delay for good,
    so there the only question is how, and the two explain the same blocks. A small cut would hide in a slide.
    And if the delay is back within a moment, nothing was cut: another place just looked more like the bad sound.
    Returns the moves that both explain equally well.
    """
    unsure = []
    moving = np.flatnonzero(np.diff(at)) + 1
    for run in np.split(moving, np.flatnonzero(np.diff(moving) > PAUSED) + 1):
        if not len(run):
            continue
        a, b = max(0, run[0] - PAUSED), min(len(at), run[-1] + PAUSED)
        was, becomes = at[a], at[b - 1]
        stepped = np.any(np.abs(np.diff(at[a:b])) > 1)
        if stepped and abs(becomes - was) < LEAST:
            at[a:b] = np.round(np.linspace(was, becomes, b - a))
        if stepped or abs(becomes - was) < LEAST:
            continue
        slide = cost[np.arange(a, b), at[a:b]].sum()
        before, after = np.cumsum(np.append(0, cost[a:b, was])), np.cumsum(np.append(0, cost[a:b, becomes]))
        step = before + after[-1] - after
        k = int(np.argmin(step))
        if step[k] + SURE < slide:
            at[a : a + k], at[a + k : b] = was, becomes
        elif step[k] - SURE < slide:
            unsure.append((int(a + b) // 2, int(becomes - was)))
    return unsure


def moved(expected, lag):
    """`expected`, moved by the samples per block of small_changes()."""
    n = np.arange(len(expected))
    lag = np.round(np.interp(n, (np.arange(len(lag)) + 0.5) * SLOWLY, lag)).astype(int)
    return expected[np.clip(n + lag, 0, len(expected) - 1)]


def _copy(ref, out, a, b, lag, creep, centre):
    if b <= a:
        return
    m = np.arange(a, b)
    n = m - lag if abs(creep) < 1e-6 else np.round(m - lag - creep * (m - lag - centre)).astype(int)
    ok = (n >= 0) & (n < len(ref))
    out[a:b] = 0
    out[a:b][ok] = ref[n[ok]]


def coarse_16k(ref, deg):
    a, b = to_16k(ref), to_16k(deg)
    n = min(len(a), len(b))
    return a[:n], b[:n]


__all__ = [
    "Segment",
    "align",
    "chirp_delays",
    "chirp_free",
    "coarse_16k",
    "drift_ppm",
    "jumps",
    "path",
    "segments",
    "sliding_delay",
    "undb",
]
