"""Speech for brmble-sim from the corpus of the audio harness.

    python speech.py evaluation 720 speech.wav [SHA256|- [SKIP]]

With a hash, the samples must have that one, also when the file is there already. Then it is not made again. SKIP is
how many clips to leave out at the start, for speech that no trial has heard yet. Speech that the harness keeps for its
proof, its rehearsal or its count of false alarms cannot be opened with this.

Clips of 5 to 10 s with 0.8 s of silence around them. Next to the sound it writes speech.json, which says exactly
which clips these are: the sentences, where they are, and a hash of the samples. The corpus is VCTK 0.92 (CC BY
4.0); the harness downloads it. See README.md in this directory for how to run this."""

import hashlib
import json
import sys
from pathlib import Path

import numpy as np
import soundfile as sf
from brmble_harness import material

SR = 48000
GAP = 0.8
SEED = 0


def digest(samples):
    return hashlib.sha256(samples.astype("<f4").tobytes()).hexdigest()


def check(path, expected):
    """The sound, and what speech.json says about it."""
    samples, rate = sf.read(path, dtype="float32")
    said = json.loads(path.with_suffix(".json").read_text(encoding="utf-8"))["sha256"]
    if rate != SR or digest(samples) != expected or said != expected:
        sys.exit(f"{path} is other speech")


def main():
    split, seconds, out = sys.argv[1], float(sys.argv[2]), Path(sys.argv[3])
    expected = sys.argv[4] if len(sys.argv) > 4 and sys.argv[4] != "-" else None
    skip = int(sys.argv[5]) if len(sys.argv) > 5 else 0
    if expected and out.exists():
        check(out, expected)
        return
    gap = np.zeros(int(GAP * SR))
    parts, clips, n = [gap], [], len(gap)
    said = set()
    for number, entries in enumerate(material.clips(split, SEED)):
        names = {entry["name"] for entry in entries}
        if skip and names & said:
            # All sentences were used once, so there is no more new speech.
            break
        said |= names
        if number < skip:
            continue
        audio = material.make_clip(entries)
        if n + len(audio) + len(gap) > seconds * SR:
            break
        clips.append({
            "start_s": n / SR,
            "end_s": (n + len(audio)) / SR,
            "speaker": entries[0]["name"].split("_")[0],
            "sentences": [entry["name"] for entry in entries],
            "sha256": digest(audio),
        })
        parts += [audio, gap]
        n += len(audio) + len(gap)
    parts.append(np.zeros(int(seconds * SR) - n))
    audio = np.concatenate(parts)
    sf.write(out, audio.astype(np.float32), SR, subtype="FLOAT")
    about = {
        "corpus": "VCTK 0.92, CC BY 4.0",
        "split": split,
        "seed": SEED,
        "seconds": seconds,
        "gap_s": GAP,
        "hashes": "SHA-256 of the samples as 32-bit floats, little endian, 48 kHz",
        "sha256": digest(audio),
        "clips": clips,
    }
    out.with_suffix(".json").write_text(json.dumps(about, indent=1) + "\n", encoding="utf-8", newline="\n")
    print(len(clips), "clips", about["sha256"])
    if expected:
        check(out, expected)


if __name__ == "__main__":
    main()
