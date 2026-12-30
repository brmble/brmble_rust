"""The rule by which the program begins again after an unmute, held against what the engine really does."""

import json
from pathlib import Path

import made_up
import numpy as np
import pytest

from brmble_harness import mute_begins, mute_report, mute_rig
from brmble_harness.mute import judge, summary
from brmble_harness.signals import SR

TABLE = Path(__file__).parents[2] / "crates/brmble-testkit/tests/begins.txt"
UNMUTE = made_up.UNMUTE


def sound():
    """The same as in crates/brmble-testkit/tests/begins.rs, sample for sample."""
    state, parts, there = 7, [], 0

    def number():
        nonlocal state
        state = (state * 1_664_525 + 1_013_904_223) % 2**32
        return state >> 8

    def between(low, high):
        return low + number() % (high - low)

    while there < 240 * SR:
        length, softer, hums = between(960, 12_000), 2 ** between(2, 11), between(0, 4) > 0
        period = between(160, 480)
        if hums:
            part = np.arange(length) % period / 512 - 0.25
        else:
            part = np.array([number() for _ in range(length)]) / 8_388_608 - 1
        parts.append(part / softer)
        there += length
    return np.concatenate(parts)[: 240 * SR]


def engine():
    """What the engine did: (sample of the unmute, sample of the mute after it, what was lost or None)."""
    for line in TABLE.read_text(encoding="utf-8").splitlines()[1:]:
        at, until, lost = line.split()
        yield int(at), int(until), None if lost == "-" else int(lost)


def test_the_rule_is_the_one_of_the_engine():
    """In 252 unmutes, if the parts of the noise begin where they do in the engine."""
    blocks, over = mute_begins.heard(sound(), 0), 0
    for at, until, lost in engine():
        rule = mute_begins.lost_of(*blocks, at)
        if lost is None:
            # It was about to begin, and the mute came before it was sure.
            assert rule is None or at + rule + 480 * 11 > until
        else:
            # The engine counts in time, and that is good to one sample.
            assert abs(rule - lost) <= 1
            over += rule > 4800
    assert over == 36


@pytest.mark.parametrize("earlier", [0, 137, 480 * 7 + 401])
def test_the_rule_never_excuses_more_than_the_engine_loses(monkeypatch, earlier):
    """A recording does not say where the parts of the noise begin, and the blocks can begin anywhere in it. So the rule
    takes what loses the least, and that is hardly ever less than what the engine lost."""
    x, late, less, differ = sound()[earlier:], 0, 0, 0
    blocks = [mute_begins.heard(x, -earlier % 480, part) for part in range(mute_begins.PART)]
    # It is asked for every unmute, and hears the same each time.
    monkeypatch.setattr(mute_begins, "heard", lambda mic, phase, part=0: blocks[part])
    for at, _, lost in engine():
        found = [mute_begins.lost_of(*block, at - earlier) for block in blocks]
        if lost is not None and None not in found:
            assert mute_begins.lost(x, at - earlier, 480 - earlier) == min(found) <= lost + 1
            differ += min(found) <= 4800 < max(found)
            late += min(found) > 4800
            less += min(found) < lost - 1
    # Where the places do not agree about the limit, nothing is excused.
    assert late > 25 and less < 25 and differ


def voice(clear_after):
    """Somebody speaks on through the mute. From 0.3 s before the unmute the voice is soft, and so many seconds after it
    clear again."""
    mic = made_up.voices(8)
    mic[round((UNMUTE - 0.3) * SR) : round((UNMUTE + clear_after) * SR)] *= 0.01
    return mic


def rules(mic):
    """Where the program would begin as it was made, in ms after the unmute, for ten places of its blocks."""
    return {first: 1000 * mute_begins.lost(mic, round(UNMUTE * SR), first) / SR for first in range(0, 480, 48)}


SOFT, CLEAR = voice(0.125), voice(-0.1)
LATE = max(rules(SOFT).values())


def unmute(mic, lost_ms, played=True, **last):
    """An unmute after which the first `lost_ms` of this sound do not leave. Somebody always speaks around it."""
    recording = made_up.mute(mic=mic, start_ms=lost_ms, **last)
    recording.is_loud = lambda start, end: True
    recording.is_played = lambda *_: played
    return judge(recording)[1]


def test_a_soft_voice_after_the_unmute_is_found_late_and_does_not_count():
    """The case of the second session: 103.5 ms, where 100 are allowed. The owner decided that it stays so."""
    assert 100 < LATE < 125
    event = unmute(SOFT, LATE)
    assert event.values["unmute_lost"] == pytest.approx(LATE, abs=0.03) and event.not_judged is None
    assert event.over == [] and event.begins_late == pytest.approx((LATE, LATE), abs=0.03)
    assert summary([event], {"unmute": 1})["verdict"] == "green"


@pytest.mark.parametrize("lost", [100.5, 150, 1000])
def test_the_same_loss_with_a_clear_voice_stays_red(lost):
    """A real fault: the program could have heard the voice at once."""
    assert max(rules(CLEAR).values()) == 0
    event = unmute(CLEAR, lost)
    assert event.over == ["unmute_lost"] and event.begins_late is None
    assert summary([event], {"unmute": 1})["verdict"] == "red"


@pytest.mark.parametrize("lost", [150, 1000])
def test_a_voice_that_is_soft_for_less_than_the_limit_excuses_nothing(lost):
    """The program would begin after 70 to 80 ms there. So what is lost on top of that is a fault."""
    mic = voice(0.095)
    assert 50 < max(rules(mic).values()) < 100
    assert unmute(mic, lost).over == ["unmute_lost"]


def test_it_goes_by_where_the_blocks_begin():
    """As in the second session: over the limit by UDP, and 11 ms through the tunnel, at the same moment. Where the
    program would have been in time, the same loss is red."""
    mic = voice(0.124)
    found = sorted(rules(mic).values())
    assert found[0] <= 100 < found[-1]
    assert unmute(mic, found[-1]).over == []
    assert unmute(mic, found[0] + 10).over == ["unmute_lost"]


def test_only_what_was_lost_after_an_unmute_is_excused():
    event = unmute(SOFT, LATE)
    event.values["heard_later"] = 1
    assert event.over == ["heard_later"]
    red = unmute(SOFT, -20)
    assert red.over == ["unmute_before"] and red.begins_late is None
    # The talk key has no such rule: the microphone is open when it goes down.
    assert all(event.begins_late is None for event in judge(made_up.key()))


def report(events, monkeypatch, tmp_path):
    folder = tmp_path / "mute-udp-1" / "try1"
    folder.mkdir(parents=True)
    run = {"kind": "mute", "route": "udp", "invalid": [], "trial": None, "tool": "t", "brmble": {"commit": "c"}}
    (folder / "run.json").write_text(json.dumps(run | {"young": None}))
    monkeypatch.setattr(mute_report, "_events", lambda folder: events)
    return mute_report.report(tmp_path)


@pytest.mark.parametrize("more", [0, 1000])
def test_the_report_names_what_does_not_count(monkeypatch, tmp_path, more):
    """Also a much larger loss than the rule explains does not count today, because only the owner sets a limit. So it
    is at the top of the report, with how much it is on top."""
    event = unmute(SOFT, LATE + more)
    assert event.over == []
    whole = report([event], monkeypatch, tmp_path)
    [named] = whole["begins_late"]
    assert named["recording"] == "mute-udp-1/try1" and named["judged"] and not whole["over"]
    assert (named["lost"], named["rule"]) == pytest.approx((LATE + more, LATE), abs=0.03)
    text = mute_report.markdown(whole)
    assert "1 times more speech was lost after an unmute than the limit, and it does not count" in text
    assert f"**{more:.1f} ms**" in text and f"**{LATE + more:.1f}**" in text
    assert text.index("does not count") < text.index("## Mute while speaking")


def test_one_that_cannot_be_judged_is_named_as_well(monkeypatch, tmp_path):
    event = unmute(SOFT, LATE, played=False)
    assert event.not_judged and not event.values
    [named] = report([event], monkeypatch, tmp_path)["begins_late"]
    assert not named["judged"]


def test_a_report_without_such_a_case_says_nothing_about_it(monkeypatch, tmp_path):
    whole = report([unmute(CLEAR, 0)], monkeypatch, tmp_path)
    assert whole["begins_late"] == [] and "does not count" not in mute_report.markdown(whole)


def test_the_rule_is_a_part_of_the_version_of_the_judge(monkeypatch):
    before, real = mute_rig.tool(), Path.read_text
    monkeypatch.setattr(Path, "read_text", lambda self, **how: real(self, **how) + "#" * (self.stem == "mute_begins"))
    assert mute_rig.tool() != before
