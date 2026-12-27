"""Brmble next to Mumble: packet check, use of the microphone, and order of the runs. No audio."""

import json
import os
import subprocess
import sys
from pathlib import Path

import numpy as np
import pytest
from test_link import local

from m1win import brmble, bursts, mumble, packetcheck, side
from m1win.bursts import Unclear
from m1win.guard import Refused
from m1win.server import ServerError
from m1win.session import Invalid
from m1win.streams import COUNTER_FREQUENCY

RNG = np.random.default_rng


def notes(older: int, count: int = 900, alike: float = 0.97, second: float = 0.1):
    """What the plugin notes if the sound of each frame is that many packets old."""
    packets = np.zeros(count, packetcheck.PACKET)
    frames = np.zeros(count - 4, packetcheck.FRAME_NOTE)
    arrived = 50 + np.arange(count) / 100
    packets["taken"] = np.round((arrived + 0.0004) * COUNTER_FREQUENCY)
    packets["stamp"] = np.round((arrived - 0.0003) * 1e7)
    frames["packets"] = np.arange(5, count + 1)
    frames["handled"] = packets["taken"][4:] + round(0.0002 * COUNTER_FREQUENCY)
    frames["older"], frames["best"], frames["second"] = older, alike, second
    return packets, frames, arrived


@pytest.mark.parametrize("older", [0, 1, 2])
def test_the_packet_check_finds_a_constant_error(older):
    packets, frames, _ = notes(older)
    answer = packetcheck.verdict(packets, frames, 0)
    assert (answer["packets_old"], answer["error_packets"]) == (older, older - 1)
    assert answer["frame_after_packet_ms"] == pytest.approx(0.2, abs=0.01)


def test_the_packet_check_gives_no_answer_when_in_doubt():
    packets, frames, _ = notes(1)
    changing = frames.copy()
    changing["older"][600:] = 2
    for wrong, refused in (
        (frames[:500], 0),
        (frames, 3),
        (changing, 0),
        (notes(1, alike=0.7)[1], 0),
        (notes(1, second=0.7)[1], 0),
    ):
        with pytest.raises(Unclear):
            packetcheck.verdict(packets, wrong, refused)


def test_the_harness_must_find_the_packet_that_mumble_had():
    packets, frames, arrived = notes(1)
    ours = arrived + RNG(1).exponential(0.0002, len(arrived))
    stamps = packets["stamp"] / 1e7
    assert packetcheck.agreement(packets, frames, ours, stamps + 0.0001) == 1.0
    # Mumble had one more packet than the harness thinks.
    behind = frames.copy()
    behind["packets"] -= 1
    assert packetcheck.agreement(packets, behind, ours, stamps) == 0.0


def test_a_stamp_of_the_end_is_seen_from_mumble_too():
    age = packetcheck.stamp_age(notes(1)[0])
    assert age["median"] == pytest.approx(0.7, abs=0.01)


@pytest.mark.parametrize("suppression", [False, True])
def test_the_signal_of_the_check_survives_mumbles_own_processing(suppression):
    """With the library of the released client: it is one packet late, and clearly so."""
    sound = np.tile(packetcheck.noise(RNG(1)), 6)
    result = bursts.through_processing(local("client"), sound, suppression).astype(float)
    ours, theirs = sound.reshape(-1, 480).astype(float), result.reshape(-1, 480)

    def alike(older: int) -> np.ndarray:
        a, b = ours[5 - older : len(ours) - older], theirs[5:]
        return np.sum(a * b, 1) / np.sqrt(np.sum(a * a, 1) * np.sum(b * b, 1) + 1e-9)

    all_of_them = np.array([alike(older)[packetcheck.SETTLE_FRAMES :] for older in range(5)])
    print(suppression, all_of_them.mean(axis=1), all_of_them.min(axis=1))
    order = np.sort(all_of_them, axis=0)
    clear = (order[-1] >= packetcheck.ALIKE) & (order[-1] - order[-2] >= packetcheck.APART)
    assert np.all(np.argmax(all_of_them, axis=0) == bursts.PROCESSING_PACKETS)
    if not suppression:  # as tuned Mumble has it
        assert clear.mean() >= packetcheck.CLEAR_SHARE


# A stand-in for Mumble: a capture client that gives loud packets, read through its table of functions.
CLIENT = """
import ctypes, sys
from ctypes import POINTER, byref, c_float, c_int16, c_long, c_uint16, c_uint32, c_uint64, c_void_p
plugin = ctypes.CDLL(sys.argv[1])
behind = int(sys.argv[2])
numbers = [POINTER(c_uint32)] * 2 + [POINTER(c_uint64)] * 2
kind = ctypes.WINFUNCTYPE(c_long, c_void_p, POINTER(c_void_p), *numbers)
loud, count = (c_float * 960)(*[0.5] * 960), 0
def real(this, data, frames, flags, position, stamp):
    data[0], frames[0], flags[0] = ctypes.addressof(loud), 480, 0
    stamp[0] = 100000 * count
    return 0
real = kind(real)
table = (c_void_p * 8)(*[ctypes.cast(real, c_void_p).value] * 8)
one = (c_void_p * 1)(ctypes.addressof(table))
print("init", plugin.mumble_init(1), "watch", plugin.m1win_watch(one, c_uint16(2)))
heard, loudest = [[0] * 480] * 5, 0
for count in range(1000):
    data, frames, flags, position, stamp = c_void_p(), c_uint32(), c_uint32(), c_uint64(), c_uint64()
    assert kind(table[3])(ctypes.addressof(one), *map(byref, (data, frames, flags, position, stamp))) == 0
    packet = ctypes.cast(data, POINTER(c_float))[: 2 * frames.value]
    heard.append([round(32768 * sample) for sample in packet[::2]])
    frame = (c_int16 * 480)(*heard[-1 - behind])
    plugin.mumble_onAudioInput(frame, 480, c_uint16(1), 48000, True)
    loudest = max(loudest, max(map(abs, frame)))
print("real sound", sum(16384 in frame for frame in heard), "after the plugin", loudest)
"""


@pytest.mark.parametrize("behind", [0, 1, 3])
def test_the_built_plugin_tells_which_packet_is_in_a_frame(behind):
    with packetcheck.CheckMemory(packetcheck.noise(RNG(1))) as memory:
        command = [sys.executable, "-c", CLIENT, str(local("plugin")), str(behind)]
        environment = os.environ | {"M1WIN_CHECK": memory.name}
        ended = subprocess.run(command, env=environment, capture_output=True, text=True, timeout=60)
        assert ended.returncode == 0, ended.stderr
        # The sound of the microphone does not get into Mumble, and nothing at all comes out.
        assert ended.stdout.splitlines() == ["init 0 watch 1", "real sound 0 after the plugin 0"]
        assert memory.number(packetcheck.STATE) == 1
        assert (memory.number(packetcheck.PACKETS), memory.number(packetcheck.REFUSED)) == (1000, 4)
        packets, frames = memory.packets(), memory.frames()
    assert np.array_equal(packets["stamp"], 100000 * np.arange(1000))
    answer = packetcheck.verdict(packets, frames, 0)
    assert (answer["packets_old"], answer["clear"]) == (behind, 1.0)


class Clock:
    now = 0.0

    def __call__(self) -> float:
        return self.now


def test_the_microphone_is_never_open_for_longer_than_agreed(tmp_path):
    clock = Clock()
    microphone = side.Microphone(tmp_path / "ledger", 200, clock)
    with microphone.open("first", 90):
        clock.now += 30
    clock.now += 1000  # closed
    with pytest.raises(ZeroDivisionError), microphone.open("second", 90):
        clock.now += 85
        raise ZeroDivisionError
    assert microphone.used == 115
    with pytest.raises(side.OutOfTime), microphone.open("third", 90):
        pytest.fail("it opened")
    ledger = [json.loads(line) for line in (tmp_path / "ledger").read_text().splitlines()]
    assert [entry.get("total_s") for entry in ledger] == [None, 30, None, 115]


def series(pairs, outcome, seconds=34.0, limit=1500.0):
    """Runs `compare` with a run that only takes time."""
    used, kept, asked = [0.0], [], []

    def run(variant):
        used[0] += seconds
        asked.append(variant)
        if (result := outcome(len(asked), variant)) is None:
            raise (Invalid, ServerError)[len(asked) % 2]("the PC was busy")
        return {"variant": variant, "delay_ms": result}

    order = side.orders(pairs, RNG(1))
    complete = side.compare(order, lambda: limit - used[0], run, kept.append)
    results = [result for pair in complete for result in pair]
    return results, kept, used[0]


def test_only_an_invalid_run_is_repeated():
    results, kept, _ = series(4, lambda number, _: None if number in (2, 3) else 500.0)
    assert len(results) == 8 and len(kept) == 10
    assert sum("invalid" in entry for entry in kept) == 2
    with pytest.raises(Refused):  # the harness is broken
        series(4, lambda number, _: None)


@pytest.mark.parametrize("seconds", [10.0, 34.0, 60.0, 90.0])
def test_a_series_ends_before_the_time_is_up_and_keeps_only_pairs(seconds):
    results, kept, used = series(100, lambda *_: 80.0, seconds)
    assert used <= side.MICROPHONE_SECONDS
    assert len(results) % 2 == 0 and len(kept) - len(results) in (0, 1)
    for first, second in zip(results[::2], results[1::2], strict=True):
        assert {first["variant"], second["variant"]} == {"tuned", "brmble"}


def test_what_was_measured_survives_a_refusal():
    def run(variant):
        if len(kept) == 5:
            raise Refused("keyboard or mouse input")
        return {"variant": variant}

    kept, results = [], []
    with pytest.raises(Refused):
        for pair in side.compare(side.orders(9, RNG(1)), lambda: 1500.0, run, kept.append):
            results += pair
    assert len(results) == 4 and len(kept) == 5


def test_both_orders_are_equally_often_and_by_chance():
    for seed in range(20):
        orders = side.orders(16, RNG(seed))
        for first, second in zip(orders[::2], orders[1::2], strict=True):
            assert first == second[::-1]
    assert len({tuple(side.orders(16, RNG(seed))) for seed in range(20)}) > 15
    assert len(side.orders(7, RNG(1))) == 7
    assert set(side.orders(2, RNG(1), "tuned-72k")[0]) == {"tuned-72k", "brmble"}


def test_the_plan_shows_the_order_of_the_runs_and_fits():
    text = side.plan(30, 5)
    for number, order in enumerate(side.orders(30, RNG(5))[:20], 1):
        assert f"pair {number}: {order[0]}, {order[1]}" in text
    assert "only 20 of 30 pairs fit" in text and "-110 dBFS" in text


def run_of(variant, delay, frames=480, **more):
    return {"variant": variant, "delay_ms": delay, "engine_frames": {"sink": frames}} | more


def test_each_delay_gets_its_own_corrections():
    offsets = {480: 2.4, 336: 1.0}
    assert side.corrected(run_of("tuned", 74.9), offsets, 1)["delay_ms"] == pytest.approx(82.5)
    assert side.corrected(run_of("tuned", 74.9), offsets, 2)["delay_ms"] == pytest.approx(92.5)
    assert side.corrected(run_of("brmble", 46.0, 336), offsets, 1)["delay_ms"] == pytest.approx(45.0)
    # Nobody measured the loopback at this period.
    assert "delay_ms" not in side.corrected(run_of("brmble", 46.0, 240), offsets, 1)
    assert side.corrected({"variant": "tuned", "failed": "x"}, offsets, 1)["failed"] == "x"


def test_the_report_compares_pairs_and_hides_nothing():
    results = []
    for number in range(6):
        results += [
            run_of("tuned", 80.0 + number, min=80, max=81),
            run_of("brmble", 50.0 + number, 336, min=50, max=51, clients={"faults": ["x"] if number else []}),
        ]
    results += [{"variant": "brmble", "failed": "it ended"}, run_of("tuned", 80.0, min=80, max=81)]
    text = side.report(results, {480: 2.0, 336: 1.0}, None, 1)
    assert "tuned minus brmble: median 39.0 ms" in text
    assert "6 pairs, without a delay: 1" in text
    assert "with a fault in the sound or the connection: 5" in text
    assert "10 ms slower" in text


GOOD = {"route": "Udp", "connections_lost": 0, "microphone": {"clean": True}, "loudspeaker": None}
HEARD = GOOD | {"microphone": None, "loudspeaker": {"clean": True}, "packets_late": 0, "concealed": 0}


def test_the_numbers_of_brmble_are_read_also_if_it_was_ended_in_a_line():
    text = "\n".join(["thread x panicked", json.dumps(GOOD | {"packets_sent": 7}), '{"route": "Ud'])
    assert brmble.parse(text)["packets_sent"] == 7
    assert brmble.parse("")["said_nothing"]


def test_every_fault_of_brmble_is_told():
    assert brmble.faults(GOOD, HEARD) == []
    for talker, listener in (
        (GOOD | {"route": "Tcp"}, HEARD),
        (GOOD | {"connections_lost": 1}, HEARD),
        (GOOD | {"microphone": {"clean": False}}, HEARD),
        (GOOD, HEARD | {"concealed": 3}),
        (GOOD, HEARD | {"loudspeaker": None}),
        (GOOD, HEARD | {"impossible_times": ["buffered, 1 of 9"]}),
        (GOOD, brmble.parse("")),
    ):
        assert len(brmble.faults(talker, listener)) == 1


def test_the_talker_is_not_quieter_and_the_password_is_not_on_the_command_line():
    def command(role):
        return brmble.arguments(Path("b.exe"), role, ("127.0.0.1", 5), "ab" * 32, "device", 0.01)

    assert command(mumble.TALKER)[-2] == "1" and command(mumble.LISTENER)[-2] == "0.01"
    assert not any("password" in word for word in command(mumble.TALKER))


def test_a_quiet_listener_stays_above_the_level_where_mumble_plays_nothing(tmp_path):
    settings = mumble.write_profile(
        tmp_path / "p", mumble.LISTENER, "tuned", "in", "out", "127.0.0.1", 5, "0" * 40, volume=side.VOLUME
    )
    assert settings["audio"]["volume"] == 0.01
    assert "volume" not in mumble.variant_settings("tuned").get("audio", {})
