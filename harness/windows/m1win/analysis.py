"""ADAPTER to the analysis code. The only place that knows which analysis is used.

The general analysis library is being built in `harness/` (milestone 0). Until it is merged, this calls the
script of the research rig. To switch over: change `analyse()` and `write_group()`, and nothing else.
"""

from __future__ import annotations

import importlib.util
import json
import subprocess
import sys
from pathlib import Path

RIG = Path(__file__).parents[3] / "spikes" / "audio-research" / "rig"


def quality_available() -> bool:
    """ViSQOL is optional: delay, gaps and level work without it."""
    return importlib.util.find_spec("visqol") is not None


def analyse(recording: Path, quality: bool) -> dict:
    """Delay, dropouts, gain and optionally ViSQOL. Left is the microphone, right the output."""
    command = [sys.executable, str(RIG / "analyse.py"), str(recording), *(["--visqol"] if quality else [])]
    result = subprocess.run(
        command, capture_output=True, text=True, timeout=600, encoding="utf-8", errors="replace"
    )
    if result.returncode != 0:
        raise RuntimeError(f"analysis failed: {result.stderr.strip()[-400:]}")
    return json.loads(result.stdout.strip().splitlines()[-1])


def write_group(folder: Path, result: dict, group: str) -> None:
    """Leave the files that the rig's `compare_runs.py` reads. Runs with another `group` are never mixed."""
    (folder / "result.json").write_text(json.dumps(result), encoding="utf-8")
    (folder / "config.txt").write_text(group + "\n", encoding="utf-8")
