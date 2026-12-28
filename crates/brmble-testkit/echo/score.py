"""ViSQOL for row 8 of `rule.md`: the voice behind a canceller, less the same without one.

In the root of the repository, after `examples/echo.rs run SPEECH OUT`:

    uv run --project harness --extra metrics python crates/brmble-testkit/echo/score.py OUT

Both are from a microphone without noise. It takes about ten seconds for each voice, and writes
`OUT/visqol.jsonl`, which `examples/echo.rs table OUT` reads.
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
    without = {name: score(out / "voice" / name, out / "heard/without" / name) for name in names}
    print("without a canceller:", *(f"{value:.2f}" for value in without.values()), flush=True)
    with (out / "visqol.jsonl").open("w", encoding="utf-8", newline="\n") as lines:
        for way in sorted(path for path in (out / "heard").iterdir() if path.name != "without"):
            values = [score(out / "voice" / name, way / name) - without[name] for name in names]
            for name, value in zip(names, values, strict=True):
                number = {"who": way.name, "row": "Quality", "speaker": int(Path(name).stem), "place": 0, "value": value}
                lines.write(json.dumps(number) + "\n")
            print(f"{way.name}:", *(f"{value:+.2f}" for value in values), flush=True)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(Path(sys.argv[1]))
