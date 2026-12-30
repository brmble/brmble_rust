"""Every fault on synthetic speech, both as offline audio and spliced into a finished recording.

This proves the wiring on every change. How often faults are found in real speech is measured by the
self-test, not here.
"""

import json
from dataclasses import replace

import numpy as np
import pytest
import soundfile
from synth import recording

from brmble_harness import analysis, cli, detect, faults, opus, report, trials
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
    same = trials.level_once_more(case)
    clean = analysis.analyse(case.ref, case.deg, LIM["detectors"])[1] | {"events": []}
    r = trials.fault_trial(case, name, (0,), LIM["detectors"], RANGES, clean, same_speech_db=same)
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
    m["level_beside_db"] = 0.0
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
    }.get(name)
    if wrong:
        assert not trials.judge(name, [], m | {"seconds_judged": 20, "clip_runs": 0} | wrong, RANGES)[0]


LOSSES = {"quiet_2db": 2, "quiet_3db": 3, "quiet_4db": 4, "quiet_6db": 6.02, "loud_2db": -2, "loud_1db": -1}


@pytest.mark.parametrize("name", LOSSES)
def test_a_loss_of_level_is_as_large_as_its_name_says(case, name):
    before, after = (trials.speech_level(case.ref, x) for x in (case.deg, faults.FAULTS[name](case)[0]))
    assert before - after == pytest.approx(LOSSES[name], abs=0.05)


def test_the_level_is_judged_by_itself_and_beside_the_same_speech(case):
    """At 6 dB both measures must find it, so each is proven. A smaller loss is found by whichever sees it."""
    _, m = analysis.analyse(case.ref, case.deg, LIM["detectors"])
    low, far = RANGES["level_min_db"] - 0.1, -RANGES["level_beside_db"] - 0.1
    for itself in (low, 9):
        for beside in (far, 0):
            m |= {"level_change_db": itself, "level_beside_db": beside}
            assert trials.judge("quiet_6db", [], m, RANGES)[0] == (itself == low and beside == far)
            found, evidence = trials.judge("quiet_3db", [], m, RANGES)
            assert found == (itself == low or beside == far)
            assert evidence["ways"] == {"by itself": itself == low, "beside the same speech": beside == far}
    # Too loud is the other side of the same two measures.
    for itself in (RANGES["level_max_db"] + 0.1, 0):
        for beside in (RANGES["level_beside_db"] + 0.1, 0):
            m |= {"level_change_db": itself, "level_beside_db": beside}
            found, evidence = trials.judge("loud_2db", [], m, RANGES)
            assert evidence["ways"] == {"by itself": itself > 0, "beside the same speech": beside > 0}
            assert found == (itself > 0 or beside > 0)
    # Louder is not softer, and no value is no finding.
    for value in (20, None):
        m |= {"level_change_db": value, "level_beside_db": value}
        assert not trials.judge("quiet_3db", [], m, RANGES)[0]


def test_what_the_volume_control_of_mumble_does_to_one_piece_is_only_published(case):
    """In a recording. Beside the same speech it stays an alarm, and so does a piece without any level."""
    m = analysis.analyse(case.ref, case.deg, LIM["detectors"])[1] | {"level_beside_db": 0.0}
    real, false = (RANGES | {"events_may_be_real": x} for x in (True, False))
    for value in (RANGES["level_min_db"] - 1, RANGES["level_max_db"] + 1):
        found, evidence = trials.judge("none", [], m | {"level_change_db": value}, real)
        assert not found and evidence["real"]["level_change_db"]["value"] == evidence["level_db"] == value
        assert trials.judge("none", [], m | {"level_change_db": value}, false)[0]
        assert trials.judge("none", [], m | {"level_change_db": value, "level_beside_db": 2.0}, real)[0]
    assert "level_change_db" in trials.judge("none", [], m | {"level_change_db": None}, real)[1]["run"]


def test_a_piece_that_was_outside_the_range_proves_nothing_about_the_range(case):
    """It is counted apart, and the loss still has to be found beside the same speech. Not so behind a codec."""
    _, m = analysis.analyse(case.ref, case.deg, LIM["detectors"])
    low, far = RANGES["level_min_db"], -RANGES["level_beside_db"] - 0.1
    real, false = (RANGES | {"events_may_be_real": x} for x in (True, False))

    def told(kind, before, beside, itself=low - 5):
        now = m | {"level_change_db": itself, "level_beside_db": beside}
        found, e = trials.judge("quiet_6db", [], now, kind, before)
        return found, e["apart"], e["ways"]["by itself"]

    assert told(real, low + 1, far) == (True, False, True)
    assert told(real, low + 1, 0) == (False, False, True)  # both have to see it
    assert told(real, low + 1, far, itself=low + 1) == (False, False, False)
    for outside in (low - 0.1, RANGES["level_max_db"] + 0.1, None):
        assert told(real, outside, far) == (True, True, False)
        assert told(real, outside, 0) == (False, True, False)
        assert told(false, outside, 0) == (False, False, True)


def test_the_median_of_the_level_sees_a_loss_that_is_everywhere():
    kind = {"level_min_db": 2.4, "level_max_db": 8.0}
    good = {f"p{i}": 4.0 + 0.2 * (i % 10) for i in range(60)}  # median 4.9

    def told(untouched, softer=None):
        planted = {k: v - 4 for k, v in good.items()}
        x = trials.level_of_all(untouched, planted if softer is None else softer, kind)
        return x["ok"], x["softer_is_seen"], len(x["outside"])

    assert told(good) == (True, True, 0)
    assert told({k: v - 4 for k, v in good.items()}) == (False, True, 60)
    assert told({k: v + 4 for k, v in good.items()})[0] is False
    # What it cannot see, as the document says: fewer than half of the pieces.
    some = {k: v - (6 if i < 12 else 0) for i, (k, v) in enumerate(good.items())}
    assert told(some) == (True, True, 12)
    # No level is as bad as silence, no loss that was planted is a loss that nobody saw, and nothing is no pass.
    assert told({k: None if i < 31 else v for i, (k, v) in enumerate(good.items())}) == (False, True, 31)
    assert told(good, dict.fromkeys(good)) == told(good, good) == told(good, {}) == (True, False, 0)
    assert told(good, {"p0": 0.0})[1] is False
    assert told({}, {})[:2] == (False, False)


def test_nobody_can_forget_the_same_speech(case):
    """Without it the control is not quiet, and so the gate fails, instead of checking less in silence."""
    context = LIM["detectors"], RANGES, trials.clean(case, LIM["detectors"])
    r = trials.fault_trial(case, "none", (0,), *context)
    assert r["found"] and "level_beside_db" in r["evidence"]["run"]
    same = trials.speech_level(case.ref, case.deg)
    assert not trials.fault_trial(case, "none", (0,), *context, same_speech_db=same)["found"]
    # Good speech that is much softer than the same speech elsewhere is a false alarm.
    assert trials.fault_trial(case, "none", (0,), *context, same_speech_db=same + 3)["found"]


def test_other_speech_has_no_level_beside_this_speech(case):
    """Backwards it is exactly as loud, and it is other speech."""
    other = case.deg[::-1].copy()
    a = detect.prepare(case.ref, other)
    assert abs(detect.levels(a)["level_change_db"] - trials.speech_level(case.ref, case.deg)) < 0.1
    assert trials.speech_level(case.ref, other) is None


def test_a_skip_counts_with_a_click_or_with_a_jump(case):
    _, m = analysis.analyse(case.ref, case.deg, LIM["detectors"])
    mark, clean = {"at_s": 5.0, "ms": -10}, m["events"]
    jump = {"kind": "delay_jump", "at_s": 5.1, "ms": -10.0, "between_s": [4.9, 5.1]}

    def ways(*events, name="skip_10ms", **other):
        found, evidence = trials.judge(name, [mark | other], m | {"events": clean + list(events)}, RANGES)
        return found, evidence["ways"] if name == "skip_10ms" else None

    def click(ms):
        return {"kind": "discontinuity", "at_s": 5.0 + ms / 1000, "ms": 1}

    assert ways() == (False, {"click": False, "jump": False})
    assert ways(jump) == (True, {"click": False, "jump": True})
    assert ways(click(4)) == ways(click(-4)) == (True, {"click": True, "jump": False})
    assert ways(jump, click(0)) == (True, {"click": True, "jump": True})
    # The next packet is 10 ms away, and a click there is another one. Neither does a jump of another size count.
    assert not ways(click(6))[0] and not ways(click(-10))[0] and not ways(jump | {"ms": 10.0})[0]
    # A step of the delay stays, so there a click says too little.
    assert not ways(click(0), name="step_20ms", ms=20)[0]
    assert ways(jump | {"ms": 20.0}, name="step_20ms", ms=20)[0]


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


def test_one_case_by_itself_is_judged_as_in_the_self_test(case, monkeypatch, tmp_path, capsys):
    """`harness trial` is there to look at a case of the self-test, so it has to be the same case and the same judge."""
    key, asked, real = ("codec-40k-10ms", "p240", 0), [], analysis.analyse
    lim = limits()

    def analyse(ref, deg, lim, codec=None, places=None, second=False):
        asked.append((codec, places, second))
        return real(ref, deg, lim, codec, places, second)

    monkeypatch.setattr(analysis, "analyse", analyse)
    monkeypatch.setattr(trials, "offline_case", lambda *a: replace(case))
    monkeypatch.setattr(trials, "level_once_more", lambda c: None)
    assert cli.main(["trial", "gap_10ms", "/".join(map(str, key)), "--out", str(tmp_path)]) == cli.PASS
    assert len(asked) == 3 and set(asked) == {(case.codec, case.places, case.second)}
    got = json.loads((tmp_path / "trial.json").read_text())
    base = trials.clean(case, lim["detectors"])
    want = trials.fault_trial(replace(case), "gap_10ms", key, lim["detectors"], lim["ranges"][key[0]], base)
    assert got["found"] == want["found"] and got["marks"] == report.rounded(json.loads(json.dumps(want["marks"])))
    # What is measured is what a recording can hold, so the sound in the folder gives the same.
    held = soundfile.read(tmp_path / "fault.wav")[0]
    again = real(soundfile.read(tmp_path / "input.wav")[0], held, lim["detectors"], case.codec, case.places)[1]
    assert again["counts"] == got["measures"]["counts"]
