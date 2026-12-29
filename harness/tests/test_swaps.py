"""The second detector for swapped packets: that it is not blind, where it runs, and what it may not change."""

import numpy as np
import pytest
from synth import recording

from brmble_harness import analysis, detect, faults, opus, report, swaps, trials
from brmble_harness.config import limits

LIM = limits()["detectors"]
SR = 48000
MODES = {"as Mumble": None, "as Brmble": opus.RESTRICTED_LOWDELAY}


@pytest.fixture(scope="module")
def speech():
    x, clips = recording(clips=2, clip_seconds=10, seed=2)
    return x, [(s + 0.0065, e + 0.0065) for s, e in clips]


def case_of(speech, mode=None, live=False):
    x, clips = speech
    return faults.Case(x, opus.roundtrip(x, 40000, 10, mode), clips, None, live=live, mode=mode)


@pytest.fixture(autouse=True)
def fresh():
    swaps._baseline.cache_clear()


def low_baseline(a, codec):
    _, power = swaps.left_over(swaps._down(a.deg), swaps._down(a.near)[None])
    base = swaps.baseline(a, codec)[0]
    n = min(len(base), power.shape[1])
    return float(np.median(base[:n][power[0, :n] - a.level > swaps.SPEECH_DB]))


@pytest.mark.parametrize("mode", MODES.values(), ids=MODES)
def test_the_baseline_lies_beside_the_speech_in_both_modes_of_opus(speech, mode):
    """Of sound speech Opus alone explains most, so little is left. Near 0 dB this detector sees nothing at all."""
    case = case_of(speech, mode)
    a = detect.prepare(case.ref, case.deg)
    assert low_baseline(a, case.codec) < -10


@pytest.mark.parametrize("mode", MODES.values(), ids=MODES)
def test_the_look_ahead_of_the_wrong_mode_is_an_error_and_not_silence(speech, monkeypatch, mode):
    """That is how it was blind in recordings of Brmble, and nobody saw it."""
    wrong = 120 if mode is None else 312
    monkeypatch.setattr(opus, "lookahead", lambda *a: wrong)
    case = case_of(speech, mode)
    with pytest.raises(RuntimeError, match="not laid beside its input"):
        swaps.baseline(detect.prepare(case.ref, case.deg), case.codec)


@pytest.mark.parametrize("mode", MODES.values(), ids=MODES)
def test_the_look_ahead_is_that_of_opus(speech, mode):
    case = case_of(speech, mode)
    a = detect.prepare(case.ref, case.deg)
    clear = [d for _, d in a.chirps if d is not None]
    assert clear and np.median(clear) == pytest.approx(1000 * opus.lookahead(40000, mode) / SR, abs=0.1)


@pytest.mark.parametrize("mode", MODES.values(), ids=MODES)
def test_by_itself_it_finds_swapped_packets_and_nothing_in_sound_speech(speech, mode):
    case = case_of(speech, mode)
    case.rng = trials.rng_for("swaps", 1)
    y, marks = faults.FAULTS["swapped_packets_x5"](case)

    def alone(out):
        return swaps.more_mismatches(detect.prepare(case.ref, out), case.codec, LIM[swaps.LIMIT], [])

    assert alone(case.deg) == []
    hits = [any(k["at_s"] - 0.02 <= e["at_s"] <= k["at_s"] + 0.04 for e in alone(y)) for k in marks]
    assert sum(hits) >= 3, hits


def test_it_only_adds_and_names_what_it_adds(speech):
    case = case_of(speech)
    case.rng = trials.rng_for("swaps", 2)
    y, _ = faults.FAULTS["swapped_packets_x5"](case)
    _, one = analysis.analyse(case.ref, y, LIM, case.codec, case.places)
    _, two = analysis.analyse(case.ref, y, LIM, case.codec, case.places, second=True)
    own = [e for e in two["events"] if "left_over_db" in e]
    assert [e for e in two["events"] if e not in own] == one["events"]
    assert two["mismatch_second_only"] == len(own) == two["counts"]["mismatch"] - one["counts"]["mismatch"]
    assert {e["kind"] for e in own} <= {"mismatch"} and all(e["left_over_db"] > LIM[swaps.LIMIT] for e in own)
    first = [e["at_s"] for e in one["events"] if e["kind"] == "mismatch"]
    assert all(abs(e["at_s"] - t) >= swaps.SAME_S for e in own for t in first)
    # Without it nothing in the measures is new. So every other profile gives what it gave.
    changed = {k for k in two if two[k] != one.get(k)}
    assert changed <= {"events", "counts", "mismatch_second_only"} and set(two) - set(one) == {"mismatch_second_only"}


@pytest.mark.parametrize(
    ("codec", "live", "runs"),
    [
        ((40000, 10, None), False, True),
        ((40000, 10, None), True, False),
        ((40000, 10, opus.AUDIO), True, False),  # tuned Mumble, as rig.codec() names it
        ((40000, 10, opus.RESTRICTED_LOWDELAY), True, False),  # Brmble
        ((72000, 10, None), False, False),
        ((40000, 20, None), False, False),
    ],
)
def test_it_runs_behind_our_own_codec_at_40_kbit_with_10_ms_only(speech, codec, live, runs):
    x, clips = speech
    case = faults.Case(x, x, clips, None, *codec[:2], live=live, mode=codec[2])
    assert case.second == runs == swaps.used(codec, live)
    assert swaps.used((40000, 10), live=False)


def test_right_after_a_chirp_only_the_first_detector_counts(speech):
    case = case_of(speech)
    a = detect.prepare(case.ref, case.deg)
    a.deg = np.random.default_rng(0).normal(0, 0.05, len(a.deg))  # wrong everywhere
    t = np.arange(swaps.excess(a, case.codec).shape[1]) / 1000
    judged = (swaps.excess(a, case.codec) > -99).any(0)
    assert judged.any()
    for s, _ in a.ignore:
        assert not judged[(t > s) & (t < s + swaps.AFTER_CHIRP_S - 0.01)].any()


def test_silence_is_no_error(speech):
    x, _ = speech
    for ref, deg in ((x, 0 * x), (0 * x, 0 * x)):
        analysis.analyse(ref, deg, LIM, (40000, 10), detect.KNOWN_PLACE, second=True)


def test_the_report_says_which_mismatches_only_the_second_one_saw():
    clean = {"hours": 1.0, "counts": {"mismatch": 3}}
    r = {"clean": {"codec-40k-10ms": clean | {"mismatch_second_only": 2}, "codec-72k-10ms": clean}, "gates": []}
    r |= {"status": "pass", "seconds": 1, "mode": "", "speakers": 1, "split": "", "recordings": [], "faults": []}
    r |= {"clipping_ladder": {"samples": [], "found_of": {}}, "not_covered": {}, "perceptual": {}}
    text = report.selftest_md(r)
    assert "Mismatches in codec-40k-10ms may not be compared" in text and "2 of these 3" in text
    assert "Mismatches in codec-72k-10ms" not in text


def test_packets_that_differ_are_counted_in_both_sessions():
    """Two sessions can have a run with the same name. One of the two was left out of the sum."""
    bare = {"packets": 10, "worst_db": -5.0, "compared": []}
    runs = [
        {"run": "a", "session": s, "events": [], "bare": bare | {"other": [(1.0, -5.0)] * n}}
        for s, n in (("x", 1), ("y", 3))
    ]
    text = "\n".join(report._beside_opus(runs))
    assert "4 differ by more than -10 dB" in text and "a: 1 packet differs clearly" in text and "a: 3 packets" in text
