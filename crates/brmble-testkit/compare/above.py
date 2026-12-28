"""How far the sound above 8 kHz is from the original, and how two of those are compared, by the page above-8-khz.md.
That page has the rule and the reasons. above_checks.py has its checks and above_run.py runs all of it.

Needs only numpy. Nothing here prints."""

import copy

import numpy as np

SR, FRAME, WINDOW = 48000, 480, 960
STEP = SR / WINDOW
BANDS = {
    "8-12": [8000, 9000, 10000, 11000, 12000],
    "12-16": [12000, 13350, 14650, 16000],
    "16-20": [16000, 18000, 20000],
}
FINE = 500
# The original is so many times louder than the noise, which is 10 dB.
STANDS_OUT = 10
# Frames without speech that a speaker needs to have a noise of his own.
ENOUGH_NOISE = 100
# So many exact zeros in a row were added by us, and have no noise. It is 1 ms.
ZEROS = 48
FAR_OFF = 6
# So many frames that count make a block, in which too loud and too soft cancel out.
BLOCK = 40
# What is added up for each band and speaker. "fine" is S in pieces of 500 Hz, and the two after it are L and S of
# single frames, as the page first had them. Those three have no say.
MEASURES = ["L", "S", "T", "fine", "L of frames", "S of frames", "frames"]
SCALE = [1, 1, 100, 1, 1, 1]
# The same for each kind of frame. Blocks have more than one kind, so there it is only about single frames.
BY_KIND = ["L of frames", "S of frames", "T", "frames"]
KINDS = ["72", "33.6", "restored", "concealed", "first after a gap"]
# In dB, and T in percentage points.
MARGINS = {"L": 0.5, "S": 0.5, "T": 1.0}
# The checks that only take S out of the decision: number 4 in its own band, and this one everywhere.
ONLY_S = [*(f"4 {band}" for band in BANDS), "8 S"]
# A band is judged if so many speakers have so many frames in it that count.
SPEAKERS, ENOUGH = 8, 1000


def window():
    """Two of these that are half a window apart add up to 1."""
    return 0.5 - 0.5 * np.cos(2 * np.pi * np.arange(WINDOW) / WINDOW)


def powers(sound, borders, starts=None):
    """For each list of borders in Hz the power between each two of them, for each frame of 10 ms. `starts` are the
    first samples of the windows, for others than those with the middle of a frame in their middle."""
    if starts is None:
        starts = np.arange(len(sound) // FRAME) * FRAME - (WINDOW - FRAME) // 2
    steps = [[round(border / STEP) for border in each] for each in borders]
    padded = np.pad(np.asarray(sound, float), WINDOW)
    starts = np.clip(starts, -WINDOW, len(sound)) + WINDOW
    found = [np.empty((len(starts), len(each) - 1)) for each in steps]
    for numbers in np.array_split(np.arange(len(starts)), len(starts) // 4096 + 1):
        spectrum = np.abs(np.fft.rfft(padded[starts[numbers, None] + np.arange(WINDOW)] * window())) ** 2
        for out, each in zip(found, steps, strict=True):
            out[numbers] = np.add.reduceat(spectrum[:, : each[-1]], each[:-1], axis=1)
    return found


def all_borders():
    """The pieces of S of each band, and then those of 500 Hz."""
    return [*BANDS.values(), *(list(range(edges[0], edges[-1] + 1, FINE)) for edges in BANDS.values())]


def near_zeros(sound):
    """Which frames have a row of ZEROS in their window, or within 10 ms of it."""
    edges = np.flatnonzero(np.diff(np.concatenate([[False], np.asarray(sound) == 0, [False]])))
    inside = np.zeros(len(sound), int)
    for start, end in edges.reshape(-1, 2):
        if end - start >= ZEROS:
            inside[start:end] = 1
    before = np.concatenate([[0], np.cumsum(inside)])
    first = np.arange(len(sound) // FRAME) * FRAME - (WINDOW - FRAME) // 2 - FRAME
    from_, to = (np.clip(place, 0, len(sound)) for place in (first, first + WINDOW + 2 * FRAME))
    return before[to] > before[from_]


class Speech:
    """What was said, with the power of each frame. `clips` are those of speech.json."""

    def __init__(self, sound, clips):
        self.sound, self.clips = np.asarray(sound, float), clips
        self.speakers = sorted({clip["speaker"] for clip in clips})
        numbers = np.arange(len(sound) // FRAME)
        # For each frame whose clip it is in, or -1.
        self.who = np.full(len(numbers), -1)
        for clip in clips:
            inside = (numbers >= clip["start_s"] * 100) & (numbers <= clip["end_s"] * 100)
            self.who[inside] = self.speakers.index(clip["speaker"])
        self.near_zeros = near_zeros(sound)
        self.powers = powers(sound, all_borders())


class Original:
    """Which frames of the speech count, and how loud the noise of each speaker is."""

    def __init__(self, speech, sent):
        """`sent` are the numbers of the frames that were sent."""
        self.speech = speech
        sent = np.isin(np.arange(len(speech.who)), sent) & (speech.who >= 0)
        self.quiet = (speech.who >= 0) & ~sent & ~speech.near_zeros
        # How many frames of noise each speaker has, and who has enough of his own.
        self.noises = np.bincount(speech.who[self.quiet], minlength=len(speech.speakers))
        self.has_noise = self.noises >= ENOUGH_NOISE
        self.noise = [self.mean_noise(found) for found in speech.powers]
        self.counting = [
            sent & (wide.sum(axis=1) >= STANDS_OUT * noise[speech.who].sum(axis=1))
            for wide, noise in zip(speech.powers[: len(BANDS)], self.noise, strict=False)
        ]

    def mean_noise(self, found):
        """For each speaker and piece. Who has too few frames gets the median of the others. If all have too few,
        nothing stands out."""
        means = np.full((len(self.has_noise), found.shape[1]), np.inf)
        for speaker in np.flatnonzero(self.has_noise):
            means[speaker] = found[self.quiet & (self.speech.who == speaker)].mean(axis=0)
        if self.has_noise.any():
            means[~self.has_noise] = np.median(means[self.has_noise], axis=0)
        return means

    def instead(self, sound):
        """The same frames and the same noise, with other sound to compare with."""
        other = copy.copy(self)
        other.speech = copy.copy(self.speech)
        other.speech.sound, other.speech.powers = np.asarray(sound, float), powers(sound, all_borders())
        return other

    def without(self, frames):
        """The same with the same noise, but these frames do not count."""
        other = copy.copy(self)
        other.counting = [counts & ~frames for counts in self.counting]
        return other

    def frames(self):
        """How many frames count, for each band and speaker."""
        who = self.speech.who
        return np.array([np.bincount(who[counts], minlength=len(self.has_noise)) for counts in self.counting])

    def off(self, heard, starts=None):
        """For each band, in the frames that count: how far the level is off in dB, the same in the pieces of S and in
        those of 500 Hz, and whose frame it is. `starts` is for sound that is not in its place, see `powers`."""
        who = self.speech.who
        heard = np.pad(heard, (0, max(0, len(self.speech.sound) - len(heard))))
        if starts is None:
            heard = heard[: len(self.speech.sound)]
        new = powers(heard, all_borders(), starts)
        for band, counts in enumerate(self.counting):
            wide, fine = (
                (new[place][counts], self.speech.powers[place][counts], self.noise[place][who[counts]])
                for place in (band, band + len(BANDS))
            )
            yield decibels(*(part.sum(axis=1) for part in wide)), decibels(*wide), decibels(*fine), who[counts]

    def compare(self, heard, starts=None):
        """The sums of MEASURES for each band and speaker, for one draw of the losses."""
        sums = np.zeros((len(BANDS), len(self.has_noise), len(MEASURES)))
        for band, (level, pieces, fine, who) in enumerate(self.off(heard, starts)):
            for speaker in range(len(self.has_noise)):
                own = who == speaker
                single = np.abs(level[own])
                sums[band, speaker] = [
                    in_blocks(level[own, None]), in_blocks(pieces[own]), (single > FAR_OFF).sum(),
                    in_blocks(fine[own]), single.sum(), shape(pieces[own]).sum(), len(single)]
        return sums

    def by_kind(self, heard, kinds):
        """The sums of BY_KIND for each band, kind of frame and speaker. `kinds` has the place in KINDS of each."""
        sums = np.zeros((len(BANDS), len(KINDS), len(self.has_noise), len(BY_KIND)))
        for band, (level, pieces, _, who) in enumerate(self.off(heard)):
            single = np.abs(level)
            each = np.stack([single, shape(pieces), single > FAR_OFF, np.ones(len(level))], axis=1)
            np.add.at(sums[band], (np.asarray(kinds)[self.counting[band]], who), each)
        return sums


def decibels(heard, original, noise):
    return 10 * np.log10((heard + noise) / (original + noise))


def shape(pieces):
    """The root of the mean square over the pieces."""
    return np.sqrt((pieces**2).mean(axis=1))


def in_blocks(pieces):
    """`shape` of the mean of each block, times its frames, added up. `pieces` has a row for each frame that counts of
    one speaker, in order of time. What is left at the end belongs to the last block, so it has up to 79."""
    count = len(pieces)
    starts = np.arange(max(1, count // BLOCK)) * BLOCK
    if not count:
        return 0.0
    sizes = np.diff([*starts, count])
    return float((shape(np.add.reduceat(pieces, starts) / sizes[:, None]) * sizes).sum())


def average(sums):
    """The mean over all frames, for each band and all of MEASURES but the last. T is in percent."""
    sums = sums.sum(axis=1)
    with np.errstate(invalid="ignore", divide="ignore"):
        return sums[:, :-1] / sums[:, -1:] * SCALE


def difference(a, b):
    """A minus B for each band and measure as in `average`: the mean, and the two ends of the interval of 95% over 4,000
    draws of whole speakers. Every frame counts the same."""
    if not np.array_equal(a[..., -1], b[..., -1]):
        raise ValueError("not the same frames")
    more = np.concatenate([(a - b)[..., :-1] * SCALE, a[..., -1:]], axis=-1)
    count = more.shape[1]
    drawn = more[:, np.random.default_rng(1).integers(0, count, (4000, count))].sum(axis=2)
    whole = more.sum(axis=1)
    with np.errstate(invalid="ignore", divide="ignore"):
        ends = np.percentile(drawn[..., :-1] / drawn[..., -1:], [2.5, 97.5], axis=1)
        return np.concatenate([[whole[:, :-1] / whole[:, -1:]], ends])


def judged(frames):
    """The names of the bands that enough speakers fill, from `Original.frames`."""
    return [name for name, counts in zip(BANDS, frames, strict=True) if (counts >= ENOUGH).sum() >= SPEAKERS]


def decides(band, not_good):
    """The measures that have a say in a band."""
    return [name for name in MARGINS if name != "S" or not {f"4 {band}", "8 S"} & set(not_good)]


def decide(sides, mumble, bands, not_good, worse):
    """The outcome, why, and every comparison as (listener, loss, band, measure, mean, low, high).

    `sides` has the sums of each listener for each loss, and `mumble` those of M72. `bands` are those that are judged,
    `not_good` the checks that were not, and `worse` where the second witness was against it."""
    rows = []
    for listener, losses in sides.items():
        if list(losses) != list(mumble):
            raise ValueError("not the same losses")
        for loss, sums in losses.items():
            found = difference(sums, mumble[loss])
            for band in bands:
                for measure in decides(band, not_good):
                    of = found[:, list(BANDS).index(band), MEASURES.index(measure)]
                    rows.append((listener, loss, band, measure, *of.tolist()))
    broken = [name for name in not_good if name not in ONLY_S]
    if broken:
        return "undecided", f"not good: {', '.join(broken)}", rows
    if not bands:
        return "undecided", "the original fills none of the bands", rows
    above = [row for row in rows if row[4] > MARGINS[row[3]]]
    if above:
        return "not passed", f"{len(above)} of {len(rows)} averages are above their margin", rows
    lacking = [row for row in rows if not np.isfinite(row[4:]).all()]
    if lacking:
        return "undecided", f"{len(lacking)} of {len(rows)} comparisons are no number", rows
    above = [row for row in rows if row[6] > MARGINS[row[3]]]
    if above:
        return "undecided", f"{len(above)} of {len(rows)} intervals end above their margin", rows
    if worse:
        return "undecided", f"ViSQOL is against it: {', '.join(worse)}", rows
    return "passed", f"all {len(rows)} comparisons hold", rows
