"""The self-test must not be able to pass on too little, on an average, or on something it did not measure."""

import copy

import numpy as np
import pytest

from brmble_harness import calibrate, cli, corpus, faults, material, report, rig, selftest, stats, trials

PROFILES = selftest.profiles(with_rig=True)
SPEAKERS = [f"p{i}" for i in range(64)]
RANGES = {f"rig-{v}": {"level_min_db": 2.4, "level_max_db": 8.0} for v in trials.VARIANTS}


def result(profile, fault, speaker, number=0, found=None):
    good = fault not in trials.CONTROLS if found is None else found
    return {"profile": profile, "fault": fault, "unit": speaker, "key": (profile, speaker, number), "found": good,
            "piece": f"{speaker}/{number}",
            "marks": [], "evidence": {"level_db": 1.4 if fault == trials.LOSS_EVERYWHERE else 5.4}}  # fmt: skip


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
    monkeypatch.setattr(selftest, "limits", lambda: {"false_alarms": {"codecs": rates}, "ranges": RANGES})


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


def test_two_profiles_decide_with_everything_in_them():
    """docs/research/03, section 8.4, G. Nobody can take a fault out of the list, or put another profile in, unseen."""
    assert selftest.DECIDING == ("rig-tuned", "codec-40k-10ms")
    sorts = [sort for _, sort, profile, _ in selftest.expected(with_rig=True) if profile in selftest.DECIDING]
    assert {s: sorts.count(s) for s in set(sorts)} == {"fault": 52, "drop": 8, "alarms": 7, "level": 2}
    for p in PROFILES:
        named = {what for _, sort, profile, what in selftest.expected(with_rig=True) if (sort, profile) == ("fault", p)}
        assert named == (set(faults.FAULTS) | set(trials.TALKERS)) - trials.INFORMATION and len(named) == 26


def whole(data, judged):
    """As selftest.run() gives it, as far as the report for people needs it."""
    rows = [{"profile": p, "fault": f, **t} for (p, f), t in selftest.tabulate(data["results"]).items()]
    return {
        "status": selftest.status(judged), "gates": judged, "faults": rows, "seconds": 1, "mode": "x", "speakers": 64,
        "split": "calibration", "recordings": [], "clipping_ladder": {"samples": selftest.CUT, "found_of": {}},
        "not_covered": {}, "clean": {}, "perceptual": {},
    }  # fmt: skip


@pytest.mark.parametrize("profile", PROFILES)
def test_the_other_profiles_are_published_and_change_no_verdict(perfect, profile):
    weak = miss(perfect, profile, "skip_10ms", *SPEAKERS[:5])
    judged = selftest.gates(weak["results"], weak["clean"], weak["drops"], True)
    (gate,) = [g for g in judged if not g["pass"]]
    decides = profile in selftest.DECIDING
    assert gate["id"] == f"found.{profile}.skip_10ms" and gate["decides"] == decides
    assert selftest.status(judged) == ("fail" if decides else "pass")
    text = report.selftest_md(whole(weak, judged))
    assert f"**{profile}: {selftest.BLIND}:** skip_10ms (123/128)" in text and "Of 174 gates 69 decide" in text
    assert ("## Failed gates" in text) == decides and ("## Failed, and only published" in text) != decides
    assert report.ONLY_TUNED in text


@pytest.mark.parametrize("profile", RANGES)
def test_a_loss_in_every_recording_fails_the_median_of_the_level(perfect, profile):
    """Every other gate still passes: both variants lost the same, so beside the same speech there is nothing to see."""

    def lost(db, fault, of=1.0):
        few = set(SPEAKERS[: int(of * len(SPEAKERS))])
        return perfect | {"results": [
            r | {"evidence": {"level_db": r["evidence"]["level_db"] - db}}
            if (r["profile"], r["fault"]) == (profile, fault) and r["unit"] in few else r
            for r in perfect["results"]
        ]}  # fmt: skip

    assert failed(lost(4, "none")) == [f"level.{profile}.median"]
    assert failed(lost(-4, trials.LOSS_EVERYWHERE)) == [f"level.{profile}.median_sees_4db"]
    # Fewer than half is not seen. The report says who is outside, and that this is so.
    some = lost(4, "none", of=0.25)
    assert failed(some) == []
    levels = selftest.levels(some["results"])
    assert len(levels[profile]["outside"]) == 32
    text = report.selftest_md(whole(some, selftest.gates(some["results"], some["clean"], some["drops"], True)) | {
        "levels": levels})  # fmt: skip
    assert "does not see a loss" in text and f"{profile}: p3/1 (1.40 dB)" in text


def test_two_pieces_with_one_name_give_no_median(perfect):
    rows = [r | {"piece": "p0/0"} if r["piece"] == "p0/1" else r for r in perfect["results"]]
    with pytest.raises(rig.RigError, match="128 pieces have only 127 names"):
        failed(perfect | {"results": rows})


def test_a_recording_without_a_level_counts_against_the_median(perfect):
    rows = [r | {"evidence": "no output"} if r["profile"] == "rig-tuned" and r["fault"] == "none" else r
            for r in perfect["results"]]  # fmt: skip
    assert "level.rig-tuned.median" in failed(perfect | {"results": rows})
    rows = [r for r in perfect["results"] if (r["profile"], r["fault"]) != ("rig-tuned", trials.LOSS_EVERYWHERE)]
    assert "level.rig-tuned.median_sees_4db" in failed(perfect | {"results": rows})


def test_the_pieces_that_are_apart_are_counted_in_the_table(perfect):
    rows = [r | {"evidence": {"ways": {"by itself": r["unit"] != "p1"}, "apart": r["unit"] == "p1", "level_db": 1.0}}
            if (r["profile"], r["fault"]) == ("rig-tuned", "quiet_6db") else r for r in perfect["results"]]  # fmt: skip
    t = selftest.tabulate(rows)["rig-tuned", "quiet_6db"]
    assert t["apart"] == 2 and report._rate(t) == "128/128 (by itself 126, 2 apart)"


def test_the_label_has_the_limit_of_the_gates_and_also_holds_for_what_is_only_reported(perfect):
    def label(fault, misses, data=perfect):
        t = selftest.tabulate(miss(data, "rig-default", fault, *SPEAKERS[:misses])["results"])
        return t["rig-default", fault]["label"], t["rig-default", fault]["state"]

    assert label("skip_10ms", 2) == label("quiet_2db", 2) == (None, "passed")
    assert label("skip_10ms", 3) == label("quiet_2db", 3) == (selftest.BLIND, "failed")
    assert label("none", 3) == (selftest.LOUD, "failed")
    # With ten speakers nothing can be proven. That is no label, unless the share is bad too.
    ten = of_ten_speakers(perfect)
    assert label("quiet_2db", 3, ten) == (None, "unproven") and label("quiet_2db", 4, ten)[0] == selftest.BLIND


def test_the_table_says_which_way_found_a_fault(perfect):
    ways = iter([{"click": True, "jump": i % 2 == 0} for i in range(128)])
    rows = [
        r | {"evidence": {"ways": next(ways)}} if (r["profile"], r["fault"]) == ("rig-tuned", "skip_10ms") else r
        for r in perfect["results"]
    ]
    t = selftest.tabulate(rows)["rig-tuned", "skip_10ms"]
    assert t["ways"] == {"click": 128, "jump": 64}
    assert report._rate(t) == "128/128 (click 128, jump 64)"


def test_every_piece_is_put_beside_the_same_speech_of_the_other_variant():
    def run(variant, *texts):
        clips = [{"speaker": "p1", "files": [f"{t}{n}"]} for t in texts for n in range(material.CLIPS_PER_PIECE)]
        return {"variant": variant, "material": {"clips": clips}}

    a, b, again, c = run("tuned", "x", "y"), run("default", "x", "y"), run("default", "x", "y"), run("tuned", "z")
    got = trials.same_speech([("a", a), ("b", b), ("again", again)])
    assert got["a", 0] == ("b", b, 0) and got["a", 1] == ("b", b, 1)  # the first one, whatever it sounds like
    assert got["b", 1] == got["again", 1] == ("a", a, 1)
    assert trials.same_speech([("a", a), ("b", b), ("c", c)])["c", 0] is None  # and not measured is an alarm


def test_too_few_trials_prove_nothing(perfect):
    few = perfect | {"results": [r for r in perfect["results"] if r["unit"] in SPEAKERS[:20]]}
    ids = failed(few)
    assert "found.rig-default.gap_10ms" in ids and "found.codec-40k-10ms.talker_missing" in ids


def states(data, final=False):
    got = selftest.gates(data["results"], data["clean"], data["drops"], True, final=final)
    return {g["id"]: g for g in got}


def of_ten_speakers(data):
    """Six pieces each, as calibration has them."""
    more = []
    for r in data["results"]:
        if r["unit"] in SPEAKERS[:10] and r["key"][2] == 0:
            numbers = range(6 if r["fault"] in faults.FAULTS else 1)
            more += [r | {"key": (*r["key"][:2], n), "piece": f"{r['unit']}/{n}"} for n in numbers]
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
    passed, failed, few = ({"state": s, "decides": True} for s in ("passed", "failed", "unproven"))
    assert selftest.status([passed] * 2) == "pass"
    assert selftest.status([passed, few]) == selftest.FEW
    assert selftest.status([failed, few]) == "fail"
    assert selftest.status([passed, failed | {"decides": False}, few | {"decides": False}]) == "pass"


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
    assert len(ids) == 174 and "visqol.drops_for.rig-default.bad_resampler" not in ids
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
