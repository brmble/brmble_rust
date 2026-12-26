"""ViSQOL and PLCMOS, with proof that the intended models are in use.

- ViSQOL needs its lattice model. Without it the package silently uses another mapping that scored 4.74
  instead of 3.89, so a missing model stops the harness.
- PLCMOS reacts to level, so every clip is brought to one active speech level first.
- PLCMOS draws random rater embeddings. They are seeded, so a score can be repeated exactly.
"""

import functools
import hashlib
from pathlib import Path

import numpy as np

from .signals import SR, active_level, set_active_level, to_16k

LEVEL = -26.0
WORST = 1.0
MODELS = {
    "visqol": (
        "model/lattice_tcditugenmeetpackhref_ls2_nl60_lr12_bs2048_learn.005_ep2400_train1_7_raw.tflite",
        "4bd031d6c95594ae2cd1d471aa6611bff26b3bbf816528431ff1741bcd798dc6",
    ),
    "speechmos": (
        "plcmos_models/plcmos_v2.onnx",
        "c0ad3fc64ef9682b4749c0e96636b41c73b4b30bd123b9348feea06a96895286",
    ),
}


class MetricError(RuntimeError):
    """A model is missing or not the expected one: a broken harness, not a failed gate."""


def check_models():
    """Hash every model file. Returns {file: sha256}."""
    import importlib.util

    seen = {}
    for package, (file, want) in MODELS.items():
        spec = importlib.util.find_spec(package)
        if spec is None:
            raise MetricError(f"{package} is not installed. Run: uv sync --extra metrics")
        path = Path(spec.origin).parent / file
        if not path.exists():
            raise MetricError(f"{package} has no model {file}")
        got = hashlib.sha256(path.read_bytes()).hexdigest()
        if got != want:
            raise MetricError(f"{package}: {file} has SHA-256 {got}, expected {want}")
        seen[path.name] = got
    return seen


@functools.cache
def _visqol():
    check_models()
    try:
        from visqol import VisqolApi

        api = VisqolApi()
        api.create(mode="speech", use_lattice_model=True)  # True means: fail when it is unavailable
    except ImportError as e:
        raise MetricError(f"ViSQOL cannot load its lattice model: {e}") from e
    return api


@functools.cache
def _plcmos():
    check_models()
    import onnxruntime as ort
    from speechmos import plcmos

    model = plcmos.PLCMOS()
    options = ort.SessionOptions()
    options.intra_op_num_threads = options.inter_op_num_threads = 1  # clips run in parallel processes
    model.session = ort.InferenceSession(model.model_path, options, providers=["CPUExecutionProvider"])
    return model


def visqol(ref16, deg16):
    return float(_visqol().measure_from_arrays(np.clip(ref16, -1, 1), np.clip(deg16, -1, 1), 16000).moslqo)


def plcmos(x16):
    state = np.random.get_state()
    np.random.seed(0)
    try:
        return float(_plcmos()(np.clip(x16, -1, 1))["plcmos"])
    finally:
        np.random.set_state(state)


def score_clip(ref, deg):
    """Both scores for one clip of 5 to 10 s, already aligned. 48 kHz in."""
    n = min(len(ref), len(deg))
    r, d = to_16k(ref[:n]), to_16k(deg[:n])
    level = active_level(d, 16000)[0]
    if not np.isfinite(level):
        # Silence. No score would take the worst clip out of the average, so it gets the bottom of both scales.
        return {"visqol": WORST, "plcmos": WORST}
    d = set_active_level(d, LEVEL, 16000)
    return {"visqol": round(visqol(set_active_level(r, LEVEL, 16000), d), 3), "plcmos": round(plcmos(d), 3)}


def cut_clip(ref, deg, start, end, delay_ms, margin=0.1):
    """One clip from a recording, aligned by its own delay."""
    a, b = int((start - margin) * SR), int((end + margin) * SR)
    lag = int(round(delay_ms * SR / 1000))
    return ref[max(0, a) : b], deg[max(0, a) + lag : b + lag]
