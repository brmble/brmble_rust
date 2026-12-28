"""Statistics, frozen files, run validity and exit codes: the rules around the measurements."""

import hashlib
import itertools
import json
import os
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import numpy as np
import pytest
from synth import recording

from brmble_harness import (
    baseline,
    calibrate,
    cli,
    corpus,
    detect,
    material,
    metrics,
    opus,
    pool,
    proof,
    report,
    rig,
    selftest,
    stats,
    trials,
)
from brmble_harness.config import limits


def test_allowance_matches_the_example_in_the_specification():
    """docs/research/03, 7.2: no false alarm in 10 hours gives at most 0.30 per hour and an allowance of 2."""
    assert stats.rate_upper(0, 10) == pytest.approx(0.30, abs=0.005)
    assert stats.allowance(0, 10) == 2


@pytest.mark.parametrize(("sd", "pairs"), [(0.39, 373), (0.59, 854)])
def test_sample_size_matches_the_specification(sd, pairs):
    """docs/research/03, 8.2, item 3."""
    assert stats.pairs_needed(sd) == pairs


def width(r):
    return r["high"] - r["low"]


def test_interval_draws_whole_groups():
    rng = np.random.default_rng(0)
    offsets = np.repeat(rng.normal(0, 1, 8), 50)
    by_group = stats.paired_interval(offsets, {"run": np.repeat(np.arange(8), 50)})
    by_clip = stats.paired_interval(offsets, {"run": np.arange(400)})
    assert width(by_group) > 3 * width(by_clip)
    with pytest.raises(ValueError):
        stats.paired_interval([1, 2], {"run": [0, 0]})


def test_interval_counts_speakers_that_come_back_in_every_run():
    """docs/research/03, 7.1: resample by speaker, trace and run together. Here only the speaker matters."""
    rng = np.random.default_rng(1)
    effect = rng.normal(0, 1, 6)
    speaker, run = np.tile(np.arange(6), 40), np.repeat(np.arange(40), 6)
    noise = rng.normal(0, 0.05, 240)
    both = stats.paired_interval(effect[speaker] + noise, {"speaker": speaker, "run": run})
    # With 6 speakers the mean is known to about sd / sqrt(6) on both sides, however many runs there are.
    assert width(both) > 2 * effect.std() / 6**0.5
    assert width(both) > 5 * width(stats.paired_interval(effect[speaker] + noise, {"run": run}))
    # In the other direction too: many speakers do not hide that there were few runs.
    few = stats.paired_interval(effect[run % 6] + noise, {"speaker": np.arange(240), "run": run % 6})
    assert width(few) > 2 * effect.std() / 6**0.5


def test_reference_settings_are_frozen():
    """These files define the opponent. Changing one is an owner decision (docs/PLAN.md)."""
    want = limits()["reference_settings_sha256"]
    got = {p.stem: hashlib.sha256(p.read_bytes()).hexdigest() for p in (rig.RIG / "settings").glob("*.json")}
    assert got == want


# From src/mumble/SettingsMacros.h and SettingsKeys.h of Mumble 1.5.939, as far as the rig uses them.
MUMBLE_READS = {
    "misc": {"audio_wizard_has_been_shown", "viewed_server_ping_consent_message"},
    "audio": {
        "transmit_mode", "input_system", "output_system", "transmit_cue_when_ptt", "play_mute_cue",
        "notification_volume", "cue_volume", "echo_cancel_mode", "noise_cancel_mode", "output_delay", "audio_quality",
        "loudness",
    },
    "audio_backend": {"pulseaudio_input", "pulseaudio_output"},
    "network": {"frames_per_packet"},
    "update": {"check_for_updates", "check_for_plugin_updates", "auto_update_plugins"},
    "ui": {"send_usage_statistics"},
    "tts": {"enable_tts"},
}  # fmt: skip


@pytest.mark.parametrize("variant", ["default", "tuned", "tuned-72k", "tuned-ns-on", "explain-no-agc-tuned"])
def test_settings_have_names_that_mumble_reads(tmp_path, variant):
    """Mumble silently ignores names that it does not know, and then runs with other settings than we think."""
    out, over = tmp_path / "cfg.json", rig.settings(variant)
    subprocess.run([sys.executable, rig.RIG / "mkcfg.py", out, "mic", "speaker", over], check=True)
    written = {k: v for k, v in json.loads(out.read_text()).items() if isinstance(v, dict)}
    assert [(g, k) for g, v in written.items() for k in v if k not in MUMBLE_READS.get(g, ())] == []
    outside = {"check_for_updates", "check_for_plugin_updates", "auto_update_plugins", "send_usage_statistics"}
    assert {k: v for g in ("update", "ui") for k, v in written[g].items()} == dict.fromkeys(outside, False)


def test_a_variant_that_explains_is_no_reference():
    """It is the reference with one thing changed. Nothing that sets a limit may ever take it."""
    own, tuned = json.loads(rig.settings("explain-no-agc-tuned")), json.loads(rig.settings("tuned"))
    assert own["audio"].pop("loudness") == 30000 and own == tuned
    assert not any(map(rig.explanation, rig.variants()))
    assert rig.explanation("explain-no-agc-tuned-72k") == ("explain-no-agc", "tuned-72k")
    assert (rig.bitrate("tuned"), rig.bitrate("tuned-72k")) == (40000, 72000)
    for strange in ("explain-no-agc-tuned+tuned", "tuned+brmble-40k-10ms"):
        with pytest.raises(rig.RigError, match="no reference"):
            calibrate.calibrate([(None, {"variant": "tuned"}), (None, {"variant": strange})])


def test_limits_keep_the_fixed_values():
    lim = limits()["detectors"]
    fixed = calibrate.FIXED | calibrate.KEPT
    assert {k: lim[k] for k in fixed} == fixed


def test_splits_share_no_speaker():
    cal, ev, proof = (set(corpus.speakers(s)) for s in ("calibration", "evaluation", "proof"))
    assert cal and ev and proof and not (cal & ev or cal & proof or ev & proof)
    assert not set(corpus.speakers("false_alarms")) & (cal | proof)
    a, b = ({e["name"] for e in corpus.plc_challenge()["splits"][s]} for s in ("calibration", "evaluation"))
    assert a and b and not a & b


def test_the_proof_has_enough_speakers_with_separate_speech():
    """59 independent trials without a miss are needed to prove 95%."""
    who = corpus.speakers("proof")
    assert len(who) >= 59
    for s in who:
        names = [
            e["name"] for k in range(selftest.PIECES["proof"]) for g in material.speaker_piece("proof", s, k) for e in g
        ]
        assert len(set(names)) == len(names) and {n.split("_")[0] for n in names} == {s}


def test_only_totals_come_out_of_the_false_alarm_count():
    """Four of these speakers are kept for a rehearsal, so nothing may show which of them had what, or where."""
    kinds = dict.fromkeys(calibrate.KINDS, 0)
    rows = [
        {"codec": "x", "speakers": {who: {"hours": 1.0, "counts": kinds | {"gap": n}}}, "mismatch_not_followed": 1,
         "cut_or_slide": 0}
        for who, n in (("p1", 0), ("p2", 3))
    ]  # fmt: skip
    got = calibrate.rates(rows)
    assert set(got) == {"hours", "speakers", "kinds", "mismatch_not_followed", "cut_or_slide"}
    assert got["speakers"] == 2 and got["kinds"]["gap"]["count"] == 3 and got["kinds"]["gap"]["speakers_with_one"] == 1
    assert "p1" not in json.dumps(got) and "p2" not in json.dumps(got)


def test_whole_pieces_get_their_limits_from_the_used_speakers_and_moments_do_not(monkeypatch):
    """The false alarms are counted on the "evaluation" speakers too, so no limit for a moment may come from them."""
    assert calibrate.WHOLE_PIECES == ("calibration", "evaluation")
    asked = {split for split, *_ in calibrate._whole_pieces()}
    assert asked == set(calibrate.WHOLE_PIECES)
    assert not {s for split in calibrate.WHOLE_PIECES for s in corpus.speakers(split)} & set(corpus.speakers("proof"))
    seen = set()
    monkeypatch.setattr(material, "build", lambda split, *_: seen.add(split) or (_ for _ in ()).throw(KeyError))
    for f in (calibrate._offline, calibrate._mismatches):
        with pytest.raises(KeyError):
            f(0, "codec-40k-10ms", 60)
    assert seen == {"calibration"}


@pytest.mark.parametrize("splits", [["calibration"], ["evaluation"], ["calibration", "evaluation", "other"]])
def test_a_calibration_needs_the_recordings_of_both_groups_and_of_nobody_else(tmp_path, monkeypatch, splits, capsys):
    folders = [tmp_path / s for s in splits]
    runs = {f: [(f, {"split": f.name, "variant": v}) for v in trials.VARIANTS] for f in folders}
    monkeypatch.setattr(corpus, "verify", lambda *a: 0)
    monkeypatch.setattr(rig, "find_runs", lambda folder: [])
    monkeypatch.setattr(rig, "session", lambda folder, *a, **k: (runs[Path(folder)], {}))
    monkeypatch.setattr(calibrate, "calibrate", lambda *a: pytest.fail("the work was started"))
    assert cli.main(["calibrate", *map(str, folders)]) == cli.BROKEN
    assert "calibration needs recordings" in (e := capsys.readouterr().err) or "no limit may come from that" in e


def test_false_alarm_speech_is_ten_hours_without_repetition():
    """docs/research/03, 7.2."""
    used = [[e for g in groups for e in g] for groups in material.pieces("false_alarms")]
    names = [e["name"] for piece in used for e in piece]
    assert len(set(names)) == len(names)
    judged = sum(
        sum(e["samples"] / 48000 + 0.3 for e in g) - 0.3 + 0.36 for p in material.pieces("false_alarms") for g in p
    )
    assert judged / 3600 >= 10


def test_material_can_be_built_again_from_its_description(monkeypatch):
    rng = np.random.default_rng(0)
    speech = {e["name"]: rng.normal(0, 0.01, e["samples"]) for e in corpus.utterances("calibration", "p240")}
    monkeypatch.setattr(corpus, "load_vctk", lambda e: speech[e["name"]])
    m = material.assemble(material.speaker_piece("calibration", "p240", 0))
    assert np.array_equal(material.rebuild(json.loads(json.dumps(m.meta()))).audio, m.audio)


def good_run(tmp_path, **change):
    import soundfile as sf

    sf.write(tmp_path / "rec.wav", np.zeros((48000, 2)), 48000)
    run = {
        "exit_code": 0,
        "floor_ms": None,
        "material": {"seconds": 0.9},
        "versions": {"client_reports": "1.5.939", "server_reports": "1.5.939"},
        "host_cpu": {"mean": 0.1, "max_1s": 0.9, "start": 0.1},
        "client_error": [],
        "stall": {"late_ms_max": 1.0},
        "block_ms": {"bus": 0.5, "trash": 0.5},
    }
    return run | change


def test_run_validity(tmp_path, monkeypatch):
    monkeypatch.setattr(rig, "input_problems", lambda *a: [])  # test_rig.py covers the input channel
    assert rig.invalid_reasons(good_run(tmp_path), tmp_path) == []
    bad = [
        {"exit_code": 3},
        {"host_cpu": {"mean": 0.9, "max_1s": 1}},
        {"stall": {"late_ms_max": 50}},
        {"stall": None},
        {"material": {"seconds": 5}},
        {"versions": {"client_reports": "1.5.857", "server_reports": "1.5.939"}},
        {"block_ms": {"bus": 0.5, "trash": 10.0}},
        {"block_ms": {}},
    ]
    for change in bad:
        assert len(rig.invalid_reasons(good_run(tmp_path, **change), tmp_path)) == 1, change


def test_work_holds_while_somebody_else_measures(tmp_path, monkeypatch):
    flag, naps = tmp_path / "QUIET", []

    def nap(seconds):
        naps.append(seconds)
        if len(naps) == 2:
            flag.unlink()

    monkeypatch.setattr(pool, "GONE_FOR", 0)
    monkeypatch.setattr(pool.time, "sleep", nap)
    monkeypatch.setenv("HARNESS_PAUSE_FILE", str(flag))
    assert pool.run_all(abs, [(-1,)], workers=1) == [1] and not naps
    flag.touch()
    assert pool.run_all(abs, [(-1,)], workers=1) == [1] and len(naps) == 2
    flag.touch()
    os.utime(flag, (0, 0))  # forgotten long ago
    assert not pool.paused()


def test_variants_take_turns():
    order = rig.interleave(rig.plan("a", "evaluation", 2, 2), rig.plan("b", "evaluation", 2))
    assert [v for v, *_ in order] == ["a", "b", "a", "a", "b", "a"]
    assert len(set(order)) == 6


def analysed(name, seed, repeat, delay):
    speech = delay and {"median": delay, "p95": delay}
    zero = dict.fromkeys(("gain_db", "clip_runs", "gap_ms", "events_per_minute"), 0) | {"cut_off_peaks": []}
    return zero | {
        "run": name,
        "variant": "tuned",
        "seed": seed,
        "repeat": repeat,
        "seconds_judged": 60,
        "delay_ms": {"speech": speech, "chirps": None, "chirps_unclear": 0, "chirps_sent": 0},
        "counts": {"gap": 0 if delay else 1, "discontinuity": 0, "delay_jump": 0},
        "clips": [
            {
                "clip": 0,
                "speaker": f"p{seed}",
                "found": bool(delay),
                **dict.fromkeys(("visqol", "plcmos"), 4.0 if delay else 1.0),
            }
        ],
        "events": [],
        "buffers": [],
    }


def test_a_run_without_output_stays_visible():
    good = [analysed("a", 0, 1, 60.0), analysed("b", 1, 1, 70.0)]
    v = baseline.by_variant([*good, analysed("silent", 1, 2, None)])["tuned"]
    assert (v["runs"], v["without_output"]) == (3, ["silent"])
    assert v["delay_median_per_run"] == [60.0, 70.0]
    assert v["visqol"]["mean"] == pytest.approx(3.0)
    assert v["counts"]["gap"] == 1
    v = baseline.by_variant([analysed("silent", 1, 2, None)])["tuned"]
    assert v["delay_of_run_medians"] is None and v["visqol"]["mean"] == 1.0


def test_pairs_with_a_silent_run_stay_in_the_event_comparison():
    """Silence has no delay to compare, but its missing speech is exactly what must be compared."""
    runs = [analysed(f"{s}{r}", s, r, 60.0 + s) for s in range(3) for r in (1, 2)]
    runs[1] = analysed("silent", 0, 2, None) | {"events_per_minute": 12.0}
    pairs = baseline.against_itself(runs)
    assert pairs["delay_ms"]["n"] == 2
    assert pairs["events_per_minute"]["n"] == 3
    assert pairs["events_per_minute"]["mean"] == pytest.approx(-4.0)
    assert pairs["visqol"]["n"] == 3 and pairs["visqol"]["mean"] == pytest.approx(1.0)


def test_scores_of_repeated_runs_are_drawn_by_speaker_and_run():
    """Two speakers in every one of ten inputs: that is two speakers, not twenty independent clips."""
    runs = [analysed(f"{s}{r}", s, r, 60.0) for s in range(10) for r in (1, 2)]
    for r in runs:
        r["clips"] = [
            {
                "clip": i,
                "speaker": f"p{i}",
                "found": True,
                "visqol": 4 + (0.3 - 0.6 * i) * (r["repeat"] == 1),
                "plcmos": 4,
            }
            for i in (0, 1)
        ]
    v = baseline.against_itself(runs)["visqol"]
    assert (v["mean"], v["low"], v["high"]) == pytest.approx((0.0, -0.3, 0.3), abs=0.01)
    assert not v["not_worse"]


@pytest.mark.parametrize("found", [True, False])
def test_clip_without_recognisable_speech_gets_the_lowest_score(found):
    """PLCMOS hears clean speech when it is the wrong speech."""
    row = baseline.clip_row(3, {"speaker": "p1"}, found, {"visqol": 3.1, "plcmos": 4.4})
    assert (row["visqol"], row["plcmos"]) == ((3.1, 4.4) if found else (1.0, 1.0))
    assert row["raw"] == {"visqol": 3.1, "plcmos": 4.4}


def test_mixed_recordings_have_different_speakers():
    """Several recordings of one speaker lie next to each other on disk, and must not end up in one mix."""
    plan = [(f"{v}_{s}", {"variant": v, "seed": s}) for v in ("default", "tuned") for s in
            sorted(source for _, _, source, _ in rig.speaker_plan("x", "calibration", 3))]  # fmt: skip
    groups = calibrate.talker_groups(plan)
    assert len(groups) == 60
    for group, (variant, _) in groups:
        assert {r["variant"] for _, r in group} == {variant}
        assert len({r["seed"].split(".")[0] for _, r in group}) == 4


def _good(codec, low, mid, hours=2.0):
    """A row of calibrate._mismatches(): mismatches begin at these limits."""
    bands = {"low": low, "mid": mid}
    return {
        "codec": codec,
        "hours": hours,
        "bands": {k: [sum(x > v for v in b) for x in calibrate.MATCH_LIMITS] for k, b in bands.items()},
    }


def test_the_budget_for_mismatches_holds_for_both_bands_together_and_in_the_worst_setting():
    # In 2 hours each band may have one mismatch, so the second lowest score sets the limit.
    noisy = _good("a", low=[0.5, 0.9, 0.91], mid=[0.2, 0.4, 0.5])
    quiet = _good("b", low=[0.8, 0.85], mid=[])
    assert calibrate.match_limits([noisy]) == {"match_low": 0.9, "match_mid": 0.4}
    # A quiet setting leaves nothing over for a noisy one.
    assert calibrate.match_limits([noisy, quiet]) == {"match_low": 0.85, "match_mid": 0.4}
    for r in (noisy, quiet):
        assert (r["bands"]["low"][85] + r["bands"]["mid"][40]) / r["hours"] <= calibrate.MISMATCH_PER_HOUR


def test_more_mismatches_that_grow_together_do_not_raise_the_limit():
    row = _good("a", low=[], mid=[])
    row["bands"]["low"] = [0 if x < 0.5 else 3 if x < 0.7 else 1 for x in calibrate.MATCH_LIMITS]
    assert calibrate.match_limits([row])["match_low"] == 0.49


def test_no_limit_within_the_budget_is_an_error():
    row = _good("a", low=[-1, -1], mid=[])
    with pytest.raises(calibrate.RigError, match="low band"):
        calibrate.match_limits([row])


def test_the_budget_counts_what_the_detector_counts(monkeypatch):
    rate, frame = trials.OFFLINE["codec-40k-20ms"]
    x = recording()[0]
    monkeypatch.setattr(material, "build", lambda *_: SimpleNamespace(audio=x))
    bands = calibrate._mismatches(0, "codec-40k-20ms", 20)["bands"]
    a = detect.prepare(x, opus.roundtrip(x, rate, frame), calibrate.FIXED["jump_cost"])
    a.other_mode = detect.other_mode(a, rate, frame)
    a.alone = detect.opus_alone(a, rate, frame, places=detect.KNOWN_PLACE)
    seen = 0
    for band, limit in itertools.product(("low", "mid"), (30, 60, 80, 90, 95)):
        only = calibrate.FIXED | {"match_low": -9.0, "match_mid": -9.0, f"match_{band}": limit / 100}
        found = sum(bool(e["match"]) for e in detect.mismatches(a, only))
        assert bands[band][limit] == found
        seen += found
    assert seen > 5


@pytest.mark.parametrize("without", ["tuned", "default", "both"])
def test_calibration_without_recorded_mixes_fails(monkeypatch, without):
    """The talker limits would then come from offline speech alone, and nothing would say so."""

    def started(*a, **k):
        raise AssertionError("the work was started")

    monkeypatch.setattr(calibrate, "run_all", started)
    found = [
        ("f", {"variant": v, "seed": s}) for v in trials.VARIANTS for s in range(2 if without in (v, "both") else 5)
    ]
    with pytest.raises(rig.RigError, match="talkers"):
        calibrate.calibrate(found)


@pytest.fixture
def no_corpus(tmp_path, monkeypatch):
    monkeypatch.setenv("BRMBLE_HARNESS_DATA", str(tmp_path))
    corpus.verify.cache_clear()
    yield
    corpus.verify.cache_clear()


def test_missing_speech_is_a_broken_harness(no_corpus, capsys):
    assert cli.main(["selftest", "--offline", "--split", "calibration"]) == cli.BROKEN
    assert "no verdict" in capsys.readouterr().err


@pytest.mark.parametrize(("status", "code"), [("pass", 0), ("fail", 1), (selftest.FEW, 2)])
def test_exit_code_follows_the_gates(monkeypatch, tmp_path, status, code):
    result = {"status": status, "gates": [{"id": "x", "pass": status == "pass", "value": 0, "limit": 1, "repro": [],
                                           "state": {"pass": "passed", "fail": "failed"}.get(status, "unproven"),
                                           "decides": True}],
              "seconds": 1, "recordings": [], "faults": [], "not_covered": {}, "perceptual": {}, "clean": {},
              "mode": "offline only", "split": "proof", "speakers": 64,
              "clipping_ladder": {"samples": [], "found_of": {}}}  # fmt: skip
    monkeypatch.setattr(corpus, "verify", lambda: 0)
    monkeypatch.setattr(selftest, "run", lambda *a: result)
    monkeypatch.setattr(proof, "allow", lambda *a: None)
    assert cli.main(["selftest", "--offline", "--out", str(tmp_path)]) == code
    assert json.loads((tmp_path / "report.json").read_text())["status"] == status
    assert f"Self-test: {status}" in (tmp_path / "report.md").read_text()


def test_the_level_beside_the_same_speech_gets_a_limit_from_the_largest_difference(monkeypatch):
    """Every recording of tuned Mumble with every one of default Mumble, for the same speech only."""
    levels = {"a": (5.0, 4.0), "b": (5.4, 4.1), "c": (4.6, 4.2), "d": (9.0, 9.1)}

    def run(variant, text):
        clips = [{"speaker": "p1", "files": [f"{text}{n}"]} for n in range(4)]
        return {"variant": variant, "material": {"clips": clips}}

    found = [("a", run("tuned", "x")), ("b", run("tuned", "x")), ("c", run("default", "x")), ("d", run("default", "y"))]
    behind = {"codec-40k-10ms": -0.2, "codec-72k-10ms": 0.04, "codec-40k-20ms": 0.1}
    monkeypatch.setattr(calibrate, "speaker_pieces", lambda split: [("p1", 0)])
    monkeypatch.setattr(calibrate, "_once_more", lambda split, speaker, piece, codec: behind[codec])
    monkeypatch.setattr(calibrate.trials, "recorded_level", lambda folder, run, part: levels[folder][part])
    monkeypatch.setattr(calibrate, "run_all", lambda f, jobs, *_: [f(*j) for j in jobs])
    # 5.4 - 4.6 is the largest. The other text of "d" is far from all of them, and is beside nothing.
    assert calibrate.level_beside(found) == {
        "codec-40k-10ms": 0.7, "codec-72k-10ms": 0.5, "codec-40k-20ms": 0.6, "rig-tuned": 1.3, "rig-default": 1.3,
    }  # fmt: skip


def test_what_recordings_may_be():
    row = {"delay_ms": 60.0, "drift_ppm": 1.0, "stopband_level_db": -90.0, "treble_db": -1.0, "clips_per_minute": 0.0,
           "cut_off_per_minute": 0.0, "stopband_db": 10.0, "level_db": 3.0, "noise_dbfs": -80.0}  # fmt: skip
    louder = row | {"level_db": 7.0, "cut_off_per_minute": 9.0}
    codec, recording = (calibrate.ranges([row, louder], 15.0, live) for live in (False, True))
    assert codec["level_min_db"] == 2.0
    assert recording["level_min_db"] == 2.5
    assert codec["cut_off_per_minute"] == recording["cut_off_per_minute"] == 11.0
    assert (codec["treble_min_db"], recording["treble_min_db"]) == (-3.0, -1.5)
    assert codec["level_max_db"] == recording["level_max_db"] == 8.0


def test_one_click_does_not_widen_the_range_of_the_highest_band():
    row = {"delay_ms": 60.0, "drift_ppm": 1.0, "stopband_level_db": -83.0, "treble_db": -1.0, "clips_per_minute": 0.0,
           "cut_off_per_minute": 0.0, "stopband_db": 10.0, "level_db": 3.0, "noise_dbfs": -80.0}  # fmt: skip
    click = row | {"stopband_level_db": -70.0, "stopband_db": 43.0, "level_db": 2.0}
    kind = calibrate.ranges([row, row, click], 15.0, True, 25)
    assert kind["stopband_max_db"] == -77.0
    assert kind["level_min_db"] == 1.5 and kind["runs"] == 3  # for everything else the piece counts
    assert calibrate.ranges([click], 15.0, True, 25)["stopband_max_db"] == -64.0


def test_nothing_is_rounded_before_it_is_compared(monkeypatch):
    """A value just past its limit is past its limit."""
    m = {"seconds_judged": 60.0, "delay_ms": {"speech": {"median": 60.0}}, "drift_ppm": 20.0004, "level_change_db": 0.0,
         "bands": {"20400-24000": {"output_db": -99.0}}, "stopband_beside_peaks_db": -99.0, "treble_change_db": 0.0,
         "clip_runs": 0, "cut_off_peaks": [],
         "noise_floor_dbfs": None}  # fmt: skip
    kind = {"delay_max_ms": 80, "drift_ppm": 20.0, "stopband_max_db": -60, "treble_min_db": -3, "clips_per_minute": 2,
            "cut_off_per_minute": 2, "level_min_db": -1, "level_max_db": 1, "noise_max_dbfs": -80,
            "events_may_be_real": False}  # fmt: skip
    assert trials.judge("drift_plus_200ppm", [], m, kind)[0]

    load = rig.HostLoad()
    load.samples = [0.50004, 0.50004]
    assert load.summary()["mean"] > 0.5 and load.summary()["start"] > 0.5

    monkeypatch.setattr(metrics, "visqol", lambda *a: 4.00049)
    monkeypatch.setattr(metrics, "plcmos", lambda *a: 3.00049)
    x = np.sin(np.arange(48000 * 5) / 20)
    assert metrics.score_clip(x, x) == {"visqol": 4.00049, "plcmos": 3.00049}


def test_reports_are_rounded_where_people_read_them():
    assert report.rounded({"a": [1.23456789, (np.float64(2.00001), 3)], "b": "x", "c": None, "d": True}) == {
        "a": [1.2346, [2.0, 3]], "b": "x", "c": None, "d": True}  # fmt: skip


class TestMetrics:
    @pytest.fixture(autouse=True)
    def installed(self):
        pytest.importorskip("visqol")
        pytest.importorskip("speechmos")

    def test_models_are_the_pinned_ones(self):
        assert len(metrics.check_models()) == 2

    def test_other_model_is_refused(self, monkeypatch):
        file, _ = metrics.MODELS["visqol"]
        monkeypatch.setitem(metrics.MODELS, "visqol", (file, "0" * 64))
        with pytest.raises(metrics.MetricError):
            metrics.check_models()

    def test_visqol_without_its_lattice_runtime_is_refused(self, monkeypatch):
        import sys

        metrics._visqol.cache_clear()
        for name in [m for m in sys.modules if m.startswith(("ai_edge_litert", "visqol"))]:
            monkeypatch.delitem(sys.modules, name)
        monkeypatch.setitem(sys.modules, "ai_edge_litert", None)
        with pytest.raises((metrics.MetricError, ImportError)):
            metrics.visqol(np.zeros(32000), np.zeros(32000))
        metrics._visqol.cache_clear()

    def test_silent_output_gets_the_lowest_score(self):
        from synth import speech

        x = speech(5, seed=1)
        assert metrics.score_clip(x, 0 * x) == {"visqol": 1.0, "plcmos": 1.0}

    def test_scores_ignore_level_and_repeat_exactly(self):
        from synth import speech

        from brmble_harness import opus

        # Codec output, because ViSQOL is erratic for two identical artificial signals (3.9 to 4.4).
        x = speech(5, seed=1)
        y = opus.roundtrip(x)
        a, b = metrics.score_clip(x, y), metrics.score_clip(x, y * 10 ** (-12 / 20))
        assert a == metrics.score_clip(x, y)
        # Uncorrected, 12 dB costs 0.15 PLCMOS (docs/research/03, section 2).
        assert a["plcmos"] == pytest.approx(b["plcmos"], abs=0.05)
        assert a["visqol"] == pytest.approx(b["visqol"], abs=0.02)
