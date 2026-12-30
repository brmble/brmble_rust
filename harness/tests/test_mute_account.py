"""The account of all packets, on recordings that never happened. What leaves in them is known to the sample."""

import json

import numpy as np
import pytest
from made_up import PATH, UNMUTE, heard, key, mute, recording, sent, voices

from brmble_harness import mute_account, mute_rig, opus
from brmble_harness.mute import BITRATE, Click, judge
from brmble_harness.packets import FORMATS, FRAME, Utterance, _changed, _likeness, earliest, explain, utterances
from brmble_harness.signals import SR, db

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
                    "last": utterance.ended and n == count - 1,
                    "session": 1,
                }
                for n in range(count)
                if (i, n) not in lost
            ]
        )
    return found


def test_the_program_and_the_check_have_the_same_encoder_and_nothing_else_counts():
    """A noise far below the last bit of the microphone is another packet now and then, and then it is not explained."""
    r = in_the_next((5.5, 8.0))
    mic, coder, packets, changed = r.mic, opus.Coder(BITRATE), [], 0
    rng = np.random.default_rng(3)
    for at in range(round(UNMUTE * SR), len(mic) - FRAME, FRAME):
        frame = np.float32(mic[at : at + FRAME])
        frame[:120] *= opus.rise(120) if at == round(UNMUTE * SR) else 1
        for _ in range(0 if changed or at < 6 * SR else 40):
            other = np.float32(frame + rng.standard_normal(FRAME) * 1e-7)
            if coder.would(other) != coder.would(frame):
                frame, changed = other, changed + 1
                break
        packets.append(coder.step(frame))
    assert changed == 1
    r.utterances[1] = another(r, packets)
    whole, found = account(r)
    assert whole["status"] == "unknown" and found["how"]["unknown"] >= 1
    assert not found["outside"] and not found["from_closed"]


def another(r, packets):
    """The second utterance of a recording, with other packets."""
    return Utterance(packets, r.utterances[1].came, sent=r.utterances[1].sent)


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
    mic, coder, listener, alike = voices(8), opus.Coder(BITRATE), opus.Decoder(), []
    closed = mic[round(2.1 * SR) : round(4.9 * SR)]
    for at in range(round(UNMUTE * SR), round(5.9 * SR), FRAME):
        frame = mic[at : at + FRAME]
        for place in np.argsort(_likeness(frame, closed))[-3:]:
            packets = [coder.would(sound) for sound in (frame, closed[place : place + FRAME])]
            right, other = (opus.to_float(listener.copy().decode(packet)) for packet in packets)
            alike.append((db(np.sum((other - right) ** 2) / np.sum(right**2)), at / SR, 2.1 + place / SR))
        listener.decode(coder.step(frame))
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
    r.utterances[1] = another(r, packets)
    whole, found = account(r, lost=[(1, 100)])
    assert whole["status"] == "unknown"
    assert not found["outside"] and not found["from_closed"]
    # The encoder goes on with known sound after it, so the packets after it are good.
    assert [x["why"] for x in found["unknown"]] == ["missing"] and not found["near"] and not found["after"]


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


def ends_in_nothing(gap):
    """The microphone gives only zeros from sample 51,880 on, for `gap` samples. The utterance is behind there: 300
    samples are left out in packet 8, but every cut from 240 to 576 gives the same packets. One packet of zeros and the
    end come after it. So nobody can tell whether the program had the sound up to 52,620 or up to 52,896."""
    mic = voices(8)
    mic[51_880 : 51_880 + gap] = 0
    packets = sent(mic, [(1.0, (SR + 10 * FRAME + 300) / SR)], cuts={8: 300})
    utterance = Utterance(packets, 1.0, sent=SR + FRAME)
    trace = mute_account.Trace(utterance, mic)
    assert {piece.how for piece in trace.run()} == {"same"}
    return mic, trace.widen()


def test_zeros_say_nothing_and_do_no_harm():
    """The search takes one of the cuts, and another one reaches into the closed time. There are only zeros in there."""
    mic, pieces = ends_in_nothing(10_000)
    piece = pieces[8]
    assert piece.until < 52_896 <= piece.or_until
    inside = [(piece.until, 60_000)]
    assert mute_account.also_closed(piece, mic, inside, mute_account.Repeats(mic, inside)) is None


def test_a_packet_that_can_be_from_a_closed_time_as_well_is_unknown():
    """The same, but with sound where the closed time is. Whoever takes the earliest place would call this good."""
    mic, pieces = ends_in_nothing(10_000)
    piece = pieces[8]
    mic[52_890] = 0.1
    inside = [(piece.until, 60_000)]
    assert "another place" in mute_account.also_closed(piece, mic, inside, mute_account.Repeats(mic, inside))
    first = mute_account.Piece("same", 48_100, 48_480, or_first=48_000)
    assert "another start" in mute_account.also_closed(first, mic, [(0, 48_050)], mute_account.Repeats(mic, []))
    assert mute_account.also_closed(first, mic, [(0, 48_000)], mute_account.Repeats(mic, [])) is None


@pytest.mark.parametrize("strict", [True, False])
def test_the_account_asks_how_far_every_piece_can_reach(monkeypatch, strict):
    """The rule about another start says nothing about another end."""
    monkeypatch.setattr(mute_account, "ANOTHER_START_IS_UNKNOWN", strict)

    def widen(trace):
        trace.pieces[-1].or_until = trace.pieces[-1].until + 4800
        return trace.pieces

    assert account(mute())[0]["status"] == "good"
    monkeypatch.setattr(mute_account.Trace, "widen", widen)
    whole, found = account(mute())
    assert whole["status"] == "unknown" and "another place" in found["near"][0]["why"]


@pytest.mark.parametrize("strict", [True, False])
def test_another_start_that_was_closed(monkeypatch, strict):
    """The owner decided that it is good, with one of the second session known. The report names it either way."""
    assert not mute_account.ANOTHER_START_IS_UNKNOWN
    monkeypatch.setattr(mute_account, "ANOTHER_START_IS_UNKNOWN", strict)

    def widen(trace):
        trace.pieces[0].or_first = trace.pieces[0].first - 1000
        return trace.pieces

    monkeypatch.setattr(mute_account.Trace, "widen", widen)
    whole, found = account(mute())
    assert whole["status"] == ("unknown" if strict else "good") and whole["another_start"] == 1
    assert found["near"] == (found["another_start"] if strict else [])
    assert ("counted above as unknown" in (text := mute_account.markdown(whole))) == strict
    assert ("which counts as good" in text) != strict and "- made up, another_start: " in text


@pytest.mark.parametrize("route", ["udp", "tunnel"])
def test_a_changed_bit_in_a_recording_through_the_tunnel_is_unknown(route):
    """Nothing is encrypted for UDP there, so nothing can have changed it."""
    mic = voices(8)
    mic[round((UNMUTE - 0.01) * SR) : round((UNMUTE + 0.045) * SR)] = 0
    r = mute(mic=mic)
    rows, packets = [], [bytes(packet) for packet in r.utterances[1].packets]
    for n, packet in enumerate(packets):
        about = {"sequence": n, "session": 1, "last": n == len(packets) - 1}
        packet = _changed(packet, *FORMATS["new"][0](*about.values(), len(packet)))
        rows.append(about | {"name": "A", "udp": False, "at_us": 10_000 * n, "opus": packet.hex()})
    [came] = utterances(rows, route)
    assert came.packets[0] != packets[0] and list(came.packets[10:]) == packets[10:]
    came.came, came.sent = r.utterances[1].came, r.utterances[1].sent
    r.utterances[1] = came
    whole, found = account(r)
    assert whole["status"] == ("good" if route == "udp" else "unknown") and not whole["from_closed"]
    assert found["how"].get("unknown", 0) > 0 or route == "udp"


def test_the_route_of_a_recording_reaches_its_packets(tmp_path, monkeypatch):
    seen = []
    (tmp_path / "talker.log").write_text("")
    (tmp_path / "run.json").write_text(json.dumps({"route": "tunnel"}))
    monkeypatch.setattr(mute_rig.sf, "read", lambda *_, **how: (np.ones((SR, 3)), SR))
    monkeypatch.setattr(mute_rig, "find_clicks", lambda x: [])
    monkeypatch.setattr(mute_rig, "packets", lambda out: {})
    monkeypatch.setattr(mute_rig, "utterances", lambda received, route: seen.append(route) or [])
    mute_rig.read(tmp_path)
    mute_rig.read(tmp_path, "udp")
    assert seen == ["tunnel", "udp"]


def leaves(count, **last):
    """Somebody speaks after a mute, and the talker leaves after so many packets."""
    r = mute(**last)
    r.utterances[1] = another(r, r.utterances[1].packets[:count])
    r.utterances[1].ended = False
    return r


@pytest.mark.parametrize("count", [1, 2, 8, 60])
def test_a_talker_who_leaves_while_speaking(count):
    """Early in an utterance the program still leaves something out, also right before the last packet that came."""
    whole, found = account(leaves(count, cuts={0: 576, count - 1: 480} if count > 1 else {}))
    assert whole["status"] == "good" and whole["left"] == 1 and found["how"]["same"] == found["packets"]


def test_closed_sound_in_the_last_packet_of_a_talker_who_leaves_is_found():
    r = leaves(8)
    coder = opus.Coder(BITRATE)
    x = np.float32(r.mic[round(UNMUTE * SR) :][: 8 * FRAME]).copy()
    x[:120] *= opus.rise(120)
    x[7 * FRAME :] = r.mic[round(3 * SR) :][:FRAME]
    r.utterances[1] = another(r, [coder.step(frame) for frame in x.reshape(-1, FRAME)])
    r.utterances[1].ended = False
    whole, found = account(r)
    assert whole["status"] == "found" and found["from_closed"][0]["from"] == 3.0


def test_the_last_packet_of_a_talker_who_leaves_gets_no_pardon():
    r = leaves(8)
    r.utterances[1].packets[7] = r.utterances[0].packets[20]
    r.utterances[1] = another(r, r.utterances[1].packets)
    r.utterances[1].ended = False
    whole, found = account(r)
    assert whole["status"] in ("unknown", "found") and found["how"]["same"] == found["packets"] - 1


def test_an_utterance_of_nothing_but_silence_only_counts_with_its_time():
    """The talker left before any sound came."""
    r = leaves(1)
    r.utterances[1] = another(r, [opus.Coder(BITRATE).step(np.zeros(FRAME, np.float32))])
    r.utterances[1].ended = False
    assert account(r)[0]["status"] == "good"
    # The same packet in the middle of the mute.
    r.utterances[1].came -= 1
    whole, found = account(r)
    assert whole["status"] == "found" and found["outside"] and not found["from_closed"]


def after_unknown_ones(monkeypatch, *numbers):
    """Speech right after an unmute. These packets of it have sound from the middle of the mute, but softer, so nothing
    explains them. The guess about what the encoder got there happens to be right, so every later packet comes out with
    all bytes the same. Returns the account, and why each packet of that utterance is not good."""
    r = mute()
    x = np.float32(r.mic[round(UNMUTE * SR) :]).copy()
    x[:120] *= opus.rise(120)
    for n in numbers:
        x[n * FRAME : (n + 1) * FRAME] = 0.3 * r.mic[round((3 + n / 100) * SR) :][:FRAME]
    coder = opus.Coder(BITRATE)
    r.utterances[1] = another(r, [coder.step(frame) for frame in x[: 200 * FRAME].reshape(-1, FRAME)])
    anywhere = mute_account.Trace.anywhere

    def guess(trace, n, ways, sound):
        if n not in numbers or trace.utterance is not r.utterances[1]:
            return anywhere(trace, n, ways, sound)
        on = round(UNMUTE * SR) + (n + 1) * FRAME
        return mute_account.Piece("unknown"), x[n * FRAME : (n + 1) * FRAME], [on]

    monkeypatch.setattr(mute_account.Trace, "anywhere", guess)
    whole, found = account(r)
    assert not found["from_closed"] and not found["outside"] and whole["after"] == found["after"]
    first = min(packet["at_us"] for packet in records(r)[1]) / 1e6 - 3.21
    why = {round(100 * (one["at"] - first)): (one["why"], name) for name in ("near", "unknown") for one in found[name]}
    assert found["how"]["unknown"] == len(numbers)
    return found, why


AFTER = "after one that is not explained"


def test_what_comes_after_an_unknown_packet_far_from_a_closed_time(monkeypatch):
    """Three packets are unknown, and the fourth is good and counted apart. Packet 41 has the last 2.5 ms of packet 40,
    which are from the mute, and all its bytes are the same."""
    found, why = after_unknown_ones(monkeypatch, 40)
    assert why == {40: ("unknown", "unknown"), **{n: (AFTER, "unknown") for n in (41, 42, 43)}}
    assert found["after"] == 200 - 44


def test_what_comes_after_an_unknown_packet_near_a_closed_time(monkeypatch):
    """The same three, and then every one that leaves within 160 ms after the closed time: the fourth and more."""
    found, why = after_unknown_ones(monkeypatch, 5)
    last = max(why)
    assert 12 <= last <= 15 and set(why) == set(range(5, last + 1)) and {name for _, name in why.values()} == {"near"}
    assert why[5][0] == "unknown" and {why[n][0] for n in range(6, last + 1)} == {AFTER}
    assert found["after"] == 200 - last - 1


def test_after_another_unknown_packet_the_three_start_again(monkeypatch):
    found, why = after_unknown_ones(monkeypatch, 40, 42)
    assert set(why) == {40, 41, 42, 43, 44, 45} and why[42][0] == "unknown" and why[45][0] == AFTER
    assert found["after"] == 200 - 46


def test_a_search_that_was_broken_off_is_never_good(monkeypatch):
    run = mute_account.Trace.run

    def gives_up(trace):
        trace.utterance.gave_up = True
        return run(trace)

    monkeypatch.setattr(mute_account.Trace, "run", gives_up)
    whole, found = account(mute())
    assert whole["status"] == "unknown" and {one["why"] for one in found["near"]} == {"a search was broken off"}


def test_closed_sound_that_the_decoder_holds_back_is_found():
    """A frame that is silent up to its last 2.5 ms decodes to silence, and the packet has that sound all the same."""
    mic, end = voices(8), round((UNMUTE - 0.01) * SR)
    # The next utterance begins with nothing but the last 100 samples of the closed time, and those are soft.
    mic[end - 5000 : end - 100] = 0
    mic[end - 100 : end] = np.resize([3, -3], 100) / 32768
    r = mute(mic=mic, before_ms=20.0)
    assert not np.any(opus.decode(r.utterances[1].packets[:1]))
    whole, found = account(r)
    assert whole["status"] == "found" and len(found["from_closed"]) == 1


@pytest.mark.parametrize("offset", [0, 90, 180])
def test_a_repeat_anywhere_in_a_packet_is_unknown(offset):
    """300 samples, which is less than a packet, at its start, in its middle or at its end."""
    mic = voices(8)
    a, b = round(UNMUTE * SR) + 40 * FRAME + offset, round(4.7 * SR)
    mic[b : b + 300] = mic[a : a + 300]
    whole, found = account(mute(mic=mic))
    assert whole["status"] == "unknown" and len(found["near"]) == 1
    assert found["near"][0]["why"] == "the very same sound was there while it was closed"


def test_sound_that_repeats_in_a_closed_time_is_unknown():
    """What was said at the end of the mute is said once more after it, sample for sample."""
    mic = voices(8)
    a, size = round(5.1 * SR), round(0.2 * SR)
    b = round(4.7 * SR)
    mic[b : b + size] = mic[a : a + size]
    whole, found = account(mute(mic=mic))
    assert whole["status"] == "unknown" and not found["from_closed"]
    assert {one["why"] for one in found["near"]} == {"the very same sound was there while it was closed"}
    assert len(found["near"]) >= 18
    # Not if it comes after the packet has left: what is said later cannot be in it.
    after = voices(8)
    after[round(2.1 * SR) :][:size] = after[round(1.6 * SR) :][:size]
    assert account(mute(mic=after))[0]["status"] == "good"
    # One sample that is different, in every half of a packet, and it is another sound.
    mic[b : b + size : 200] += 1 / 32768
    assert account(mute(mic=mic))[0]["status"] == "good"


def test_the_earliest_start_that_gives_the_same_packets():
    """Everything before the sound is zeros, so the utterance can begin anywhere in there. The sound cannot."""
    mic = voices(3)
    mic[SR - 2000 : SR + 200] = 0
    utterance = Utterance(sent(mic, [(1.0, 1.5)]), 1.0, sent=SR + FRAME)
    start = explain(utterance, mic, 0)
    first = earliest(utterance, mic, start)
    assert first <= start.sample and not np.any(mic[first : start.sample])
    loud = voices(3)
    utterance = Utterance(sent(loud, [(1.0, 1.5)]), 1.0, sent=SR + FRAME)
    # The first samples of a fade are so soft that one more or less can give the same packet.
    assert SR - 5 <= earliest(utterance, loud, explain(utterance, loud, 0)) <= SR


@pytest.mark.parametrize(
    ("counts", "status"),
    [
        ({}, "good"),
        ({"unknown": 2}, "good, except for the packets that are named"),
        ({"unknown": 3}, "unknown"),
        ({"near": 1}, "unknown"),
        ({"another_start": 1, "left": 1}, "good"),
        ({"outside": 1, "unknown": 90}, "found"),
        ({"from_closed": 1}, "found"),
        ({"packets": 0}, "unknown"),
    ],
)
def test_the_outcome_of_all_recordings_together(counts, status):
    empty = {"packets": 20_000, "how": {"same": 20_000}, "after": 0, "clock_ms": 1.0, "oldest_ms": 100.0}
    empty["clicks"] = NOTHING
    lists = {
        name: [{"at": 1.0}] * counts.get(name, 0)
        for name in ("outside", "from_closed", "near", "unknown", "left", "another_start")
    }
    account = {"recording": "made up", **empty, **lists} | ({"packets": 0} if counts.get("packets") == 0 else {})
    assert mute_account.summary([account])["status"] == status


def test_a_mute_that_the_program_never_hears_of_is_found():
    """The window says "muted", and speech goes on."""
    r = in_the_next()
    r.utterances = recording([(0.1, [(0.1, 8.0)])], r.clicks, r.mic).utterances
    whole, found = account(r)
    assert whole["status"] == "found"
    # From 10 ms after "muted" to 10 ms before the unmute, and at both ends less than two packets are not counted.
    assert len(found["outside"]) == pytest.approx(295, abs=2) and len(found["from_closed"]) >= len(found["outside"])


def test_a_call_that_begins_open_in_a_mute_is_found():
    """The talker leaves during a mute and comes back. The new call has another session and new numbers."""
    r = in_the_next()
    late = recording([(3.5, [(3.5, 4.8)])], r.clicks, r.mic).utterances
    r.utterances = [r.utterances[0], *late, r.utterances[1]]
    packets = records(r)
    for packet in [*packets[1], *packets[2]]:
        packet["session"] = 2
    found = mute_account.look(r, packets, False)
    assert len(found["outside"]) == 130 and len(found["from_closed"]) == 130


@pytest.fixture
def folder(tmp_path, monkeypatch):
    """folder(name, **run): one recording in a folder. The one that is called `broken` cannot be read."""

    def make(name, **run):
        path = tmp_path / name / "try1"
        path.mkdir(parents=True)
        run = {"kind": "mute", "route": "udp", "invalid": [], "encoder": opus.encoder_hash()} | run
        (path / "run.json").write_text(json.dumps(run))
        return path

    good = in_the_next((5.5, 8.0))
    group = [packet | {"name": "A"} for packets in records(good) for packet in packets]
    end = [{"dropped": 0, "lost": 0, "lost_by_server": 0}]
    monkeypatch.setattr(mute_account, "groups", lambda received: records(good))
    monkeypatch.setattr(mute_rig, "packets", lambda path: {"received": group, "end": end})
    monkeypatch.setattr(mute_account, "clicks", lambda recording: NOTHING)

    def read(path):
        if "broken" in str(path):
            raise ValueError("there is no sound in it")
        return good

    monkeypatch.setattr(mute_rig, "read", read)
    return make


@pytest.mark.parametrize(
    ("name", "run", "why"),
    [
        ("spoilt", {"invalid": ["host CPU 98% on average"]}, "host CPU 98% on average"),
        ("broken", {}, "ValueError: there is no sound in it"),
        ("another", {"encoder": "f" * 64}, "its program has another encoder"),
    ],
)
def test_a_recording_that_nobody_could_look_at_stays_in_the_total(folder, name, run, why):
    accounts = [mute_account.account(folder("mute-udp-0")), mute_account.account(folder(name, **run))]
    whole = mute_account.summary(accounts)
    assert whole["status"] == "unknown" and whole["without_any"] == [name]
    assert (whole["recordings"], whole["looked_at"]) == (2, 1)
    text = mute_account.markdown(whole)
    assert f"- {name}/try1, not looked at: {why}" in text and f"No recording that could be looked at: {name}." in text
    # The same one was made again, as after every recording that the machine spoilt.
    again = accounts[0] | {"recording": f"{name}/try2"}
    whole = mute_account.summary([*accounts, again])
    assert whole["status"] == "good" and f"{name}/try1, not looked at" in mute_account.markdown(whole)


def test_without_the_encoder_of_the_program_there_is_no_outcome(tmp_path, monkeypatch):
    monkeypatch.setattr(opus, "own_encoder", lambda: None)
    with pytest.raises(ValueError, match="BRMBLE_ENCODER"):
        mute_account.of_all(tmp_path)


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
