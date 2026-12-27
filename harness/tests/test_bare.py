"""Brmble beside Opus alone: one other packet has to be found, and an undamaged recording is exactly the same."""

import numpy as np
import pytest
from synth import recording

from brmble_harness import bare, opus
from brmble_harness.signals import SR

OURS = "brmble-40k-10ms"
BOTH = f"{OURS}+{OURS}"
CUT, LATE = 137, 1111  # samples: where the microphone cuts the first packet, and how much later the output is


@pytest.fixture(scope="module")
def call():
    """The microphone, and the packets that Brmble would send of it."""
    x, clips = recording(clips=1)
    return x, opus.encode(x[CUT:], 40000, 10, opus.RESTRICTED_LOWDELAY), clips[0]


def heard(packets, length):
    y = np.concatenate([np.zeros(CUT + LATE), opus.decode(packets)])[:length]
    return np.pad(y, (0, length - len(y)))


def number(call, second):
    """The packet that holds this moment of the microphone."""
    return int((second * SR - CUT) // (SR // 100))


@pytest.mark.parametrize("more", [0, 480])
def test_a_recording_that_nothing_happened_to_is_the_same(call, more):
    """Also if the call began one packet later: Opus gives something else for a sound in an even or an odd packet."""
    x = call[0]
    packets = opus.encode(np.pad(x[CUT:], (more, 0)), 40000, 10, opus.RESTRICTED_LOWDELAY)
    got = bare.compare(x, heard(packets, len(x) + more)[more:], BOTH)
    assert got["other"] == [] and got["packets"] > 300 and got["worst_db"] < bare.SAME_DB - 20


@pytest.mark.parametrize("damage", ["changed", "lost"])
def test_one_packet_that_is_not_as_sent_is_found_with_its_time(call, damage):
    x, packets, (start, end) = call
    loud = [np.mean(x[CUT + i * 480 :][:480] ** 2) for i in range(len(packets))]
    first, last = number(call, start + 0.5), number(call, end - 0.5)
    i = first + int(np.argmax(loud[first:last]))
    bad = [*packets]
    bad[i] = packets[i - 40] if damage == "changed" else None
    got = bare.compare(x, heard(bad, len(x)), BOTH)
    at = (CUT + LATE + i * 480) / SR
    assert got["other"] and got["worst_db"] > bare.CLEARLY_DB
    assert abs(got["other"][0][0] - at) <= 0.011
    # Opus remembers a little, so some packets behind it differ too, and nothing in front of it or long after it.
    assert got["other"][-1][0] - at < 0.5
    assert bare.from_opus(at, got) is False and bare.from_opus(at - 0.2, got) is True


def test_where_nothing_was_compared_nothing_is_said(call):
    """In a pause every packet is too quiet. That is no proof that a mismatch there comes from Opus."""
    x, packets, (start, _) = call
    got = bare.compare(x, heard(packets, len(x)), BOTH)
    loudest = int(np.argmax(np.abs(x[int(start * SR) :]))) / SR + start
    assert bare.from_opus(loudest, got) is True
    # Between the chirp and the speech, and after the end.
    assert bare.from_opus(start - 0.1, got) is None and bare.from_opus(len(x) / SR + 1, got) is None


def test_a_voice_that_was_changed_on_purpose_differs_everywhere(call):
    """As soon as Brmble has a volume control. The report then says that this comparison no longer holds."""
    x, _, _ = call
    louder = opus.encode(x[CUT:] * np.linspace(1, 1.5, len(x) - CUT), 40000, 10, opus.RESTRICTED_LOWDELAY)
    got = bare.compare(x, heard(louder, len(x)), BOTH)
    assert len(got["other"]) > bare.TOO_MANY * got["packets"]


def test_it_holds_only_for_brmble_on_both_sides_in_a_good_network():
    assert bare.holds_for(BOTH, "")
    for variant, network in ((BOTH, "netem loss 1%"), (f"tuned+{OURS}", ""), (f"{OURS}+tuned", ""), ("tuned", "")):
        assert not bare.holds_for(variant, network)
