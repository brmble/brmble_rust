"""The search for the start of an utterance, for the kinds of start that an earlier version missed. The real proof is
`harness mute-starts`, with thousands of starts of the program itself."""

import numpy as np
import pytest
from made_up import recording, sent, voices

from brmble_harness import mute_account
from brmble_harness.mute import Click, judge
from brmble_harness.packets import FADE_OUT, FRAME, Utterance, explain
from brmble_harness.signals import SR


def found(mic, begin, end, silent=0, cuts=None):
    """The start of an utterance with this sound, and its packets. All in samples. If the last packet has no room for
    the fade, the program throws the rest away, so then the sound does not end there: `utterance.end` says where."""
    cuts = cuts or {}
    utterance = Utterance(sent(mic, [(begin / SR, end / SR)], 1000 * silent / SR, cuts), begin / SR)
    utterance.sent = begin + sum(cuts.values()) + FRAME
    rest = (silent + end - begin - sum(cuts.values())) % FRAME
    utterance.end = end - max(0, rest - (FRAME - FADE_OUT))
    return explain(utterance, mic, max(0, utterance.sent - 5 * SR)), utterance


@pytest.mark.parametrize("cuts", [{0: 576, 1: 96}, {0: 576, 1: 576, 2: 200}, {0: 31, 1: 480, 2: 7, 3: 576}])
def test_cuts_in_a_row_with_a_very_soft_first_packet(cuts):
    """The start that was missed in 2 of the first 52 recordings: cuts in packet 0 and in packet 1."""
    mic = voices(3)
    mic[: SR + 1200] *= 1e-3
    start, utterance = found(mic, SR, 72_000, cuts=cuts)
    assert start.end == utterance.end and start.same == len(utterance.packets)
    assert start.begin == SR + sum(cuts.values()) and start.cuts == cuts


@pytest.mark.parametrize("silent", [1, 100, 239, 479])
def test_a_start_in_the_middle_of_a_packet(silent):
    """Such a start leaves nothing out. An earlier version always tried it with 12 ms left out as well."""
    start, utterance = found(voices(3), SR, 72_000, silent)
    assert start.end == utterance.end and start.same == len(utterance.packets)
    assert (start.sample, start.silent, start.cuts) == (SR, silent, {})


@pytest.mark.parametrize("cuts", [{}, {0: 400, 2: 120}])
def test_sound_that_begins_after_nothing_at_all(cuts):
    """The first packets say nothing about their place, because every sample of them is 0."""
    mic = voices(3)
    mic[: round(1.045 * SR) + 7] = 0
    start, utterance = found(mic, SR, 72_000, cuts=cuts)
    assert start.end == utterance.end and start.same == len(utterance.packets)


@pytest.mark.parametrize(("silent", "samples"), [(400, 121), (300, 300), (400, 480), (439, 42), (0, 700)])
def test_an_utterance_of_two_packets(silent, samples):
    """The shortest one that the program sends. The first packet can be silent, and the last one can have nothing but
    the end of the fade."""
    start, utterance = found(voices(3), SR, SR + samples, silent)
    assert len(utterance.packets) == 2 and start.same == 2
    # The first sample of a fade is so soft that one more or less can give the same packets.
    assert abs(start.sample - SR) <= 3 and abs(start.end - utterance.end) <= 3


@pytest.mark.parametrize("samples", [1, 40, 121, 240, 360])
def test_an_utterance_of_one_packet(samples):
    """The program sends none, but it can be what is left of one. Then no answer is good, and a wrong one is not."""
    start, utterance = found(voices(3), SR, SR + samples)
    assert len(utterance.packets) == 1
    assert start is None or (start.same == 1 and abs(start.sample - SR) <= 3 and abs(start.end - utterance.end) <= 3)
    assert start or samples < 240


def test_an_utterance_of_one_packet_does_not_stop_the_judge():
    clicks = [Click("mute", 2.0), Click("muted", 2.008), Click("unmute", 5.0)]
    r = recording([(0.1, [(0.1, 2.0)]), (4.0, [(4.0, 4.006)]), (5.0, [(5.0, 8.0)])], clicks)
    assert len(r.utterances[1].packets) == 1
    mute, unmute = judge(r)
    assert "sound_after_guard" in mute.over and not unmute.over


def test_nothing_gives_packets_of_other_speech():
    """The search may not find what is not there."""
    mic, other = voices(3), voices(3, seed=5)
    utterance = Utterance(sent(other, [(1.0, 1.5)]), 1.0)
    utterance.sent = SR + FRAME
    assert explain(utterance, mic, 0) is None
    assert {piece.how for piece in mute_account.Trace(utterance, mic).run()} == {"unknown"}
    assert np.any(utterance.sound)
