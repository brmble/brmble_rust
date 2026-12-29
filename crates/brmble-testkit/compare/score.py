"""PLCMOS, and ViSQOL if asked for, of the sound that brmble-sim wrote with --out.

    python score.py speech.json SOUND_DIR calls.jsonl clips.csv [--workers 7] [--visqol N1]

Reads TRACE.RECEIVER.CALL.wav and the log next to it, and calls.jsonl, what brmble-sim printed with --json when it wrote
them. Each clip is aligned by its own median delay. Writes one line per clip, so that every receiver can be compared on
the same clips. tables.py makes the averages.

The sound begins with the first callback of the device, and the delays count from the start of the speech. The time
between those two is the phase of the call. Until issue #101 it was not taken off, see README.md."""

import argparse
import csv
import json
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np
import soundfile as sf


def read_log(path):
    """The delay of the codec, and the time and the delay of every callback with sound. All delays in ms."""
    codec, delays = 0.0, []
    with open(path, encoding="utf-8") as lines:
        for line in lines:
            time, _, text = line.rstrip("\n").split("\t")
            kind, value, *_ = text.split() + [""]
            if kind == "Codec":
                codec = float(value)
            elif kind == "Delay":
                delays.append((float(time), float(value)))
    return codec, np.array(delays)


def read_phases(path):
    """How much later than the speech the sound of each call begins, in ms."""
    phases = {}
    with open(path, encoding="utf-8") as lines:
        for line in map(json.loads, lines):
            if line["run"] is not None:
                phases[line["trace"], line["receiver"], line["run"]] = line["phase_us"] / 1000
    return phases


def place(clip, codec, delays, phase):
    """How much later than what was said a clip is in the file, in ms, and the delay without the coder."""
    inside = delays[(delays[:, 0] > clip["start_s"]) & (delays[:, 0] < clip["end_s"]), 1]
    delay = float(np.median(inside))
    return delay + codec - phase, delay


def score(job):
    from brmble_harness import metrics
    from brmble_harness.signals import set_active_level, to_16k

    path, clips, phase, with_visqol = job
    said, heard = sf.read(path, dtype="float32")[0].T
    codec, delays = read_log(path.with_suffix(".log"))
    trace, receiver, call = path.stem.rsplit(".", 2)
    rows = []
    for number, clip in enumerate(clips):
        later, delay = place(clip, codec, delays, phase)
        reference, output = metrics.cut_clip(said, heard, clip["start_s"], clip["end_s"], later)
        if with_visqol:
            scores = metrics.score_clip(reference, output)
        else:
            level = set_active_level(to_16k(output), metrics.LEVEL, 16000)
            scores = {"plcmos": metrics.plcmos(level), "visqol": ""}
        rows.append([trace, receiver, int(call), number, round(delay, 1), scores["plcmos"], scores["visqol"]])
    return rows


def main():
    p = argparse.ArgumentParser()
    p.add_argument("speech", type=Path)
    p.add_argument("sound", type=Path)
    p.add_argument("calls", type=Path)
    p.add_argument("out", type=Path)
    p.add_argument("--workers", type=int, default=7)
    p.add_argument("--visqol", default="", help="traces to score with ViSQOL too, which is slow")
    a = p.parse_args()
    clips = json.loads(a.speech.read_text(encoding="utf-8"))["clips"]
    slow = a.visqol.split(",")
    phases, jobs = read_phases(a.calls), []
    for path in sorted(a.sound.glob("*.wav")):
        trace, receiver, call = path.stem.rsplit(".", 2)
        if (trace, receiver, int(call)) not in phases:
            sys.exit(f"{a.calls} has no phase for {path.name}")
        jobs.append((path, clips, phases[trace, receiver, int(call)], trace in slow))
    with ProcessPoolExecutor(a.workers) as pool, open(a.out, "w", encoding="utf-8", newline="\n") as file:
        out = csv.writer(file, lineterminator="\n")
        out.writerow(["trace", "receiver", "call", "clip", "delay_without_codec_ms", "plcmos", "visqol"])
        for rows in pool.map(score, jobs):
            out.writerows(rows)


if __name__ == "__main__":
    main()
