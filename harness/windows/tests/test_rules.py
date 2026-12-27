"""Which devices are refused, what the profiles contain, the rules of a session. No audio, no processes."""

import dataclasses
import json
import sqlite3
import threading
import time

import numpy as np
import pytest
from cryptography.hazmat.primitives.serialization import pkcs12

from m1win import coreaudio as ca
from m1win import guard, measure, mumble, session
from m1win.ending import LIMIT_CODE
from m1win.guard import OwnerState, Refused, Route, route_problems
from m1win.measure import Repeats, current_route_problems, main, schedule
from m1win.outcome import ClientFailed, Invalid
from m1win.session import unexpected_windows

MIX = {"mix_format": "48000 Hz, 2 ch, 32 bit ext", "volume": 1.0, "muted": False}
CABLE_IN = ca.Endpoint("feed", ca.RENDER, "active", "in", "Cable", "ROOT", **MIX)
CABLE_OUT = ca.Endpoint("mic", ca.CAPTURE, "active", "out", "Cable", "ROOT", **MIX)
SILENT = ca.Endpoint("sink", ca.RENDER, "active", "sink", "Other cable", "ROOT", **MIX)
ROUTE = Route("feed", "mic", "sink")
DEFAULTS = {"render/console": "headset", "capture/console": "real microphone"}


def problems(route=ROUTE, defaults=DEFAULTS, users=lambda _: [], **changes):
    devices = {e.id: dataclasses.replace(e, **changes.get(e.id, {})) for e in (CABLE_IN, CABLE_OUT, SILENT)}
    return "; ".join(route_problems(route, devices, defaults, users))


def test_a_free_virtual_route_is_accepted():
    assert problems() == ""


@pytest.mark.parametrize(
    ("expected", "arguments"),
    [
        (
            "mic: is the default device for capture/console",
            {"defaults": DEFAULTS | {"capture/console": "mic"}},
        ),
        ("sink: is the default device", {"defaults": {"render/communications": "sink"}}),
        ("mic: is real hardware", {"mic": {"bus": "USB"}}),
        ("sink: is real hardware", {"sink": {"bus": ""}}),
        ("belongs to Voicemeeter", {"sink": {"adapter": "VB-Audio Voicemeeter VAIO"}}),
        ("feed: is disabled", {"feed": {"state": "disabled"}}),
        ("no endpoint has this id", {"route": Route("feed", "gone", "sink")}),
        ("must be a capture endpoint", {"route": Route("mic", "feed", "sink")}),
        ("three different endpoints", {"route": Route("feed", "mic", "feed")}),
        ("nothing would reach the talker", {"mic": {"adapter": "Third"}}),
        ("could hear the listener", {"sink": {"adapter": "Cable"}}),
        ("expected 48000 Hz", {"mic": {"mix_format": "44100 Hz, 2 ch, 32 bit ext"}}),
        ("changes the level", {"mic": {"volume": 0.5}}),
        ("another program is using it", {"users": lambda i: [(7, "active")] if i == "mic" else []}),
    ],
)
def test_every_unsafe_route_is_refused(expected, arguments):
    assert expected in problems(**arguments)


def test_a_changed_default_or_volume_is_reported():
    before = OwnerState({"render/console": "a"}, {"a": ("Headset", "active", 0.5, False)})
    assert before.differences(before) == []
    after = OwnerState({"render/console": "b"}, {"a": ("Headset", "active", 0.4, False)})
    assert len(before.differences(after)) == 2


def test_sound_needs_the_agreement_of_the_owner(capsys, tmp_path):
    ids = [
        "--feed",
        "x",
        "--mic",
        "y",
        "--sink",
        "z",
        "--client",
        "c",
        "--speech",
        "s",
        "--results",
        str(tmp_path),
    ]
    for command in ("run", "calibrate"):
        assert main([command, "--config", str(tmp_path / "none.toml"), *ids]) == 2
        assert "agree on a time with the owner" in capsys.readouterr().err
    assert list(tmp_path.iterdir()) == []


def test_the_devices_of_this_pc_are_really_looked_up():
    ca.initialise_com()
    assert "feed: no endpoint has this id" in current_route_problems(Route("x", "y", "z"))


@pytest.mark.parametrize("variant", mumble.VARIANTS)
def test_profile_holds_the_reference_settings_and_only_our_devices(tmp_path, variant):
    folder = tmp_path / "talker"
    mumble.write_profile(folder, mumble.TALKER, variant, "our mic", "our sink", "127.0.0.1", 4711, "ab" * 20)
    settings = json.loads((folder / "cfg.json").read_text())
    for group, values in mumble.variant_settings(variant).items():
        assert values.items() <= settings[group].items()
    assert settings["audio_backend"] == {"wasapi_input": "our mic", "wasapi_output": "our sink"}
    rows = (
        sqlite3.connect(folder / "mumble.sqlite")
        .execute("SELECT hostname, port, digest FROM cert")
        .fetchall()
    )
    assert rows == [("127.0.0.1", 4711, "ab" * 20)]
    key, certificate, _ = pkcs12.load_key_and_certificates(
        (folder / "MumbleAutomaticCertificateBackup.p12").read_bytes(), None
    )
    assert key.public_key() == certificate.public_key()


def test_a_variant_cannot_change_the_unattended_base():
    with pytest.raises(ValueError, match="audio.exclusive_output"):
        mumble.merge(
            mumble.base_settings("i", "o", mumble.TALKER, "d"), {"audio": {"exclusive_output": True}}
        )


def test_log_facts():
    log = "\n".join(
        [
            "<W> AudioInput: 72000 bits/s, 48000 hz, 480 sample",
            "<W> AudioInput: Opus encoder set for low delay",
            "<W> WASAPIOutput: Latencies 100000 30000 => 100000",
            "<W> WASAPIOutput: Stream Latency 200000 (1440)",
            "<W> WASAPIOutput: Buffer is 30000us (1)",
        ]
    )
    facts = mumble.parse_log(log)
    assert (facts["bitrate"], facts["low_delay_codec"], facts["output_buffer_frames"]) == (72000, True, 1440)
    assert (facts["output_buffer_ms"], facts["output_default_period_ms"]) == (30.0, 10.0)
    assert not facts["fell_back_to_default_device"]
    assert mumble.parse_log(log + f"\nWASAPIInput: {mumble.FALLBACK}")["fell_back_to_default_device"]


def test_dialogs_are_noticed():
    assert unexpected_windows(["Mumble | m1win-talker"]) == []
    assert unexpected_windows(["Mumble | m1win-talker", "Certificate", ""]) == ["Certificate", "(no title)"]


def test_every_round_holds_each_variant_once():
    plan = schedule(["a", "b", "c"], 20, np.random.default_rng(5))
    assert len(set(plan)) == len(plan) == 60
    assert all({variant for variant, _ in plan[i : i + 3]} == {"a", "b", "c"} for i in range(0, 60, 3))
    assert len({tuple(variant for variant, _ in plan[i : i + 3]) for i in range(0, 60, 3)}) > 1


def test_too_many_invalid_runs_end_the_session():
    one_cell = Repeats(80)
    for _ in range(3):
        one_cell.add("a", "busy")
    with pytest.raises(Refused, match="a: more than 3"):
        one_cell.add("a", "busy")
    spread = Repeats(20)
    spread.add("a", "busy")
    spread.add("b", "busy")
    with pytest.raises(Refused, match="more than 2 invalid"):
        spread.add("c", "busy")


@pytest.mark.parametrize("failure", [Invalid("clock"), Refused("no"), ValueError("a bug")])
def test_a_broken_harness_never_looks_like_a_failed_gate(monkeypatch, tmp_path, failure):
    def fail(_):
        raise failure

    monkeypatch.setattr(measure, "check", fail)
    ids = ["--feed", "x", "--mic", "y", "--sink", "z", "--client", "c", "--speech", "s", "--results", "r"]
    assert main(["check", "--config", str(tmp_path / "none.toml"), *ids]) == 2


def test_only_marked_folders_of_a_dead_harness_are_removed(monkeypatch, tmp_path):
    monkeypatch.setattr(session, "TEMPORARY", tmp_path / "ours")
    ours = session.temporary_folder()
    (tmp_path / "ours" / "run-owner").mkdir()
    (tmp_path / "m1win-123-owner").mkdir()
    assert session.remove_temporary_leftovers(lambda _: True) == []
    assert session.remove_temporary_leftovers(lambda _: False) == [ours.name]
    assert (tmp_path / "ours" / "run-owner").exists() and (tmp_path / "m1win-123-owner").exists()


def test_a_run_without_output_stays_visible_in_the_summary():
    heard = {"variant": "a", "delay_ms_median": 50.0, "dropout_frames": 2, "gain_db_active": -1.0}
    lines = measure.summary([heard, {"variant": "a", "failed": "ended"}, {"variant": "b", "chirps_found": 0}])
    assert lines.splitlines()[1].split()[:3] == ["a", "2", "1"]
    assert lines.splitlines()[2].split() == ["b", "1", "1"]


@pytest.mark.parametrize(("variant", "expected"), [("default", 50), ("tuned", 100)])
def test_voice_over_tcp_is_noticed_at_the_packet_rate_of_the_variant(monkeypatch, variant, expected):
    class Counting:
        packets = 0

        def udp_datagrams(self):
            return self.packets, self.packets

    clock, server = [0.0], Counting()
    monkeypatch.setattr(session.time, "perf_counter", lambda: clock[0])
    meter = session.VoiceMeter(server, variant)
    assert meter.expected == expected
    clock[0], server.packets = 5.0, 5 * expected
    meter.check()
    clock[0], server.packets = 10.0, 8 * expected  # two of five seconds went over TCP
    with pytest.raises(ClientFailed, match="UDP"):  # that is its result, not a reason to repeat
        meter.check()


def test_the_time_limit_is_absolute_and_notices_sleep(monkeypatch):
    def end(code: int) -> None:
        codes.append(code)
        ended.set()
        threading.Event().wait()  # the real one never comes back either

    monkeypatch.setattr(guard, "end_now", end)
    for limit, jump in ((100000.0, 3600.0), (100000.0, -3600.0), (5.0, 5.0)):
        ended, codes, now = threading.Event(), [], [10000.0]
        monkeypatch.setattr(guard.time, "time", lambda now=now: now[0])
        guard.TimeLimit(limit)
        time.sleep(0.2)
        assert not codes
        now[0] += jump
        assert ended.wait(3)
        assert codes == [LIMIT_CODE]
