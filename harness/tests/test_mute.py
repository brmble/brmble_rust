"""The judge of mutes, with recordings that were made up. Nothing here was ever recorded."""

import made_up
import numpy as np
import pytest

from brmble_harness import opus
from brmble_harness.mute import BITRATE, LIMITS, ROWS, YOUNG, Event, Recording, find_clicks, judge, summary
from brmble_harness.packets import FRAME, Utterance, is_from, utterances
from brmble_harness.signals import SR


def first(recording):
    return judge(recording)[0]


def without_packets(recording):
    """The packets before the mute have something else in them, so that they cannot be made again."""
    utterance = recording.utterances[0]
    noise = 0.1 * np.random.default_rng(1).standard_normal(len(utterance.packets) * FRAME)
    has(utterance, opus.encode(noise, BITRATE, as_float=True))
    return recording


def has(utterance, packets):
    utterance.packets, utterance.sound = packets, opus.decode(packets)


@pytest.mark.parametrize("leak", [-8, 0, 5, 15, 40, 100])
def test_a_leak_is_measured_to_the_millisecond(leak):
    event = first(made_up.mute(leak))
    assert event.not_judged is None
    assert event.values["mute_after"] == pytest.approx(leak, abs=0.03)
    assert event.over == (["mute_after"] if leak > 10 else [])


@pytest.mark.parametrize(("samples", "twice"), [(1, False), (25, True), (240, False), (360, False), (400, True)])
def test_the_last_sound_is_found_in_the_middle_of_a_packet(samples, twice):
    whole = made_up.mute()
    begin, end = 0.5, 2.0 + samples / SR
    utterance = Utterance(made_up.sent(whole.mic, [(begin, end)], twice=twice), 3.21 + begin)
    recording = Recording(whole.mic, whole.ear, whole.clicks, [utterance, whole.utterances[1]])
    values = first(recording).values
    assert values["mute_after"] == pytest.approx(1000 * (end - made_up.MUTED), abs=0.03)
    assert values["mute_lost"] == pytest.approx(1000 * (made_up.MUTE - end), abs=0.1)


@pytest.mark.parametrize("leak", [-8.0, 9.9, 10.1, 40.0])
def test_a_mute_right_after_somebody_began_to_speak(leak):
    # The program still catches up, so in no 300 ms is the sound from one place. Then a leak has to be found as well.
    whole, end = made_up.mute(), made_up.MUTED + leak / 1000
    cuts = {0: 400, 1: 333, 2: 96, 4: 201, 7: 150, 10: 300, 13: 120, 16: 250, 20: 177}
    begin = end - (sum(cuts.values()) + 28 * FRAME + 240) / SR
    packets = made_up.sent(whole.mic, [(begin, end)], cuts=cuts)
    utterance = Utterance(packets, 3.21 + begin + sum(cuts.values()) / SR)
    event = first(Recording(whole.mic, whole.ear, whole.clicks, [utterance, whole.utterances[1]]))
    assert utterance.begin is None and event.age < YOUNG
    assert event.not_judged is None
    assert event.values["mute_after"] == pytest.approx(leak, abs=0.03)
    assert event.over == (["mute_after"] if leak > 10 else [])


@pytest.mark.parametrize(
    ("age", "lost", "over"),
    [
        (0.0, 100.0, []),
        (0.0, 100.1, ["mute_lost"]),
        (0.299, 100.0, []),
        (0.3, 100.0, ["mute_lost"]),
        (0.3, 40.0, []),
        (0.299, 11.0, []),
        (None, 41.0, ["mute_lost"]),
    ],
)
def test_who_has_only_just_begun_to_speak_can_lose_more(age, lost, over):
    """The exception of the owner. It is about what was said before the command, and about nothing else."""
    assert Event("mute", 1.0, {"mute_lost": lost, "mute_after": 9.0}, age=age).over == over
    assert Event("mute", 1.0, {"mute_lost": 0.0, "mute_after": 10.1}, age=age).over == ["mute_after"]
    counted = summary([Event("mute", 1.0, {"mute_lost": lost}, age=age)], {"mute": 1})
    assert counted["verdict"] == ("red" if over else "green")
    assert counted["rows"]["mute_lost"]["over"] == len(over)


@pytest.mark.parametrize("ms", [150, 290, 310, 600])
def test_how_long_somebody_spoke_counts_from_the_first_packet(ms):
    """It has the last of its 10 ms when it leaves. `way` is wrong here on purpose: what the program looked back is in
    it, so that an utterance seemed up to 100 ms older."""
    whole, end = made_up.mute(), 2.0
    begin = round((end - ms / 1000 - 0.01) * SR) / SR
    young = Utterance(made_up.sent(whole.mic, [(begin, end)]), 3.21 + begin)
    recording = Recording(whole.mic, whole.ear, whole.clicks, [young, whole.utterances[1]])
    recording.way = 3.3
    assert recording.age(young, end) == pytest.approx(ms / 1000, abs=0.0001)


@pytest.mark.parametrize("seconds", [0.05, 0.5])
def test_packets_that_nobody_plays_did_leave(seconds):
    # Official Mumble is silent, and some packets come one second into the mute.
    whole = made_up.mute()
    more = Utterance(made_up.sent(whole.mic, [(3.0, 3.0 + seconds)]), 3.21 + 3.0)
    begin, end = whole.utterances
    event = first(Recording(whole.mic, whole.ear, whole.clicks, [begin, more, end]))
    assert event.not_judged is None and "sound_after_guard" in event.over
    # Of so few packets nobody can say where they are from, but they should not be there at all.
    if seconds > 0.2:
        assert event.values["mute_after"] == pytest.approx(1000 * (3.0 + seconds - made_up.MUTED), abs=0.03)


def test_what_begins_in_a_mute_and_goes_on_after_it_is_red_at_the_unmute():
    mute, unmute = judge(made_up.mute(before_ms=1500))
    assert unmute.values["unmute_before"] == pytest.approx(1500, abs=0.05) and unmute.over == ["unmute_before"]
    # Official Mumble plays it as well, so the mute is red too, and its own end is still the right one.
    assert "sound_after_guard" in mute.over and mute.values["mute_after"] == pytest.approx(-8, abs=0.03)


def test_what_official_mumble_plays_did_leave():
    whole, leak = made_up.mute(), made_up.mute(300)
    event = first(Recording(whole.mic, leak.ear, whole.clicks, whole.utterances))
    assert "mute_after" in event.over
    assert "official Mumble plays" in " ".join(event.notes)


def test_a_mute_is_not_judged_if_official_mumble_stops_long_before_the_packets():
    whole, short = made_up.mute(), made_up.mute(-88)
    event = first(Recording(whole.mic, short.ear, whole.clicks, whole.utterances))
    assert event.not_judged == "official Mumble does not play the same" and not event.values


def test_a_late_click_hides_nothing():
    # The click came up to 6 ms late, so a leak of 5 ms can be one of 11.
    event = first(made_up.mute(5, late_ms=6))
    assert event.values["mute_after"] == pytest.approx(11, abs=0.5)
    assert event.over == ["mute_after"]


def test_a_mute_that_cuts_too_early_is_seen():
    event = first(made_up.mute(-58))
    assert event.values["mute_lost"] == pytest.approx(50, abs=0.5)
    assert event.over == ["mute_lost"]


@pytest.mark.parametrize("leak", [-60, -8, 5])
def test_what_the_listener_makes_up_is_no_leak(leak):
    event = first(made_up.mute(leak, made_up=11))
    assert event.not_judged is None and "mute_after" not in event.over
    assert event.values["mute_after"] == pytest.approx(leak, abs=0.03)
    assert "made up" in event.notes[0]


@pytest.mark.parametrize(("leak", "made_up_frames"), [(-8, 0), (-8, 11), (30, 4)])
def test_nobody_says_green_if_the_last_packets_cannot_be_made_again(leak, made_up_frames):
    event = first(without_packets(made_up.mute(leak, made_up=made_up_frames)))
    assert "cannot be made again" in event.not_judged and not event.values


def test_a_long_leak_is_red_also_if_the_packets_cannot_be_made_again():
    event = first(without_packets(made_up.mute(150, made_up=4)))
    assert event.over == ["mute_after"] and "official Mumble plays" in " ".join(event.notes)


def test_sound_after_the_guard_is_red_however_soft():
    recording = made_up.mute()
    assert first(recording).values["sound_after_guard"] == 0
    recording.sound[4 * SR] = True
    assert first(recording).over == ["sound_after_guard"]


def test_speech_from_the_mute_is_found_whenever_it_comes():
    mute, unmute = judge(made_up.mute(late=(3.0, 3.3)))
    assert mute.over == ["heard_later"] and not unmute.over
    assert "heard 3.05 s later" in mute.notes[0]


def test_speech_from_the_mute_that_comes_first_after_it_is_too_early():
    # Too short for the search in the whole recording.
    recording = made_up.mute()
    pieces = [(4.0, 4.1), (made_up.UNMUTE, 7.5)]
    start = made_up.MUTE - 1.0
    recording = made_up.recording([(start, [(start, 2.0)]), (made_up.UNMUTE, pieces)], recording.clicks, recording.mic)
    _, unmute = judge(recording)
    assert unmute.values["unmute_before"] > 90
    assert unmute.over == ["unmute_before"]


@pytest.mark.parametrize("before", [0, 5, 15, 30, 200])
def test_speech_from_before_an_unmute(before):
    _, event = judge(made_up.mute(before_ms=before))
    assert event.values["unmute_before"] == pytest.approx(before, abs=0.05)
    assert event.over == (["unmute_before"] if before > 10 else [])


def test_silence_in_the_first_packet_is_no_leak():
    _, event = judge(made_up.mute(before_ms=-2, silent_ms=7))
    assert event.values["unmute_before"] == pytest.approx(-2, abs=0.05)


@pytest.mark.parametrize("cuts", [{0: 400}, {1: 333}, {0: 100, 1: 576, 4: 201}])
def test_what_the_program_leaves_out_hides_nothing(cuts):
    _, event = judge(made_up.mute(before_ms=16, cuts=cuts))
    assert event.values["unmute_before"] == pytest.approx(16, abs=0.05)
    _, event = judge(made_up.mute(before_ms=6, cuts=cuts))
    assert event.values["unmute_before"] == pytest.approx(6, abs=0.05) and not event.not_judged


@pytest.mark.parametrize("old_ms", [10, 20])
def test_old_sound_in_a_packet_with_a_good_number_does_not_pass(old_ms):
    recording = made_up.mute()
    at = made_up.UNMUTE
    for begin in (at, at + 0.1):
        pieces = [(at, begin), (4.0, 4.0 + old_ms / 1000), (begin + old_ms / 1000, 7.5)]
        first = (recording.clicks[0].at - 1, [(recording.clicks[0].at - 1, 2.0)])
        _, unmute = judge(made_up.recording([first, (at, pieces)], recording.clicks, recording.mic))
        if begin == at:
            assert unmute.over == ["unmute_before"]
            assert unmute.values["unmute_before"] == pytest.approx(1000, abs=0.05)
        else:
            assert "a later packet cannot be made again" in unmute.not_judged and not unmute.values


def test_old_sound_does_not_have_to_begin_with_a_fade():
    recording = made_up.mute()
    old, new = recording.utterances[-1], round(4.0 * SR)
    spoken = np.concatenate([recording.mic[new : new + FRAME], recording.mic[old.begin + FRAME : 7 * SR]])
    has(old, opus.encode(spoken[: 200 * FRAME], BITRATE, as_float=True))
    _, unmute = judge(recording)
    assert unmute.values["unmute_before"] == pytest.approx(1000, abs=0.05)


def test_the_two_listeners_have_to_agree():
    recording = made_up.mute()
    first = round((made_up.UNMUTE + made_up.PATH) * SR)
    # Mumble plays something for 100 ms of which the packets say nothing.
    recording.sound[first - SR // 10 : first] = True
    _, unmute = judge(recording)
    assert "Mumble does not play the same" in unmute.not_judged and not unmute.values


def test_an_unmute_that_opens_late():
    _, event = judge(made_up.mute(start_ms=130))
    assert event.values["unmute_lost"] == pytest.approx(130, abs=0.05)
    assert event.over == ["unmute_lost"]


@pytest.mark.parametrize(("up", "over"), [(150, []), (200, []), (300, ["key_up_after"])])
def test_the_end_of_a_talk_key(up, over):
    down, event, _ = judge(made_up.key(up))
    assert event.values["key_up_after"] == pytest.approx(up, abs=0.03)
    assert event.over == over
    assert down.values["key_down_before"] == pytest.approx(20, abs=0.05) and not down.over


def test_a_window_that_says_too_early_that_it_no_longer_sends():
    _, event, _ = judge(made_up.key(up_ms=190, says_ms=150))
    assert event.values["key_silent_after"] == pytest.approx(40, abs=0.03)
    assert event.over == ["key_silent_after"]


def test_an_end_that_is_not_found_hides_no_other_fault():
    recording = without_packets(made_up.mute(made_up=11))
    recording.sound[4 * SR] = True
    event = first(recording)
    assert event.not_judged is None and event.over == ["sound_after_guard"]


def test_an_event_that_cannot_be_judged_says_why():
    recording = made_up.mute()
    recording.loud[210:215] = False
    assert first(recording).not_judged == "nobody speaks around it"
    silent = made_up.mute()
    silent.ear16[:] = 0
    assert "is not heard" in first(silent).not_judged


def test_a_mute_that_never_happens_is_red():
    recording = made_up.mute()
    recording.clicks = [c for c in recording.clicks if c.name != "muted"]
    event = first(recording)
    assert event.over == ["mute_after"] and "never said" in event.notes[0]


def test_clicks_are_found_where_they_begin():
    marks = np.zeros(SR)
    for at in (1000, 1072, 40_000):
        marks[at : at + 48] = 0.5
    assert [round(at * SR) for at in find_clicks(marks)] == [1000, 1072, 40_000]


def events(good, over=0, not_judged=0):
    values = {"mute_after": 0.0}
    return (
        [Event("mute", 0, dict(values)) for _ in range(good)]
        + [Event("mute", 0, {"mute_after": ROWS["mute_after"]["limit"] + 1}) for _ in range(over)]
        + [Event("mute", 0, not_judged="nobody speaks around it") for _ in range(not_judged)]
    )


def test_the_verdict():
    least, all_of_them = LIMITS["least_judged"], LIMITS["events_per_combination"]
    planned = {"mute": all_of_them}
    assert summary(events(all_of_them), planned)["verdict"] == "green"
    assert summary(events(least, not_judged=all_of_them - least), planned)["verdict"] == "green"
    assert summary(events(least - 1, not_judged=9), planned)["verdict"] == "none"
    assert summary(events(all_of_them - 1, over=1), planned)["verdict"] == "red"
    # Also if too little could be judged.
    assert summary(events(3, over=1), planned)["verdict"] == "red"
    assert summary([], planned)["verdict"] == "none"


def test_mutes_and_unmutes_are_counted_apart():
    least, all_of_them = LIMITS["least_judged"], LIMITS["events_per_combination"]
    planned = {"mute": all_of_them, "unmute": all_of_them}
    good = [Event("unmute", 0, {"unmute_lost": 0.0}) for _ in range(least - 1)]
    unclear = [Event("unmute", 0, not_judged="nobody speaks around it") for _ in range(9)]
    result = summary(events(all_of_them) + good + unclear, planned)
    assert result["verdict"] == "none"
    assert result["judged"] == {"mute": all_of_them, "unmute": least - 1}
    assert result["not_judged"] == {"mute": {}, "unmute": {"nobody speaks around it": 9}}
    # A recording without any unmute at all says nothing about them.
    assert summary(events(all_of_them), planned)["verdict"] == "none"


def test_an_unmute_does_not_depend_on_the_buffer_of_mumble():
    recording = made_up.mute(before_ms=15)
    # Right after the first packet the buffer moves by two frames, with something else in between.
    start = round((made_up.UNMUTE - 0.015 + made_up.PATH) * SR) + FRAME
    recording.ear[start + 2 * FRAME :] = recording.ear[start : -2 * FRAME].copy()
    recording.ear[start : start + 2 * FRAME] = 0.1 * np.random.default_rng(1).standard_normal(2 * FRAME)
    _, unmute = judge(recording)
    assert unmute.values["unmute_before"] == pytest.approx(15, abs=0.05)


def test_packets_become_utterances():
    coded = [packet.hex() for packet in made_up.sent(made_up.voices(1), [(0, 0.1)])]
    numbers = [*range(5), 6, *range(40, 44)]
    received = [
        {"name": "A", "session": 3, "sequence": n, "last": n in (6, 43), "at_us": 10_000 * n, "opus": coded[i]}
        for i, n in enumerate(numbers)
    ]
    received[-1]["opus"] = ""
    # A packet that the network held up says nothing about the others.
    received[0]["at_us"] += 3000
    others = [received[0] | {"name": "B", "sequence": 5}]
    found = utterances(received[:5] + others + received[5:], "udp")
    # A lost packet is filled in, and an empty last one has no sound.
    assert [len(u.sound) // FRAME for u in found] == [7, 3]
    assert [u.came for u in found] == pytest.approx([0, 0.4]) and found[0].bitrate == BITRATE
    assert [u.ended for u in found] == [True, True]
    # Whoever comes back begins anew, also without a last packet.
    assert len(utterances(received[:3] + [r | {"session": 4} for r in received[3:5]], "udp")) == 2
    left = utterances(received[:3] + [r | {"session": 4} for r in received[3:6]], "udp")
    assert [u.ended for u in left] == [False, True]


@pytest.mark.parametrize(("route", "udp"), [("udp", True), ("udp", False), ("tunnel", True), ("tunnel", False)])
def test_the_records_say_which_bit_the_encryption_changes(route, udp):
    """By the tunnel nothing is encrypted with it, so no bit is forgiven. By UDP the way to the listener only counts if
    that one got the packet by UDP.

    A silent packet with number 0 of session 200 has 7 bytes before the sound to the server, and to the listener 6 and
    2 after it."""
    nothing = opus.Coder(BITRATE).step(np.zeros(FRAME, np.float32))
    to_server, to_listener = 80 - 7, 80 - 6
    both = to_server, to_listener
    for places, right in [((to_server,), True), (both, udp), ((to_listener,), udp), ((75,), False)]:
        changed = bytearray(nothing)
        for place in places:
            changed[place] ^= 1
        about = {"name": "A", "session": 200, "sequence": 0, "last": False, "at_us": 0, "udp": udp}
        [utterance] = utterances([about | {"opus": changed.hex()}], route)
        assert is_from(utterance.packets[0], nothing) == (right and route == "udp"), places
