"""The final proof, declared in config/proof.json before anybody saw a result of it.

Its speakers can prove something only once. Until that has happened, every command refuses them unless it is
told that this is the final proof. Then the speech and the limits must be the declared ones.
"""

import hashlib
import json
from pathlib import Path

from . import config, material, rig, selftest, trials

PATH = config.PATH.parent / "proof.json"


class ProofError(RuntimeError):
    """The proof speakers would be used in another way than declared."""


def declared():
    return json.loads(PATH.read_text())


def speech_sha256():
    """Hash of the sentences in every offline case and every recording, in order. Reads no audio."""
    offline = [
        [
            codec,
            speaker,
            piece,
            [[e["sha256"] for e in group] for group in material.speaker_piece("proof", speaker, piece)],
        ]
        for speaker, piece in selftest.cases("proof")
        for codec in trials.OFFLINE
    ]
    recorded = [list(r) for v in trials.VARIANTS for r in rig.speaker_plan(v, "proof")]
    return hashlib.sha256(json.dumps([offline, recorded]).encode()).hexdigest()


def limits_sha256():
    """Hash of the content, so line endings and spaces do not matter."""
    return hashlib.sha256(json.dumps(json.loads(config.PATH.read_text()), sort_keys=True).encode()).hexdigest()


def allow(split, final=False):
    """Raise unless `split` may be used now."""
    if split != "proof":
        return
    d = declared()
    if d["used"]:
        return  # a fixed regression set since then
    if not final:
        raise ProofError(
            "the proof speakers are still unused, and can be used once. Use --split calibration, or --final-proof "
            f"for the run that {Path(PATH).name} declares"
        )
    if not d["limits_sha256"]:
        raise ProofError(f"{Path(PATH).name} declares no limits: they are not frozen yet")
    for name, now in (("speech_sha256", speech_sha256()), ("limits_sha256", limits_sha256())):
        if d[name] != now:
            raise ProofError(f"{name} is {now}, but {Path(PATH).name} declares {d[name]}")
