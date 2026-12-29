from dataclasses import replace
from types import SimpleNamespace

import numpy as np
import pytest
from scipy.signal import butter, firwin, oaconvolve, sosfiltfilt
from synth import recording, speech

from brmble_harness import analysis, delay, detect, faults, opus, trials
from brmble_harness.config import limits
from brmble_harness.signals import SR, db, frame_power

LIM = limits()["detectors"]


@pytest.fixture(scope="module")
def clean():
    x, clips = recording()
    return x, opus.roundtrip(x), clips


def loud_place(y, clips, ms=10):
    """A moment well inside loud speech."""
    level = db(frame_power(y, ms * 48, 48))
    s, e = int((clips[0][0] + 1) * 1000), int((clips[0][1] - 1) * 1000)
    return (s + int(np.argmax(level[s:e]))) * 48


def events(x, y, kind):
    return [e for e in analysis.analyse(x, y, LIM)[1]["events"] if e["kind"] == kind]


def test_clean_codec_output_has_no_events(clean):
    x, y, _ = clean
    m = analysis.analyse(x, y, LIM)[1]
    assert m["events"] == []
    assert m["clip_runs"] == 0
    assert m["gain_db"] == pytest.approx(0, abs=0.5)
    assert m["noise_floor_dbfs"] < -80


@pytest.mark.parametrize("ms", [7, 10, 40])
def test_gap_is_found_with_its_time_and_length(clean, ms):
    x, y, clips = clean
    k = loud_place(y, clips, ms)
    z = y.copy()
    z[k : k + ms * 48] = 0
    found = events(x, z, "gap")
    assert len(found) == 1
    assert found[0]["at_s"] == pytest.approx(k / SR, abs=0.003)
    assert found[0]["ms"] == pytest.approx(ms, abs=2)


def test_output_that_stops_early_is_missing_speech(clean):
    """The end that is not in the file must count, and not be cut from the input as well."""
    x, y, clips = clean
    whole = analysis.analyse(x, y, LIM)[1]
    k = int((clips[1][0] + 2) * SR)
    m = analysis.analyse(x, y[:k], LIM)[1]
    late = [e for e in m["events"] if e["kind"] == "gap" and e["at_s"] > k / SR - 0.05]
    assert sum(e["ms"] for e in late) > 1000
    assert m["seconds_judged"] == pytest.approx(whole["seconds_judged"], abs=0.2)


def test_silence_in_the_input_is_not_a_gap():
    x, _ = recording(seed=3)
    x[int(2 * SR) : int(2.3 * SR)] = 0
    assert events(x, opus.roundtrip(x), "gap") == []


def test_gap_during_slow_gain_changes(clean):
    """Mumble's automatic gain moves the level by many dB. That is no gap, and must not hide one."""
    x, y, clips = clean
    gain = 10 ** (np.interp(np.arange(len(y)), [0, len(y)], [12, -12]) / 20)
    assert events(x, y * gain, "gap") == []
    k = loud_place(y, clips)
    z = y * gain
    z[k : k + 480] = 0
    assert len(events(x, z, "gap")) == 1


def test_click_is_found_without_a_gap(clean):
    """One wrong sample: too short for the gap detector."""
    x, y, clips = clean
    k = loud_place(y, clips)
    z = y.copy()
    z[k] += 0.2
    assert events(x, z, "gap") == []
    found = events(x, z, "discontinuity")
    assert len(found) == 1
    assert found[0]["at_s"] == pytest.approx(k / SR, abs=0.003)


def test_click_in_the_input_is_not_a_fault_of_the_output(clean):
    x, y, clips = clean
    k = loud_place(y, clips)
    both_in, both_out = x.copy(), y.copy()
    both_in[k - 312] += 0.2
    both_out[k] += 0.2
    assert events(both_in, both_out, "discontinuity") == []


def test_mismatch_leaves_out_only_what_opus_alone_breaks(clean, monkeypatch):
    """Behind a chirp Opus codes a stretch in another mode. A fault there is a fault, unless Opus alone gives it too, in
    the same band."""
    x, (z, at) = clean[0], replaced(clean)

    def judged(*opus_breaks):
        """What is found when the stretch around the fault has another mode, and Opus alone breaks the wave there."""

        def modes(audio, bitrate, frame_ms, mode):
            out = np.full(len(audio) * 1000 // SR // frame_ms, "H")
            if np.array_equal(audio, x):
                out[int((at - 0.3) * 1000) // frame_ms : int((at + 0.3) * 1000) // frame_ms] = "C"
            return out

        def alone(ref, chirps, stretches, bitrate, frame_ms, mode, places):
            match = {band: np.ones(len(x) * 1000 // SR) for band in ("low", "mid")}
            for band in opus_breaks:
                match[band][int(at * 1000) - 60 : int(at * 1000) + 60] = 0
            return match

        monkeypatch.setattr(opus, "modes", modes)
        monkeypatch.setattr(detect, "_alone", alone)
        return analysis.analyse(x, z, LIM, (40000, 10))[1]

    def found(m):
        return any(e["kind"] == "mismatch" and abs(e["at_s"] - at) < 0.05 for e in m["events"])

    fault, codec = judged(), judged("low", "mid")
    assert found(fault) and not found(codec)
    # What Opus breaks in one band is no excuse for the other.
    assert found(judged("low")) and found(judged("mid"))
    assert fault["speech_without_mismatch_ms"] == 0 and codec["speech_without_mismatch_ms"] > 50
    # Every other detector keeps judging that place.
    assert [e for e in fault["events"] if e["kind"] != "mismatch"] == [
        e for e in codec["events"] if e["kind"] != "mismatch"
    ]


def test_behind_our_own_codec_only_the_known_place_of_the_packets_counts(clean):
    """A recording can have them anywhere, so more is left out there."""
    a = detect.prepare(clean[0], clean[1])
    a.other_mode = [(2.0, 6.0)]
    one, nine = (detect.opus_alone(a, 40000, 10, places=p) for p in (detect.KNOWN_PLACE, detect.PLACES))
    for band in ("low", "mid"):
        assert (nine[band] <= one[band] + 1e-9).all() and (nine[band] < one[band] - 0.01).any()
    ours = faults.Case(clean[0], clean[1], [], None)
    assert ours.places == (0,) and len(replace(ours, live=True).places) == 9


def test_opus_alone_is_found_at_the_right_time(clean):
    """A recording is later than its input, and what Opus does at a moment has to be looked up at that moment."""
    x = clean[0]
    a = detect.prepare(x, np.concatenate([np.zeros(60 * 48), clean[1][: -60 * 48]]))
    a.other_mode = [(3.0, 5.0)]
    late = detect.opus_alone(a, 40000, 10)
    a = detect.prepare(x, clean[1])
    a.other_mode = [(2.94, 4.94)]
    soon = detect.opus_alone(a, 40000, 10)
    for band in ("low", "mid"):
        n = len(soon[band]) - 60
        assert np.allclose(late[band][60:], soon[band][:n], atol=1e-9)
        assert (late[band][:2990] == 1).all() and (late[band][5010:] == 1).all()
        assert late[band][3000:5000].min() < 1


def test_a_chirp_changes_nothing_in_the_mode_of_brmble(clean):
    """It has one way to code only. What is left out for Mumble may not be left out for Brmble."""
    assert set(opus.modes(clean[0], 40000, 10, opus.RESTRICTED_LOWDELAY)) == {"C"}
    a = detect.prepare(clean[0], clean[1])
    assert a.chirps and detect.other_mode(a, 40000, 10, opus.RESTRICTED_LOWDELAY) == []
    assert detect.opus_alone(a, 40000, 10, opus.RESTRICTED_LOWDELAY) == {}


def test_without_chirps_nothing_is_left_out(clean):
    a = detect.Aligned(clean[0], clean[1], [], [], [], [])
    assert detect.other_mode(a, 40000, 10) == []


def test_replaced_waveform_is_a_mismatch(clean):
    """Other speech at the same level: no gap and no click, only the wrong sound."""
    x, y, _ = clean
    z, at = replaced(clean)
    assert events(x, y, "mismatch") == []
    assert any(abs(e["at_s"] - at) < 0.05 for e in events(x, z, "mismatch"))


def replaced(clean):
    _, y, clips = clean
    k, n = loud_place(y, clips), 40 * 48
    other = speech(2, seed=77)
    i = int(np.argmax(frame_power(other, n, 48))) * 48
    w = np.minimum(1, np.minimum(np.arange(n), np.arange(n)[::-1]) / 480)
    z = y.copy()
    z[k : k + n] = (1 - w) * y[k : k + n] + w * other[i : i + n]
    return z, k / SR


def slid(y, k, samples, rate=0.004):
    """`samples` later from k on, or earlier if below 0, because the client plays a bit slower or faster for a while."""
    n = int(abs(samples) / rate)
    at = np.r_[np.arange(k), k + np.arange(n + samples) * (n / (n + samples))]
    return np.r_[np.interp(at, np.arange(len(y)), y), y[k + n :], np.zeros(max(0, -samples))][: len(y)]


@pytest.mark.parametrize("samples", [11, 20, 36, -11, -20, -36])
def test_a_few_samples_cut_out_or_repeated_are_a_fault(clean, samples):
    x, y, clips = clean
    k = loud_place(y, clips)
    found = events(x, np.r_[y[:k], y[k + samples :], np.zeros(max(0, samples))][: len(y)], "mismatch")
    assert len(found) == 1  # and not one for all speech behind it
    assert found[0]["at_s"] == pytest.approx(k / SR, abs=0.03)
    size, _, how = found[0]["looks_like"].partition(" samples ")
    assert abs(int(size) - abs(samples)) <= 2 and how == ("cut out" if samples > 0 else "repeated")


def cut(y, k, samples):
    return np.r_[y[:k], y[k + samples :], np.zeros(max(0, samples))][: len(y)]


def test_two_cuts_within_50_ms_are_two(clean):
    x, y, clips = clean
    k = loud_place(y, clips)
    found = events(x, cut(cut(y, k, 20), k + 1920, 20), "mismatch")
    assert [e["at_s"] for e in found] == [pytest.approx(t, abs=0.02) for t in (k / SR, k / SR + 0.04)]


@pytest.mark.parametrize("samples", [60, 120, 180, -60, -120, -180])
def test_a_cut_of_1_to_4_ms_is_one_fault(clean, samples):
    """It makes a new segment, but it is too small for a delay jump. So no other detector has it."""
    x, y, clips = clean
    k = loud_place(y, clips)
    z = cut(y, k, samples)
    assert events(x, z, "delay_jump") == []
    (found,) = events(x, z, "mismatch")
    assert found["at_s"] == pytest.approx(k / SR, abs=0.05)
    assert abs(int(found["looks_like"].split()[0]) - abs(samples)) <= 6


@pytest.mark.parametrize("samples", [60, 120, 180, -60, -120, -180])
def test_a_long_slide_of_1_to_4_ms_is_no_fault(clean, samples):
    x, y, clips = clean
    m = analysis.analyse(x, slid(y, loud_place(y, clips) - 4800, samples), LIM)[1]
    assert m["counts"]["mismatch"] == m["counts"]["delay_jump"] == 0


def test_following_never_adds_a_mismatch_in_the_waveform(clean):
    """The path can lie a sample beside the best place, and then good sound fits less well."""
    x, y, clips = clean
    k = loud_place(y, clips)
    a = detect.prepare(x, slid(cut(y, k, 20), k + SR, 25), LIM["jump_cost"])
    a.small[0][:] += np.random.default_rng(1).integers(-2, 3, len(a.small[0]))
    with_it, without = detect.match_scores(a), detect.match_scores(a, follow=False)
    assert all((with_it[band] >= without[band] - 1e-9).all() for band in without)


@pytest.mark.parametrize("samples", [11, 20, 36, -11, -20, -36])
def test_playing_a_bit_faster_or_slower_is_no_fault(clean, samples):
    x, y, clips = clean
    z = slid(y, loud_place(y, clips), samples)
    assert events(x, z, "mismatch") == []
    lag, steps, unsure = delay.small_changes(y, z)
    assert steps == unsure == [] and np.median(lag[:240]) - np.median(lag[-1000:]) == pytest.approx(samples, abs=1)
    a = detect.prepare(x, z, LIM["jump_cost"])
    assert detect.mismatches(a, LIM, follow=False)  # then the same speech is another waveform


def test_a_cut_while_the_client_slides_and_changes_the_level_is_found(clean):
    x, y, clips = clean
    k = loud_place(y, clips)
    z = slid(y, k - 9600, 30) * np.linspace(0.3, 1.0, len(y))
    found = events(x, np.r_[z[:k], z[k + 20 :], np.zeros(20)], "mismatch")
    assert [e["at_s"] for e in found] == [pytest.approx(k / SR, abs=0.03)]


def test_a_moment_of_other_sound_is_no_cut(clean):
    """It may look more like the speech beside it. But the delay is the same before and after it."""
    x, y, clips = clean
    k, z = loud_place(y, clips), y.copy()
    z[k : k + 1440] = y[k + 40 : k + 1480]  # 30 ms from a bit later, and then on as if nothing happened
    lag, steps, unsure = delay.small_changes(y, z)
    assert steps == unsure == [] and abs(lag).max() <= 1
    assert events(x, z, "mismatch")  # so it is still another waveform there


@pytest.mark.parametrize("samples", [11, 36, -11, -36])
def test_what_happens_in_a_pause_is_counted_apart(samples):
    """A cut and a slide give the same recording there. It is no event, but it is not lost either."""
    x = np.r_[speech(5, 1), np.zeros(SR // 2), speech(5, 2)]
    y = opus.roundtrip(x)
    k = 5 * SR + SR // 4
    z = np.r_[y[:k], y[k + samples :], np.zeros(max(0, samples))][: len(y)]
    m = analysis.analyse(x, z, LIM)[1]
    assert m["counts"]["mismatch"] == 0 and m["mismatch_not_followed"]
    ((at, n),) = m["cut_or_slide"]
    assert 4.9 < at < 5.6 and n == pytest.approx(samples, abs=5)  # somewhere in the pause, and about as large


def test_1_to_4_ms_in_a_pause_is_a_cut_only_if_there_is_no_time_for_a_slide():
    for pause_s, samples, is_cut in ((1.2, 120, False), (0.2, 120, True)):
        x = np.r_[speech(5, 1), np.zeros(int(pause_s * SR)), speech(5, 2), np.zeros(SR // 4)]
        y = opus.roundtrip(x)
        m = analysis.analyse(x, cut(y, 5 * SR + int(pause_s * SR / 2), samples), LIM)[1]
        assert (m["counts"]["mismatch"] == 1) == is_cut and len(m["cut_or_slide"]) == (not is_cut)


def test_a_new_segment_is_not_also_a_small_cut(clean):
    x, y, clips = clean
    k = loud_place(y, clips)
    a = detect.prepare(x, np.r_[y[:k], np.zeros(20 * 48 + 17), y[k:]][: len(y)], LIM["jump_cost"])
    assert len(a.jumps) == 1 and a.small[1] == []


@pytest.mark.parametrize("n", [0, 1, 199, 200, 5000])
def test_short_or_silent_output_has_no_small_changes(n):
    lag, steps, unsure = delay.small_changes(np.zeros(n), np.zeros(n))
    assert steps == unsure == [] and not lag.any() and len(delay.moved(np.zeros(n), lag)) == n


@pytest.mark.parametrize("scale", [1.0, 0.25])
def test_clipping_at_any_level(clean, scale):
    x, y, _ = clean
    top = 0.4 * np.abs(y[int(2 * SR) : int(5 * SR)]).max()  # speech, because the chirps are louder
    z = opus.to_float(opus.to_int16(np.clip(y, -top, top) * scale))
    assert len(detect.clipping(detect.prepare(x, z))) > 20


def clip_events(x, y):
    return detect.clipping(detect.prepare(x, opus.to_float(opus.to_int16(y))))


def test_top_of_a_slow_wave_is_not_clipping(clean):
    """A swing of 45 Hz stays within one 16-bit step at its top for many samples. Nothing was cut off."""
    x, y, _ = clean
    wave = np.sin(2 * np.pi * 45 * np.arange(len(x)) / SR)
    for level in np.linspace(0.012, 0.02, 9):
        assert clip_events(x + level * wave, y + level * wave) == [], level


def test_clipping_that_was_in_the_input_is_not_added(clean):
    """Only what the output adds counts. A lower ceiling than that of the input is added again."""
    x, _, clips = clean
    x = x.copy()
    s, e = (int(t * SR) for t in clips[0])
    top = 0.6 * np.abs(x[s:e]).max()
    x[s:e] = opus.to_float(opus.to_int16(np.clip(x[s:e], -top, top)))
    assert clip_events(x, x) == []
    assert clip_events(x, 0.5 * x) == []
    y = x.copy()
    y[s:e] = np.clip(y[s:e], -0.7 * top, 0.7 * top)
    assert len(clip_events(x, y)) > 20


def test_clipping_of_one_word(clean):
    """A ceiling 1 dB below the peak of a single word touches only a few samples."""
    x, y, clips = clean
    k = loud_place(y, clips)
    word = slice(k - 100 * 48, k + 100 * 48)
    # A vowel of 120 Hz. The noise that stands for speech elsewhere has far sharper peaks than a voice.
    t = np.arange(200 * 48) / SR
    vowel = sum(np.sin(2 * np.pi * 120 * n * t + n * n) / n for n in range(1, 12)) * np.hanning(len(t))
    x, y = x.copy(), y.copy()
    x[word] += 0.1 * vowel
    y[word] += 0.1 * vowel
    assert clip_events(x, y) == []
    top = np.abs(y[word]).max() * 10 ** (-1 / 20)
    z = y.copy()
    z[word] = np.clip(z[word], -top, top)
    assert 3 <= np.count_nonzero(z != y) < 100
    found = clip_events(x, z)
    assert found and all(abs(e["at_s"] - k / SR) < 0.11 for e in found)


def test_clipping_next_to_a_higher_peak(clean):
    """A ceiling that ends just before a higher peak still cut something off."""
    x, y, clips = clean
    k = loud_place(y, clips)
    x, y = x.copy(), y.copy()
    n = np.arange(480)
    for at, height in ((k, 0.35), (k + 300, 0.5)):  # two bumps of 5 ms, 6 ms apart
        x[at : at + 240] = y[at : at + 240] = height * np.sin(np.pi * n[:240] / 240)
    assert clip_events(x, y) == []
    y[k : k + 240] = np.minimum(y[k : k + 240], 0.345)
    assert [e for e in clip_events(x, y) if abs(e["at_s"] - k / SR) < 0.005]


@pytest.mark.parametrize("gain", [-6, 3])
def test_gain(clean, gain):
    x, y, _ = clean
    m = analysis.analyse(x, y * 10 ** (gain / 20), LIM)[1]
    assert m["gain_db"] == pytest.approx(gain, abs=0.5)
    assert m["level_change_db"] == pytest.approx(gain, abs=0.6)


def test_lost_start_of_speech(clean):
    x, y, clips = clean
    s = clips[1][0] + 0.0065
    level = db(frame_power(y[int(s * SR) :], 480, 48))
    k = int(s * SR) + int(np.argmax(level > level.max() - 20)) * 48
    z = y.copy()
    z[k - 4800 : k + 60 * 48] = 0
    found = events(x, z, "onset_lost")
    assert len(found) == 1
    assert found[0]["ms"] > 30


@pytest.mark.parametrize(("left_ms", "lost"), [(8, True), (15, True), (40, False)])
def test_start_that_is_lost_after_a_scrap_of_output(clean, left_ms, lost):
    """Less than one packet of output is not yet speech. After 40 ms it is a gap, and no longer the start."""
    x, y, clips = clean
    s = clips[1][0] + 0.0065
    level = db(frame_power(y[int(s * SR) :], 480, 48))
    k = int(s * SR) + int(np.argmax(level > level.max() - 20)) * 48 + left_ms * 48
    z = y.copy()
    z[k : k + 60 * 48] = 0
    assert bool(events(x, z, "onset_lost")) == lost
    assert events(x, z, "gap")


@pytest.mark.parametrize("pause_ms", [160, 180, 400])
def test_a_hole_in_the_next_word_does_not_make_a_short_sound_lost(pause_ms):
    """A sound of 8 ms that arrives intact, a pause, and a word without its first 60 ms: one lost start, not two."""
    rng = np.random.default_rng(1)
    sound, word = (0.1 * rng.normal(0, 1, ms * 48) for ms in (8, 500))
    # The frames of 5 ms reach into the pause from both sides.
    x = np.concatenate([np.zeros(400 * 48), sound, np.zeros((pause_ms + 4) * 48), word, np.zeros(400 * 48)])
    at = 408 + pause_ms + 4
    y = x.copy()
    y[at * 48 : (at + 60) * 48] = 0
    a = detect.Aligned(x, y, [], [], [], [], near=x, level=-20.0)
    got = detect.onsets(a)
    assert [o["at_s"] for o in got] == pytest.approx([0.4, at / 1000], abs=0.006)
    assert got[0]["lost_ms"] <= 1 and got[1]["lost_ms"] == pytest.approx(60, abs=6)


def test_delay_that_stays_high_and_delay_that_recovers():
    x, clips = recording(clips=2, clip_seconds=9, seed=5)
    y = opus.roundtrip(x)
    k, n = int((clips[0][0] + 3) * SR), int(0.16 * SR)
    stays = np.concatenate([y[:k], np.zeros(n), y[k:-n]])
    assert len(events(x, stays, "delay_stays")) == 1
    m = k + 3 * SR
    back = np.concatenate([y[:k], np.zeros(n), y[k:m], y[m + n :], np.zeros(n)])[: len(y)]
    assert events(x, back, "delay_stays") == []


def test_missing_talker():
    talk = [np.concatenate([speech(4, seed=s), np.zeros(SR)]) for s in (11, 12, 13)]
    everyone = detect.talkers(talk, sum(talk))
    assert min(t["peak_ratio_db"] for t in everyone) > LIM["talker_peak_db"]
    less = detect.talkers(talk, talk[0] + talk[2])
    assert [t["peak_ratio_db"] > LIM["talker_peak_db"] for t in less] == [True, False, True]


def test_a_talker_whose_delay_steps_in_the_middle_is_there():
    """Default Mumble moved its buffer by 10 ms in the middle of 1.5 s of speech, among three who talk all the time."""
    talk = [np.concatenate([speech(4, seed=s), np.zeros(SR)]) for s in (11, 12, 13, 16)]
    talk[3][:SR] = talk[3][int(2.5 * SR) :] = 0
    talk[3] /= 4
    k = int(1.75 * SR)
    steps = np.concatenate([talk[3][:k], np.zeros(480), talk[3][k:-480]])
    who = detect.talkers(talk, sum(talk[:3]) + steps)
    assert all(trials.heard_in_mix(t, LIM) for t in who)
    assert who[3]["peak_ratio_db"] < LIM["talker_peak_db"]  # so it is the step that finds him
    less = detect.talkers(talk, sum(talk[:3]))
    assert [trials.heard_in_mix(t, LIM) for t in less] == [True, True, True, False]


def started_apart(*delays_ms):
    """One recording per talker, each from another start of the clients, so with another delay."""
    cases = []
    for seed, ms in enumerate(delays_ms, 21):
        x, clips = recording(seed=seed)
        late = np.concatenate([np.zeros(int(ms * 48)), x])[: len(x)]
        cases.append(faults.Case(x, late, [(s + ms / 1000, e + ms / 1000) for s, e in clips], None))
    return cases


def judged(pairs):
    return trials.talker_trial(pairs, ("mix", 0), LIM)


def test_talkers_from_different_starts_can_be_mixed():
    """Default Mumble has any delay from 97 to 106 ms, and once it was 17 ms between two recordings of one mix."""
    delays = (97.0, 101.5, 114.0, 106.0)
    pairs = trials.talker_pairs(started_apart(*delays))
    got = judged(pairs)
    assert not got["talker_control"]["found"]
    assert trials._spread(got["good"]) < 0.2
    assert got["good"][0]["delay_ms"] == pytest.approx(min(delays), abs=0.2)
    assert got["talker_missing"]["found"] and got["packets_buffered_by_count"]["found"]


def test_a_recording_that_steps_to_another_delay_within_the_clip_can_be_mixed():
    """Default Mumble did that in one of 30 recordings. It is a fault of that recording at most, and not of the mix."""
    cases = started_apart(97.0, 101.0, 106.0, 91.0)
    c = cases[3]
    k = int((c.clips[0][0] + 1.5) * SR)
    cases[3] = faults.Case(c.ref, np.concatenate([c.deg[:k], np.zeros(480), c.deg[k:-480]]), c.clips, None)
    got = judged(trials.talker_pairs(cases))
    assert not got["talker_control"]["found"]
    assert trials._spread(got["good"]) < 0.2  # and not 10 ms, which is just within the limit


@pytest.mark.parametrize("who", range(4))
def test_a_talker_who_is_late_in_the_mix_is_still_found(who):
    """What is taken off comes from each recording by itself, so a fault in the mix is not taken off with it."""
    pairs = trials.talker_pairs(started_apart(97.0, 101.5, 114.0, 106.0))
    ref, deg = pairs[who]
    pairs[who] = ref, np.concatenate([np.zeros(12 * 48), deg])[: len(deg)]
    got = judged(pairs)
    assert got["talker_control"]["found"]
    assert trials._spread(got["good"]) == pytest.approx(12, abs=0.2)


def after_a_pause(clean, soft=0):
    """(input, output, sample) with 0.3 s without speech, up to that sample. `soft`: so many ms of soft sound before
    it that are in the input only, as a client that suppresses noise leaves them out."""
    x, y, clips = clean
    k = loud_place(y, clips, 400)
    x, y = x.copy(), y.copy()
    x[k - 300 * 48 : k] *= 1e-4
    x[k - soft * 48 : k] = 0.004 * np.random.default_rng(3).normal(0, 1, soft * 48)
    y[k - 300 * 48 : k + 312] *= 1e-4
    return x, y, k


@pytest.mark.parametrize("speech_ms", [120, 200])
def test_a_cut_just_after_the_buffer_moved_is_still_a_jump(clean, speech_ms):
    """The delay goes up by 10 ms in a pause, and a cut takes it back after so little speech."""
    x, y, k = after_a_pause(clean)
    up, at = k - 150 * 48, k + (speech_ms + 10) * 48
    z = np.concatenate([y[:up], np.zeros(480), y[up:-480]])
    z = np.concatenate([z[:at], z[at + 480 :], np.zeros(480)])
    got = events(x, z, "delay_jump")
    assert [round(e["ms"]) for e in got] == [10, -10]
    for e, true in zip(got, (up / SR, at / SR), strict=True):
        assert e["between_s"][0] - 0.05 <= true <= e["between_s"][1] + 0.05


def test_a_jump_where_the_client_left_soft_speech_out_lies_between_two_moments(clean):
    """Soft speech that is not in the output has no delay, so it cannot tell on which side of it the jump was."""
    x, y, k = after_a_pause(clean, soft=250)
    at = k + 5 * 48  # with more speech in front of it the old delay would be heard there
    z = np.concatenate([y[:at], y[at + 480 :], np.zeros(480)])
    (e,) = events(x, z, "delay_jump")
    assert e["ms"] == pytest.approx(-10, abs=0.5)
    assert e["between_s"][0] < k / SR - 0.2 and e["between_s"][1] > at / SR - 0.05  # heard over 40 ms


def test_the_time_of_a_jump_comes_from_where_the_delay_was_heard():
    """In soft speech that the client left out the path may change anywhere, because nothing speaks against it."""
    lag = np.repeat([100, 90], 50) * delay.R // 1000
    corr = np.full(100, 0.9)
    corr[45:90] = 0.1
    p, q = segs = delay.segments(lag, corr, np.ones(100, bool))
    (e,) = analysis.jump_events(SimpleNamespace(segs=segs, jumps=delay.jumps(segs, 99)), LIM)
    last, first = (44 * delay.HOP + delay.WIN) / delay.R + 0.1, 90 * delay.HOP / delay.R + 0.09
    assert (p.last_ms, q.first_ms) == (100, 90) and e["between_s"] == pytest.approx([last, first])


def test_a_jump_costs_half_after_a_pause_and_at_a_click():
    active = np.ones(100, bool)
    active[20:30] = active[50:59] = False  # 100 ms is a pause, and 90 ms is none
    cost = delay._costs(active, 6.0, [0.9], 0.1)
    assert np.flatnonzero(cost == 3.0).tolist() == [30, *range(75, 83)] and set(cost) == {3.0, 6.0}


def test_events_during_a_chirp_do_not_count(clean):
    x, y, _ = clean
    z = y.copy()
    z[int(0.27 * SR) : int(0.28 * SR)] = 0
    assert analysis.analyse(x, z, LIM)[1]["events"] == []


# --- a volume control that moves, and a voice at full scale ----------------------------------------------


def _voice(seconds=16, seed=3):
    """Noise like speech: two seconds with much treble and two with little, in turn."""
    rng = np.random.default_rng(seed)
    n = int(seconds * SR)
    low, high = (rng.normal(0, 1, n) for _ in range(2))
    low = sosfiltfilt(butter(4, [150, 3000], "bandpass", fs=SR, output="sos"), low)
    high = sosfiltfilt(butter(4, [5000, 13000], "bandpass", fs=SR, output="sos"), high)
    dull = np.sin(2 * np.pi * np.arange(n) / SR / 4) > 0
    return 0.05 * (low / low.std() + np.where(dull, 0.01, 0.1) * high / high.std())


def _volume(n):
    """Louder where that voice has little treble."""
    return 10 ** (6 * np.sin(2 * np.pi * np.arange(n) / SR / 4) / 20)


def _levels(ref, deg):
    return detect.levels(detect.prepare(ref, deg))


def test_a_volume_that_moves_is_no_lost_treble():
    x = _voice()
    m = _levels(x, x * _volume(len(x)))
    assert m["bands"]["9000-12000"]["change_db"] < -3
    assert m["treble_change_db"] == pytest.approx(0, abs=0.7)


@pytest.mark.parametrize("lost_db", (3, 6, 20))
def test_lost_treble_shows_as_much_when_the_volume_moves(lost_db):
    x = _voice()
    low = oaconvolve(x, firwin(255, 8000, fs=SR), "same")
    dull = low + (x - low) * 10 ** (-lost_db / 20)
    still, moving = (_levels(x, y)["treble_change_db"] for y in (dull, dull * _volume(len(x))))
    assert still == pytest.approx(-lost_db, abs=1)
    assert moving == pytest.approx(still, abs=1)


def _at_full_scale(x, peaks):
    """One sample at full scale at each of these seconds, as in a voice that is made too loud."""
    y = x.copy()
    for t in peaks:
        y[int(t * SR)] = 1.0
    return y


def test_a_cut_off_peak_is_counted_and_explains_the_energy_it_makes():
    x = _voice()
    m, clean = _levels(x, _at_full_scale(x, (5.0, 9.0))), _levels(x, x)
    assert [p["at_s"] for p in m["cut_off_peaks"]] == [5.0, 9.0]
    assert clean["cut_off_peaks"] == []
    assert m["bands"]["20400-24000"]["output_db"] > clean["bands"]["20400-24000"]["output_db"] + 10
    assert m["stopband_beside_peaks_db"] == pytest.approx(clean["stopband_beside_peaks_db"], abs=1)


def test_an_input_at_full_scale_is_no_cut_off_peak():
    x = _at_full_scale(_voice(), (5.0, 9.0))
    assert _levels(x, x)["cut_off_peaks"] == []
