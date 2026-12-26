"""Rehearse a measurement without touching the audio of this PC.

The harness and the official mumble.exe run under Wine in a container whose sound server has only null
devices.
This tests the code: device bindings, profiles, both clients, recording, clocks and analysis. The numbers say
nothing about Windows.

Usage: `python rehearsal/rehearse.py CLIENT_EXE SPEECH_WAV OUTPUT_FOLDER [VARIANT ...]`
"""

import contextlib
import json
import shutil
import subprocess
import sys
import threading
from pathlib import Path

import comtypes

HERE = Path(__file__).parent
sys.path.insert(0, str(HERE.parent))
from m1win.server import PREFIX, Server  # noqa: E402

IMAGE = "m1win-rehearsal"


def main(client: Path, speech: Path, output: Path, variants: list[str]) -> int:
    subprocess.run(["docker", "build", "-q", "-t", IMAGE, str(HERE)], check=True, stdout=subprocess.DEVNULL)
    output.mkdir(parents=True)
    shutil.copy(speech, output / "speech.wav")
    packages = Path(comtypes.__file__).parents[1]
    stop = threading.Event()
    with Server(limit_seconds=1200) as server:

        def pass_on() -> None:
            while not stop.is_set():
                state = {"joined": server.joined(), "udp": server.udp_datagrams()}
                (output / "state.new").write_text(json.dumps(state))
                with contextlib.suppress(PermissionError):  # the other side is reading it; next time
                    (output / "state.new").replace(output / "state.json")
                stop.wait(0.1)

        (output / "server.json").write_text(json.dumps([server.certificate_sha1, server.password]))
        messenger = threading.Thread(target=pass_on, daemon=True)
        messenger.start()
        mounts = {client.parent: "/client:ro", sys.base_prefix: "/python:ro", packages: "/packages:ro",
                  HERE.parents[2]: "/repo:ro", output: "/work"}  # fmt: skip
        command = [
            "docker",
            "run",
            "--rm",
            "--name",
            f"{PREFIX}rehearsal",
            "--network",
            f"container:{server.name}",
        ]
        for source, target in mounts.items():
            command += ["-v", f"{source}:{target}"]
        try:
            return subprocess.run([*command, IMAGE, *variants], timeout=900).returncode
        finally:
            subprocess.run(["docker", "rm", "-f", f"{PREFIX}rehearsal"], capture_output=True)
            stop.set()
            messenger.join(10)


if __name__ == "__main__":
    sys.exit(main(*(Path(a).resolve() for a in sys.argv[1:4]), sys.argv[4:]))
