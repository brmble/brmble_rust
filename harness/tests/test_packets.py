"""The search for the start of an utterance, for the kinds of start that an earlier version missed. The real proof is
`harness mute-starts`, with thousands of starts of the program itself."""

import numpy as np
import pytest
from made_up import recording, sent, voices

from brmble_harness import mute_account, opus, packets
from brmble_harness.mute import BITRATE, Click, judge
from brmble_harness.packets import (
    BEHIND,
    BLOCK,
    ENDS,
    FADE_OUT,
    FRAME,
    HEADERS,
    LONGEST,
    Start,
    Utterance,
    _by_likeness,
    comes_as,
    endings,
    explain,
    is_from,
)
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


@pytest.mark.every_start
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


def test_a_long_time_of_nothing_with_cuts():
    """With a muted headset the microphone gives only zeros, and the program can be behind in there as well."""
    mic = voices(3)
    mic[: SR + 24_007] = 0
    start, utterance = found(mic, SR, 90_000, cuts={0: 400, 2: 120, 30: 576})
    assert start.end == utterance.end and start.same == len(utterance.packets)


def sound_and_nothing():
    """The sound stops in packet 8, and comes back in packet 69 if 669 samples are left out before that."""
    mic = voices(3)
    mic[SR + 8 * FRAME + 40 : 81_880] = 0
    return mic


@pytest.mark.parametrize("later", [{}, {69: 50}, {69: 300}])
def test_a_cut_from_sound_into_nothing(later):
    """Hundreds of cuts give the same packet 8 then, and only a later one tells which it was. An earlier version took
    the first of them, and lost everything after it."""
    start, utterance = found(sound_and_nothing(), SR, 90_000, cuts={8: 576, 9: 93} | later)
    assert start.end == utterance.end and start.same == len(utterance.packets)
    assert start.begin == SR + 669 + sum(later.values())


def test_a_cut_into_nothing_after_a_packet_that_did_not_come():
    """The account goes on after a gap, and has to find the way back as well."""
    mic = sound_and_nothing()
    _, utterance = found(mic, SR, 90_000, cuts={8: 576, 9: 93})
    packets = [None if n == 3 else packet for n, packet in enumerate(utterance.packets)]
    broken = Utterance(packets, 1.0, sent=SR + FRAME)
    pieces = mute_account.Trace(broken, mic).run()
    assert [n for n, piece in enumerate(pieces) if piece.how != "same"] == [3] and pieces[3].how == "missing"
    assert pieces[-1].until == utterance.end


@pytest.mark.every_start
def test_every_start_is_in_the_list_once():
    """The right one can be anywhere in it, so none may be left out."""
    mic = voices(3)
    _, utterance = found(mic, SR, 72_000)
    places = BEHIND + FRAME
    starts = (
        (place - utterance.sent + BEHIND) * 2000 + cut + (silent and 1000 + silent)
        for place, cut, silent in _by_likeness(utterance, mic)
    )
    came = np.sort(np.fromiter(starts, np.int64))
    kinds = np.append(np.arange(LONGEST + 1), 1000 + np.arange(1, FRAME))
    assert np.array_equal(came, (np.arange(places)[:, None] * 2000 + kinds).ravel())


@pytest.mark.every_start
@pytest.mark.parametrize(("silent", "samples"), [(400, 121), (300, 300), (400, 480), (439, 42), (0, 700)])
def test_an_utterance_of_two_packets(silent, samples):
    """The shortest one that the program sends. The first packet can be silent, and the last one can have nothing but
    the end of the fade."""
    start, utterance = found(voices(3), SR, SR + samples, silent)
    assert len(utterance.packets) == 2 and start.same == 2
    # The first sample of a fade is so soft that one more or less can give the same packets.
    assert abs(start.sample - SR) <= 3 and abs(start.end - utterance.end) <= 3


@pytest.mark.every_start
@pytest.mark.parametrize("silent", [346, 358, 474, 479])
@pytest.mark.parametrize(("level", "twice"), [(1, 0), (0.01, 0), (0.01, 1)])
def test_a_first_packet_that_is_too_soft_to_hear(silent, level, twice):
    """As long as it takes to get to the end of the first packet, and then only the fade. Nobody hears the first one,
    but it was not made from zeros. Six of these were missed in the first proof of the search."""
    mic = np.round(level * voices(3) * 32768) / 32768
    x = Start(SR, silent).samples(mic, 1)
    last = endings(x[-FADE_OUT:], np.zeros(FRAME, np.float32), 0)[twice]
    coder = opus.Coder(BITRATE)
    utterance = Utterance([coder.step(x), coder.step(last)], 1.0)
    utterance.sent = SR + FRAME
    start = explain(utterance, mic, 0)
    assert start.same == 2
    # Some of it can be so soft that one sample more or less gives the same packets.
    assert np.abs(start.samples(mic, 1) - x).max() < 1 / 32768


def test_a_search_that_runs_out_of_patience_says_so(monkeypatch):
    """Two ways lead to a packet, and it may only try the first one."""
    mic = voices(3)
    start, utterance = found(mic, SR, 72_000)
    for patience, gave_up in ((packets.PATIENCE, False), (10, True)):
        monkeypatch.setattr(packets, "PATIENCE", patience)
        make = packets.Maker(utterance, mic, start)
        other = packets.Way(0, make.coder.copy(), make.before, SR + 7000, SR + 7000)
        list(make._on([other, make.past[0]], 0))
        assert utterance.gave_up == gave_up


def test_only_zeros_count_as_zeros():
    nothing = opus.Coder(BITRATE).step(np.zeros(FRAME, np.float32))
    x = np.zeros(4 * FRAME, np.float32)
    x[FRAME - 1] = 1e-6
    coder = opus.Coder(BITRATE)
    packets = [coder.step(frame) for frame in x.reshape(-1, FRAME)]
    assert [packet == nothing for packet in packets] == [False, False, True, True]
    assert not np.any(opus.decode(packets))


def place(header, size, end=0):
    """The byte that the encryption changes: the first one of the second to last block of 16 bytes."""
    blocks = [range(at, min(at + 16, header + size + end)) for at in range(0, header + size + end, 16)]
    return blocks[-2][0] - header


@pytest.mark.parametrize(("header", "end"), [*((header, 0) for header in HEADERS), (7, 3), (8, 3), (9, 3)])
def test_the_bit_that_the_encryption_changes(header, end):
    """Every silent packet in the recordings by UDP had it, and none by TCP. It says nothing about the sound."""
    mic = voices(3)
    mic[: round(1.045 * SR) + 7] = 0
    packets, nothing = sent(mic, [(1.0, 1.5)]), opus.Coder(BITRATE).step(np.zeros(FRAME, np.float32))
    changed = bytearray(nothing)
    changed[place(header, len(nothing), end)] ^= 1
    assert packets[:4] == [nothing] * 4 and is_from(bytes(changed), nothing)
    utterance = Utterance([bytes(changed) if packet == nothing else packet for packet in packets], 1.0)
    utterance.sent = SR + FRAME
    start = explain(utterance, mic, 0)
    assert start.same == len(packets) and start.end


def test_no_other_change_is_forgiven():
    coder = opus.Coder(BITRATE)
    nothing, sound = coder.step(np.zeros(FRAME, np.float32)), coder.step(np.float32(voices(1)[FRAME : 2 * FRAME]))
    right = {place(header, len(nothing), end) for header in HEADERS for end in ENDS}
    right = {at for at in right if at + BLOCK <= len(nothing)}
    assert len(comes_as(nothing)) == 1 + len(right) and comes_as(sound) == [sound]
    # Those of the old format, and with a number of one and of two bytes those of the new one.
    assert {61, 60, 59, 58} | {73, 72} <= right and len(nothing) == 90
    for packet, places in ((nothing, right), (sound, set())):
        for at in range(len(packet)):
            for bit in range(8):
                changed = bytearray(packet)
                changed[at] ^= 1 << bit
                assert is_from(bytes(changed), packet) == (bit == 0 and at in places)
    both = bytearray(nothing)
    both[60] = both[61] = 1
    assert not is_from(bytes(both), nothing) and not is_from(None, nothing)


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
