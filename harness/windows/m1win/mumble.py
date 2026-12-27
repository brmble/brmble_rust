"""Unattended profiles for the official Mumble client, and what its log tells about a run.

Source references are to tag v1.5.939, `src/mumble/`. This module does not start anything and has no Windows
imports, so the profiles can also be checked elsewhere (see `wine/`).
"""

from __future__ import annotations

import datetime
import hashlib
import json
import re
import sqlite3
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import pkcs12
from cryptography.x509.oid import NameOID

# The frozen reference settings. They hold only the differences from Mumble's defaults and are shared with
# the Linux rig. Never edit them here: they are the owner's reference.
REFERENCE_SETTINGS = Path(__file__).parents[2] / "rig" / "settings"
DEFAULT_BITRATE = 40000
LOOK_AHEAD, LOW_DELAY_LOOK_AHEAD = 312, 120  # samples of libopus: 6.5 and 2.5 ms
VARIANTS = ("default", "tuned", "tuned-72k", "tuned-ns-on")

TALKER, LISTENER = "m1win-talker", "m1win-listener"
CONSOLE_ONLY = 1  # Settings::LogConsole: no balloon, no sound, no speech
DEFAULT_FRAMES_PER_PACKET = 2  # Settings.h:275
MESSAGE_TYPES = 32  # Log::MsgType, EnumStringConversions.cpp


def base_settings(input_id: str, output_id: str, role: str, database: str) -> dict:
    """Everything that is not under test: no dialogs, no other sounds, nothing outside our own devices."""
    talker = role == TALKER
    return {
        "settings_version": 1,
        "mumble_has_quit_normally": True,
        "misc": {
            "audio_wizard_has_been_shown": True,
            "viewed_server_ping_consent_message": True,
            # Must exist, or Mumble asks whether to create it (Database.cpp:93).
            "database_location": database,
        },
        "audio": {
            # As in the Linux rig. The listener never sends: push-to-talk without a key, and muted.
            "transmit_mode": "Continuous" if talker else "PTT",
            "mute": not talker,
            "input_system": "WASAPI",
            "output_system": "WASAPI",
            # As in the Linux rig. On Windows Mumble's own default is Speex_MixedChannel (Settings.h:336).
            "echo_cancel_mode": "Disabled",
            "exclusive_input": False,
            "exclusive_output": False,
            # Never touch the volume of other programs. With 1.0 `WASAPIOutput::setVolumes` returns at once.
            "attenuate_external_applications": False,
            "attenuate_external_applications_on_talk": False,
            "external_applications_volume": 1.0,
            "transmit_cue_when_ptt": False,
            "transmit_cue_when_vad": False,
            "play_mute_cue": False,
            "mute_cue_popup_shown": True,
            "notification_volume": 0.0,
            "cue_volume": 0.0,
        },
        # A complete endpoint id. An id that cannot be opened makes Mumble fall back to the DEFAULT device
        # (WASAPI.cpp, openNamedOrDefaultDevice), so the harness checks the ids first and the log afterwards.
        "audio_backend": {"wasapi_input": input_id, "wasapi_output": output_id},
        "network": {"auto_connect_to_last_server": False, "reconnect_automatically": False},
        "update": {
            "check_for_updates": False,
            "check_for_plugin_updates": False,
            "auto_update_plugins": False,
        },
        "ui": {
            "send_usage_statistics": False,
            "disable_public_server_list": True,
            "quit_behavior": "AlwaysQuit",
            "language": "en_US",
        },
        "shortcuts": {
            "enable_global_shortcuts": False,
            "enable_gkey": False,
            "enable_xbox_win": False,
            "win_uiaccess": False,
        },
        "overlay": {"enable_overlay": False},
        "win_overlay": {"enable_win_overlay_helper_x86": False, "enable_win_overlay_helper_x64": False},
        "tts": {"enable_tts": False},
        "messages": {"traits": {str(kind): CONSOLE_ONLY for kind in range(MESSAGE_TYPES)}},
    }


def variant_settings(name: str) -> dict:
    return json.loads((REFERENCE_SETTINGS / f"{name}.json").read_text(encoding="utf-8"))


def merge(base: dict, variant: dict) -> dict:
    """Put a reference variant on top of the base. It may add settings, but not change those of the base."""
    merged = {group: dict(values) if isinstance(values, dict) else values for group, values in base.items()}
    for group, values in variant.items():
        for key, value in values.items():
            if key in base.get(group, {}):
                raise ValueError(f"variant changes {group}.{key}, which the unattended base fixes")
            merged.setdefault(group, {})[key] = value
    return merged


def self_signed(name: str) -> tuple[rsa.RSAPrivateKey, x509.Certificate]:
    """A throw-away certificate for one client or one server."""
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
    now = datetime.datetime.now(datetime.UTC)
    certificate = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(subject)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(days=1))
        .not_valid_after(now + datetime.timedelta(days=365))  # Mumble warns below 14 days
        .sign(key, hashes.SHA256())
    )
    return key, certificate


def _write_certificate(path: Path, name: str) -> None:
    key, certificate = self_signed(name)
    path.write_bytes(
        pkcs12.serialize_key_and_certificates(
            name.encode(), key, certificate, None, serialization.NoEncryption()
        )
    )


def _write_database(path: Path, host: str, port: int, certificate_sha1: str) -> None:
    """Tell this profile beforehand that the test server's own certificate is fine.

    Mumble then connects without a question (ServerHandler.cpp:554), and the Windows certificate store stays
    as it is. The table is a copy of the one in Database.cpp:179; Mumble creates the others itself.
    """
    database = sqlite3.connect(path)
    with database:
        database.execute(
            "CREATE TABLE IF NOT EXISTS `cert` (`id` INTEGER PRIMARY KEY AUTOINCREMENT, `hostname` TEXT, "
            "`port` INTEGER, `digest` TEXT)"
        )
        database.execute(
            "INSERT INTO `cert` (`hostname`, `port`, `digest`) VALUES (?, ?, ?)",
            (host, port, certificate_sha1),
        )
    database.close()


def look_ahead(variant: str) -> int:
    """Samples that the encoder looks ahead. From 64 kb/s on it is the low-delay one (AudioInput.cpp:227)."""
    quality = variant_settings(variant).get("audio", {}).get("audio_quality", DEFAULT_BITRATE)
    return LOW_DELAY_LOOK_AHEAD if quality >= 64000 else LOOK_AHEAD


def write_profile(
    folder: Path,
    role: str,
    variant: str,
    input_id: str,
    output_id: str,
    host: str,
    port: int,
    certificate_sha1: str,
    path_in_client=str,
    plugin: Path | None = None,
    volume: float = 1.0,
) -> dict:
    """Create a fresh profile folder: settings, certificate and database. Returns the settings.

    Below a volume of 0.01 Mumble plays nothing at all (AudioOutput.cpp:432). With `plugin` every client gets
    our plugin: it replaces the microphone of the talker, and is a hard limit on what a client plays.
    """
    folder.mkdir(parents=True)
    # When Mumble crashes, it writes a part of its memory to this file (os_win.cpp:85 and :291). That can hold
    # sound of the microphone. A folder of that name makes it impossible.
    (folder / "mumble.dmp").mkdir()
    database = folder / "mumble.sqlite"
    settings = merge(
        base_settings(input_id, output_id, role, path_in_client(database)), variant_settings(variant)
    )
    if volume != 1.0:
        settings["audio"]["volume"] = volume
    if plugin:
        # Mumble knows a plugin by the hash of its path (PluginManager.cpp:350).
        settings["plugins"] = {
            hashlib.sha1(plugin.as_posix().encode()).hexdigest(): {
                "path": plugin.as_posix(),
                "enabled": True,
                "positional_data_enabled": False,
                "keyboard_monitoring_allowed": False,
            }
        }
    (folder / "cfg.json").write_text(json.dumps(settings, indent=1), encoding="utf-8")
    _write_certificate(folder / "MumbleAutomaticCertificateBackup.p12", role)
    _write_database(database, host, port, certificate_sha1)
    return settings


def arguments(exe: str, folder: str, role: str, host: str, port: int, password: str) -> list[str]:
    """The command line. `-c` is required for every start of this client, also for `--version`:

    without it, Mumble uses the user's own profile and may MOVE an older `%APPDATA%\\Mumble` (Global.cpp:32).
    With `-c`, the folder of the settings file is the data folder, so nothing is shared with other profiles.
    """
    return [
        exe,
        "-m",
        "-c",
        f"{folder}/cfg.json",
        "--default-certificate-dir",
        folder,
        "--window-title-ext",
        role,
        f"mumble://{role}:{password}@{host}:{port}/?version=1.2.0",
    ]


def version_arguments(exe: str, folder: str) -> list[str]:
    return [exe, "-c", f"{folder}/cfg.json", "--version"]


FALLBACK = "falling back to default"
_LOG_NUMBERS = {
    "input_default_period_ms": (r"WASAPIInput: Latencies (\d+)", 1e4),
    "input_latency_ms": (r"WASAPIInput: Stream Latency (\d+)", 1e4),
    "input_buffer_frames": (r"WASAPIInput: Stream Latency \d+ \((\d+)\)", 1),
    "output_default_period_ms": (r"WASAPIOutput: Latencies (\d+)", 1e4),
    "output_minimum_period_ms": (r"WASAPIOutput: Latencies \d+ (\d+)", 1e4),
    "output_latency_ms": (r"WASAPIOutput: Stream Latency (\d+)", 1e4),
    "output_buffer_frames": (r"WASAPIOutput: Stream Latency \d+ \((\d+)\)", 1),
    "output_buffer_ms": (r"WASAPIOutput: Buffer is (\d+)us", 1e3),
    "bitrate": (r"AudioInput: (\d+) bits/s", 1),
}


def parse_log(text: str) -> dict:
    """A fixed list of numbers from `Console.txt`. The text itself holds paths and names, and is not kept."""
    facts: dict = {}
    for name, (pattern, scale) in _LOG_NUMBERS.items():
        found = re.findall(pattern, text)
        if found:
            facts[name] = int(found[-1]) / scale if scale != 1 else int(found[-1])
    facts["low_delay_codec"] = "Opus encoder set for low delay" in text
    facts["fell_back_to_default_device"] = FALLBACK in text
    facts["audio_resets"] = text.count("Triggering audio reset")
    facts["audio_errors"] = len(re.findall(r"WASAPI\w+: .*[Ff]ailed", text))
    return facts
