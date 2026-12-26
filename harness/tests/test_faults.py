"""Every fault on synthetic speech, both as offline audio and spliced into a finished recording.

This proves the wiring on every change. How often faults are found in real speech is measured by the
self-test, not here.
"""

import numpy as np
import pytest
from synth import recording

from brmble_harness import analysis, faults, opus, trials
from brmble_harness.config import limits

LIM = limits()
RANGES = LIM["ranges"]["codec-40k-10ms"] | {"treble_min_db": -8}  # synthetic treble is not like speech


@pytest.fixture(scope="module", params=[False, True], ids=["offline", "recording"])
def case(request):
    x, clips = recording(clips=2, clip_seconds=10, seed=2)
    clips = [(s + 0.0065, e + 0.0065) for s, e in clips]
    return faults.Case(x, opus.roundtrip(x), clips, None, live=request.param)


@pytest.mark.parametrize("name", [n for n in faults.FAULTS if n not in trials.INFORMATION])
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
            marks = [{"at_s": 5.0, "ms": 10, "level_db": 0.0, "speech_ms": 1000}]
            assert not trials.judge(name, marks, m, RANGES)[0], name


def test_unmeasurable_is_an_alarm(case):
    """Silence has no delay, drift or gain. None of that may read as fine."""
    _, m = analysis.analyse(case.ref, 0 * case.deg, LIM["detectors"])
    assert {"delay_ms", "drift_ppm", "gain_db"} <= set(trials.run_alarms(m, RANGES))


@pytest.mark.parametrize("name", list(trials.RUN_FAULTS))
def test_only_a_value_on_the_right_side_finds_a_fault(case, name):
    """No measurement, or one that is wrong the other way, does not show that the fault was seen."""
    _, m = analysis.analyse(case.ref, 0 * case.deg, LIM["detectors"])
    m["bands"]["20400-24000"]["output_db"] = m["bands"]["9000-12000"]["change_db"] = None
    m["noise_floor_dbfs"] = m["seconds_judged"] = None
    assert not trials.judge(name, [], m | {"seconds_judged": 0, "clip_runs": None}, RANGES)[0]
    wrong = {
        "delay_20ms": {"delay_ms": m["delay_ms"] | {"speech": {"median": -50}}},
        "drift_plus_200ppm": {"drift_ppm": -200},
        "drift_minus_200ppm": {"drift_ppm": 200},
        "quiet_6db": {"gain_db": 20},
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
