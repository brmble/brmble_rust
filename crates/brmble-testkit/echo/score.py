"""ViSQOL for row 8 of `rule.md`: the voice behind a canceller, less the same without one.

In the root of the repository, after `examples/echo.rs run SPEECH OUT`:

    uv run --project harness --extra metrics python crates/brmble-testkit/echo/score.py OUT

Shown beside it: the same with what the microphone picked up as the example, in place of the clean voice. It
takes about ten seconds for each voice, and writes `OUT/visqol.jsonl`, which `examples/echo.rs table OUT` reads.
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
    names = sorted((path.name for path in (out / "voice").iterdir()), key=lambda name: int(Path(name).stem))
    rows = {"Quality": out / "voice", "QualityToMicrophone": out / "microphone"}
    without = {}
    for row, example in rows.items():
        for name in names:
            without[row, name] = score(example / name, out / "heard/without" / name)
        print(f"{row} without a canceller: {sum(without[row, name] for name in names) / len(names):.2f}", flush=True)
    with (out / "visqol.jsonl").open("w", encoding="utf-8", newline="\n") as lines:
        for way in sorted(path for path in (out / "heard").iterdir() if path.name != "without"):
            for row, example in rows.items():
                for name in names:
                    value = score(example / name, way / name) - without[row, name]
                    number = {"who": way.name, "row": row, "speaker": int(Path(name).stem), "place": 0, "value": value}
                    lines.write(json.dumps(number) + "\n")
            print(way.name, flush=True)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(Path(sys.argv[1]))
