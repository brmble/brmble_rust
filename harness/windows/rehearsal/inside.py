"""The part of the rehearsal that runs under Wine: one calibration and one run per variant."""

import collections
import dataclasses
import json
import re
import sys
from pathlib import Path

import numpy as np

from m1win import coreaudio as ca
from m1win import mumble, streams
from m1win.guard import DefaultsWatch, Refused, Route
from m1win.measure import load_speech, summary
from m1win.server import WrongServer, presented_certificate
from m1win.session import Invalid, Setup, calibrate, run_once
from m1win.timeline import RATE

WORK = Path("Z:/work")


def count_samples_instead_of_stamps() -> None:
    """Wine stamps a block when it is read, up to 0.6 s late, instead of when it was recorded.

    So in here, and only in here, the time follows from the number of samples. The rehearsal therefore does
    not test the clock; tests/test_timeline.py does that with synthetic streams.
    """
    original, streams_seen = streams._read_blocks, {}

    def read(capture, channels):
        blocks = original(capture, channels)
        for index, block in enumerate(blocks):
            # The capture client is kept, so that its id is not used again.
            state = streams_seen.setdefault(id(capture), [capture, block.time, 0])
            blocks[index] = dataclasses.replace(block, time=state[1] + state[2] / RATE)
            state[2] += len(block.samples)
        return blocks

    streams._read_blocks = read


class RemoteServer:
    """The real server runs outside this container. `rehearse.py` passes on what it logs."""

    port = 64738

    def __init__(self) -> None:
        self.certificate_sha1, self.password = json.loads((WORK / "server.json").read_text())

    def _state(self) -> dict:
        return json.loads((WORK / "state.json").read_text())

    def verify(self) -> None:
        """No port forwarding in here: this container shares the network of the server."""
        if presented_certificate("127.0.0.1", self.port) != self.certificate_sha1:
            raise WrongServer("another server answers")
        if set(self.joined()) - {mumble.TALKER, mumble.LISTENER}:
            raise WrongServer("someone else is on the server")

    def joined(self) -> collections.Counter:
        return collections.Counter(self._state()["joined"])

    def udp_datagrams(self) -> tuple[int, int]:
        return tuple(self._state()["udp"])


def main(variants: list[str]) -> None:
    ca.initialise_com()
    count_samples_instead_of_stamps()
    devices = ca.inventory(1)
    for device in devices:
        print("device", ca.FLOW_NAMES[device.flow], device.name, device.mix_format, device.engine_frames)
    named = {word: next(d.id for d in devices if word in d.name) for word in ("m1feed", "m1mic", "m1sink")}
    route, watch, rng = Route(*named.values()), DefaultsWatch(), np.random.default_rng(1)
    print("defaults are not ours:", not set(watch.start.values()) & set(named.values()))
    try:
        print("calibration", json.dumps(calibrate(route, WORK / "out" / "calibration", rng, watch)))
    except (Invalid, Refused) as reason:  # go on, to test the clients too
        print("calibration: INVALID,", reason)
    speech, chirps = load_speech(WORK / "speech.wav")
    setup = Setup(
        route, Path("Z:/opt/client/mumble.exe"), speech, chirps, "rehearsal under Wine", True, False
    )
    # Visible, because Wine has no second desktop. tests/test_cleanup.py covers the hidden one on Windows.
    results = []
    for number, variant in enumerate(variants):
        try:
            results.append(
                run_once(setup, RemoteServer(), variant, WORK / "out" / f"{variant}-{number}", rng, watch)
            )
        except Invalid as reason:
            print(f"{variant}: INVALID, {re.sub(r'\\s+', ' ', str(reason))}")
            continue
        print(variant, json.dumps(results[-1]))
    print(summary(results))


if __name__ == "__main__":
    main(sys.argv[1:] or list(mumble.VARIANTS))
