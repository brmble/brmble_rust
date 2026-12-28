"""The account of all packets, on recordings that never happened. What leaves in them is known to the sample."""

import json

import numpy as np
import pytest
from made_up import PATH, UNMUTE, heard, key, mute, recording, sent, voices

from brmble_harness import mute_account, mute_rig, opus
from brmble_harness.mute import BITRATE, Click, judge
from brmble_harness.packets import FRAME, Utterance, _error, _likeness
from brmble_harness.signals import SR

NOTHING = {"mute_after_the_command": [], "from_key_up_to_silent": []}


def records(r, lost=()):
    """What the second listener writes down: each packet leaves when its last sound is there. `lost` has pairs of an
    utterance and a packet."""
    found = []
    for i, utterance in enumerate(r.utterances):
        count = len(utterance.sound) // FRAME
        found.append(
            [
                {
                    "sequence": n,
                    "at_us": 1e6 * (utterance.came + (n + 1) / 100),
                    "opus": "00",
                    "last": n == count - 1,
                    "session": 1,
                }
                for n in range(count)
                if (i, n) not in lost
            ]
        )
    return found


def account(r, by_key=False, lost=()):
    found = mute_account.look(r, records(r, lost), by_key)
    found |= {"recording": "made up", "clicks": NOTHING}
    return mute_account.summary([found]), found


def test_old_sound_and_sound_that_left_before_are_never_good():
    """From a time that was open, so it is no leak. But it is not in order."""
    r = in_the_next((5.5, 8.0))
    for begin, why in ((1.0, "again"), (UNMUTE + 0.02, "old")):
        # An utterance of its own, one second after the last packet of the one before it.
        late = recording([(7.5, [(begin, begin + 0.3)])], r.clicks, r.mic).utterances
        short = in_the_next() if why == "again" else recording([(0.1, [(0.1, 2.0)])], r.clicks, r.mic)
        short.utterances = [*short.utterances, *late]
        whole, found = account(short)
        assert whole["status"] == "unknown", found
        assert {x["why"] for x in found["unknown"] + found["near"]} == {why}


def in_the_next(*pieces):
    """A mute from 2 to 5 seconds, and speech after it, of which 500 ms are followed by these pieces."""
    clicks = [Click("mute", 2.0), Click("muted", 2.008), Click("unmute", UNMUTE)]
    return recording([(0.1, [(0.1, 2.0)]), (UNMUTE, [(UNMUTE, 5.5), *pieces])], clicks)


@pytest.mark.parametrize(
    ("r", "by_key"),
    [
        (mute(), False),
        (mute(leak_ms=2.0, before_ms=5.0), False),
        (key(), True),
        (key(up_ms=205.0, before_ms=25.0), True),
        (in_the_next((5.5, 8.0)), False),
        # Being behind is no leak, and leaving something out is none either.
        (mute(cuts={0: 400, 1: 333, 2: 96, 4: 201, 40: 517, 41: 100}), False),
    ],
)
def test_nothing_is_found_in_a_good_recording(r, by_key):
    whole, found = account(r, by_key)
    assert whole["status"] == "good", found
    assert set(found["how"]) == {"same"} and found["packets"] > 300


def test_speech_before_the_first_press_is_found():
    r = key()
    early = recording([(0.4, [(0.4, 0.7)])], r.clicks, r.mic).utterances
    r.utterances = [*early, *r.utterances]
    whole, found = account(r, by_key=True)
    assert whole["status"] == "found"
    assert len(found["outside"]) == 30 and len(found["from_closed"]) == 30
    assert found["from_closed"][0]["from"] == pytest.approx(0.4, abs=0.001)


def test_a_sentence_after_a_release_in_a_pause_is_found_although_the_judge_does_not_see_it():
    mic = voices(8)
    mic[round(2.5 * SR) : round(3.9 * SR)] *= 1e-4
    clicks = [Click("key down", 1.0), Click("key up", 3.0), Click("silent", 3.2), Click("key down", 5.0)]
    r = recording([(0.98, [(0.98, 3.2)]), (4.2, [(4.2, 4.8)]), (4.98, [(4.98, 8.0)])], clicks, mic)
    assert not any(event.over for event in judge(r) if event.name == "key up")
    whole, found = account(r, by_key=True)
    assert whole["status"] == "found"
    assert len(found["outside"]) == 60 and len(found["from_closed"]) == 60


@pytest.mark.parametrize("ms", [10, 100])
def test_a_piece_from_the_mute_in_the_middle_of_the_next_utterance_is_found(ms):
    r = in_the_next((3.0, 3.0 + ms / 1000), (5.5, 8.0))
    whole, found = account(r)
    assert whole["status"] == "found" and not found["outside"]
    assert len(found["from_closed"]) == ms / 10
    assert [x["from"] for x in found["from_closed"]] == pytest.approx(
        [3.0 + n / 100 for n in range(ms // 10)], abs=0.001
    )
    # And only that.
    assert not found["unknown"] and not found["near"]


def test_a_piece_that_does_not_begin_with_a_packet_is_never_good():
    whole, found = account(in_the_next((5.5, 5.504), (3.0, 3.01), (5.504, 5.6)))
    assert whole["status"] != "good"
    assert min(x["at"] for x in found["from_closed"] + found["unknown"] + found["near"]) == pytest.approx(
        5.51, abs=0.03
    )


def test_a_piece_that_is_like_the_sound_in_its_place_is_never_good():
    """An answer that is nearly right says nothing: speech is often like other speech."""
    mic, coder, alike = voices(8), opus.Coder(BITRATE), []
    closed = mic[round(2.1 * SR) : round(4.9 * SR)]
    for at in range(round(UNMUTE * SR), round(5.9 * SR), FRAME):
        frame = mic[at : at + FRAME]
        right = coder.copy().step(frame)
        for place in np.argsort(_likeness(frame, closed))[-3:]:
            alike.append((_error(right, coder.copy().step(closed[place : place + FRAME])), at / SR, 2.1 + place / SR))
        coder.step(frame)
    error, at, place = min(alike)
    assert error < -12  # so it is very like it
    clicks = in_the_next((5.5, 5.6)).clicks
    pieces = [(UNMUTE, at), (place, place + 0.01), (at + 0.01, 8.0)]
    whole, found = account(recording([(0.1, [(0.1, 2.0)]), (UNMUTE, pieces)], clicks, mic))
    assert whole["status"] == "found"
    assert [x["from"] for x in found["from_closed"]] == pytest.approx([place], abs=0.001)


@pytest.mark.parametrize("encoded", [True, False])
def test_a_packet_that_is_not_there_is_unknown_and_never_found(encoded):
    """In good sound. The program had it and it did not come, or the program left it out."""
    r = in_the_next((5.5, 6.0), (6.0 if encoded else 6.01, 8.0))
    packets = sent(r.mic, [(UNMUTE, 6.0), (6.0 if encoded else 6.01, 8.0)])
    packets = [*packets[:100], None, *packets[101 if encoded else 100 :]]
    r.utterances[1] = Utterance(opus.decode(packets), BITRATE, r.utterances[1].came)
    whole, found = account(r, lost=[(1, 100)])
    assert whole["status"] == "unknown"
    assert not found["outside"] and not found["from_closed"]
    assert [x["why"] for x in found["unknown"]] == ["missing"] and not found["near"]


def test_a_packet_that_opus_rounded_another_way_is_explained():
    r = in_the_next((5.5, 8.0))
    mic, coder = r.mic, opus.Coder(BITRATE)
    rng = np.random.default_rng(3)
    sound, packets, changed = mic[round(UNMUTE * SR) :], [], 0
    for at in range(0, len(sound) - FRAME, FRAME):
        frame = sound[at : at + FRAME]
        usual = coder.copy().step(frame)
        for _ in range(0 if changed else 40):
            other = frame + rng.standard_normal(FRAME) * 1e-7
            if _error(usual, coder.copy().step(other)) > -60:
                frame, changed = other, changed + 1
                break
        packets.append(coder.step(frame))
    assert changed == 1
    begin = r.utterances[1].came
    # Opus is 2.5 ms late, and `Utterance` begins with those.
    r.utterances[1] = Utterance(np.concatenate(packets), BITRATE, begin)
    whole, found = account(r)
    assert whole["status"] == "good" and found["how"]["noise"] >= 1


def test_a_packet_that_the_listener_dropped_counts():
    end = {"dropped": 1, "lost": 0, "lost_by_server": 0}
    assert mute_account.dropped(end, 0) == 1
    # The very last one of a talker who left is counted there.
    assert mute_account.dropped(end, 1) == 0
    assert mute_account.dropped(end | {"dropped": 0}, 1) == 0
    assert mute_account.dropped(end | {"dropped": 3, "lost": 1, "lost_by_server": 1}, 1) == 4


def test_an_utterance_without_its_last_packet_is_unknown_unless_the_talker_left():
    r = in_the_next((5.5, 6.0))
    packets = records(r)
    packets[1][-1]["last"] = False
    found = mute_account.look(r, packets, False)
    assert len(found["left"]) == 1 and not found["near"]
    packets[0][-1]["last"] = False
    found = mute_account.look(r, packets, False)
    assert len(found["left"]) == 1 and [x["why"] for x in found["near"]] == ["an utterance without its last packet"]
    for packet in packets[1]:
        packet["session"] = 2
    assert len(mute_account.look(r, packets, False)["left"]) == 2


@pytest.mark.parametrize(
    ("counts", "status"),
    [
        ({}, "good"),
        ({"unknown": 20}, "good, except for the packets that are named"),
        ({"unknown": 21}, "unknown"),
        ({"near": 1}, "unknown"),
        ({"outside": 1, "unknown": 90}, "found"),
        ({"from_closed": 1}, "found"),
        ({"packets": 0}, "unknown"),
    ],
)
def test_the_outcome_of_all_recordings_together(counts, status):
    empty = {"packets": 20_000, "how": {"same": 20_000}, "clock_ms": 1.0, "oldest_ms": 100.0, "clicks": NOTHING}
    lists = {
        name: [{"at": 1.0}] * counts.get(name, 0) for name in ("outside", "from_closed", "near", "unknown", "left")
    }
    account = {"recording": "made up", **empty, **lists} | ({"packets": 0} if counts.get("packets") == 0 else {})
    assert mute_account.summary([account])["status"] == status


def test_what_was_closed():
    closed = mute_account.closed_times(key(says_ms=150).clicks, True, 8.0)
    assert closed == [(0.0, pytest.approx(0.97)), (pytest.approx(3.16), pytest.approx(4.97))]
    closed = mute_account.closed_times(mute(late_ms=2.0).clicks, False, 8.0)
    assert closed == [(pytest.approx(2.016), pytest.approx(4.992))]


def test_the_report_names_every_packet():
    whole, _ = account(in_the_next((3.0, 3.01), (5.5, 8.0)))
    text = mute_account.markdown(whole)
    assert text.startswith("# The account of all packets: found")
    assert "- made up, from_closed: " in text and '"from": 3.0' in text
    json.dumps(whole)


def test_the_hash_is_of_this_check_and_of_the_judge(monkeypatch):
    before = mute_account.tool()
    monkeypatch.setattr(mute_rig, "tool", lambda: "another judge")
    assert mute_account.tool() != before


def test_the_listener_hears_what_the_made_up_packets_say():
    """The records above are made from the same packets as the sound of the listener."""
    r = in_the_next((5.5, 8.0))
    sound = heard(sent(r.mic, [(UNMUTE, 8.0)]))
    at = round((UNMUTE + PATH) * SR)
    assert np.allclose(r.ear[at : at + len(sound)][:SR], sound[:SR])
