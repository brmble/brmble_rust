"""Runs the judge and the account of all packets where the talker ran. See harness/mute/README.md.

Both make packets again and compare every bit. That only works with the encoder of the program itself and with the
cosine of the system on which it ran, so they run in the image of the recordings, without a network.
"""

import hashlib
import json
import os
import subprocess
import uuid
from pathlib import Path

from . import mute_rig, mute_session, rig

FILE = mute_rig.FOLDER / "check.Dockerfile"
# How the command of each one ends for what its report says. Anything else ends with 2, and so does a harness that is
# broken. A Python that crashes ends with 1. So the code only says something together with the report.
CODES = {"judge": {"green": 0, "red": 1}, "account": {"good": 0, "found": 1}}


def exit_code(what, status):
    return CODES[what].get(status, 2)


def ensure_image(talker):
    """The image `talker` with Python and the packages of the harness on top."""
    files = [FILE, rig.ROOT / "pyproject.toml", rig.ROOT / "uv.lock"]
    made = hashlib.sha256(b"\0".join([talker.encode(), *(path.read_text(encoding="utf-8").encode() for path in files)]))
    name = f"brmble-mute-check:{made.hexdigest()[:12]}"
    if rig.docker("image", "inspect", name).returncode:
        r = rig.docker("build", "-t", name, "--build-arg", f"IMAGE={talker}", "-f", str(FILE), str(rig.ROOT))
        if r.returncode:
            raise rig.RigError("the image for the check does not build:\n" + r.stderr[-2000:])
    return name


def run(recordings, jobs=1, encoder=None):
    """`encoder` is only for recordings of a program that was built without its encoder next to it. Returns the exit
    code of each of the two."""
    root = Path(recordings).resolve()
    # Here as well, so that it stops before anything is built.
    mute_session.refuse_sealed(root)
    # In there it is looked at once more, and for that the container has to see the whole session.
    top = mute_session.session_of(root) or root
    inside = "/".join(["/recordings", *root.relative_to(top).parts])
    runs = [json.loads(path.read_text()) for path in sorted(root.glob("**/try*/run.json"))]
    images, commits = {r["image"] for r in runs}, {r["brmble"]["commit"] for r in runs}
    if len(images) != 1 or (len(commits) != 1 and not encoder):
        raise ValueError(f"{root} has recordings of {len(images)} images and {len(commits)} programs, and not of one")
    encoder = Path(encoder).resolve() if encoder else mute_rig.build(*commits)[1] / mute_rig.ENCODER
    name = f"brmble-app-check-{os.getpid()}-{uuid.uuid4().hex[:8]}"
    # As the user on Linux, so that the reports are not of root there.
    user = ["--user", f"{os.getuid()}:{os.getgid()}"] if hasattr(os, "getuid") else []
    cmd = ["docker", "run", "--rm", "--name", name, "--network", "none", "--cpus", str(jobs), *user]
    cmd += ["-v", f"{rig.ROOT}:/harness:ro", "-v", f"{top}:/recordings", "-v", f"{encoder.parent}:/encoder:ro"]
    for k, v in {"BRMBLE_ENCODER": f"/encoder/{encoder.name}", "OPENBLAS_NUM_THREADS": 1, "OMP_NUM_THREADS": 1}.items():
        cmd += ["-e", f"{k}={v}"]
    cmd.append(ensure_image(*images))
    both = {
        "judge": ["mute", "--recordings", inside, "--jobs", str(jobs)],
        "account": ["mute-account", inside, "--jobs", str(jobs)],
    }
    return {what: subprocess.run([*cmd, *args]).returncode for what, args in both.items()}
