"""Every fault on synthetic speech, both as offline audio and spliced into a finished recording.

This proves the wiring on every change. How often faults are found in real speech is measured by the
self-test, not here.
"""

import numpy as np
import pytest
from synth import recording

from brmble_harness import analysis, faults, opus, trials
from brmble_harness.config import limits

SR = 48000
LIM = limits()
RANGES = LIM["ranges"]["codec-40k-10ms"] | {"treble_min_db": -8}  # synthetic treble is not like speech


@pytest.fixture(scope="module", params=[False, True], ids=["offline", "recording"])
def case(request):
    x, clips = recording(clips=2, clip_seconds=10, seed=2)
    clips = [(s + 0.0065, e + 0.0065) for s, e in clips]
    return faults.Case(x, opus.roundtrip(x), clips, None, live=request.param)


# Synthetic speech is shaped noise. Its peaks are so sharp that weak clipping leaves no flat top at all.
NOT_ON_NOISE = {n for n in faults.FAULTS if n.startswith("clipping_word")}


@pytest.mark.parametrize("name", [n for n in faults.FAULTS if n not in trials.INFORMATION | NOT_ON_NOISE])
def test_fault(case, name):
    r = trials.fault_trial(case, name, (0,), LIM["detectors"], RANGES, [])
    assert "skipped" not in r, r
    assert r["found"] == (name not in trials.CONTROLS), r


@pytest.mark.parametrize("name", list(faults.FAULTS))
def test_fault_keeps_the_length_and_can_be_repeated(case, name):
    outputs = []
    for _ in range(2):
        case.rng = trials.rng_for(name, 1)
        y, marks = faults.FAULTS[name](case)
        assert len(y) == len(case.deg)
        assert all(0 < m["at_s"] < len(y) / 48000 for m in marks)
        outputs.append(y)
    assert np.array_equal(*outputs)


def changed(case, name, number=0):
    case.rng = trials.rng_for(name, number)
    y, marks = faults.FAULTS[name](case)
    return y, np.flatnonzero(y != case.deg), marks


@pytest.mark.parametrize("number", range(8))
def test_onset_removes_the_first_60_ms_of_speech_and_nothing_else(case, number):
    y, where, (mark,) = changed(case, "onset_60ms", number)
    k = round(mark["at_s"] * SR)
    assert mark["ms"] == 60 and mark["end_s"] == pytest.approx(mark["at_s"] + 0.06)
    assert not y[k : k + 2880].any()
    assert where.min() >= k and where.max() < k + 2880
    # Silence before it, speech in it: both relative to the active speech of the whole case.
    power = lambda x: 10 * np.log10(np.mean(x**2) + 1e-12) - case.voice_dbfs  # noqa: E731
    assert power(case.voice[k - 200 * 48 : k - 5 * 48]) < -25
    assert power(case.voice[k : k + 2880]) > -20


def test_onset_needs_a_clean_start_of_speech(case):
    """Without a pause before any speech there is nothing to cut off, and that is no trial."""
    rng = np.random.default_rng(0)
    noise = rng.normal(0, 0.05, 5 * SR)
    with pytest.raises(ValueError, match="start"):
        faults.onset_60ms(faults.Case(noise, noise, [(1.0, 4.0)], rng, live=case.live))


def test_clipping_is_as_strong_as_in_the_first_trial(case):
    """2.1% of the samples there (median). It must depend on the speech, not on the peak of a chirp."""
    _, where, _ = changed(case, "clipping")
    speech = np.zeros(len(case.deg), bool)
    for s, e in case.clips:
        speech[int(s * SR) : int(e * SR)] = True
    assert speech[where].all()
    assert 0.01 < len(where) / speech.sum() < 0.05


@pytest.mark.parametrize("name", [n for n in faults.FAULTS if n.startswith("clipping_word")])
def test_weak_clipping_touches_a_few_samples_of_one_word(case, name):
    _, where, (mark,) = changed(case, name)
    assert 1 <= mark["samples"] == len(where) < 600
    assert where[-1] - where[0] <= 200 * 48
    assert mark["at_s"] == pytest.approx(where[0] / SR, abs=1e-4)
    assert mark["end_s"] == pytest.approx(where[-1] / SR, abs=1e-4)


def test_clipping_elsewhere_does_not_count_for_a_word(case):
    case.rng = trials.rng_for("word")
    y, (mark,) = faults._clip_word(case, 6, ())  # synthetic speech has far sharper peaks than a voice
    _, m = analysis.analyse(case.ref, y, LIM["detectors"])
    assert trials.judge("clipping_word_2db", [mark], m, RANGES)[0]
    moved = mark | {"at_s": mark["at_s"] + 0.5, "end_s": mark["end_s"] + 0.5}
    assert not trials.judge("clipping_word_2db", [moved], m, RANGES)[0]


def test_faults_avoid_moments_that_already_had_an_event(case):
    case.rng = trials.rng_for("avoid")
    taken = [t / 2 for t in range(2, 20)]
    k = case.pick(1, 10, avoid=taken, spacing=0.2)[0]
    assert min(abs(k / 48000 - t) for t in taken) > 0.2


def test_fault_without_its_event_is_a_miss(case):
    """The judge must be able to say no: clean audio passed off as damaged."""
    _, m = analysis.analyse(case.ref, case.deg, LIM["detectors"])
    for name in faults.FAULTS:
        if name not in trials.CONTROLS:
            marks = [{"at_s": 5.0, "end_s": 5.1, "ms": 10, "level_db": 0.0, "speech_ms": 1000}]
            assert not trials.judge(name, marks, m, RANGES)[0], name


def test_unmeasurable_is_an_alarm(case):
    """Silence has no delay, drift or gain. None of that may read as fine."""
    _, m = analysis.analyse(case.ref, 0 * case.deg, LIM["detectors"])
    assert {"delay_ms", "drift_ppm", "level_change_db"} <= set(trials.run_alarms(m, RANGES))


@pytest.mark.parametrize("name", list(trials.RUN_FAULTS))
def test_only_a_value_on_the_right_side_finds_a_fault(case, name):
    """No measurement, or one that is wrong the other way, does not show that the fault was seen."""
    _, m = analysis.analyse(case.ref, 0 * case.deg, LIM["detectors"])
    m["bands"]["20400-24000"]["output_db"] = m["stopband_beside_peaks_db"] = m["treble_change_db"] = None
    m["noise_floor_dbfs"] = m["seconds_judged"] = None
    assert not trials.judge(name, [], m | {"seconds_judged": 0, "clip_runs": None}, RANGES)[0]
    wrong = {
        "delay_20ms": {"delay_ms": m["delay_ms"] | {"speech": {"median": -50}}},
        "drift_plus_200ppm": {"drift_ppm": -200},
        "drift_minus_200ppm": {"drift_ppm": 200},
        "quiet_6db": {"level_change_db": 20},
    }.get(name)
    if wrong:
        assert not trials.judge(name, [], m | {"seconds_judged": 20, "clip_runs": 0} | wrong, RANGES)[0]


def test_event_at_another_time_is_a_miss(case):
    case.rng = trials.rng_for("elsewhere")
    y, marks = faults.gap_10ms(case)
    _, m = analysis.analyse(case.ref, y, LIM["detectors"])
    assert trials.judge("gap_10ms", marks, m, RANGES)[0]
    moved = [marks[0] | {"at_s": marks[0]["at_s"] + 0.1}]
    assert not trials.judge("gap_10ms", moved, m, RANGES)[0]


def test_everything_the_specification_lists_is_covered_or_named():
    listed = {
        "gap_10ms", "gap_10ms_x5", "skip_10ms", "delay_20ms", "step_20ms", "drift_plus_200ppm", "bad_resampler",
        "clipping", "quiet_6db", "noise_minus_50dbfs", "swapped_packets_x5", "onset_60ms", "stall_delay_stays",
        "callback_silence", "plc_restarts",
    }  # fmt: skip
    assert listed <= set(faults.FAULTS)
    assert set(trials.TALKER_FAULTS) == {"talker_missing", "packets_buffered_by_count"}
    assert any("D7" in k for k in faults.NOT_COVERED) and any("D13" in k for k in faults.NOT_COVERED)


def test_cut_off_peaks_explain_only_as_much_as_mumble_makes(case):
    """With more of them than calibration showed, the energy above 20.4 kHz counts as it is."""
    _, m = analysis.analyse(case.ref, case.deg, LIM["detectors"])
    m["seconds_judged"], m["stopband_beside_peaks_db"], m["bands"]["20400-24000"]["output_db"] = 60.0, -90.0, -40.0
    few = int(RANGES["cut_off_per_minute"])
    m["cut_off_peaks"] = [{"at_s": 5.0, "samples": 1}] * few
    assert not {"stopband_db", "cut_off_per_minute"} & set(trials.run_alarms(m, RANGES))
    m["cut_off_peaks"] = [{"at_s": 5.0, "samples": 1}] * (few + 1)
    assert {"stopband_db", "cut_off_per_minute"} <= set(trials.run_alarms(m, RANGES))


def test_cut_off_peaks_are_real_in_recordings_and_false_behind_a_codec(case):
    _, m = analysis.analyse(case.ref, case.deg, LIM["detectors"])
    m["events"], m["seconds_judged"] = [], 60.0
    m["cut_off_peaks"] = [{"at_s": 5.0, "samples": 1}] * 99
    m["bands"]["20400-24000"]["output_db"] = -99.0
    found, evidence = trials.judge("none", [], m, RANGES | {"events_may_be_real": True})
    assert not found and list(evidence["real"]) == ["cut_off_per_minute"]
    assert trials.judge("none", [], m, RANGES | {"events_may_be_real": False})[0]
