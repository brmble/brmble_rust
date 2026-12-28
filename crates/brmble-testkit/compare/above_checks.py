"""The checks of the page above-8-khz.md that are about the measure itself. Each one only says whether it is good.

Needs only numpy. The numbers behind a check never leave the function, because some of them have 33.6 kb/s in them.
"In each band" is meant literally, so also in a band that the original does not fill enough to be judged. Checks 7, 10
and 11 are in above_run.py, because they are about files."""

import numpy as np
from above import BANDS, FRAME, MEASURES, SR, WINDOW, average, difference, powers, window

L, S, T = (MEASURES.index(name) for name in "LST")
# Above the last band there is sound too.
TOP = SR // 2
LONGEST_SHIFT = 480


def whole_clips(speech):
    """Each clip with half of the pause on both sides, so that its ends are in silence. In samples, on whole frames."""
    clips = sorted(speech.clips, key=lambda clip: clip["start_s"])
    middles = [(a["end_s"] + b["start_s"]) / 2 for a, b in zip(clips, clips[1:], strict=False)]
    borders = [0, *(int(middle * 100) * FRAME for middle in middles), len(speech.sound)]
    return [slice(a, b) for a, b in zip(borders, borders[1:], strict=False)]


def changed(speech, start, end, gain):
    """The speech with everything from `start` up to `end` Hz times `gain`."""
    sound = speech.sound.copy()
    for clip in whole_clips(speech):
        length = clip.stop - clip.start
        spectrum = np.fft.rfft(sound[clip])
        frequencies = np.fft.rfftfreq(length, 1 / SR)
        spectrum[(frequencies >= start) & (frequencies < end)] *= gain
        sound[clip] = np.fft.irfft(spectrum, length)
    return sound


def check_1(original):
    """The original against itself."""
    sums = original.compare(original.speech.sound)
    return bool((sums[..., [L, S, T]] == 0).all() and (original.frames().sum(axis=1) > 0).all())


def check_2(original):
    """One band 1 dB louder, and softer."""
    good = True
    for place, edges in enumerate(BANDS.values()):
        for decibels in (1, -1):
            found = average(original.compare(changed(original.speech, edges[0], edges[-1], 10 ** (decibels / 20))))
            others = np.delete(found, place, axis=0)[:, [L, S]]
            good &= 0.85 <= found[place, L] <= 1.0 and 0.6 <= found[place, S] <= 1.0 and (others < 0.05).all()
    return bool(good)


def check_3(original):
    """Everything above the lower end of a band taken away. The sound just below the cut leaks into the band next to it,
    so that one may have more frames that are not far off."""
    good = True
    for place, edges in enumerate(BANDS.values()):
        # The highest step of the spectrum belongs to it.
        found = average(original.compare(changed(original.speech, edges[0], TOP + 1, 0)))[place:]
        far = np.where(np.arange(len(found)) == 0, 95, 99)
        good &= (found[:, L] >= 10).all() and (found[:, S] >= 6).all() and (found[:, T] >= far).all()
    return bool(good)


def check_4(steps):
    """For each band. `steps` are the sums without loss, from the highest bitrate to the lowest."""
    whole = difference(steps[-1], steps[0])[1, :, S] > 0
    for higher, lower in zip(steps, steps[1:], strict=False):
        found = difference(lower, higher)[:, :, S]
        whole &= np.isfinite(found).all(axis=0) & (found[2] >= 0)
    return dict(zip(BANDS, whole.tolist(), strict=True))


def check_5(original):
    """100 ms of each 2 s silent, at each of the 20 places, next to silence everywhere."""
    sound = original.speech.sound
    piece = np.arange(len(sound)) // (10 * FRAME) % 20
    some = np.mean([average(original.compare(np.where(piece == place, 0, sound))) for place in range(20)], axis=0)
    share = (some / average(original.compare(np.zeros(len(sound)))) * 20)[:, [L, S]]
    return bool(((share >= 0.80) & (share <= 1.01)).all())


def best_shift(said, heard):
    """How many samples later than `said` it fits best. `heard` begins LONGEST_SHIFT samples earlier and ends so many
    later. How loud it is does not matter."""
    size = len(heard) + len(said)
    fits = np.fft.irfft(np.fft.rfft(heard, size) * np.conj(np.fft.rfft(said, size)), size)[: 2 * LONGEST_SHIFT + 1]
    before = np.concatenate([[0], np.cumsum(heard**2)])
    energy = before[len(said) :][: len(fits)] - before[: len(fits)]
    if energy.min() <= 0:
        return None
    return int(np.argmax(fits / np.sqrt(energy))) - LONGEST_SHIFT


def check_6(speech, heard):
    """Each clip fits best where it is."""
    heard = np.pad(np.asarray(heard, float), (0, max(0, len(speech.sound) - len(heard))) )
    for clip in speech.clips:
        start, end = round(clip["start_s"] * SR), round(clip["end_s"] * SR)
        around = heard[start - LONGEST_SHIFT : end + LONGEST_SHIFT]
        if best_shift(speech.sound[start:end], around) != 0:
            return False
    return True


def other_noise(speech, seed):
    """The speech with white noise in the place of everything above 8 kHz, as loud as that in each piece of S. How loud
    is measured in windows whose middles are at the borders of the frames that are judged."""
    pieces = sorted({edge for edges in BANDS.values() for edge in edges} | {TOP})
    white = np.random.default_rng(seed).standard_normal(len(speech.sound))
    sound = changed(speech, pieces[0], TOP + 1, 0)
    for clip in whole_clips(speech):
        said, length = speech.sound[clip], clip.stop - clip.start
        # From one window before, so that every sample is in two of them.
        starts = np.arange(-1, length // FRAME) * FRAME
        spectrum, frequencies = np.fft.rfft(white[clip]), np.fft.rfftfreq(length, 1 / SR)
        for low, high in zip(pieces, pieces[1:], strict=False):
            inside = (frequencies >= low) & (frequencies < high + (high == TOP))
            noise = np.fft.irfft(np.where(inside, spectrum, 0), length)
            wanted, has = (powers(each, [[low, high]], starts)[0][:, 0] for each in (said, noise))
            gains = np.sqrt(wanted / np.where(has > 0, has, np.inf))
            curve = np.zeros(length + 2 * WINDOW)
            for start, gain in zip(starts + WINDOW, gains, strict=True):
                curve[start : start + WINDOW] += gain * window()
            sound[clip] += curve[WINDOW : WINDOW + length] * noise
    return sound


def check_8(original):
    """L, S and T of one noise next to another that sounds the same, each good or not. And the numbers of one of them
    next to the original, which have no say.

    None is good if any two of the three are the same sound, because then nothing was compared."""
    one, other = (other_noise(original.speech, seed) for seed in (1, 2))
    found, *next_to_original = (average(sums) for sums in (
        original.instead(one).compare(other), original.compare(one), original.compare(other)))
    # Of single frames, where two noises are never alike. What is left of the same sound is rounding.
    apart = all((each[:, MEASURES.index("S of frames")] > 1e-6).all() for each in (found, *next_to_original))
    limits = {"L": 0.25, "S": 0.25, "T": 0.1}
    good = {name: bool(apart and (found[:, MEASURES.index(name)] <= most).all()) for name, most in limits.items()}
    return good, next_to_original[0]


def check_9(original):
    """20 ms of each 200 ms silent, from 5 ms after the border of a frame."""
    sound = original.speech.sound
    hole = (np.arange(len(sound)) - FRAME // 2) % (20 * FRAME) < 2 * FRAME
    found = average(original.compare(np.where(hole, 0, sound)))
    return bool((found[:, T] >= 4).all() and (found[:, [L, S]] >= 0.5).all())
