"""Frozen numbers. Changing one is a decision for the owner, never a way to get a pass."""

import functools
import json
from pathlib import Path

PATH = Path(__file__).resolve().parents[2] / "config" / "limits.json"


@functools.cache
def limits():
    return json.loads(PATH.read_text())
