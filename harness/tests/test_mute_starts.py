"""The proof of the search has to notice a start that is missed and one that is found at a wrong place."""

import random

import numpy as np
import pytest
from made_up import sent, voices

from brmble_harness import mute, mute_starts, opus
from brmble_harness.mute_account import Piece
from brmble_harness.packets import FRAME, _left_out
from brmble_harness.signals import SR

SCENE = {"scene": "calm-1-000", "kind": "calm", "other_speech": True, "udp": "new", "gain_db": 0, "under": "nothing"}


@pytest.fixture
def scene(tmp_path, monkeypatch):
    """scene(said, change): one utterance from 1.0 to 1.3 s, as examples/sent.rs writes it down. `said` is the second
    at which it says that the sound begins, and `change` gets the packets. One in so many utterances is `broken` off."""

    def make(said=1.0, change=lambda packets: packets, route="tunnel 0 1", broken=10**9, ended=True):
        monkeypatch.setattr(mute_starts, "BROKEN", broken)
        mic = np.float32(voices(2))
        mic.astype("<f4").tofile(tmp_path / f"{SCENE['scene']}.f32")
        packets = change(sent(mic, [(1.0, 1.3)]))
        lines = []
        for n, packet in enumerate(packets):
            last = int(ended and n == len(packets) - 1)
            lines.append(f"{SR + (n + 1) * FRAME} {n} {last} {round(said * SR) + n * FRAME} {packet.hex()}\n")
        (tmp_path / f"{SCENE['scene']}.sent").write_text("".join(lines))
        (tmp_path / f"{SCENE['scene']}.plan").write_text(f"{route}\n")
        return mute_starts.summary([SCENE], mute_starts.search(str(tmp_path / SCENE["scene"])))

    return make


def test_a_start_that_is_found_counts_with_its_place_in_the_list(scene):
    r = scene()
    assert r["status"] == "all found" and r["all"]["utterances"] == 1 and r["all"]["packets"] == 30
    assert r["all"]["tried"] >= 1 and r["groups"]["speech that was in no recording"]["utterances"] == 1
    assert mute_starts.markdown(r).startswith("# The search for the start: all found")


def test_a_start_at_another_place_than_the_program_says_is_wrong(scene):
    r = scene(said=1.001)
    assert r["status"] == "NOT all found" and r["all"]["wrong"] == 1 and r["all"]["missed"] == 0
    assert '"wrong": 29' in mute_starts.markdown(r)


@pytest.mark.parametrize(("highest", "loud"), [(0, False), (26, False), (32, False), (33, True)])
def test_a_wrong_place_fails_only_if_a_listener_hears_it(scene, monkeypatch, highest, loud):
    """32 of 32,768 is at -60.2 dB, and 33 at -59.9 dB."""
    heard = iter([highest / 32768, *[0.0] * 28])
    monkeypatch.setattr(mute_starts, "heard", lambda sound, n: next(heard))
    r = scene(said=1.001)
    assert r["status"] == ("NOT all found" if loud else "all found")
    # It is always in the report, with its level.
    assert r["all"]["wrong"] == 1 and r["all"]["loud"] == loud and len(r["wrong"][0]["wrong_packets"]) == 29
    first = r["wrong"][0]["wrong_packets"][0]
    assert first == {"packet": 0, "peak": highest, "db": {0: None, 26: -62.0, 32: -60.2, 33: -59.9}[highest]}
    text = mute_starts.markdown(r)
    assert "All 29 packets at a wrong place" in text and text.count("**yes**") == loud


def test_what_a_listener_hears_of_a_packet():
    """Its own 10 ms, and the 2.5 ms that come out together with the next packet."""
    for at, there in [(479, False), (480, True), (959, True), (1079, True), (1080, False)]:
        sound = np.zeros(4 * FRAME)
        sound[at] = -0.5
        assert mute_starts.heard(sound, 1) == (0.5 if there else 0)
    assert not mute_starts.too_loud(10 ** (-60.01 / 20)) and mute_starts.too_loud(10 ** (-59.99 / 20))


def test_only_places_that_the_bytes_tell_apart_can_be_wrong():
    mic = voices(2)
    mic[60_000:70_000] = 0
    mic[[29_999, 59_999, 70_000, 79_999]] = 0.5
    n = np.arange(FRAME * 10)
    mic[80_000 : 80_000 + len(n)] = np.tile(np.sin(2 * np.pi * np.arange(960) / 960), len(n) // 960)

    def elsewhere(until, place, samples=FRAME):
        return mute_starts.elsewhere(Piece("same", until - samples, until), place, mic)

    # More or fewer zeros were left out. One sample of sound between the two is another place, however many zeros
    # there are next to it.
    assert elsewhere(60_300, 60_000) == elsewhere(60_900, 60_000) == "zeros"
    assert elsewhere(59_999, 60_000) == elsewhere(70_001, 60_000) == "wrong"
    assert elsewhere(59_900, 60_000) == elsewhere(70_200, 60_000) == "wrong"
    # The same hum one period later, and half a period later. Other sound one period later is wrong.
    assert elsewhere(82_000, 82_480) == elsewhere(82_960, 81_520) == "repeats"
    assert elsewhere(82_000, 82_000) == elsewhere(40_000, 40_480) == elsewhere(40_960, 39_520) == "wrong"
    # What is before the sound in the packet does not count, and what is in it does.
    assert elsewhere(80_200, 80_680, samples=200) == "repeats"
    assert elsewhere(80_200, 80_680, samples=201) == "wrong"
    assert elsewhere(30_000, 29_519) == "wrong" and elsewhere(30_000, 29_520) is None


def test_the_whole_input_of_a_packet_is_compared():
    """The place says nothing about the fade after a cut and about what was before the packet."""
    mic, places = voices(2), [48_000 + n * FRAME for n in range(4)]
    places[3] += 100  # so much is left out before it
    before, frame = np.float32(mic[places[3] - 220 : places[3] - 100]), np.float32(mic[places[3] - 100 :][:580])
    trace = type("Trace", (), {"known": [None, None, None, (before, _left_out(frame.copy(), 100))]})
    assert mute_starts.same_input(trace, 3, places, mic)
    assert mute_starts.same_input(trace, 1, places, mic) is None
    trace.known[3] = before, _left_out(np.float32(mic[places[3] - 50 :][:530]), 50)
    assert not mute_starts.same_input(trace, 3, places, mic)
    trace.known[3] = before + np.float32(1e-6), _left_out(frame.copy(), 100)
    assert not mute_starts.same_input(trace, 3, places, mic)


def test_places_that_are_alike_are_counted_and_named(scene, monkeypatch):
    second = 2 * SR + FRAME  # the place of packet 1, with the second of silence that comes before every scene
    monkeypatch.setattr(mute_starts, "elsewhere", lambda piece, place, mic: "zeros" if place == second else None)
    r = scene()
    assert r["status"] == "all found" and r["all"]["zeros"] == 1 and r["all"]["repeats"] == r["all"]["wrong"] == 0
    assert "Another place with the very same packets" in mute_starts.markdown(r) and r["alike"][0]["zeros"] == 1


def test_a_packet_that_is_not_explained_is_missed(scene):
    r = scene(change=lambda packets: [*packets[:5], bytes([packets[5][0], *packets[4][1:]]), *packets[6:]])
    assert r["status"] == "NOT all found" and r["all"]["missed"] == 1


def test_results_of_different_versions_are_not_put_together(scene):
    r = scene() | {"about": [SCENE]}
    assert mute_starts.merged([r, r])["all"]["utterances"] == 2
    with pytest.raises(ValueError, match="more than one version"):
        mute_starts.merged([r, r | {"tool": "another"}])


def test_without_any_utterance_nothing_is_shown():
    assert mute_starts.summary([SCENE], [])["status"] == "NOT all found"


def test_a_scene_without_packets_counts(scene):
    r = scene()
    r = mute_starts.summary([SCENE, SCENE | {"scene": "calm-1-006"}], r["rows"])
    assert r["status"] == "NOT all found" and r["empty"] == ["calm-1-006"]
    assert "**Scenes without any packet:** calm-1-006." in mute_starts.markdown(r)


def test_a_scene_that_was_empty_once_stays_empty_in_all_of_them_together(scene):
    good = scene() | {"about": [SCENE]}
    empty = mute_starts.summary([SCENE], []) | {"about": [SCENE]}
    for results in ([good, empty], [empty, good]):
        r = mute_starts.merged(results)
        assert r["status"] == "NOT all found" and r["empty"] == [SCENE["scene"]] and r["all"]["utterances"] == 1


def test_a_search_that_was_broken_off_is_not_found(scene):
    r = scene()
    assert mute_starts.summary([SCENE], [r["rows"][0] | {"gave_up": 1}])["status"] == "NOT all found"


def test_a_scene_that_breaks_off_is_compared_up_to_its_last_packet(scene, monkeypatch):
    monkeypatch.setattr(mute_starts, "LEFT", (5,))
    r = scene(broken=1)
    assert r["status"] == "all found" and r["all"]["packets"] == 5
    assert r["groups"]["broken off, as if the talker left"]["utterances"] == 1
    assert len(scene(said=1.001, broken=1)["wrong"][0]["wrong_packets"]) == 5


def test_an_utterance_that_the_end_of_the_scene_cuts_off_has_no_end(scene):
    """The program never said that its last packet is the last one, so the place of that one is known and compared."""
    r = scene(ended=False)
    assert r["status"] == "all found" and not r["rows"][0]["ended"] and r["all"]["packets"] == 30
    assert r["groups"]["cut off by the end of the scene"]["utterances"] == 1
    assert len(scene(said=1.001, ended=False)["wrong"][0]["wrong_packets"]) == 30
    assert len(scene(said=1.001)["wrong"][0]["wrong_packets"]) == 29
    assert scene()["groups"]["cut off by the end of the scene"]["utterances"] == 0


@pytest.mark.parametrize("broken", [1, 10**9])
def test_a_single_packet_without_an_end_is_like_every_other_one(scene, broken):
    """It cannot be broken off any earlier, and its place is compared as well."""
    r = scene(change=lambda packets: packets[:1], ended=False, broken=broken)
    assert r["status"] == "all found" and r["all"]["packets"] == 1 and not r["rows"][0]["ended"]
    r = scene(said=1.001, change=lambda packets: packets[:1], ended=False, broken=broken)
    assert len(r["wrong"][0]["wrong_packets"]) == 1


def test_an_utterance_that_the_scene_cuts_off_can_break_off_earlier(scene, monkeypatch):
    monkeypatch.setattr(mute_starts, "LEFT", (5,))
    r = scene(ended=False, broken=1)
    assert r["all"]["packets"] == 5 and r["groups"]["broken off, as if the talker left"]["utterances"] == 1
    assert r["groups"]["cut off by the end of the scene"]["utterances"] == 0


def test_only_the_bit_of_this_very_packet_is_forgiven(scene):
    """The route, the number and the session of a scene are in the first line of its plan."""
    nothing = opus.Coder(mute.BITRATE).step(np.zeros(FRAME, np.float32))

    def silent(place):
        changed = bytearray(nothing)
        changed[place] ^= 1
        return lambda packets: [bytes(changed)]

    # A packet with number 0 that is the last one: 7 bytes before the sound and 3 after it to the server.
    for route, place, right in [("new 0 1", 73, True), ("new 0 1", 74, False), ("tunnel 0 1", 73, False)]:
        assert (scene(change=silent(place), route=route)["status"] == "all found") == right


def test_all_kinds_of_numbers_get_a_scene(tmp_path, monkeypatch):
    sound = np.zeros(SR), [0.5, 9, 20, 30], {"gain_db": 0, "under": "nothing"}
    monkeypatch.setattr(mute_starts, "_sounds", lambda *_: sound)
    monkeypatch.setattr(mute_starts, "recorded", lambda: {"a"})
    monkeypatch.setattr(mute_starts.corpus, "utterances", lambda split: [{"name": "a"}, {"name": "b"}])
    scenes = mute_starts.make(tmp_path, 360, 7)
    heads = {(tmp_path / f"{scene['scene']}.plan").read_text().splitlines()[0] for scene in scenes}
    assert len(heads) == len(mute_starts.ROUTES) * len(mute_starts.NUMBERS) * len(mute_starts.SESSIONS)


@pytest.mark.parametrize("kind", mute_starts.KINDS)
def test_the_commands_of_a_scene_are_in_order(kind):
    commands = mute_starts._commands(kind, random.Random(1), [0.5, 9, 20, 30])
    times = [at for at, _ in commands]
    assert times == sorted(times) and bool(commands) == (kind != "calm")
