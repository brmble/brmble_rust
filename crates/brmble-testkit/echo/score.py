"""ViSQOL for row 8 of `rule.md`: the voice behind a canceller, less the same without one.

In the root of the repository, after `examples/echo.rs run SPEECH OUT`:

    uv run --project harness --extra metrics python crates/brmble-testkit/echo/score.py OUT

It writes `OUT/visqol.jsonl`, which `examples/echo.rs table OUT` reads.
"""

import json
import sys
from pathlib import Path

import soundfile as sf
from brmble_harness import metrics


def score(voice, heard):
    sounds = (sf.read(path, dtype="float64")[0] for path in (voice, heard))
    return metrics.score_clip(*sounds)["visqol"]


def main(out):
    voices = sorted((out / "voice").iterdir(), key=lambda path: int(path.stem))
    without = {voice: score(voice, out / "heard/without" / voice.name) for voice in voices}
    print(f"without a canceller: {sum(without.values()) / len(without):.2f}")
    with (out / "visqol.jsonl").open("w", encoding="utf-8", newline="\n") as lines:
        for way in sorted(path for path in (out / "heard").iterdir() if path.name != "without"):
            for voice in voices:
                value = score(voice, way / voice.name) - without[voice]
                number = {"who": way.name, "row": "Quality", "speaker": int(voice.stem), "place": 0, "value": value}
                lines.write(json.dumps(number) + "\n")
            print(way.name)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(Path(sys.argv[1]))
