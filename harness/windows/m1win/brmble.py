"""The voice path of Brmble as a client of the harness. The program is in `brmble/`, next to this package.

It takes the place of Mumble in a run: same server, same gate, same signal, same devices, same recorder.
"""

from __future__ import annotations

import json
from pathlib import Path

from .mumble import TALKER

VARIANT = "brmble"
PACKETS_PER_SECOND = 100
LONGEST_SECONDS = 60  # the harness ends the program much earlier; this is a second stop


def arguments(
    program: Path,
    role: str,
    address: tuple[str, int],
    certificate_sha256: str,
    device: str,
    volume: float,
    loudest: float = 1.0,
    imagined: bool = False,
) -> list[str]:
    host, port = address
    talks = role == TALKER
    command = [
        str(program),
        "talker" if talks else "listener",
        host,
        str(port),
        role,
        certificate_sha256,
        device,
        f"{1.0 if talks else volume:g}",
        f"{loudest:.9f}",
        str(LONGEST_SECONDS),
    ]
    return command + ["--imagined"] * imagined


def parse(text: str) -> dict:
    """The last complete line of numbers. The program can be ended in the middle of a line."""
    for line in reversed(text.splitlines()):
        try:
            facts = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(facts, dict) and "route" in facts:
            # It gets one device and waits for it. There is no other one that it could take.
            return facts | {"fell_back_to_default_device": False}
    return {"fell_back_to_default_device": False, "said_nothing": True}


def faults(talker: dict, listener: dict) -> list[str]:
    """What went wrong with the voice. This does not make a run invalid: it is a result."""
    found = []
    for role, facts, device in (("talker", talker, "microphone"), ("listener", listener, "loudspeaker")):
        if facts.get("said_nothing"):
            found.append(f"the {role} said nothing")
            continue
        if facts["route"] != "Udp":
            found.append(f"the voice of the {role} went over {facts['route']}")
        if facts["connections_lost"]:
            found.append(f"the {role} lost the connection")
        if not (facts[device] or {}).get("clean"):
            found.append(f"the {device} lost sound")
        for name in facts.get("impossible_times", ()):
            found.append(f"the {role} has a time that cannot be true: {name}")
    for name in ("packets_late", "concealed"):
        if listener.get(name):
            found.append(f"{name}: {listener[name]}")
    return found
