"""Tries what belongs to above-8-khz.md on sound that is made up, with something wrong on purpose each time.

    python test_above.py [NAME...]

Needs numpy and soundfile. It never decodes anything: what a listener hears is the made-up sound with noise. So it says
nothing about X34 or MX34. ViSQOL is replaced too."""

import contextlib
import functools
import io
import json
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

import above
import above_checks
import above_run
import above_visqol
import exam
import loud
import made_up
import numpy as np
import soundfile as sf

SAMPLES, CLIPS = made_up.sound()
SENT = made_up.sent(SAMPLES)
SPEECH = above.Speech(SAMPLES, CLIPS)
ORIGINAL = above.Original(SPEECH, SENT)
TESTS = {}


def test(function):
    TESTS[function.__name__] = function
    return function


def fails(kind, function, *arguments):
    try:
        function(*arguments)
    except kind as error:
        return str(error)
    raise AssertionError("it was accepted")


def never(*_):
    raise AssertionError("it began")


class Wrong:
    """The original with another measure: `change` gets the sound and returns other sound."""

    def __init__(self, change):
        self.speech, self.change = SPEECH, change

    def frames(self):
        return ORIGINAL.frames()

    def compare(self, heard):
        return ORIGINAL.compare(self.change(heard))


@test
def the_checks_of_the_measure():
    for check in (above_checks.check_1, above_checks.check_2, above_checks.check_3, above_checks.check_5,
                  above_checks.check_9):
        assert check(ORIGINAL), check.__name__
    noise = 3e-3 * np.random.default_rng(2).standard_normal(len(SAMPLES))
    assert not above_checks.check_1(Wrong(lambda sound: sound + 1e-9 * noise))
    assert not above_checks.check_2(Wrong(lambda sound: sound + noise))
    assert not above_checks.check_2(Wrong(lambda sound: sound * 1.05))
    assert not above_checks.check_3(Wrong(lambda sound: sound + 3 * noise))
    # Does not see a short silence, or sees it twice as long.
    assert not above_checks.check_5(Wrong(lambda sound: SAMPLES if sound.any() else sound))
    assert not above_checks.check_5(Wrong(lambda sound: np.where(np.roll(sound, 4800) == 0, 0, sound)))
    # Does not see holes.
    assert not above_checks.check_9(Wrong(lambda sound: np.where(sound == 0, SAMPLES, sound)))
    # Always 1.4 dB too soft is enough for L and S, and no frame is far off.
    assert not above_checks.check_9(Wrong(lambda _: SAMPLES * 0.85))


@test
def check_3_forgives_a_little_only_next_to_the_cut():
    for place, value, expected in ((0, 95, True), (0, 94.9, False), (1, 99, True), (1, 98.9, False), (2, 98.9, False)):
        found = np.array([[20.0, 20, 100, 20, 20, 20]] * 3)
        found[place, 2] = value
        with patch.object(above_checks, "average", lambda _, found=found: found), \
                patch.object(above_checks, "BANDS", {"8-12": above.BANDS["8-12"]}):
            assert above_checks.check_3(ORIGINAL) == expected, (place, value)


@test
def blocks_of_40():
    for count, sizes in ((1, [1]), (39, [39]), (40, [40]), (79, [79]), (80, [40, 40]), (125, [40, 40, 45])):
        rows = np.random.default_rng(count).normal(0.3, 2, (count, 3))
        starts = np.cumsum([0, *sizes])
        expected = sum(size * np.sqrt((rows[a : a + size].mean(axis=0) ** 2).mean())
                       for a, size in zip(starts, sizes, strict=False))
        assert np.isclose(above.in_blocks(rows), expected), count
    assert above.in_blocks(np.empty((0, 3))) == 0
    # Too loud and too soft cancel out within a block, and not between two.
    assert above.in_blocks(np.repeat([[2.0], [-2.0]], 20, axis=0)) == 0
    assert above.in_blocks(np.repeat([[2.0], [-2.0]], 40, axis=0)) == 160


@test
def what_the_second_rule_changes():
    """The numbers behind it are in the page. L and S of single frames are the first rule."""
    def of(sound):
        return above.average(ORIGINAL.compare(sound))

    noise = of(above_checks.other_noise(SPEECH, 1))
    assert (noise[:, 4] > 0.5).all() and (noise[:, 5] > 0.8).all() and (noise[:, :2] < 0.25).all(), noise
    # It no longer sees 2 dB up and down each 50 ms.
    swings = of(SAMPLES * 10 ** (np.where(np.arange(len(SAMPLES)) // 2400 % 2, 2, -2) / 20))
    assert (swings[:, 4:] > 1.5).all() and (swings[:, :2] < 0.25).all(), swings
    # What is always too soft counts as before.
    softer = of(SAMPLES * 10 ** (-1 / 20))
    assert np.allclose(softer[:, 0], softer[:, 4]) and (softer[:, 0] > 0.8).all(), softer
    # An error of -15 dB, as from a coder with enough bits, next to noise in the place of the sound.
    filled = above_checks.other_noise(SPEECH, 7) - above_checks.changed(SPEECH, 8000, 24001, 0)
    more = noise - of(SPEECH.sound + 10 ** (-15 / 20) * filled)
    assert (more[:, 4] > 0.3).all() and (more[:, 5] > 0.5).all() and (np.abs(more[:, :2]) < 0.15).all(), more


@test
def the_page_by_hand():
    """All of it once more for one speaker, with the numbers of the page and without anything of above.py."""
    speaker, clip = 3, CLIPS[3]
    rng = np.random.default_rng(6)
    heard = SAMPLES * np.repeat(rng.uniform(0.2, 1.5, len(SPEECH.who)), 480) + 2e-3 * rng.standard_normal(len(SAMPLES))
    hann = np.sin(np.pi * np.arange(960) / 960) ** 2

    def steps(sound, frame):
        return np.abs(np.fft.fft(sound[frame * 480 - 240 :][:960] * hann)) ** 2

    def between(spectrum, low, high):
        return sum(spectrum[step] for step in range(480) if low <= step * 50 < high)

    inside = [n for n in range(len(SPEECH.who)) if clip["start_s"] * 100 <= n <= clip["end_s"] * 100]
    was, new = ({n: steps(sound.astype(float), n) for n in inside} for sound in (SAMPLES, heard))
    sent, quiet = set(SENT.tolist()), []
    for n in inside:
        zeros = "".join("1" if sample == 0 else "0" for sample in SAMPLES[n * 480 - 720 :][:1920])
        if n not in sent and "1" * 48 not in zeros:
            quiet.append(n)
    assert len(quiet) >= 100
    sums = ORIGINAL.compare(heard)[:, speaker]
    pieces = [8000, 9000, 10000, 11000, 12000], [12000, 13350, 14650, 16000], [16000, 18000, 20000]
    for band, edges in enumerate(pieces):
        fine = list(range(edges[0], edges[-1] + 500, 500))
        levels, shapes, fines = [], [], []
        noise = {pair: np.mean([between(was[n], *pair) for n in quiet])
                 for each in (edges, fine, [edges[0], edges[-1]]) for pair in zip(each, each[1:], strict=False)}

        def far(n, *pair, noise=noise):
            return 10 * np.log10((between(new[n], *pair) + noise[pair]) / (between(was[n], *pair) + noise[pair]))

        whole = edges[0], edges[-1]
        for n in inside:
            if n not in sent or 10 * np.log10(between(was[n], *whole) / noise[whole]) < 10:
                continue
            levels.append([far(n, *whole)])
            shapes.append([far(n, *pair) for pair in zip(edges, edges[1:], strict=False)])
            fines.append([far(n, *pair) for pair in zip(fine, fine[1:], strict=False)])
        count = len(levels)
        ends = [40 * number for number in range(count // 40)] + [count]

        def blocks(rows, ends=ends):
            each = (rows[a:b] for a, b in zip(ends, ends[1:], strict=False))
            return sum(len(rows) * np.sqrt(np.mean(np.mean(rows, axis=0) ** 2)) for rows in each)

        expected = [blocks(levels), blocks(shapes), sum(abs(level) > 6 for [level] in levels), blocks(fines),
                    sum(abs(level) for [level] in levels), sum(np.sqrt(np.mean(np.square(row))) for row in shapes),
                    count]
        assert np.allclose(sums[band], expected) and expected[2] > 10 and count > 80, (sums[band], expected)


@test
def a_step_belongs_to_one_band():
    time = np.arange(48000) / 48000
    for tone, band in ((11950, 0), (12000, 1), (15950, 1), (16000, 2)):
        found = [each.sum() for each in above.powers(np.sin(2 * np.pi * tone * time), above.all_borders()[:3])]
        assert np.argmax(found) == band, tone
    assert above.powers(np.ones(48000), [[0, 24000]])[0].shape == (100, 1)
    assert np.allclose(above.window()[:480] + above.window()[480:], 1)


@test
def the_middle_of_the_window_is_that_of_the_frame():
    sound = np.zeros(48000)
    sound[10 * 480 + 240] = 1
    found = above.powers(sound, [[8000, 12000]])[0][:, 0]
    assert np.argmax(found) == 10 and np.isclose(found[9], found[11])


@test
def frames_near_added_silence_are_no_noise():
    sound = np.ones(480 * 20)
    sound[480 * 10 : 480 * 10 + 48] = 0
    # The window of a frame begins 240 samples before it, and 10 ms more count.
    assert np.flatnonzero(above.near_zeros(sound)).tolist() == [8, 9, 10, 11]
    sound[480 * 10] = 1
    assert not above.near_zeros(sound).any()


@test
def who_has_too_little_noise_gets_that_of_the_others():
    first = SPEECH.who == 0
    quiet = np.flatnonzero(ORIGINAL.quiet & first)
    few = above.Original(SPEECH, np.concatenate([SENT, quiet[: len(quiet) - 99]]))
    assert few.noises[0] == 99 and not few.has_noise[0] and few.has_noise[1:].all()
    assert np.allclose(few.noise[0][0], np.median(few.noise[0][1:], axis=0))
    enough = above.Original(SPEECH, np.concatenate([SENT, quiet[: len(quiet) - 100]]))
    assert enough.has_noise.all()
    # Without any noise nothing counts, and so nothing is judged.
    none = above.Original(SPEECH, np.arange(len(SPEECH.who)))
    assert not none.frames().any() and above.judged(none.frames()) == []


@test
def eight_speakers_fill_a_band():
    counts = np.full((3, 10), 1000)
    counts[0, :2], counts[1, :3] = 999, 999
    assert above.judged(counts) == ["8-12", "16-20"]


@test
def kinds_of_frames_add_up():
    kinds = np.random.default_rng(1).integers(0, 5, len(SPEECH.who))
    heard = SAMPLES * 1.5
    apart, together = ORIGINAL.by_kind(heard, kinds), ORIGINAL.compare(heard)
    assert np.allclose(apart.sum(axis=1), together[..., [4, 5, 2, 6]]) and (apart[..., -1].sum(axis=2) > 0).all()
    rows = [[0, 0, 1, [], True, False], [1, 1, 0, [], True, True], [2, 2, 0, [], True, True],
            [3, 3, 0, [], True, False], [4, 3, 0, [], True, True]]
    assert above_run.kinds(rows, 5).tolist() == [3, 4, 2, 0, 1]


def numbers(value, spread=0.0, seed=1):
    """Sums in which the average of every measure is `value`, and each speaker is off by chance."""
    sums = np.zeros((3, 10, 7))
    sums[..., -1] = np.arange(1000, 2000, 100)
    off = np.random.default_rng(seed).standard_normal((3, 10, 6))
    off -= np.average(off, axis=1, weights=np.arange(1000, 2000, 100))[:, None]
    each = value + spread * off / off.std(axis=1, keepdims=True)
    # T is in percentage points.
    sums[..., :-1] = each * [1, 1, 0.01, 1, 1, 1] * sums[..., -1:]
    return sums


@test
def the_interval_is_that_of_the_exam():
    a, b = numbers(2, 0.5), numbers(1, 0.3, 2)
    mean, low, high = above.difference(a, b)[:, 1, 1]
    lists = [{str(who): [sums[1, who, 1], sums[1, who, -1]] for who in range(10)} for sums in (a, b)]
    with patch.object(loud, "LIMITS", [6]):
        expected = np.array(loud.difference(*lists, 6)) / loud.MINUTE
    assert np.allclose([mean, low, high], expected)
    b[0, 0, -1] += 1
    fails(ValueError, above.difference, a, b)


@test
def check_4_for_each_band():
    def good(*steps):
        return list(above_checks.check_4(steps).values())

    steps = [numbers(value, 0.1, seed) for seed, value in enumerate((1, 2, 3, 4))]
    assert good(*steps) == [True] * 3
    # A step that surely goes down.
    assert good(steps[0], steps[2], steps[1], steps[3]) == [False] * 3
    # One that goes down by chance, or stays the same, is no fault.
    assert good(numbers(1), numbers(3), numbers(2.95, 0.5), numbers(4)) == [True] * 3
    assert good(numbers(1), numbers(1), numbers(1), numbers(2)) == [True] * 3
    # The lowest is above the highest on average, but not for certain.
    assert good(numbers(1), numbers(1), numbers(1), numbers(1.05, 0.5)) == [False] * 3
    # Without any frame that counts there is no number, and that is not good. The first and the last do not tell.
    broken = [each.copy() for each in steps]
    broken[1][0, 0, 1] = np.nan
    assert good(*broken) == [False, True, True]
    one_band = [each.copy() for each in steps]
    one_band[3][1] = steps[0][1]
    assert not good(*one_band)[1] and good(*one_band)[0] and good(*one_band)[2]


@test
def check_6_sees_one_sample():
    assert above_checks.check_6(SPEECH, SAMPLES * 0.5)
    assert above_checks.check_6(SPEECH, SAMPLES + 3e-3 * np.random.default_rng(3).standard_normal(len(SAMPLES)))
    for shift in (1, -1, 480, -480):
        assert not above_checks.check_6(SPEECH, np.roll(SAMPLES, shift)), shift
    one = SAMPLES.copy()
    start, end = (round(CLIPS[4][name] * 48000) for name in ("start_s", "end_s"))
    one[start - 1 : end - 1] = SAMPLES[start:end]
    assert not above_checks.check_6(SPEECH, one)
    assert not above_checks.check_6(SPEECH, np.zeros(len(SAMPLES)))


@test
def check_8_puts_noise_as_loud_as_the_original():
    noise = above_checks.other_noise(SPEECH, 1)
    [low, *_], [low_was, *_] = (above.powers(sound, [[100, 7000]]) for sound in (noise, SPEECH.sound))
    counts = ORIGINAL.counting[0]
    assert np.allclose(low[counts], low_was[counts], rtol=1e-3)
    # In the windows where it was measured it is as loud, but for what the two windows next to it change.
    between = np.arange(len(SPEECH.who)) * 480
    for edges in above.BANDS.values():
        [new], [was] = (above.powers(sound, [edges], between) for sound in (noise, SPEECH.sound))
        ratio = 10 * np.log10(new[counts].mean(axis=0) / was[counts].mean(axis=0))
        assert (np.abs(ratio) < 0.5).all(), ratio


@test
def check_8_compares_two_noises():
    good, next_to_original = above_checks.check_8(ORIGINAL)
    assert good == {"L": True, "S": True, "T": True} and next_to_original.shape == (3, 6)
    one = above_checks.other_noise(SPEECH, 1)
    assert not np.allclose(one, above_checks.other_noise(SPEECH, 2))
    # The frames and the noise of the original stay, and only what is compared with is another.
    other = ORIGINAL.instead(one)
    assert not other.compare(one)[..., :-1].any() and ORIGINAL.compare(one)[..., 0].all()
    assert np.array_equal(other.frames(), ORIGINAL.frames()) and ORIGINAL.speech is SPEECH

    def found(second):
        with patch.object(above_checks, "other_noise", lambda _, seed: one if seed == 1 else second):
            return "".join(name for name, each in above_checks.check_8(ORIGINAL)[0].items() if each)

    noisy = other.speech

    def tilted(decibels):
        """Pieces that are off against each other: the level of the band is about right and its shape is not."""
        sound = one.copy()
        for low, high, sign in ((8000, 10000, 1), (10000, 12000, -1), (12000, 14000, 1), (14000, 16000, -1),
                                (16000, 18000, 1), (18000, 20000, -1)):
            sound += above_checks.changed(noisy, low, high, 10 ** (sign * decibels / 20)) - one
        return sound

    assert found(tilted(0.4)) == "LT"
    assert found(above_checks.changed(noisy, 8000, 24001, 10 ** (0.2 / 20))) == "LST"
    assert found(above_checks.changed(noisy, 8000, 24001, 10 ** (0.3 / 20))) == "T"
    # It is about the two noises and not about the original, from which both of these are far off.
    with patch.object(above_checks, "other_noise", lambda _, seed: SPEECH.sound * (2 + 0.02 * seed)):
        good, next_to_original = above_checks.check_8(ORIGINAL)
        assert all(good.values()) and (next_to_original[:, 0] > 5).all()
    # 20 ms in each 2 s: that is 0.5% of the frames or more.
    assert "T" not in found(np.where(np.arange(len(SAMPLES)) % 96000 < 960, 0, one))


@test
def check_8_wants_three_sounds():
    """With two that are the same, but for rounding, nothing was compared."""
    one, said = above_checks.other_noise(SPEECH, 1), SPEECH.sound
    for first, second in ((one, one), (one, one * (1 + 1e-12)), (said, one), (one, said)):
        with patch.object(above_checks, "other_noise", lambda _, seed, both=(first, second): both[seed - 1]):
            assert not any(above_checks.check_8(ORIGINAL)[0].values())


NAMES = ["N3-3", "N4"]


def decided(value=0.0, listener="X34", band=None, measure=None, spread=0.0, bands=tuple(above.BANDS), not_good=(),
            worse=()):
    """The outcome when a listener is `value` above M72 on N4, in one band or measure or in all."""
    mumble = {loss: numbers(5) for loss in NAMES}
    sides = {name: {loss: numbers(5) for loss in NAMES} for name in ("X34", "MX34")}
    other = numbers(5 + value, spread)
    place = slice(None) if band is None else band, slice(None), slice(None) if measure is None else measure
    sides[listener]["N4"][place] = other[place]
    return above.decide(sides, mumble, list(bands), list(not_good), list(worse))[0]


@test
def the_rule():
    assert decided() == decided(-3) == decided(0.49) == "passed"
    for listener in ("X34", "MX34"):
        for band in range(3):
            for measure, margin in enumerate((0.5, 0.5, 1.0)):
                assert decided(margin - 0.01, listener, band, measure) == "passed"
                assert decided(margin + 0.01, listener, band, measure) == "not passed", (listener, band, measure)
                # The average is right and the end of the interval is not.
                assert decided(margin - 0.2, listener, band, measure, 0.6) == "undecided", (listener, band, measure)
    # S in pieces of 500 Hz has no say, and neither have single frames.
    assert decided(9, measure=3) == decided(9, measure=4) == decided(9, measure=5) == "passed"
    assert decided(9, band=1, bands=("8-12", "16-20")) == "passed"
    assert decided(9, bands=()) == "undecided"
    for check in above_run.CHECKS:
        about_s = check in ("4 8-12", "4 12-16", "4 16-20", "8 S")
        assert decided(not_good=[check]) == ("passed" if about_s else "undecided"), check
        assert decided(9, measure=0, not_good=[check]) == ("not passed" if about_s else "undecided"), check
    assert decided(9, measure=1, not_good=["8 S"]) == "passed"
    # Check 4 takes S out in its own band only.
    assert decided(9, band=0, measure=1, not_good=["4 8-12"]) == "passed"
    assert decided(9, band=1, measure=1, not_good=["4 8-12"]) == "not passed"
    assert decided(9, measure=1, not_good=["4 8-12", "4 12-16", "4 16-20"]) == "passed"
    assert decided(worse=["X34 on N4"]) == "undecided"
    assert decided(9, worse=["X34 on N4"]) == "not passed"
    assert len(above.decide({"X34": {"N4": numbers(1)}}, {"N4": numbers(1)}, ["8-12"], [], [])[2]) == 3


@test
def what_is_missing_gives_no_outcome():
    whole = {loss: numbers(5) for loss in NAMES}
    fails(ValueError, above.decide, {"X34": {"N4": numbers(5)}}, whole, ["8-12"], [], [])
    broken = {loss: numbers(5) for loss in NAMES}
    for value in (np.nan, np.inf, -np.inf):
        broken["N4"][0, 0, 0] = value
        # Unless it is above the margin somewhere else, because that is a no in any case.
        outcome, why, _ = above.decide({"X34": broken}, whole, ["8-12"], [], [])
        assert outcome == "not passed" if value == np.inf else (outcome, why[:4]) == ("undecided", "1 of"), value
        broken["N4"][0, :, 1] += 9000
        assert above.decide({"X34": broken}, whole, ["8-12"], [], [])[0] == "not passed"
        broken["N4"][0, :, 1] -= 9000
    broken["N4"][0, 0] = [1, 1, 1, 1, 1, 1, 7]
    fails(ValueError, above.decide, {"X34": broken}, whole, ["8-12"], [], [])


@test
def the_second_witness():
    clips = [{"speaker": str(number % 10)} for number in range(20)]
    flat = [[4.0] * 20]
    lower = [[4.0 - 0.11 - 0.001 * (number % 7) for number in range(20)]]
    assert above_visqol.against({"X34": {"N4": lower}, "MX34": {"N4": flat}}, {"N4": flat}, clips) == ["X34 on N4"]
    # As much lower, but not for certain.
    apart = [[4.0 - (1.5 if number % 10 == 0 else 0) for number in range(20)]]
    assert above_visqol.against({"X34": {"N4": apart}}, {"N4": flat}, clips) == []
    steps = [[value] * 20 for value in (4.0, 3.9, 3.8, 3.7)]
    assert above_visqol.may_speak(steps, [4.7] * 20, [4.59] * 20, clips)
    assert not above_visqol.may_speak(steps, [4.7] * 20, [4.61] * 20, clips)
    assert not above_visqol.may_speak([steps[0], steps[2], steps[1], steps[3]], [4.7] * 20, [4.0] * 20, clips)
    # A step that stays the same or goes up by chance is no fault, if the last is below the first for certain.
    by_chance = [3.9 + (0.3 if number % 10 == 0 else -0.01) for number in range(20)]
    assert above_visqol.may_speak([steps[0], steps[1], by_chance, steps[3]], [4.7] * 20, [4.0] * 20, clips)
    lower = [4.0 - (0.3 if number % 10 == 0 else -0.01) for number in range(20)]
    assert not above_visqol.may_speak([steps[0], steps[0], steps[0], lower], [4.7] * 20, [4.0] * 20, clips)
    fails(ValueError, above_visqol.more, flat * 2, flat, clips)


@test
def a_score_that_is_no_number():
    clips = [{"speaker": str(number % 10)} for number in range(20)]
    flat, holes = [4.0] * 20, [4.0] * 19 + [float("nan")]
    for sides in (([holes], [flat]), ([flat], [holes]), ([[np.inf] * 20], [[np.inf] * 20])):
        a, b = sides
        assert above_visqol.against({"MX34": {"N4": a}}, {"N4": b}, clips) == ["MX34 on N4 is no number"]
    assert decided(worse=["MX34 on N4 is no number"]) == "undecided"
    steps = [[value] * 20 for value in (4.0, 3.9, 3.8, 3.7)]
    all_of_it = [*steps, [4.7] * 20, [4.0] * 20]
    assert above_visqol.may_speak(all_of_it[:4], *all_of_it[4:], clips)
    for place in range(6):
        for value in (np.nan, np.inf):
            broken = [each if number != place else [*each[:-1], value] for number, each in enumerate(all_of_it)]
            assert not above_visqol.may_speak(broken[:4], *broken[4:], clips), (place, value)


@test
def sound_that_was_played_later():
    """A delay that goes from 30 to 50 ms, with a coder of 2.5 ms. The first callback comes after 3 ms."""
    rng, count = np.random.default_rng(4), 200
    said = rng.standard_normal(count * 480)
    played = np.zeros(len(said) + 48000)
    delays = []
    for number in range(count):
        late = 30 if number < 100 else 50
        end = (number + 1) / 100
        delays.append((end + late / 1000, late))
        played[number * 480 + late * 48 + 120 - 144 :][:480] = said[number * 480 :][:480]
    # The time in the log is that of the coder's output, so the sound in a callback began 2.5 ms earlier.
    starts = above_run.places_in(2.5, np.array(delays, float), 0.003, count)
    [was], [found] = above.powers(said, [[8000, 12000]]), above.powers(played, [[8000, 12000]], starts)
    whole = np.r_[1:98, 102:198]
    assert np.allclose(found[whole], was[whole])


def played(ends, late, codec=2.5):
    """A log with callbacks that end at `ends` seconds and are `late` ms behind."""
    return codec, np.array([(end, each) for end, each in zip(ends, late, strict=True)], float)


@test
def frames_that_were_skipped_or_repeated():
    sent = np.arange(100)

    def places(late, missing=(), sent=sent):
        late = np.broadcast_to(late, 110)
        # The delay is that at the end of the callback, and the callbacks come at whole times.
        log = [(number / 100, each) for number, each in enumerate(late, 1) if number not in missing]
        found = above_run.out_of_place(*played(*zip(*log, strict=True)), sent, 120)
        return [np.flatnonzero(each).tolist() for each in found]

    # A frame has its window from 2.5 ms before what the coder gives for it until 17.5 ms after.
    late = np.full(110, 20.0)
    assert places(late) == [[], []]
    # Rounding of the log is no change.
    assert places(late + np.random.default_rng(1).uniform(-0.006, 0.006, 110)) == [[], []]
    # From the callback that ends at 0.51 s on 5 ms sooner: what was said from 0.48 to 0.495 s played in 10 ms.
    late[50:] = 15
    assert places(late) == [[47, 48, 49], []]
    # And 5 ms later: from 0.475 s to 0.485 again or something in between.
    late[50:] = 25
    assert places(late) == [[], [46, 47, 48]]
    # 10 ms of something that has no place, so that callback is not in the log.
    late[50:] = 30
    assert places(late, missing=[51]) == [[], [47, 48, 49]]
    # Callbacks that are not in the log with the same delay after it were silent.
    assert places(np.full(110, 20.0), missing=range(40, 50)) == [[], []]
    # Then nobody knows where in time the silence was.
    late = np.where(np.arange(1, 111) < 50, 20.0, 25.0)
    assert places(late, missing=range(40, 50)) == [[*range(36, 47)], []]
    # In a pause between two pieces that were sent the delay may change.
    apart = np.r_[0:30, 60:100]
    for new in (15.0, 25.0):
        late = np.where(np.arange(1, 111) < 50, 20.0, new)
        pause = [number for number in range(1, 111) if 32 < number <= 60 + new // 10]
        assert places(late, pause, apart) == [[], []], new
    # The first 20 ms of a piece never played, and neither did the end of the last.
    late = np.full(110, 20.0)
    assert places(np.where(np.arange(1, 111) < 50, 30.0, 20.0), range(34, 65), apart) == [[60, 61, 62], []]
    assert places(late, range(100, 111)) == [[96, 97, 98, 99], []]


@test
def the_report_with_playout_leaves_them_out():
    """X34 skips 5 ms in the middle of a clip, and M72 repeats 5 ms in another. Everything else is as it was said."""
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        run = Pretend(work)
        places_of = {name: int(CLIPS[number]["start_s"] * 100) + 200 for name, number in (("X34", 2), ("M72", 5))}

        def simulator(command, text):
            assert text and command[command.index("--runs") + 1] == "2" and command[-1].endswith("N5.json")
            out = Path(command[command.index("--out") + 1])
            out.mkdir(parents=True)
            cell = out.name
            for call in range(2):
                number, count = np.arange(len(SAMPLES) // 480), len(SAMPLES) // 480
                late = np.where(number >= places_of[cell], 15 if cell == "X34" else 25, 20)
                heard = np.zeros((len(SAMPLES) + 4800, 2), "float32")
                for callback in range(3, count):
                    end = (callback + 1) * 480 - late[callback] * 48
                    heard[callback * 480 : (callback + 1) * 480, 1] = SAMPLES[end - 480 : end]
                # The file begins with the first callback, and the first is here after 0.
                sf.write(out / f"N5.x.{call}.wav", heard, 48000, subtype="FLOAT")
                lines = [f"{(each + 1) / 100:.4f}\t0\tDelay {late[each]:.2f}\n" for each in range(3, count)]
                (out / f"N5.x.{call}.log").write_text("".join(["0.0000\t0\tCodec 0.00\n", *lines]))
            return "\n".join(json.dumps({"run": each, "phase_us": 0}) for each in (0, 1, None))

        with patch.object(above_run, "LOSSES", {"N5": 2}), \
                patch.object(above_run.subprocess, "check_output", simulator):
            assert "closed" in fails(PermissionError, above_run.with_playout, run, "N5")
            run.open = True
            sums, counts = above_run.with_playout(run, "N5")
        assert not (work / "played").exists()
        whole, skipped, repeated, skipped_by_mumble, repeated_by_mumble, left_out = counts
        assert skipped == 2 * 3 and repeated_by_mumble == 2 * 2 and left_out == 2 * 5, counts
        assert repeated == skipped_by_mumble == 0 and whole > 2 * ORIGINAL.counting[0].sum() - 1, counts
        # With them there would be frames that are far off.
        for each in sums.values():
            assert (each[..., 2] == 0).all() and np.allclose(each[..., 4], 0, atol=0.1), each[..., 4]
        above.difference(sums["X34"], sums["M72"])


# What is wrong with the sound of each cell in the runs below.
FAULTS = {"A72": 1e-4, "M72": 2e-4, "A48": 4e-4, "E34": 8e-4, "A24": 2e-3, "X34": 2e-4, "MX34": 2e-4}


@functools.cache
def speech_file():
    """Made once, because the time is in it."""
    made = io.BytesIO()
    sf.write(made, SAMPLES, 48000, format="WAV", subtype="FLOAT")
    return made.getvalue()


class PretendWitness:
    """More noise is a lower score."""

    def scores(self, heard):
        fault = np.mean((heard[: len(SAMPLES)] - SAMPLES) ** 2) ** 0.5
        return [4.7 - 20 * float(fault) - 1e-6 * number for number in range(len(CLIPS))]


class Pretend(above_run.Run):
    """Everything of the runner but the coder, the simulator, ViSQOL and the speech."""

    def __init__(self, work, faults=None, clips=CLIPS, make="AMD"):
        self.faults, self.given = FAULTS | (faults or {}), clips
        (work / "traces").mkdir(exist_ok=True)
        for seed in above_run.SEEDS:
            periods = [{"start_ms": 0, "loss": 0.05}]
            trace = {"name": f"N3-5-{seed}", "description": "Random loss of 5%.", "periods": periods}
            (work / "traces" / f"N3-5-{seed}.json").write_text(json.dumps(trace))
        real = above_run.digest
        # There are no programs.
        with patch.object(above_run, "digest", lambda *paths: real(*filter(Path.exists, map(Path, paths)))), \
                patch.object(above_run, "Witness", lambda *_: PretendWitness()), \
                patch.object(above_run, "get_speech", lambda *_: None):
            (work / "above-speech.wav").write_bytes(speech_file())
            (work / "above-speech.json").write_text(json.dumps({"clips": self.given}))
            super().__init__(Path("none"), work, make)

    def code(self):
        return "code"

    def rows(self, cell, trace, call=0, sound=None):
        if sound:
            rng = np.random.default_rng([ord(letter) for letter in cell + trace] + [call])
            noise = rng.standard_normal((len(SAMPLES), 2)) * self.faults[cell]
            sf.write(sound, SAMPLES[:, None] + noise, 48000, subtype="FLOAT")
        copies = cell in ("X34", "MX34", "E34")
        return [[int(number), 3, 0, [-3.0] * 9, True, copies] for number in SENT]


@contextlib.contextmanager
def smaller(work):
    """Fewer draws, less speech in each band, and an exam that these rows are from, on two makes."""
    (work / "results").mkdir(exist_ok=True)
    known = {"loud": [], "aside": []}
    for cell in ("A72", "X34"):
        rows = Pretend.rows(None, cell, "N4-101")
        about = {"cell": cell, "trace": "N4", "draw": 0}
        on = {row[0] for row in rows}
        known["loud"].append(about | {"speakers": exam.counted(rows, CLIPS), "frames": exam.frames_of(rows, CLIPS),
                                      "finite": True})
        known["aside"].append(about | {"behind": exam.behind(rows, CLIPS),
                                       "above 8 kHz": exam.above_8_khz(rows, on, CLIPS)})
    (work / "results" / "exam.json").write_text(json.dumps(known))
    makes = {"files": {"AMD": ["X34.N4-101.0"], "Intel": ["A72.N4-101.0"]}}
    (work / "results" / "exam-makes.json").write_text(json.dumps(makes))
    with patch.object(above_run, "LOSSES", {"N3-3": 1, "N5": 2}), patch.object(above, "ENOUGH", 300), \
            patch.object(above_run, "SEEDS", range(101, 102)), patch.object(above_run, "HERE", work), \
            patch.object(above_run, "with_playout",
                         lambda *_: (dict.fromkeys(above_run.PLAYED, numbers(1)), [9, 1, 2, 3, 4, 8])):
        said(above_run.seven, Pretend(work, make="Intel"))
        yield


def said(function, *arguments):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        function(*arguments)
    return out.getvalue()


def written(work):
    return {path.name: path.read_bytes() for path in work.rglob("*.json")}


@test
def nothing_of_x34_leaves_the_first_step():
    """However X34, MX34 and 33.6 kb/s sound, the first step prints and writes the same. Only the numbers of 33.6
    without loss are in a file, for the report."""
    found = []
    for faults in ({}, {"X34": 5e-3, "MX34": 1e-5}, {"X34": 0.0, "MX34": 5e-3}, {"E34": 1e-3}):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            with smaller(work):
                run = Pretend(work, faults)
                text = said(above_run.checks, run)
                files = written(work)
                without = json.loads(files.pop("open.json"))
                steps = without.pop("without loss")
                found.append((text, files, without, steps))
                assert fails(PermissionError, run.sums, "X34", SAMPLES, run.rows("X34", "N4-101"))
                assert fails(PermissionError, run.scores, "MX34", SAMPLES)
                assert fails(PermissionError, run.losses, "X34")
                assert not (work / "sound.wav").exists()
    first = found[0]
    assert "Check 4 8-12: good" in first[0] and "not good" not in first[0], first[0]
    assert all(each[:3] == first[:3] for each in found)
    assert all(each[3] == first[3] for each in found[:3]) and found[3][3] != first[3]
    assert "X34" not in first[0] and "33.6" not in first[0] and set(first[2]) == {"M72", "A72"}


@test
def the_second_step_wants_the_first():
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        with smaller(work):
            run = Pretend(work)
            assert "not done" in fails(SystemExit, above_run.verdict, run, [])
            said(above_run.checks, run)
            assert "nothing" in fails(SystemExit, above_run.verdict, run, ["4"])
            run.made_with = run.made_with | {"code": "other"}
            assert "something else" in fails(SystemExit, above_run.verdict, run, [])
            assert not run.open
            assert "something else" in fails(SystemExit, above_run.verdict, Pretend(work, make="Intel"), [])
            # Another speaker for the first clip, with the same sound.
            other = Pretend(work, clips=[CLIPS[0] | {"speaker": CLIPS[1]["speaker"]}, *CLIPS[1:]])
            assert "something else" in fails(SystemExit, above_run.verdict, other, [])
            outcome = work / "results" / "above-8-khz.json"
            outcome.write_text("{}")
            for step in (lambda run: above_run.verdict(run, []), above_run.checks):
                assert "once" in fails(SystemExit, step, run)
            outcome.unlink()
            # It breaks down in the middle, and then nobody has seen a number.
            run, count = Pretend(work), []

            def breaks(*arguments):
                count.append(arguments)
                if len(count) == 5:
                    raise OSError("no more room")
                return above.Original.compare(ORIGINAL, *arguments[1:])

            out = io.StringIO()
            with contextlib.redirect_stdout(out), patch.object(above.Original, "compare", breaks):
                fails(OSError, above_run.verdict, run, [])
            assert out.getvalue() == "" and not (work / "verdict.json").exists()
            with patch.dict(above_run.os.environ, {"ATTEMPT": "5"}):
                assert "too often" in fails(SystemExit, above_run.verdict, run, [])
            with patch.dict(above_run.os.environ, {"ATTEMPT": "2"}):
                text = said(above_run.verdict, run, [])
            assert text.startswith("Outcome: passed") and "Attempt 2" in text, text
            assert "once" in fails(SystemExit, above_run.verdict, run, [])
            assert "already" in fails(SystemExit, above_run.checks, run)


@test
def the_outcome_of_a_run():
    for faults, wrong, outcome in (({"X34": 2e-2}, [], "not passed"), ({"MX34": 2e-2}, [], "not passed"),
                                   ({}, ["check_9"], "undecided")):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            with smaller(work), contextlib.ExitStack() as stack:
                for name in wrong:
                    stack.enter_context(patch.object(above_checks, name, lambda _: False))
                run = Pretend(work, faults)
                said(above_run.checks, run)
                if wrong:
                    assert "not good, and not named: 9" in fails(SystemExit, above_run.verdict, run, [])
                text = said(above_run.verdict, run, ["9"] if wrong else [])
                assert text.startswith(f"Outcome: {outcome}."), text


@test
def the_first_step_makes_all_frames_again():
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        with smaller(work):
            run = Pretend(work)
            (work / "frames" / "X34.N5.1.json").write_text("[]")
            said(above_run.checks, run)
            assert not list((work / "frames").iterdir())
            (work / "frames" / "A72.N4-101.0.json").write_text("[]")
            said(above_run.seven, Pretend(work, make="Intel"))
            assert not list((work / "frames").iterdir())


@test
def check_10_says_what_differs():
    real = Pretend.rows

    def rows(self, cell, trace, call=0, sound=None):
        """MX34 sends less of the fourth clip in its second draw of N5."""
        found = real(self, cell, trace, call, sound)
        if (cell, trace, call) == ("MX34", "N5", 1):
            return [row for row in found if not 0 <= row[0] - CLIPS[3]["start_s"] * 100 < 150]
        return found

    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        with smaller(work), patch.object(Pretend, "rows", rows):
            text = said(above_run.checks, Pretend(work))
    where = text[text.index("Check 10, where it is another number") : text.index("Check 11, half")]
    lines = [[cell.strip() for cell in line.strip("| ").split("|")] for line in where.splitlines() if "MX34" in line]
    assert "Check 10: not good" in text and "X34 " not in where.replace("MX34 ", "") and lines, text
    for line in lines:
        assert line[:4] == ["MX34", "N5", "1", CLIPS[3]["speaker"]] and int(line[5]) != int(line[6]), line


@test
def check_7_sees_another_number():
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        with smaller(work):
            run = Pretend(work)
            assert above_run.as_in_the_exam(run) == {"X34.N4-101.0": True}
            path = work / "results" / "exam.json"
            for change in (lambda known: known["loud"][1]["speakers"]["made-up-3"].__setitem__(5, 1),
                           lambda known: known["aside"][1]["above 8 kHz"].__setitem__(0, 1.0)):
                was = path.read_text()
                known = json.loads(was)
                change(known)
                path.write_text(json.dumps(known))
                # The log says no more than that it is not good.
                assert said(above_run.seven, run) == "Check 7 on AMD: not good\n"
                assert json.loads((work / "seven.AMD.json").read_text())["same"] == {"X34.N4-101.0": False}
                assert above_run.as_in_the_exam(Pretend(work, make="Intel")) == {"A72.N4-101.0": True}
                path.write_text(was)


@test
def check_7_needs_both_makes():
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        with smaller(work):
            run, path = Pretend(work), work / "seven.Intel.json"
            found = json.loads(path.read_text())
            assert found["same"] == {"A72.N4-101.0": True} and above_run.from_other_makes(run) == found["same"]
            # Then nothing begins, and an older result stays as it is.
            (work / "checks.json").write_text("older")
            for change, why in ((None, "not run on Intel"),
                                ({"made with": found["made with"] | {"programs": "others"}}, "something else"),
                                ({"made with": found["made with"] | {"make": "AMD"}}, "something else"),
                                ({"same": {}}, "other files"),
                                ({"same": found["same"] | {"X34.N4-101.0": True}}, "other files")):
                path.unlink(missing_ok=True)
                if change is not None:
                    path.write_text(json.dumps(found | change))
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    assert why in fails(SystemExit, above_run.checks, run), why
                assert not out.getvalue() and (work / "checks.json").read_text() == "older", why
            # One file that is another one there is enough.
            path.write_text(json.dumps(found | {"same": {"A72.N4-101.0": False}}))
            text = said(above_run.checks, run)
            assert "Check 7: not good" in text and "Check 6: good" in text, text
            assert "A72.N4-101.0" not in text, text
            written_down = json.loads((work / "checks.json").read_text())
            assert written_down["not good"] == ["7"] and written_down["other files in 7"] == ["A72.N4-101.0"]
            assert "not named: 7" in fails(SystemExit, above_run.verdict, run, [])


@test
def each_file_of_the_exam_has_one_make():
    of_make, files = above_run.files_of_the_exam()
    assert {make: len(each) for make, each in of_make.items()} == {"AMD": 36, "Intel": 33} and len(files) == 69
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        with smaller(work):
            run, path = Pretend(work), work / "results" / "exam-makes.json"
            ours, theirs = "X34.N4-101.0", "A72.N4-101.0"
            for amd, intel in (([], [theirs]), ([ours], []), ([ours, theirs], [theirs]), ([ours, ours], [theirs]),
                               ([ours, "M72.N4-101.0"], [theirs]), ([], [])):
                path.write_text(json.dumps({"files": {"AMD": amd, "Intel": intel}}))
                for step in (above_run.checks, above_run.seven):
                    assert "every file of the exam once" in fails(SystemExit, step, run), (amd, intel)


@test
def another_make_computes_nothing():
    def tries(step, make):
        with patch.object(above_run, "Run", never), patch.object(sys, "argv", ["", "HARNESS", "WORK", step]), \
                patch.object(above_run.subprocess, "check_output", lambda command, text: f"{make}\n"):
            return fails((SystemExit, AssertionError), above_run.main)

    for step in ("checks", "verdict"):
        assert tries(step, "AMD") == "it began"
        for make in ("Intel", "other"):
            assert "nothing was computed" in tries(step, make)
    assert tries("seven", "AMD") == tries("seven", "Intel") == "it began"
    assert "nothing was computed" in tries("seven", "other")


@test
def the_speech_is_made_once():
    """A sound file has its time in it, so two of the same samples are two files."""
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        with patch.object(above_run, "digest", lambda *_: ""), patch.object(above_run.Run, "code", lambda _: ""), \
                patch.object(above_run, "get_speech", never):
            assert "there is no speech" in fails(SystemExit, above_run.Run, Path("none"), work, "Intel")
        path = work / "above-speech.wav"
        path.write_bytes(speech_file())
        expected = above_run.hashlib.sha256(SAMPLES.astype("<f4").tobytes()).hexdigest()
        path.with_suffix(".json").write_text(json.dumps({"clips": CLIPS, "sha256": expected}))
        was = above_run.digest(path, path.with_suffix(".json"))
        # On the other machines there is no corpus. `speech` asks for no make.
        harness, nothing = above_run.ROOT / "harness", {"BRMBLE_HARNESS_DATA": str(work / "none")}
        with patch.dict(above_run.os.environ, nothing), \
                patch.object(sys, "argv", ["", str(harness), str(work), "speech"]), \
                patch.object(above_run, "the_make", never):
            for hashed in (expected, "0" * 64):
                with patch.object(above_run, "SPEECH", (hashed, "840", "190")):
                    if hashed == expected:
                        above_run.main()
                    else:
                        fails(above_run.subprocess.CalledProcessError, above_run.main)
                assert above_run.digest(path, path.with_suffix(".json")) == was


@test
def the_losses_of_3_percent():
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        Pretend(work)
        made = json.loads((work / "traces" / "N3-3-105.json").read_text())
        periods = [{"start_ms": 0, "loss": 0.03}]
        assert made == {"name": "N3-3-105", "description": "Random loss of 3%.", "periods": periods}


def main():
    for name in sys.argv[1:] or TESTS:
        TESTS[name]()
        print(f"{name}: good", flush=True)


if __name__ == "__main__":
    main()
