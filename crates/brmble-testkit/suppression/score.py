"""Speech for `examples/suppression.rs`, and ViSQOL of what comes out of it.

In the root of the repository:

    uv run --project harness --extra metrics python crates/brmble-testkit/suppression/score.py prepare SPEECH
    cargo run --release -p brmble-testkit --example suppression -- SPEECH OUT
    uv run --project harness --extra metrics python crates/brmble-testkit/suppression/score.py score OUT

It only ever uses the calibration speakers. The others stay unused until the owner decides.
"""

import os
import sys
from multiprocessing import Pool
from pathlib import Path

import numpy as np
import soundfile as sf
from brmble_harness import corpus, metrics, stats

SPLIT = "calibration"
MARGIN = 0.10  # section 7.5 of docs/research/03: ViSQOL with suppression against ViSQOL without it


def prepare(out):
    for speaker in corpus.speakers(SPLIT):
        folder = out / speaker
        folder.mkdir(parents=True, exist_ok=True)
        for number, entry in enumerate(corpus.utterances(SPLIT, speaker)):
            corpus.load_vctk(entry).astype("<f4").tofile(folder / f"{number:03}.f32")
    print(f"{len(corpus.speakers(SPLIT))} speakers, {len(corpus.utterances(SPLIT))} sentences")


def score(job):
    clean, heard = (sf.read(path, dtype="float64")[0] for path in job)
    return metrics.score_clip(clean, heard)


def without(name):
    """The same way to hear the sound, without a suppressor."""
    _, key, lead = name.partition("-key")
    return "nothing" + key + lead


def compare(out):
    ways = sorted(p.name for p in out.iterdir() if p.is_dir() and p.name != "speech")
    clips = sorted(p.name for p in (out / "speech").iterdir())
    jobs = [(out / "speech" / clip, out / way / clip) for way in ways for clip in clips]
    with Pool(int(os.environ.get("HARNESS_WORKERS", 4))) as pool:
        scores = pool.map(score, jobs, chunksize=4)
    scores = {way: scores[n * len(clips) : (n + 1) * len(clips)] for n, way in enumerate(ways)}
    speakers = [clip.split("_")[0] for clip in clips]
    lines = [f"{len(clips)} sentences. The limit is a lower end above -{MARGIN:.2f} for ViSQOL.", ""]
    lines += ["| | ViSQOL | Difference | Worst speaker | Passes | PLCMOS | Difference |", "|---|---|---|---|---|---|---|"]
    for way in ways:
        row = [way]
        for metric in ("visqol", "plcmos"):
            mine, base = (np.array([s[metric] for s in scores[w]]) for w in (way, without(way)))
            difference = mine - base
            found = stats.paired_interval(difference, {"speaker": speakers})
            row += [f"{mine.mean():.2f}", f"{found['mean']:+.3f} ({found['low']:+.3f} to {found['high']:+.3f})"]
            if metric == "visqol":
                worst = min(np.unique(speakers), key=lambda s: difference[np.array(speakers) == s].mean())
                row += [
                    f"{worst} {difference[np.array(speakers) == worst].mean():+.3f}",
                    "-" if way == without(way) else "yes" if found["low"] > -MARGIN else "NO",
                ]
        lines.append("| " + " | ".join(row) + " |")
    text = "\n".join(lines) + "\n"
    (out / "scores.md").write_text(text)
    print(text)


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[1] not in ("prepare", "score"):
        sys.exit(__doc__)
    {"prepare": prepare, "score": compare}[sys.argv[1]](Path(sys.argv[2]))
