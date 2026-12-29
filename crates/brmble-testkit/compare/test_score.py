"""Tries where score.py cuts a clip, on made-up sound of which the place is known.

    python test_score.py

Needs the Python of the harness, and brmble-sim: BIN is as for trial.sh. Nothing gets a real score."""

import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest.mock import patch

import made_up
import numpy as np
import score
import soundfile as sf
from brmble_harness import metrics

ROOT = Path(__file__).resolve().parents[3]
SR = 48000
SAMPLES, CLIPS = made_up.sound()


def cuts(sound, clips, phase):
    """What the scores would get: for each clip what was said and what was heard, and the delay that is written down."""
    found = []

    def keep(reference, output):
        found.append((reference, output))
        return {"plcmos": 1.0, "visqol": 1.0}

    with patch.object(metrics, "score_clip", keep):
        rows = score.score((sound, clips, phase, True))
    return found, [row[4] for row in rows]


def late(said, heard, most=960):
    """How many samples `heard` is behind `said`."""
    middle = said[most:-most]
    size = 2 ** int(np.ceil(np.log2(len(heard) + len(middle))))
    both = np.fft.irfft(np.fft.rfft(heard, size) * np.conj(np.fft.rfft(middle, size)), size)
    return int(np.argmax(both[: 2 * most + 1])) - most


def a_known_phase():
    """A file that begins `phase` later than the speech, with a delay of 30 ms and a coder of 2.5 ms."""
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "N0.brmble.0.wav"
        times = np.arange(1, len(SAMPLES) // 480) / 100
        log = ["0.0000\t0\tCodec 2.50", *(f"{time:.4f}\t0\tDelay 30.00" for time in times)]
        path.with_suffix(".log").write_text("\n".join(log) + "\n", encoding="utf-8")
        for phase in (0, 1, 2.5, 5, 7.5, 9):
            later = round((32.5 - phase) * 48)
            heard = np.r_[np.zeros(later, np.float32), SAMPLES][: len(SAMPLES)]
            sf.write(path, np.stack([SAMPLES, heard], axis=1), SR, subtype="FLOAT")
            found, delays = cuts(path, CLIPS, phase)
            assert len(found) == len(CLIPS) and set(delays) == {30.0}, delays
            for said, heard in found:
                assert np.array_equal(said, heard), phase
            # Without it every clip began too late, so the sound in it was too early.
            assert {late(*each) for each in cuts(path, CLIPS, 0)[0]} == {-round(phase * 48)}, phase


def every_job_gets_the_phase_of_its_own_call():
    """What main() hands out. The calls are in another order than the files, and no two have the same phase."""
    calls = [("N4", "mumble-tuned", 1), ("N0", "brmble", 1), ("N4", "brmble", 0), ("N0", "mumble-tuned", 0),
             ("N4", "brmble", 1), ("N0", "brmble", 0), ("N4", "mumble-tuned", 0), ("N0", "mumble-tuned", 1)]
    phases = {call: 1000 * number + 666 for number, call in enumerate(calls, 1)}
    given = {}

    class Pool:
        """Keeps the jobs in the place of the processes, and scores nothing."""

        def __init__(self, _):
            pass

        def __enter__(self):
            return self

        def __exit__(self, *_):
            pass

        def map(self, function, jobs):
            assert function is score.score
            given.update({path.name: phase for path, _, phase, _ in jobs})
            return []

    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        (work / "sound").mkdir()
        for trace, receiver, call in calls:
            (work / "sound" / f"{trace}.{receiver}.{call}.wav").touch()
        lines = [{"trace": trace, "receiver": receiver, "run": call, "phase_us": phase}
                 for (trace, receiver, call), phase in phases.items()]
        # The line of all calls together has no phase.
        lines.append({"trace": "N0", "receiver": "brmble", "run": None, "phase_us": None})
        (work / "calls.jsonl").write_text("".join(json.dumps(line) + "\n" for line in lines), encoding="utf-8")
        (work / "speech.json").write_text(json.dumps({"clips": CLIPS}), encoding="utf-8")
        arguments = ["", *(str(work / name) for name in ("speech.json", "sound", "calls.jsonl", "out"))]
        with patch.object(sys, "argv", arguments), patch.object(score, "ProcessPoolExecutor", Pool):
            score.main()
    assert given == {".".join(map(str, call)) + ".wav": phase / 1000 for call, phase in phases.items()}, given


def the_simulator():
    """The phases are those that brmble-sim prints, and its sound is where they say."""
    ending = ".exe" if os.name == "nt" else ""
    program = Path(os.environ.get("BIN", ROOT / "target" / "release")) / f"brmble-sim{ending}"
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        sf.write(work / "speech.wav", SAMPLES, SR, subtype="FLOAT")
        (work / "sound").mkdir()
        minutes = len(SAMPLES) / SR / 60
        said = subprocess.check_output([
            program, "--speech", work / "speech.wav", "--lead-ms", "5", "--coder", "low-delay", "--bitrate", "72000",
            "--receivers", "brmble,mumble-tuned", "--minutes", f"{5 * minutes}", "--runs", "5", "--threads", "1",
            "--json", "--out", work / "sound", ROOT / "traces" / "N0.json"])  # fmt: skip
        (work / "calls.jsonl").write_bytes(said)
        phases = score.read_phases(work / "calls.jsonl")
        assert sorted(phases.values()) == sorted([1.0, 3.0, 5.0, 7.0, 9.0] * 2), phases
        for (trace, receiver, call), phase in phases.items():
            found, _ = cuts(work / "sound" / f"{trace}.{receiver}.{call}.wav", CLIPS, phase)
            # In the first clip the delay of our receiver still goes down, so that one has no single place.
            off = [late(*each) for each in found[1:]]
            assert max(map(abs, off)) <= 2, (receiver, phase, off)

        def tries():
            arguments = ["", *(str(work / name) for name in ("speech.json", "sound", "calls.jsonl", "out"))]
            with patch.object(sys, "argv", arguments), contextlib.redirect_stdout(io.StringIO()):
                score.main()

        # A call without a phase is no phase of 0.
        (work / "speech.json").write_text(json.dumps({"clips": CLIPS}), encoding="utf-8")
        lines = said.decode().splitlines()
        (work / "calls.jsonl").write_text("\n".join(lines[1:]) + "\n", encoding="utf-8")
        try:
            tries()
        except SystemExit as error:
            assert "has no phase for N0.brmble.0.wav" in str(error), error
        else:
            raise AssertionError("it was accepted")


if __name__ == "__main__":
    for test in (a_known_phase, every_job_gets_the_phase_of_its_own_call, the_simulator):
        test()
        print(f"{test.__name__}: good", flush=True)
