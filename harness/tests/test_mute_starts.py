"""The proof of the search has to notice a start that is missed and one that is found at a wrong place."""

import random

import numpy as np
import pytest
from made_up import sent, voices

from brmble_harness import mute_starts
from brmble_harness.packets import FRAME
from brmble_harness.signals import SR

SCENE = {"scene": "calm-1-000", "kind": "calm", "other_speech": True, "udp": True, "gain_db": 0, "under": "nothing"}


@pytest.fixture
def scene(tmp_path):
    """scene(said, change): one utterance from 1.0 to 1.3 s, as examples/sent.rs writes it down. `said` is the second
    at which it says that the sound begins, and `change` gets the packets."""

    def make(said=1.0, change=lambda packets: packets):
        mic = np.float32(voices(2))
        mic.astype("<f4").tofile(tmp_path / f"{SCENE['scene']}.f32")
        packets = change(sent(mic, [(1.0, 1.3)]))
        lines = [
            f"{SR + (n + 1) * FRAME} {n} {int(n == len(packets) - 1)} {round(said * SR) + n * FRAME} {packet.hex()}\n"
            for n, packet in enumerate(packets)
        ]
        (tmp_path / f"{SCENE['scene']}.sent").write_text("".join(lines))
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


@pytest.mark.parametrize("kind", mute_starts.KINDS)
def test_the_commands_of_a_scene_are_in_order(kind):
    commands = mute_starts._commands(kind, random.Random(1), [0.5, 9, 20, 30])
    times = [at for at, _ in commands]
    assert times == sorted(times) and bool(commands) == (kind != "calm")
