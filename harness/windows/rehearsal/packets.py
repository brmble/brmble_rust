"""Does the packet check work inside the real mumble.exe? Under Wine, with null devices only.

The packet check puts a function of ours in the table of `IAudioCaptureClient` and gives Mumble a known
signal. Whether that works depends on the real client, so the tests with a stand-in are not enough. The
microphone here is a null device that hears loud noise. No audio device of the PC is involved, and there is
no server.

| Case | Expected |
|---|---|
| each variant, with the right microphone | one packet old: what Mumble's own processing holds back |
| a microphone that does not exist | no answer, and Mumble gets only silence out |

The time stamps of Wine are useless, so what the harness makes of them (`agreement`) is only shown.

Usage: `python rehearsal/packets.py CLIENT_EXE PLUGIN_DLL OUTPUT_FOLDER`
"""

import json
import subprocess
import sys
from pathlib import Path


def outside(client: Path, plugin: Path, output: Path) -> int:
    from privacy import container

    output.mkdir(parents=True)
    name = "m1win-packets"
    try:
        command = container(name, "packets.py", client, plugin, output)
        return subprocess.run(command, timeout=600).returncode
    finally:
        subprocess.run(["docker", "rm", "-f", name], capture_output=True)


def inside() -> None:
    import numpy as np

    from m1win import coreaudio as ca
    from m1win import packetcheck, streams
    from m1win.guard import DefaultsWatch, Route, Sandbox
    from m1win.injected import InjectedSetup

    ca.initialise_com()
    packetcheck.Sandbox = lambda: Sandbox(visible=True)  # Wine has no hidden desktop
    devices = ca.inventory(1)
    feed, mic, sink = (
        next(d.id for d in devices if word in d.name) for word in ("m1feed", "m1mic", "m1sink")
    )
    client, plugin = Path("Z:/opt/client/mumble.exe"), Path("Z:/opt/plugin/plugins/m1win_plugin.dll")
    setup, watch = InjectedSetup(Route(feed, mic, sink), client, plugin), DefaultsWatch()
    rng = np.random.default_rng(3)
    room = (0.2 * rng.standard_normal(60 * 48000)).astype(np.float32)
    for variant, device in (("tuned", mic), ("tuned-ns-on", mic), ("default", mic), ("tuned", "nothing")):
        facts: dict = {"variant": variant, "microphone": "right" if device == mic else "none"}
        try:
            with streams.Line(feed) as line:
                line.play(room)
                seen = packetcheck.observe(setup, variant, rng, watch, hooked=device)
            facts["packets"], facts["frames"] = len(seen.packets), len(seen.frames)
            facts["refused"] = seen.refused
            facts |= packetcheck.verdict(seen.packets, seen.frames, seen.refused)
        except Exception as error:  # noqa: BLE001 - the other cases are still useful
            facts["error"] = f"{type(error).__name__}: {error}"[:300]
        print(json.dumps(facts), flush=True)


if __name__ == "__main__":
    if sys.argv[1] == "inside":
        inside()
    else:
        sys.exit(outside(*(Path(argument).resolve() for argument in sys.argv[1:4])))
