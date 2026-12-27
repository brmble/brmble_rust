"""The sound of the real microphone stays inside. No audio and no Mumble, but the built plugin."""

import ctypes
import os
import socket
import subprocess
import sys
import threading
import time
import tomllib
from pathlib import Path

import numpy as np
import pytest

from m1win import bursts, link
from m1win.measure import CONFIG

HOST, ROOT = "127.0.0.1", Path(__file__).parents[1]
SIGNAL = bursts.signal(np.random.default_rng(1))


def local(key: str) -> Path:
    """A file that only exists on a PC that is set up for measuring."""
    values = tomllib.loads(CONFIG.read_text(encoding="utf-8")) if CONFIG.exists() else {}
    path = Path(values.get(key, "missing"))
    if not path.exists():
        pytest.skip(f"no {key} on this PC")
    return path


# A stand-in for Mumble: passes 60 frames of a loud microphone through the plugin.
CLIENT = """
import ctypes, sys
plugin = ctypes.CDLL(sys.argv[1])
plugin.mumble_onAudioInput.restype = ctypes.c_bool
print("init", plugin.mumble_init(1))
frame = (ctypes.c_int16 * 480)()
heard = []
samples, channels, rate = map(int, sys.argv[2:])
for _ in range(60):
    frame[:] = [5000] * 480
    plugin.mumble_onAudioInput(frame, samples, ctypes.c_uint16(channels), rate, True)
    heard += frame[: samples * channels]
print("real sound left", heard.count(5000), "not silent", sum(1 for sample in heard if sample))
"""


def through_the_plugin(shared: str, samples=240, channels=2, rate=48000) -> list[str]:
    command = [sys.executable, "-c", CLIENT, str(local("plugin")), str(samples), str(channels), str(rate)]
    environment = os.environ | {"M1WIN_SHARED": shared}
    ended = subprocess.run(command, env=environment, capture_output=True, text=True, timeout=30)
    assert ended.returncode == 0, ended.stderr
    return ended.stdout.splitlines()


def test_the_built_plugin_replaces_every_frame_and_reports_times_and_levels():
    with link.PluginMemory(SIGNAL) as memory:
        before = time.perf_counter()
        lines = through_the_plugin(memory.name)
        assert lines == ["init 0", f"real sound left 0 not silent {np.count_nonzero(SIGNAL[: 60 * 480])}"]
        assert (memory.ready, memory.count, memory.refused) == (True, 60, 0)
        assert np.all(memory.levels() == 5000.0**2)
        frequency = ctypes.c_int64()
        ctypes.windll.kernel32.QueryPerformanceFrequency(ctypes.byref(frequency))
        times = memory.handled() / frequency.value
        assert np.all(np.diff(times) >= 0) and before < times[0] < time.perf_counter()
        assert link.wait_for_proof(memory, time.sleep) == ""


def test_the_built_plugin_silences_what_it_cannot_replace():
    silence = ["init 0", "real sound left 0 not silent 0"]
    assert through_the_plugin("") == silence
    assert through_the_plugin("Local\\m1win-nobody") == silence
    with link.PluginMemory(SIGNAL) as memory:
        assert through_the_plugin(memory.name, rate=44100) == silence
        assert (memory.count, memory.refused) == (0, 60)
        assert "cannot replace" in link.wait_for_proof(memory, time.sleep)


PLAYER = """
import ctypes, sys
plugin = ctypes.CDLL(sys.argv[1])
plugin.mumble_onAudioOutputAboutToPlay.restype = ctypes.c_bool
plugin.mumble_init(1)
sound = (ctypes.c_float * 8)(0.5, -2, float("nan"), 0.00001, 0, 1e30, -0.00002, 1)
changed = plugin.mumble_onAudioOutputAboutToPlay(sound, 4, ctypes.c_uint16(2), 48000)
print(changed, max(map(abs, sound)), sound[3])
"""


def test_the_built_plugin_limits_what_mumble_plays():
    def play(loudest: str) -> list[str]:
        command = [sys.executable, "-c", PLAYER, str(local("plugin"))]
        environment = {name: value for name, value in os.environ.items() if name != "M1WIN_LOUDEST"}
        environment |= {"M1WIN_LOUDEST": loudest} if loudest else {}
        ended = subprocess.run(command, env=environment, capture_output=True, text=True, timeout=30)
        assert ended.returncode == 0, ended.stderr
        return ended.stdout.split()

    changed, peak, quiet = play("0.00003")
    assert changed == "True" and float(peak) == pytest.approx(3e-5) and float(quiet) == pytest.approx(1e-5)
    for nothing in ("", "loud", "2", "-1", "nan"):
        assert play(nothing) == ["True", "0.0", "0.0"], nothing


class Plugin:
    """Numbers as the plugin would show them."""

    ready, count, refused = True, 0, 0


def test_there_is_no_connection_without_proof(monkeypatch):
    monkeypatch.setattr(link, "PROOF_LIMIT_SECONDS", 0.2)
    plugin = Plugin()
    assert "in time" in link.wait_for_proof(plugin, time.sleep)
    plugin.refused = 1
    assert "cannot" in link.wait_for_proof(plugin, time.sleep)
    plugin.count = 60  # some frames were replaced, but not all
    assert "cannot" in link.wait_for_proof(plugin, time.sleep)
    plugin.refused = 0
    assert link.wait_for_proof(plugin, time.sleep) == ""


@pytest.mark.parametrize("trouble", ["none", "refused", "stalled"])
def test_the_talker_is_cut_off_when_the_plugin_stops(trouble):
    plugin, cut, end = Plugin(), threading.Event(), time.monotonic() + 0.4
    watch = link.PluginWatch(plugin, cut.set)
    try:
        while time.monotonic() < end:
            plugin.count += 1
            time.sleep(0.01)
        assert not cut.is_set()
        if trouble == "none":
            return
        plugin.refused = int(trouble == "refused")
        begin = time.monotonic()
        assert cut.wait(2)
        assert time.monotonic() - begin < 0.3
        assert watch.alarm
    finally:
        watch.close()


@pytest.fixture
def gate():
    """A gate in front of a server that answers in capitals and remembers what it got."""
    server, got = socket.create_server((HOST, 0)), []

    def serve():
        while True:
            try:
                connection, _ = server.accept()
            except OSError:
                return
            threading.Thread(target=answer, args=(connection,), daemon=True).start()

    def answer(connection):
        with connection:
            while data := connection.recv(100):
                got.append(data)
                connection.sendall(data.upper())
            got.append(b"")

    threading.Thread(target=serve, daemon=True).start()
    with socket.create_server((HOST, 0)) as probe:
        port = probe.getsockname()[1]
    door = link.Gate(HOST, port, server.getsockname())
    yield door, port, got
    door.close()
    server.close()


def test_nothing_passes_a_closed_gate(gate):
    door, port, got = gate
    with socket.create_connection((HOST, port), 5) as client:
        client.sendall(b"hello")
        client.settimeout(0.3)
        with pytest.raises(TimeoutError):
            client.recv(100)
        assert got == []
        door.open()
        client.settimeout(5)
        assert client.recv(100) == b"HELLO"
        door.shut()
        assert client.recv(100) == b""  # the connection ended
        deadline = time.monotonic() + 5
        while got[-1] != b"" and time.monotonic() < deadline:
            time.sleep(0.01)
        assert got == [b"hello", b""]  # also on the side of the server
    with socket.create_connection((HOST, port), 5) as client:
        client.sendall(b"again")
        client.settimeout(0.3)
        with pytest.raises(TimeoutError):
            client.recv(100)
    assert got == [b"hello", b""]


def test_the_delay_of_the_processing_library():
    for suppression in (False, True):
        delay = bursts.processing_delay(local("client"), suppression, np.random.default_rng(1))
        assert delay["delay_ms"] == 10.0 and delay["contrast"] > 10


def levels(sound: np.ndarray) -> np.ndarray:
    return np.mean(np.trunc(sound).reshape(-1, 480) ** 2, axis=1)


def microphone(kind: str) -> np.ndarray:
    """20 s of a steady fan, or of something that comes and goes like speech."""
    rng = np.random.default_rng(3)
    noise = rng.standard_normal(20 * 48000) * 60
    if kind == "speech":
        syllables = np.interp(np.arange(len(noise)) / 48000, np.arange(0, 21, 0.12), rng.random(175) ** 3)
        noise *= 20 * syllables + 0.1
    return np.round(noise)


@pytest.mark.parametrize("kind", ["fan", "speech"])
@pytest.mark.parametrize("behind", [-1, 0, 1, 2])
def test_a_constant_shift_of_whole_packets_is_found(kind, behind):
    """`match` cannot see this error, because all times look right."""
    sound = microphone(kind)
    result = bursts.through_processing(local("client"), sound.astype(np.int16), False)
    observed, processed = levels(sound), levels(result.astype(float))
    frames = np.arange(100, 1900)
    packets = frames + behind  # what `match` says; the truth is `frames`
    assert bursts.packets_between(processed, observed, frames, packets) == bursts.PROCESSING_PACKETS + behind


def test_a_microphone_that_shows_nothing_gives_no_answer():
    frames, sound = np.arange(100, 1900), levels(microphone("fan"))
    other = levels(np.random.default_rng(9).standard_normal(20 * 48000) * 60)
    half = levels(np.roll(microphone("fan"), 240))  # half a packet: two shifts fit equally well
    for processed, observed in ((sound, sound * 0), (sound, sound * 0 + 0.5), (other, sound), (half, sound)):
        with pytest.raises(bursts.Unclear):
            bursts.packets_between(processed, observed, frames, frames)
