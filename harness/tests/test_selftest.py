"""The self-test must not be able to pass on too little, on an average, or on something it did not measure."""

import copy

import numpy as np
import pytest

from brmble_harness import calibrate, cli, corpus, faults, material, rig, selftest, stats, trials

PROFILES = selftest.profiles(with_rig=True)
SPEAKERS = [f"p{i}" for i in range(64)]


def result(profile, fault, speaker, number=0, found=None):
    good = fault not in trials.CONTROLS if found is None else found
    return {"profile": profile, "fault": fault, "unit": speaker, "key": (profile, speaker, number), "found": good,
            "marks": [], "evidence": {}}  # fmt: skip


@pytest.fixture(scope="module")
def perfect():
    """What a flawless run of the whole self-test would hand to the gates."""
    kinds = {k: 0 for k in calibrate.KINDS}
    return {
        "results": [result(p, f, s, n) for p in PROFILES for f in faults.FAULTS for s in SPEAKERS for n in (0, 1)]
        + [result(p, f, s) for p in PROFILES for f in trials.TALKERS for s in SPEAKERS],
        "clean": [{"profile": p, "hours": 0.5, "counts": kinds, "events": []} for p in trials.OFFLINE],
        "drops": [
            {"profile": p, "none": {"visqol": 4.5, "plcmos": 4.5}, "clipping": {"visqol": 4.5, "plcmos": 4.5}}
            | {f: {"visqol": 3.0, "plcmos": 3.0} for f in selftest.METRIC_FAULTS}
            for p in PROFILES
        ],
    }


@pytest.fixture(autouse=True)
def frozen(monkeypatch):
    rates = {c: {"kinds": {k: {"upper_95_per_hour": 0.3} for k in calibrate.KINDS}} for c in trials.OFFLINE}
    monkeypatch.setattr(selftest, "limits", lambda: {"false_alarms": {"codecs": rates}})


def failed(data, with_rig=True):
    return [g["id"] for g in selftest.gates(data["results"], data["clean"], data["drops"], with_rig) if not g["pass"]]


def miss(data, profile, fault, *speakers, number=0):
    """The same results with a miss for each of these speakers. A speaker may be named twice."""
    out = copy.copy(data)
    out["results"] = list(data["results"])
    for n, s in enumerate(speakers):
        key = (profile, s, number + (speakers[:n].count(s)))
        i = next(i for i, r in enumerate(out["results"]) if r["key"] == key and r["fault"] == fault)
        out["results"][i] = out["results"][i] | {"found": not out["results"][i]["found"]}
    return out


def test_a_flawless_run_passes(perfect):
    assert failed(perfect) == []
    offline = perfect | {"results": [r for r in perfect["results"] if not r["profile"].startswith("rig-")]}
    offline["drops"] = [d for d in perfect["drops"] if not d["profile"].startswith("rig-")]
    assert failed(offline, with_rig=False) == []
    assert failed(offline), "without recordings the rig gates may not vanish"


@pytest.mark.parametrize("profile", PROFILES)
def test_one_weak_profile_is_not_hidden_by_the_others(perfect, profile):
    """5 misses in 640 trials of all profiles together would be 99%."""
    assert failed(miss(perfect, profile, "skip_10ms", *SPEAKERS[:5])) == [f"found.{profile}.skip_10ms"]
    assert failed(miss(perfect, profile, "none", *SPEAKERS[:5])) == [f"quiet.{profile}.none"]


def test_too_few_trials_prove_nothing(perfect):
    few = perfect | {"results": [r for r in perfect["results"] if r["unit"] in SPEAKERS[:20]]}
    ids = failed(few)
    assert "found.rig-default.gap_10ms" in ids and "found.codec-40k-10ms.talker_missing" in ids


def states(data, final=False):
    got = selftest.gates(data["results"], data["clean"], data["drops"], True, final=final)
    return {g["id"]: g for g in got}


def of_ten_speakers(data):
    """Six pieces each, as calibration has them."""
    more = [r | {"key": (*r["key"][:2], n)} for r in data["results"] if r["unit"] in SPEAKERS[:10] and r["key"][2] == 0
            for n in range(6 if r["fault"] in faults.FAULTS else 1)]  # fmt: skip
    return data | {"results": more}


def test_too_few_speakers_is_no_failure_and_no_pass(perfect):
    ten = of_ten_speakers(perfect)
    got = states(ten)
    faulty = [g for i, g in got.items() if i.startswith(("found.", "quiet."))]
    assert {g["state"] for g in faulty} == {"unproven"} and not any(g["pass"] for g in faulty)
    assert "60/60 (100%)" in got["found.rig-tuned.gap_10ms"]["value"]
    assert {g["state"] for i, g in got.items() if not i.startswith(("found.", "quiet."))} == {"passed"}
    # The share itself still has to be good enough, and a missing result is a failure.
    who = SPEAKERS[:4]
    assert states(miss(ten, "rig-tuned", "gap_10ms", *who[:3]))["found.rig-tuned.gap_10ms"]["state"] == "unproven"
    assert states(miss(ten, "rig-tuned", "gap_10ms", *who))["found.rig-tuned.gap_10ms"]["state"] == "failed"
    none = ten | {"results": [r for r in ten["results"] if r["fault"] != "gap_10ms"]}
    assert states(none)["found.rig-tuned.gap_10ms"]["state"] == "failed"


def test_with_enough_speakers_there_is_only_passed_and_failed(perfect):
    assert {g["state"] for g in states(perfect).values()} == {"passed"}
    weak = states(miss(perfect, "rig-tuned", "gap_10ms", *SPEAKERS[:3]))  # 98%, but three misses
    assert weak["found.rig-tuned.gap_10ms"]["state"] == "failed"


def test_the_proof_knows_only_passed_and_failed(perfect):
    assert {g["state"] for g in states(of_ten_speakers(perfect), final=True).values()} == {"passed", "failed"}


def test_state_of_the_whole_selftest():
    assert selftest.status([{"state": "passed"}] * 2) == "pass"
    assert selftest.status([{"state": "passed"}, {"state": "unproven"}]) == selftest.FEW
    assert selftest.status([{"state": "failed"}, {"state": "unproven"}]) == "fail"


@pytest.mark.parametrize("fault", ["gap_10ms", "plc_procedure_only", "talker_missing", "talker_control"])
def test_a_gate_without_trials_fails(perfect, fault):
    less = perfect | {"results": [r for r in perfect["results"] if (r["profile"], r["fault"]) != ("rig-tuned", fault)]}
    control = fault in trials.CONTROLS
    assert failed(less) == [f"{'quiet' if control else 'found'}.rig-tuned.{fault}"]


def test_missing_scores_and_missing_clean_audio_fail(perfect):
    ids = failed(perfect | {"clean": perfect["clean"][1:], "drops": perfect["drops"][:-1]})
    first, last = list(trials.OFFLINE)[0], PROFILES[-1]
    assert {f"false_alarms.{first}.{k}" for k in calibrate.KINDS} <= set(ids)
    asked = {f"{m}.drops_for.{last}.{f}" for m in selftest.MIN_DROP for f in selftest.METRIC_FAULTS}
    assert asked - {"visqol.drops_for.rig-default.bad_resampler"} <= set(ids)


def test_skipped_trials_do_not_count(perfect):
    rows = [
        {k: v for k, v in r.items() if k != "found"} | {"skipped": "no room"}
        if r["fault"] == "gap_10ms" and r["profile"] == "rig-tuned" and r["unit"] in SPEAKERS[:33] and r["key"][2]
        else r
        for r in perfect["results"]
    ]
    assert failed(perfect | {"results": rows}) == ["found.rig-tuned.gap_10ms"]  # 33 of 128 is over a quarter


def test_one_score_is_only_reported():
    """Everything else about a bad resampler still decides, in every profile."""
    ids = {i for i, *_ in selftest.expected(with_rig=True)}
    assert len(ids) == 170 and "visqol.drops_for.rig-default.bad_resampler" not in ids
    assert {f"visqol.drops_for.{p}.bad_resampler" for p in PROFILES if p != "rig-default"} <= ids
    assert {f"plcmos.drops_for.{p}.bad_resampler" for p in PROFILES} <= ids
    assert {f"found.{p}.bad_resampler" for p in PROFILES} <= ids


def test_only_the_detector_decides_about_clipping():
    """Owner decision of 2026-12-26: the scores are reported for clipping, and only reported."""
    ids = {i for i, *_ in selftest.expected(with_rig=True)}
    assert "clipping" not in selftest.METRIC_FAULTS and set(selftest.METRIC_FAULTS) == {
        "bad_resampler", "noise_minus_50dbfs",
    }  # fmt: skip
    assert selftest.MIN_DROP == {"visqol": 0.1, "plcmos": 0.05}
    assert {f"found.{p}.clipping" for p in PROFILES} <= ids
    assert "clipping" in selftest.SCORED


# --- the statistics behind it ---------------------------------------------------------------------------


def test_95_percent_is_proven_from_59_independent_trials():
    assert not stats.proven([(1, 1)] * 58)
    assert stats.proven([(1, 1)] * 59)
    assert not stats.proven([(1, 1)] * 91 + [(0, 1)])
    assert stats.proven([(1, 1)] * 92 + [(0, 1)])
    assert not stats.proven([])


def test_trials_of_one_speaker_are_not_independent():
    assert not stats.proven([(100, 100)] * 10)
    assert stats.proven([(2, 2)] * 64)
    assert stats.proven([(2, 2)] * 63 + [(1, 2)])
    # The same number of misses says less when they all come from one speaker.
    spread = stats.lower_limit([(10, 10)] * 56 + [(9, 10)] * 8)
    together = stats.lower_limit([(10, 10)] * 63 + [(2, 10)])
    assert together < spread < 0.99


def test_a_miss_never_makes_the_proof_stronger():
    limits = [stats.lower_limit([(2, 2)] * (64 - k) + [(1, 2)] * k) for k in range(8)]
    assert limits == sorted(limits, reverse=True)


def test_share_is_compared_without_rounding():
    """1896 of 1996 is 94.99%, which rounds to 95.0%."""
    assert not stats.at_least(1896, 1996, 0.95)
    assert stats.at_least(19, 20, 0.95)


def test_false_alarms_of_one_speaker_widen_the_limit():
    hours = [0.4] * 25
    even, clustered = [1] * 5 + [0] * 20, [5] + [0] * 24
    assert stats.rate_upper(5, 10.0) == pytest.approx(stats.grouped_rate_upper(even, hours)[0], rel=0.05)
    assert stats.grouped_rate_upper(clustered, hours)[0] > 1.4 * stats.rate_upper(5, 10.0)
    assert stats.grouped_rate_upper([0] * 25, hours)[0] == pytest.approx(stats.rate_upper(0, 10.0))


# --- which speech is used for what ----------------------------------------------------------------------


def test_every_speaker_has_one_task():
    sets = {s: set(corpus.speakers(s)) for s in ("calibration", "evaluation", "proof", "false_alarms")}
    assert not sets["proof"] & (sets["calibration"] | sets["evaluation"] | sets["false_alarms"])
    assert not sets["calibration"] & sets["false_alarms"]
    assert len(sets["proof"]) * selftest.PIECES["proof"] >= 124


def test_cases_use_a_speaker_as_often_as_any_other_and_no_sentence_twice():
    cases = selftest.cases("proof")
    assert len(cases) == len(set(cases)) == 512
    assert np.unique([s for s, _ in cases], return_counts=True)[1].tolist() == [8] * 64


def test_the_rehearsal_has_the_pieces_that_were_planned(monkeypatch):
    """docs/research/03, section 8.4: 24 speakers with 6 pieces each, which are 3 recordings with every variant."""
    todo = selftest.cases("evaluation")
    assert len(todo) == len(set(todo)) == 144 and len({s for s, _ in todo}) == 24
    for speaker, piece in todo:
        assert len(material.speaker_piece("evaluation", speaker, piece)) == material.CLIPS_PER_PIECE
    assert selftest.PIECES["evaluation"] == 3 * rig.PIECES

    asked = []
    monkeypatch.setattr(corpus, "verify", lambda: None)
    monkeypatch.setattr(selftest, "run", lambda found, split, *_: asked.append(split) or {"status": "unproven"})
    monkeypatch.setattr(cli, "_judged", lambda r, out: cli.BROKEN)
    assert cli.main(["selftest", "--offline", "--split", "evaluation"]) == cli.BROKEN
    assert asked == ["evaluation"]
