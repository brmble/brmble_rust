"""Brmble next to Mumble: packet check, use of the microphone, and order of the runs. No audio."""

import argparse
import contextlib
import json
import os
import subprocess
import sys
import time
from pathlib import Path

import numpy as np
import pytest
from test_link import local

from m1win import brmble, bursts, mumble, packetcheck, side
from m1win.bursts import Unclear
from m1win.guard import Refused, Route
from m1win.outcome import Invalid
from m1win.server import ServerError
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
        return {"variant": variant} | result

    side.compare(side.orders(pairs, RNG(1)), lambda: limit - used[0], run, kept.append)
    return kept, used[0]


def delay(value: float):
    return lambda *_: {"delay_ms": value}


def test_only_a_run_that_we_spoiled_is_repeated():
    kept, _ = series(4, lambda number, _: None if number in (2, 3) else {"delay_ms": 500.0})
    assert len(kept) == 18 and sum("repeated" in entry for entry in kept) == 2
    complete = side.pairs_of(kept)
    assert [len(complete[opponent]) for opponent in side.OPPONENTS] == [4, 4]
    with pytest.raises(Refused):  # the harness is broken
        series(4, lambda number, _: None)


def test_a_run_that_a_client_spoiled_is_never_repeated():
    kept, _ = series(4, lambda *_: {"failed": "it ended"})
    assert len(kept) == 16 and not any("repeated" in entry for entry in kept)


@pytest.mark.parametrize("seconds", [10.0, 34.0, 60.0, 90.0])
def test_a_series_ends_before_the_time_is_up_and_counts_only_pairs(seconds):
    kept, used = series(100, delay(80.0), seconds)
    assert used <= side.MICROPHONE_SECONDS
    complete = side.pairs_of(kept)
    counts = [len(complete[opponent]) for opponent in side.OPPONENTS]
    assert len(kept) - 2 * sum(counts) in (0, 1) and abs(counts[0] - counts[1]) <= 2
    for opponent, pairs in complete.items():
        assert all((a["variant"], b["variant"]) == (opponent, "brmble") for a, b in pairs)


def test_what_was_measured_survives_a_refusal():
    def run(variant):
        if len(kept) == 5:
            raise Refused("keyboard or mouse input")
        return {"variant": variant}

    kept: list[dict] = []
    with pytest.raises(Refused):
        side.compare(side.orders(8, RNG(1)), lambda: 1500.0, run, kept.append)
    assert len(kept) == 5


def test_one_random_order_holds_both_opponents_in_both_orders():
    every = {pair for opponent in side.OPPONENTS for pair in ((opponent, "brmble"), ("brmble", opponent))}
    for seed in range(20):
        order = side.orders(12, RNG(seed))
        assert len(order) == 24
        assert all(set(order[first : first + 4]) == every for first in range(0, 24, 4))
    assert len({tuple(side.orders(12, RNG(seed))) for seed in range(20)}) == 20
    with pytest.raises(ValueError, match="even"):
        side.orders(7, RNG(1))


def test_the_plan_shows_the_order_of_the_runs_and_fits():
    text = side.plan(12, 5)
    for number, order in enumerate(side.orders(12, RNG(5))[:20], 1):
        assert f"pair {number}: {order[0]}, {order[1]}" in text
    assert "about 20 of 24 pairs fit" in text
    assert "-110 dBFS, no sample above -90" in text


def test_a_short_session_is_four_runs_within_its_own_limit(monkeypatch, tmp_path):
    orders = {tuple(side.short_order(RNG(seed))) for seed in range(20)}
    assert {tuple(sorted(order)) for order in orders} == {
        (("brmble",), ("brmble",), ("tuned",), ("tuned-72k",))
    }
    assert len(orders) > 5
    text = side.plan_short(5)
    assert ", ".join(variant for (variant,) in side.short_order(RNG(5))) in text
    assert "never more than 150 s" in text

    asked, clock = [], Clock()
    seconds = {"tuned": 31.0, "tuned-72k": 31.0, "brmble": 31.0}

    class Counted(side.Microphone):
        def __init__(self, ledger, limit):
            super().__init__(ledger, limit, clock)
            asked.append(limit)

    def run_once(setup, server, variant, *_):
        asked.append(variant)
        clock.now += seconds[variant]
        sound = {"packets": 351, "lost": 0, "jumps": 0, "least_alike": 0.7, "at_s": []}
        return run_of(variant, 50.0, min=50, max=50, sound=sound)

    monkeypatch.setattr(side, "Microphone", Counted)
    monkeypatch.setattr(side, "loopback_offsets", lambda *_: {480: 2.0, 336: 1.0})
    monkeypatch.setattr(side, "packet_check", lambda *_: pytest.fail("not in a short session"))
    monkeypatch.setattr(side, "Server", lambda **_: contextlib.nullcontext())
    monkeypatch.setattr(side, "wait_for_quiet", lambda *_: None)
    monkeypatch.setattr(side, "usual_period", lambda *_: None)
    monkeypatch.setattr(side.injected, "run_once", run_once)
    setup = side.injected.InjectedSetup(Route("", "a", "b"), Path("c"), Path("p"), Path(__file__))
    arguments = argparse.Namespace(short=True, seed=5, pairs=12, end=time.monotonic() + 900)
    assert side._measure(arguments, setup, tmp_path, None) == 0
    assert asked == [150, *(variant for (variant,) in side.short_order(RNG(5)))]
    del asked[:]
    seconds["brmble"] = 45.0  # the longest that a run can be: then the last one has no room
    assert side._measure(arguments, setup, tmp_path, None) == 0
    assert len(asked) == 4


def test_lost_sound_is_told_for_every_client_and_never_as_none():
    sound = {"packets": 351, "lost": 0, "jumps": 0, "least_alike": 0.7, "at_s": []}
    inside = {"packets_late": 0, "concealed": 0, "unheard": 0}
    ours = {mumble.LISTENER: {"packets_late": 3, "concealed": 960, "unheard": 0, "while_recording": inside}}
    runs = [
        {"pair": 1} | run_of("tuned", 80.0, min=80, max=80, sound=sound | {"lost": 2, "jumps": 1}),
        {"pair": 2} | run_of("brmble", 40.0, min=40, max=40, sound=sound, clients=ours),
        {"pair": 3} | run_of("brmble", 40.0, min=40, max=40, sound=sound),
    ]
    text = side.report(runs, {480: 2.0}, 1)
    assert "tuned: 2 of 351 packets lost, at most 1.8% of all with 95% confidence; 1 jumps" in text
    assert "brmble: 0 of 702 packets lost, at most 0.4% of all with 95% confidence" in text
    assert "outside it {'packets_late': 3, 'concealed': 960, 'unheard': 0}" in text
    assert "minus" not in text  # no pairs, so no verdict


def test_the_two_opponents_differ_in_nothing_before_the_encoder():
    """So one packet check is for both."""
    first, second = (mumble.variant_settings(name) for name in side.OPPONENTS)
    assert "audio_quality" not in first["audio"] and second["audio"].pop("audio_quality") == 72000
    assert first == second


def run_of(variant, delay, frames=480, **more):
    return {"variant": variant, "delay_ms": delay, "engine_frames": {"sink": frames}} | more


def test_each_delay_gets_its_own_corrections():
    offsets = {480: 2.4, 336: 1.0}
    assert side.corrected(run_of("tuned", 74.9), offsets, 1)["delay_ms"] == pytest.approx(82.5)
    assert side.corrected(run_of("tuned", 74.9), offsets, 2)["delay_ms"] == pytest.approx(92.5)
    assert side.corrected(run_of("brmble", 46.0, 336), offsets, 1)["delay_ms"] == pytest.approx(45.0)
    assert side.corrected({"variant": "tuned", "failed": "x"}, offsets, 1)["failed"] == "x"


def test_the_interval_holds_the_true_median_as_often_as_it_says():
    assert side.median_interval([1, 2, 3, 4, 5]) is None
    assert side.median_interval(list(range(10))) == (1, 8)
    assert side.median_interval(list(range(20))) == (5, 14)
    rng = RNG(1)
    for count in (6, 9, 10, 12):
        # Skewed, so no rule about a normal distribution helps. The true median is ln 2.
        found = [side.median_interval(list(rng.exponential(1, count))) for _ in range(4000)]
        held = np.mean([low <= np.log(2) <= high for low, high in found])
        assert held >= 0.945, count


def verdict(ours: list, theirs: list) -> str:
    def result(value):
        return {} if value is None else {"delay_ms": value}

    return side.judge("tuned", [(result(b), result(a)) for a, b in zip(ours, theirs, strict=True)])


def test_the_verdict_follows_the_limit_of_the_plan():
    theirs = [80.0 + number for number in range(10)]
    assert "is at most 5 ms slower" in verdict([value + 4.9 for value in theirs], theirs)
    assert "is NOT PROVEN" in verdict([value + 5.1 for value in theirs], theirs)
    # Two of ten that are slower put the upper end above the limit.
    slower = [value - 30 for value in theirs[:8]] + [value + 6 for value in theirs[8:]]
    assert "is NOT PROVEN" in verdict(slower, theirs)
    assert "too few" in verdict(theirs[:5], theirs[:5])


def test_a_failed_run_is_the_worst_result_for_its_client():
    theirs = [80.0] * 10
    fast = [50.0] * 10
    assert "at most 5 ms" in verdict([None, *fast[1:]], theirs)
    assert "brmble 1, tuned 0" in verdict([None, *fast[1:]], theirs)
    text = verdict([None, None, *fast[2:]], theirs)
    assert "is NOT PROVEN" in text and "to inf" in text
    # Of Mumble too: then Brmble was the faster one, and never more than in that pair.
    assert "is NOT PROVEN" in verdict([90.0] * 10, [None, *theirs[1:]])
    # Both failed: that pair says nothing about which is faster.
    assert side.differences([({}, {}), ({"delay_ms": 3.0}, {"delay_ms": 1.0})]) == [-2.0]


def test_the_report_compares_with_both_and_hides_nothing():
    kept = []
    for number in range(1, 13):
        opponent = side.OPPONENTS[number % 2]
        slow = {"tuned": 80.0, "tuned-72k": 76.0}[opponent]
        ours = run_of("brmble", 50.0 + number, 336, min=50, max=51, clients={"faults": ["x"] * (number == 3)})
        kept.append({"pair": number} | run_of(opponent, slow + number, min=80, max=81))
        kept.append({"pair": number} | ours)
    kept += [
        {"pair": 13, "variant": "tuned", "repeated": "the PC was busy; a client failed: it ended"},
        {"pair": 13} | run_of("tuned", 80.0, min=80, max=81),
        {"pair": 13, "variant": "brmble", "failed": "it ended by itself"},
        {"loopback": {}},
        {"pair": 14} | run_of("tuned-72k", 80.0, min=80, max=81),  # the time was up
    ]
    text = side.report(kept, {480: 2.0, 336: 1.0}, None)
    assert "brmble minus tuned-72k: median -35.0 ms, 95% interval -35.0 to -35.0, 6 pairs" in text
    assert "brmble minus tuned: median -39.0 ms, 95% interval -39.0 to inf, 7 pairs" in text
    assert "without a delay: brmble 1, tuned 0" in text
    assert (
        "repeated runs, which do not: 1\n  pair 13, tuned: the PC was busy; a client failed: it end" in text
    )
    assert "failed runs, which count: 1\n  pair 13, brmble: it ended by itself" in text
    assert "with a fault in the sound or the connection: 1\n  pair 3: x" in text
    assert "10 ms slower" in text


GOOD = {"route": "Udp", "connections_lost": 0, "microphone": {"clean": True}, "loudspeaker": None}
HEARD = GOOD | {"microphone": None, "loudspeaker": {"clean": True}, "packets_late": 0, "concealed": 0}


def test_the_numbers_of_brmble_are_read_also_if_it_was_ended_in_a_line():
    text = "\n".join(["thread x panicked", json.dumps(GOOD | {"packets_sent": 7}), '{"route": "Ud'])
    assert brmble.parse(text)["packets_sent"] == 7
    assert brmble.parse("")["said_nothing"]


def test_what_brmble_counts_is_split_by_when_we_recorded():
    lines = [
        HEARD | {"at": at / 10, "packets_late": at // 9, "concealed": 0, "unheard": 7} for at in range(50)
    ]
    facts = brmble.parse("\n".join(map(json.dumps, lines)), (1.05, 3.55))
    assert facts["while_recording"] == {"packets_late": 3, "concealed": 0, "unheard": 0}  # from 1.0 to 3.6
    assert brmble.faults(GOOD, facts) == [
        "packets_late: 5, 3 of them while we recorded",
        "unheard: 7, 0 of them while we recorded",
    ]
    assert "while_recording" not in brmble.parse(
        "\n".join(map(json.dumps, lines)), (1.0, 9.0)
    )  # it ended early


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
        return brmble.arguments(Path("b.exe"), role, ("127.0.0.1", 5), "ab" * 32, "device", 0.01, 3e-5)

    assert command(mumble.TALKER)[-3] == "1" and command(mumble.LISTENER)[-3] == "0.01"
    assert command(mumble.LISTENER)[-2] == "0.000030000"
    assert not any("password" in word for word in command(mumble.TALKER))


def test_a_quiet_listener_stays_above_the_level_where_mumble_plays_nothing(tmp_path):
    settings = mumble.write_profile(
        tmp_path / "p", mumble.LISTENER, "tuned", "in", "out", "127.0.0.1", 5, "0" * 40, volume=side.VOLUME
    )
    assert settings["audio"]["volume"] == 0.01
    assert "volume" not in mumble.variant_settings("tuned").get("audio", {})
