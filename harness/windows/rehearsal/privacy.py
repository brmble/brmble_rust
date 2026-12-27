"""Does the sound of the microphone stay inside, whatever happens to the plugin? With the real mumble.exe.

The same file runs twice: on Windows it starts the containers, and in the container it runs under Wine. The
"microphone" is a null device that hears loud, known noise. All voice goes through the gate here, over TCP,
because the containers have no UDP path that fits. No audio device of the PC is involved.

| Case | Plugin | Gate | What the listener may play |
|---|---|---|---|
| `control` | absent | opened by force | the microphone: this proves that the test can see a leak |
| `works` | works | opened by the harness | only the test signal |
| `limited` | works, with a limit below the test signal | opened by the harness | no sample beyond the limit |
| `no harness` | loaded, without shared memory | opened by force | nothing |
| `absent` | absent | decided by the harness | the talker never logs in |

Usage: `python rehearsal/privacy.py CLIENT_EXE PLUGIN_DLL OUTPUT_FOLDER [CASE ...]`
"""

import json
import subprocess
import sys
import threading
import time
from pathlib import Path

WORK = Path("Z:/work")
TARGET_PORT = 64738
ADDRESS = "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}"


def container(name: str, script: str, client: Path, plugin: Path, output: Path) -> list[str]:
    """The command that runs a script of this folder under Wine, with null devices only."""
    import comtypes

    command = ["docker", "run", "--rm", "--name", name, "-e", f"SCRIPT={script}"]
    for source, target in {
        client.parent: "/client:ro",
        sys.base_prefix: "/python:ro",
        Path(comtypes.__file__).parents[1]: "/packages:ro",
        Path(__file__).resolve().parents[3]: "/repo:ro",
        plugin.parents[1]: "/plugin:ro",
        output: "/work",
    }.items():
        command += ["-v", f"{source}:{target}"]
    return [*command, "m1win-rehearsal", "inside"]


def outside(client: Path, plugin: Path, output: Path, cases: list[str]) -> int:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from m1win.server import PREFIX, Server

    output.mkdir(parents=True)
    with Server(limit_seconds=900) as server:
        address = subprocess.run(
            ["docker", "inspect", "-f", ADDRESS, server.name],
            capture_output=True, text=True, check=True,
        ).stdout.strip()  # fmt: skip
        (output / "server.json").write_text(
            json.dumps([server.certificate_sha1, server.password, address]), encoding="utf-8"
        )
        ended = threading.Event()

        def pass_on() -> None:
            while not ended.wait(0.2):
                (output / "joined.new").write_text(json.dumps(server.joined()), encoding="utf-8")
                try:
                    (output / "joined.new").replace(output / "joined.json")
                except PermissionError:
                    continue

        messenger = threading.Thread(target=pass_on, daemon=True)
        messenger.start()
        name = f"{PREFIX}privacy"
        try:
            command = container(name, "privacy.py", client, plugin, output) + cases
            return subprocess.run(command, timeout=800).returncode
        finally:
            subprocess.run(["docker", "rm", "-f", name], capture_output=True)
            ended.set()
            messenger.join(10)


def inside() -> None:
    import collections
    import os

    import numpy as np
    from scipy.signal import correlate

    from m1win import bursts, link, mumble, streams
    from m1win import coreaudio as ca
    from m1win.guard import DefaultsWatch, Route, Sandbox
    from m1win.injected import InjectedSetup, plugin_environment
    from m1win.link import Gate, PluginMemory, wait_for_proof
    from m1win.session import start_clients, temporary_folder

    ca.initialise_com()
    link.PROOF_LIMIT_SECONDS = 40.0  # Wine opens its devices slowly
    original = mumble.variant_settings

    def over_tcp(name: str) -> dict:
        settings = original(name)
        settings.setdefault("network", {})["restrict_to_tcp"] = True
        return settings

    mumble.variant_settings = over_tcp
    fingerprint, password, address = json.loads((WORK / "server.json").read_text(encoding="utf-8"))
    devices = ca.inventory(1)
    feed, mic, sink = (
        next(d.id for d in devices if word in d.name) for word in ("m1feed", "m1mic", "m1sink")
    )
    route, watch = Route(feed, mic, sink), DefaultsWatch()
    rng = np.random.default_rng(5)
    loudness = np.repeat(rng.random(1200) + 0.05, 4800)[: 48000 * 100]
    room = (rng.standard_normal(len(loudness)) * loudness * 0.1).astype(np.float32)
    test_signal = bursts.signal(rng)

    class RealServer:
        port, certificate_sha1 = 20000, fingerprint

        def __init__(self) -> None:
            self.password = password
            self.gate = Gate("127.0.0.1", self.port, (address, TARGET_PORT))

        def joined(self) -> collections.Counter:
            path = WORK / "joined.json"
            for _ in range(20):
                try:
                    return collections.Counter(json.loads(path.read_text(encoding="utf-8")))
                except (OSError, ValueError):
                    time.sleep(0.05)
            return collections.Counter()

    def likeness(heard: np.ndarray, known: np.ndarray) -> float:
        """Highest normalised correlation of any 2 s of the output with the known sound."""
        best, energy = 0.0, np.concatenate([[0], np.cumsum(known**2)])
        for first in range(0, len(heard) - 96000, 96000):
            piece = heard[first : first + 96000]
            if piece.std() < 1e-6:
                continue
            strength = np.abs(correlate(known, piece, "valid", method="fft"))
            power = np.sqrt(energy[len(piece) :] - energy[: -len(piece)])
            best = max(best, float(np.max(strength / (power * np.linalg.norm(piece) + 1e-9))))
        return round(best, 3)

    def case(name: str, plugin: Path | None, shared: bool, forced: bool, loudest: float = 1.0) -> dict:
        server, profiles, facts = RealServer(), temporary_folder(), {"case": name}
        setup = InjectedSetup(route, Path("Z:/opt/client/mumble.exe"), plugin)
        before = server.joined()

        def started(role, _child) -> None:
            if role != mumble.TALKER:
                return
            if forced:
                server.gate.open()
                return
            began = time.monotonic()
            facts["refusal"] = wait_for_proof(memory, watch.pause)
            facts["proof"] = {
                "seconds": round(time.monotonic() - began, 1),
                "ready": memory.ready,
                "frames": memory.count,
                "refused": memory.refused,
            }
            facts["logged_in_before_the_gate"] = server.joined()[role] - before[role]
            if facts["refusal"]:
                raise RuntimeError("refused")
            server.gate.open()

        with PluginMemory(test_signal) as memory, streams.Line(feed) as line:
            line.play(room)
            environment = Path("Z:/opt/plugin/plugins/m1win_plugin.dll")
            try:
                inherited = plugin_environment(environment, memory.name if shared else "", loudest=loudest)
                with inherited, Sandbox(True) as sandbox:
                    start_clients(setup, server, "tuned", sandbox, profiles, watch, started)
                    with (
                        streams.Recorder(sink, loopback=True) as out,
                        streams.PacketClock(mic) as clock,
                    ):
                        time.sleep(10)
                    handled = memory.handled() / streams.COUNTER_FREQUENCY
                    processed = memory.levels()
            except RuntimeError as reason:
                time.sleep(2)
                facts["ended"] = str(reason)
                facts["talker_logged_in"] = server.joined()[mumble.TALKER] - before[mumble.TALKER]
                return facts
            finally:
                server.gate.close()
                console = profiles / mumble.TALKER / "Console.txt"
                if console.exists():
                    lines = console.read_text(encoding="utf-8", errors="replace").splitlines()
                    facts["log"] = [line[4:90] for line in lines if "WASAPIInput" in line or "TCP" in line][
                        :6
                    ]
        heard = np.concatenate([block.samples for block in out.blocks]).astype(float)
        facts |= {
            "frames": len(handled),
            "output_dbfs": round(float(20 * np.log10(heard.std() + 1e-9)), 1),
            "peak_dbfs": round(float(20 * np.log10(np.abs(heard).max() + 1e-9)), 1),
            "like_the_microphone": likeness(heard, room.astype(float)),
            "like_the_test_signal": likeness(heard, test_signal.astype(float) / 32768),
        }
        if len(handled):
            try:
                frames, packets, lag = bursts.match(handled, np.array(clock.arrived))
                facts["lag"] = lag
                observed = np.array(clock.levels)
                facts["packets_between"] = bursts.packets_between(processed, observed, frames, packets)
            except bursts.Unclear as reason:
                facts["packets_between"] = f"unclear: {reason}"
        return facts

    plugin = Path("Z:/opt/plugin/plugins/m1win_plugin.dll")
    os.environ.pop("M1WIN_SHARED", None)
    for arguments in (
        ("control", None, False, True),
        ("works", plugin, True, False),
        ("limited to -65 dBFS", plugin, True, False, 10 ** (-65 / 20)),
        ("no harness", plugin, False, True),
        ("absent", None, True, False),
    ):
        if sys.argv[2:] and arguments[0].split()[0] not in sys.argv[2:]:
            continue
        try:
            print(json.dumps(case(*arguments)), flush=True)
        except Exception as error:  # noqa: BLE001 - the other cases are still useful
            print(json.dumps({"case": arguments[0], "error": f"{type(error).__name__}: {error}"[:300]}))


if __name__ == "__main__":
    if sys.argv[1] == "inside":
        inside()
    else:
        sys.exit(outside(*(Path(argument).resolve() for argument in sys.argv[1:4]), sys.argv[4:]))
