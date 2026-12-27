"""The plugin route: the estimator on synthetic data, and every rule that protects the owner. No audio."""

import argparse
import collections
import time
from pathlib import Path

import numpy as np
import pytest

from m1win import away, bursts, injected, mumble, side
from m1win import coreaudio as ca
from m1win.guard import Refused, Route
from m1win.timeline import RATE, Block

SECONDS = 20


def played(seed=1):
    return bursts.signal(np.random.default_rng(seed))[: SECONDS * RATE].astype(float) / 32768


def through_a_client(sound, delay_ms, seed=2):
    """Later, and with coding noise that is as strong as the sound."""
    noise = np.random.default_rng(seed).standard_normal(len(sound)) * np.abs(sound).max() / 3
    shift = round(delay_ms * RATE / 1000)
    return np.concatenate([np.zeros(shift), sound])[: len(sound)] + noise


@pytest.mark.parametrize("delay_ms", [0.0, 48.75, 61.0, 230.0])
def test_the_delay_of_every_burst_is_found(delay_ms):
    found = bursts.delays(played(), through_a_client(played(), delay_ms))
    assert len(found) >= 8
    assert all(burst.clear for burst in found)
    assert [burst.delay_ms for burst in found] == pytest.approx([delay_ms] * len(found), abs=0.05)


def test_silence_and_unrelated_sound_give_no_delay():
    for result in (np.zeros(SECONDS * RATE), played(9)):
        facts = bursts.describe(bursts.delays(played(), result))
        assert facts["bursts"] >= 8
        assert "delay_ms" not in facts


def test_a_known_step_is_measured_exactly():
    sound, at = played(), 10 * RATE
    later = through_a_client(sound, 40 + 1000 * injected.KNOWN_STEP / RATE)
    joined = np.concatenate([through_a_client(sound, 40)[:at], later[at:]])
    assert injected.step_of(bursts.delays(sound, joined), 10.0) == pytest.approx(37.0, abs=0.05)


def packets_and_frames(offset=57, lag=0.0008, seed=1):
    """2000 packets, every 10 ms; frame 0 of the talker was packet `offset`."""
    rng = np.random.default_rng(seed)
    arrived = 1000 + np.arange(2000) / 100 + rng.exponential(0.0002, 2000)
    handled = arrived[offset:] + lag + rng.exponential(0.0003, 2000 - offset)
    return handled, arrived


@pytest.mark.parametrize("lag", [-0.0005, 0.0008, 0.0025])
def test_every_frame_gets_its_own_packet(lag):
    handled, arrived = packets_and_frames(lag=lag)
    handled[300] += 0.025  # one late frame does not change which packet it was
    frames, packets, _ = bursts.match(handled, arrived)
    assert len(frames) > 1800
    assert set(packets - frames) == {57}


def test_frames_that_may_belong_to_another_packet_are_refused():
    handled, arrived = packets_and_frames(lag=0.006)
    with pytest.raises(bursts.Unclear):
        bursts.match(handled, arrived)
    handled, arrived = packets_and_frames()
    with pytest.raises(bursts.Unclear):  # the talker lost a packet halfway
        bursts.match(np.delete(handled, 900), arrived)


def test_the_signal_gets_the_time_and_position_of_its_packet():
    samples = bursts.signal(np.random.default_rng(1))
    recorded = [Block(5 + n / 100, np.zeros(480, np.float32), 4800 + 480 * n) for n in range(10)]
    blocks = bursts.as_recorded(np.array([3, 4]), np.array([7, 8]), recorded, samples)
    assert [(block.time, block.position) for block in blocks] == [
        (recorded[n].time, recorded[n].position) for n in (7, 8)
    ]
    assert np.allclose(blocks[0].samples * 32768, samples[3 * 480 : 4 * 480])


def test_every_client_gets_the_plugin_because_it_is_the_limit_on_the_loudspeaker(tmp_path):
    plugin = tmp_path / "plugins" / "p.dll"
    for role in (mumble.TALKER, mumble.LISTENER):
        settings = mumble.write_profile(
            tmp_path / role, role, "tuned", "in", "out", "h", 1, "00", plugin=plugin
        )
        assert [entry["enabled"] for entry in settings["plugins"].values()] == [True]


def test_only_the_talker_gets_the_notes_of_the_microphone(monkeypatch, tmp_path):
    from types import SimpleNamespace

    from m1win import session

    started, joined = {}, iter([{}, {mumble.TALKER: 1, mumble.LISTENER: 1}])

    def start(command, place, output, without):
        started[output.stem] = without
        return SimpleNamespace(pid=1, handle=-1)

    monkeypatch.setattr(session, "client_command", lambda *_: ([], tmp_path))
    monkeypatch.setattr(session, "watch_clients", lambda *_: None)
    monkeypatch.setattr(session, "makes_crash_reports", lambda _: False)
    setup, watch = SimpleNamespace(route=None), SimpleNamespace(ours=set())
    server = SimpleNamespace(joined=lambda: collections.Counter(next(joined)))
    session.start_clients(setup, server, "tuned", SimpleNamespace(start=start), tmp_path, watch)
    assert started == {mumble.TALKER: (), mumble.LISTENER: ("M1WIN_SHARED",)}


def test_the_signal_is_quiet_and_stays_within_the_limit():
    sound = bursts.signal(np.random.default_rng(1)) / 32768
    burst = sound[: bursts.BURST_FRAMES * bursts.FRAME]
    assert 20 * np.log10(burst.std()) == pytest.approx(bursts.LEVEL_DBFS, abs=0.3)
    assert 20 * np.log10(np.abs(sound).max()) < bursts.LOUDEST_DBFS - 3
    setup = injected.InjectedSetup(Route("", "a", "b"), Path("c"), Path("p"), volume=0.01)
    assert 20 * np.log10(setup.loudest) == pytest.approx(-90)


def test_calibration_must_prove_itself():
    good = {
        "relay": {
            "before_step": {"delay_ms": 40},
            "measured_step_ms": 37.1,
            "expected_step_ms": 37.0,
            "frames": 2000,
            "frames_with_wrong_packet": 0,
        },
        "loopback": {"delay_ms": 1.0, "min": 0.9, "max": 1.1},
    }
    assert injected.calibration_problems(good) == []
    assert injected.calibration_problems(good | {"loopback": {}})
    steady_but_far = {"delay_ms": 145.88, "min": 145.88, "max": 145.89}  # seen on a virtual device
    problems = injected.calibration_problems(good | {"loopback": steady_but_far})
    assert "145.88 ms off" in problems[0]
    assert injected.calibration_problems(good | {"relay": good["relay"] | {"frames_with_wrong_packet": 1}})
    assert injected.calibration_problems(good | {"relay": good["relay"] | {"measured_step_ms": 40.0}})
    assert injected.calibration_problems(good | {"relay": good["relay"] | {"measured_step_ms": None}})
    assert injected.calibration_problems(good | {"relay": good["relay"] | {"before_step": {}}})


MIX = {"mix_format": "48000 Hz, 2 ch, 32 bit ext", "volume": 0.5, "muted": False}
MIC = ca.Endpoint("mic", ca.CAPTURE, "active", "mic", "A", "USB", **MIX)
SINK = ca.Endpoint("sink", ca.RENDER, "active", "sink", "B", "ROOT", **MIX)


def test_this_route_refuses_calls_a_present_owner_and_disabled_devices():
    route, devices = Route("", "mic", "sink"), {"mic": MIC, "sink": SINK}
    assert away.owner_device_problems(route, devices, ["voicemeeter.exe"], 3600) == []
    assert away.owner_device_problems(route, devices, ["signal.exe", "voicemeeter.exe"], 3600) == [
        "signal.exe uses audio now"
    ]
    assert away.owner_device_problems(route, devices, [], 5)
    assert away.owner_device_problems(Route("", "mic", "gone"), devices, [], 3600)
    disabled = ca.Endpoint("sink", ca.RENDER, "disabled", "sink", "B")
    assert away.owner_device_problems(route, devices | {"sink": disabled}, [], 3600)


@pytest.mark.parametrize(
    ("name", "value", "expected"),
    [
        ("last_input_tick", lambda: 2, "keyboard or mouse"),
        ("active_sessions", lambda: {15, 99}, "new sound"),
        ("idle", None, ""),
    ],
)
def test_any_sign_of_the_owner_stops_at_once(monkeypatch, name, value, expected):
    monkeypatch.setattr(away, "last_input_tick", lambda: 1)
    monkeypatch.setattr(away, "active_sessions", lambda: {15})
    ca.initialise_com()
    watch = away.AwayWatch()
    try:
        watch.pause(0.6)
        if value is None:
            return
        monkeypatch.setattr(away, name, value)
        begin = time.monotonic()
        with pytest.raises(Refused, match=expected):
            watch.pause(20)
        assert time.monotonic() - begin < 1.5
    finally:
        watch.close()


def test_we_watch_before_we_look_around(monkeypatch):
    """So whatever happens after the first look at the PC stops the session."""
    seen = []

    class Watch:
        known: set = set()

        def __init__(self) -> None:
            seen.append("watch")

        def close(self) -> None:
            seen.append("closed")

    def look(*_: object) -> set:
        seen.append("look")
        raise Refused("somebody is here")

    values = {"injected_mic": "a", "injected_sink": "b", "client": "c", "plugin": "p", "results": "r"}
    monkeypatch.setattr(injected.tomllib, "loads", lambda _: values)
    monkeypatch.setattr(injected, "CONFIG", Path(__file__))
    monkeypatch.setattr(injected, "refuse_store_python", lambda: None)
    monkeypatch.setattr(injected, "only_one", lambda: None)
    monkeypatch.setattr(injected, "AwayWatch", Watch)
    monkeypatch.setattr(injected, "active_sessions", look)
    monkeypatch.setattr(injected, "idle_seconds", look)
    monkeypatch.setattr(injected.ca, "inventory", look)
    with pytest.raises(Refused, match="somebody"):
        injected._guarded(argparse.Namespace(command="run"), "side", 1, pytest.fail)
    assert seen == ["watch", "look", "closed"]


def test_nothing_opens_a_device_without_the_guard_outside(monkeypatch):
    asked = []
    monkeypatch.setattr(injected.outside, "supervise", lambda *words: asked.append(words) or 0)
    monkeypatch.setattr(injected, "_guarded", pytest.fail)
    words = ["run", "--owner-agreed", "--quiet-file", "Q"]
    assert side.main(words) == 0 and injected.main(["calibrate", "--owner-agreed"]) == 0
    assert asked[0][0][1:] == ["-m", "m1win.side", *words]
    assert asked[0][1:] == (60 * 60 + 600, Path("Q"))
    assert asked[1][0][1:3] == ["-m", "m1win.injected"]


def test_only_our_own_recent_shortcut_is_removed(tmp_path):
    (tmp_path / "old.lnk").write_bytes("mumble://m1win-talker@".encode("utf-16-le"))
    recent = away.RecentItems(tmp_path)
    (tmp_path / "ours.lnk").write_bytes(b"\x01" + "mumble://m1win-talker@".encode("utf-16-le"))
    (tmp_path / "theirs.lnk").write_bytes("holiday.jpg".encode("utf-16-le"))
    assert recent.restore() == {"shortcuts_removed": 1, "files_new": 1, "files_changed": 0}
    assert {path.name for path in tmp_path.iterdir()} == {"old.lnk", "theirs.lnk"}


def test_the_plan_is_balanced_and_starts_with_tuned():
    plan = injected.schedule(20, np.random.default_rng(1))
    assert {variant: plan.count(variant) for variant in set(plan)} == dict.fromkeys(plan, 20)
    assert set(plan[:4]) == set(mumble.VARIANTS)
    assert set(plan[4:20]) == {"tuned", "tuned-72k"}


def test_neighbouring_runs_are_compared_as_pairs():
    rng, results = np.random.default_rng(1), []
    for number in range(20):  # the phase of the devices moves both by 9 ms during the session
        pair = [
            {"variant": "tuned", "delay_ms": 64 + number / 2},
            {"variant": "tuned-72k", "delay_ms": 60 + number / 2},
        ]
        results += pair if number % 3 else pair[::-1]
    text = injected.paired(results, ["tuned", "tuned-72k"], rng)
    assert "median 4.0 ms, 95% interval 4.0 to 4.0, 20 pairs, without a delay: 0" in text
    del results[7]["delay_ms"]
    assert "19 pairs, without a delay: 1" in injected.paired(results, ["tuned", "tuned-72k"], rng)


def test_a_run_without_delay_stays_visible():
    text = injected.summary(
        [{"variant": "tuned", "delay_ms": 50.0, "min": 49, "max": 51}, {"variant": "tuned"}]
    )
    assert text.splitlines()[1].split()[:3] == ["tuned", "2", "1"]


def with_losses(sound, lost, look_ahead, delay=1920, seed=3):
    """As a decoder: each packet gives 10 ms of its own, or of something else that is as loud."""
    loud = 10 ** (bursts.LEVEL_DBFS / 20)
    other = np.random.default_rng(seed).standard_normal(len(sound)) * loud
    out = sound + 0.7 * other  # coding noise, about as much as at 40 kb/s
    for number in lost:
        first = number * bursts.FRAME - look_ahead
        out[first : first + bursts.FRAME] = other[first : first + bursts.FRAME]
    return np.concatenate([np.zeros(delay), out])[: len(sound)]


def judged(result, look_ahead=120):
    return bursts.sound_lost(played(), result, bursts.delays(played(), result), look_ahead)


@pytest.mark.parametrize("look_ahead", [120, 312])
def test_every_lost_packet_in_a_burst_is_found_and_no_other(look_ahead):
    lost = [203, 204, 217, 239, 430, 700]  # the last one is between two bursts, where nothing can be seen
    found = judged(with_losses(played(), lost, look_ahead), look_ahead)
    assert found["at_s"] == [round((n * 480 - look_ahead) / RATE, 2) for n in lost[:5]]
    assert found["lost"] == 5 and found["packets"] % 39 == 0 and found["least_alike"] < bursts.HEARD
    whole = judged(with_losses(played(), [], look_ahead), look_ahead)
    assert (whole["lost"], whole["jumps"]) == (0, 0) and whole["least_alike"] > bursts.HEARD


def test_a_jump_of_the_delay_is_no_lost_packet():
    result = with_losses(played(), [], 120)
    at = 220 * bursts.FRAME + 1920 - 120
    result[at + 480 :] = result[at:-480].copy()  # 10 ms of sound twice
    found = judged(result)
    assert found["jumps"] == 1 and found["lost"] <= 1
    assert not all(burst.clear for burst in bursts.delays(played(), result))


def test_a_burst_that_did_not_come_through_is_lost_as_a_whole():
    result = with_losses(played(), range(200, 240), 120)
    assert judged(result)["lost"] == 39
    assert judged(np.zeros(len(result)))["lost"] == judged(np.zeros(len(result)))["packets"] > 0


def test_the_encoder_of_each_variant_has_its_own_look_ahead():
    assert [mumble.look_ahead(name) for name in ("default", "tuned", "tuned-72k")] == [312, 312, 120]
