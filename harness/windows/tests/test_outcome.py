"""Whose fault is a run without a delay? The same answer for every client. No audio, no clients, no server."""

import contextlib
import dataclasses
from pathlib import Path
from types import SimpleNamespace

import numpy as np
import pytest

from m1win import bursts, injected, mumble, session
from m1win.guard import Route
from m1win.outcome import ClientFailed, Invalid
from m1win.server import ServerError
from m1win.timeline import RATE, Block

SECONDS = injected.RECORD_SECONDS
SAMPLES = bursts.signal(np.random.default_rng(1))
both = pytest.mark.parametrize("variant", ["tuned", "brmble"])


class Child:
    """A client that ends when we say so."""

    def __init__(self) -> None:
        self.pid, self.handle, self.code = 7, None, None

    @property
    def running(self) -> bool:
        return self.code is None

    def wait(self, _: float) -> int | None:
        return self.code


class Memory:
    broken, ready, count, refused, name = False, True, 60, 0, "x"

    def __init__(self, _) -> None: ...
    def __enter__(self):
        return self

    def __exit__(self, *_: object) -> None: ...
    def handled(self) -> np.ndarray:
        return np.arange(10)

    levels = handled


class Watch:
    ours: set = set()

    def pause(self, _: float) -> None: ...
    def check(self) -> None: ...


@pytest.fixture
def stage(monkeypatch):
    """`converse` with everything replaced that would start something. Its parts can be changed by a test."""
    children = {mumble.TALKER: Child(), mumble.LISTENER: Child()}
    scene = SimpleNamespace(children=children, others=0.1, server="", alarm="", started=None, clock=None)

    @contextlib.contextmanager
    def nothing(*_: object, **__: object):
        yield SimpleNamespace(stop_children=lambda patience: None)

    @contextlib.contextmanager
    def load(_, found: dict):
        try:
            yield
        finally:
            found["others_share"] = scene.others

    @contextlib.contextmanager
    def listen(_):
        yield (scene.clock, None) if scene.clock else None

    def start(setup, server, variant, sandbox, profiles, watch, admit):
        admit(mumble.TALKER, children[mumble.TALKER])
        if scene.started:
            scene.started()
        return children

    def cut(server, talker) -> None:
        if talker.running:
            talker.code = injected.CUT_OFF_CODE

    class Guard:
        def __init__(self, memory, cut_off) -> None:
            self.cut_off = cut_off

        @property
        def alarm(self) -> str:
            if scene.alarm:
                self.cut_off()
            return scene.alarm

        def close(self) -> None: ...

    def watch_clients(sandbox, running, *_: object) -> None:
        for role, child in running.items():
            if not child.running:
                raise ClientFailed(f"{role} ended by itself with code {child.code}")

    def excuse(server, others) -> str:
        return "the PC was busy" if others > 0.5 else scene.server

    facts = {"fell_back_to_default_device": False}
    meter = SimpleNamespace(check=lambda: None, finish=lambda: {}, read=lambda: {})
    scene.meter = meter
    for name, value in {
        "verify_server": lambda server: None,
        "PluginMemory": Memory,
        "plugin_environment": nothing,
        "Sandbox": nothing,
        "others_load": load,
        "start_clients": start,
        "PluginWatch": Guard,
        "cut_off": cut,
        "watch_clients": watch_clients,
        "VoiceMeter": lambda *_: meter,
        "CpuMeter": lambda *_: meter,
        "excuse": excuse,
        "client_facts": lambda *_: facts,
    }.items():
        monkeypatch.setattr(injected, name, value)
    monkeypatch.setattr(injected.ca, "endpoint", lambda _: SimpleNamespace(current_frames=480))
    setup = injected.InjectedSetup(Route("", "mic", "sink"), Path("c"), Path("a/plugins/p"), Path("b"))
    server = SimpleNamespace(password="", gate=SimpleNamespace(open=lambda: None, shut=lambda: None))
    scene.converse = lambda variant: injected.converse(setup, server, variant, SAMPLES, 0, Watch(), listen)
    return scene


@both
def test_a_good_run_has_no_failure(stage, variant):
    assert "failed" not in stage.converse(variant)


def ends(child: Child, code: int):
    def end(*_: object) -> None:
        child.code = code

    return end


@both
@pytest.mark.parametrize("moment", ["while it starts", "while we record", "before the proof"])
@pytest.mark.parametrize("role", [mumble.TALKER, mumble.LISTENER])
def test_a_client_that_crashes_has_a_result(stage, monkeypatch, variant, moment, role):
    crash = ends(stage.children[role], 0xC0000005)
    if moment == "while it starts":
        stage.started = crash
    elif moment == "while we record":
        stage.meter.check = crash
    elif role == mumble.TALKER:
        crash()
        monkeypatch.setattr(injected, "wait_for_proof", lambda memory, pause: pause(0.02) or "")
    else:
        return
    assert "ended by itself with code 3221225477" in stage.converse(variant)["failed"]


@both
def test_a_client_that_does_not_connect_or_sends_too_little_has_a_result(stage, variant):
    def too_little() -> None:
        raise ClientFailed("voice did not go over UDP")

    stage.meter.finish = too_little
    assert "UDP" in stage.converse(variant)["failed"]
    stage.started = too_little  # any failure of a client before we record
    assert "UDP" in stage.converse(variant)["failed"]


@both
def test_only_the_pc_and_the_server_are_an_excuse_and_the_client_stays_named(stage, variant):
    stage.started = ends(stage.children[mumble.LISTENER], 9)
    stage.others = 0.8
    with pytest.raises(Invalid, match="the PC was busy; a client failed: m1win-listener ended"):
        stage.converse(variant)
    stage.others, stage.server = 0.1, "the server: gone"
    with pytest.raises(Invalid, match="the server: gone; a client failed: m1win-listener ended"):
        stage.converse(variant)


@both
def test_a_talker_that_was_cut_off_is_judged_by_the_reason(stage, monkeypatch, variant):
    stage.alarm = "no frame went through the plugin for 0.1 s"
    assert "0.1 s; the talker was cut off" in stage.converse(variant)["failed"]
    # Our plugin did not work, so that says nothing about the client.
    stage.children[mumble.TALKER].code = None
    monkeypatch.setattr(Memory, "broken", True)
    with pytest.raises(Invalid, match="cut off"):
        stage.converse(variant)
    # It was gone before we cut it off.
    stage.children[mumble.TALKER].code = 3
    monkeypatch.setattr(injected, "wait_for_proof", lambda memory, pause: "")
    stage.started = None
    assert "ended by itself with code 3" in stage.converse(variant)["failed"]


@both
def test_without_proof_the_plugin_or_the_client_is_to_blame(stage, monkeypatch, variant):
    monkeypatch.setattr(injected, "wait_for_proof", lambda memory, pause: "not in time")
    assert "not in time; the talker was not connected" in stage.converse(variant)["failed"]
    monkeypatch.setattr(Memory, "broken", True)
    with pytest.raises(Invalid, match="not in time"):
        stage.converse(variant)


@both
def test_a_microphone_that_stops_for_us_too_is_an_excuse(stage, variant):
    def stop() -> None:  # while we record
        stage.alarm = "no frame went through the plugin for 0.1 s"

    stage.meter.check = stop
    stage.clock = clock_of(arrived=np.delete(moments(), slice(500, 512)))
    with pytest.raises(Invalid, match="the microphone gave nothing for 130 ms"):
        stage.converse(variant)


def moments(count: int = 100 * SECONDS) -> np.ndarray:
    return 50 + np.arange(count) / 100


def clock_of(arrived=None, late=0.0003, missing=None) -> SimpleNamespace:
    """What `PacketClock` has after a run. `missing` is a packet that the device lost."""
    arrived = moments() if arrived is None else arrived
    positions = 480 * np.arange(len(arrived))
    if missing is not None:
        positions[missing:] += 480
    silence = np.zeros(480, np.float32)
    packets = [
        Block(moment - 0.01, silence, int(position))
        for moment, position in zip(arrived, positions, strict=True)
    ]
    return SimpleNamespace(packets=packets, arrived=list(arrived + late), levels=[0.0] * len(packets))


def a_run(clock, handled, delay=0.05, played=SECONDS, gap=None, pause=None) -> dict:
    """A run of Brmble in which `handled` are the times of the frames."""
    frames = [SAMPLES[480 * number : 480 * number + 480] / 32768 for number in range(len(handled))]
    late = round(delay * RATE)
    sound = np.concatenate([np.zeros(late), *frames])[: int(played * RATE)].astype(np.float32)
    out = []
    for first in range(0, len(sound) - 479, 480):
        lost = 480 if gap and first >= gap else 0  # the device counted this, and we never got it
        rest = 0.1 if pause and first >= pause else 0  # nobody played, so the device did not count
        moment = 50 - 0.01 + (first + lost) / RATE + rest
        out.append(Block(moment, sound[first : first + 480], first + lost))
    return {"recorded": (clock, SimpleNamespace(blocks=out)), "handled": handled, "processed": None}


def test_the_delay_of_a_good_run():
    found = injected.delay_of(a_run(clock_of(), moments() + 0.0005), "brmble", SAMPLES)
    assert found["delay_ms"] == pytest.approx(50, abs=0.1)


def test_a_client_that_loses_a_packet_of_the_microphone_has_a_result():
    handled = np.delete(moments() + 0.0005, 900)
    with pytest.raises(ClientFailed, match="do not follow"):
        injected.delay_of(a_run(clock_of(), handled), "brmble", SAMPLES)
    # Unless the microphone lost it for everybody.
    with pytest.raises(Invalid, match="lost packets"):
        injected.delay_of(a_run(clock_of(missing=900), handled), "brmble", SAMPLES)


def test_our_own_late_clock_is_not_the_fault_of_a_client():
    clock = clock_of(late=0.006)
    with pytest.raises(Invalid, match="our own clock"):
        injected.delay_of(a_run(clock, moments() + 0.0005), "brmble", SAMPLES)


def test_a_loudspeaker_that_was_not_played_is_a_result():
    with pytest.raises(ClientFailed, match="played only 12.0 of 20 s"):
        injected.delay_of(a_run(clock_of(), moments() + 0.0005, played=12), "brmble", SAMPLES)
    with pytest.raises(ClientFailed, match="played nothing for 100 ms"):
        injected.delay_of(a_run(clock_of(), moments() + 0.0005, pause=480 * 900), "brmble", SAMPLES)
    with pytest.raises(ClientFailed, match="has 1 gaps"):
        injected.delay_of(a_run(clock_of(), moments() + 0.0005, gap=480 * 900), "brmble", SAMPLES)


def test_a_signal_that_does_not_come_through_is_a_failure_with_a_reason():
    run = a_run(clock_of(), moments() + 0.0005)
    for block in run["recorded"][1].blocks:
        block.samples[:] = 0
    found = injected.delay_of(run, "brmble", SAMPLES)
    assert "delay_ms" not in found and "bursts came through clearly" in found["failed"]


def test_wrong_time_stamps_are_not_the_fault_of_a_client():
    run = a_run(clock_of(), moments() + 0.0005)
    blocks = run["recorded"][1].blocks
    blocks[::7] = [dataclasses.replace(block, time=block.time + 0.02) for block in blocks[::7]]
    with pytest.raises(Invalid, match="clock: right"):
        injected.delay_of(run, "brmble", SAMPLES)


class Server:
    def __init__(self, lost: int = 0, failure: Exception | None = None) -> None:
        self.lost, self.failure = lost, failure

    def verify(self) -> None:
        if self.failure:
            raise self.failure

    def udp_round_trips(self, count: int) -> dict:
        return {"sent": count, "lost": self.lost}


def test_an_excuse_has_to_be_shown():
    assert session.excuse(Server(), 0.2) == ""
    assert session.excuse(Server(lost=session.MOST_LOST), session.MAX_SYSTEM_LOAD) == ""
    assert "busy" in session.excuse(Server(), 0.6)
    assert "5 of 100" in session.excuse(Server(lost=5), 0.2)
    assert "did not answer" in session.excuse(Server(failure=ServerError("docker did not answer")), 0.2)


def test_a_client_that_keeps_the_pc_busy_has_no_excuse(monkeypatch):
    """Of 100 units the PC was idle for 20, and our own clients used 70."""
    times, used = iter([(0, 0), (20, 100)]), iter([0, 70])
    monkeypatch.setattr(session, "system_times", lambda: next(times))
    meter = session.CpuMeter(SimpleNamespace(processor_time=lambda: next(used)), {})
    load = meter.read()
    assert (load["system_share"], load["others_share"]) == (0.8, 0.1)


def test_the_plugin_knows_whose_fault_a_lost_frame_is():
    from m1win import link

    with link.PluginMemory(SAMPLES) as memory:
        assert memory.broken  # it never said that it is ready

        def write(place: int, value: int) -> None:
            memory._map[place : place + 8] = value.to_bytes(8, "little")

        write(link.READY, 1)
        assert not memory.broken
        write(link.REFUSED, 1)
        assert memory.broken
        write(link.LOST, 1)  # the client says that it lost sound of the microphone
        assert not memory.broken
