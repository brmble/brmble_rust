"""Choose the speech files and write the manifests. Run once; a new selection is an owner decision.

usage: uv run python corpus/make_manifest.py [PLC_CHALLENGE_ARCHIVE]

The two splits never share a speaker. Detectors are tuned on "calibration" only and judged on
"evaluation" only. VCTK sentences 1-24 are skipped, because every speaker reads the same text there.
Speakers outside the manifest stay unused, so a hidden test set can be drawn from them later.
"""

import hashlib
import io
import json
import random
import re
import struct
import sys
import tarfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from brmble_harness.corpus import MANIFESTS, _get, fetch_zip_member

URL = "https://datashare.ed.ac.uk/server/api/core/bitstreams/535f4286-e54c-4038-838c-a02285e32cb2/content"
ZIP_SIZE = 11747302977
PLC_URL = (
    "https://crowdsourcedatapub.blob.core.windows.net/crowdsource-data/plc_challenge_data_downloads/"
    "plc2022/blind_set_reference.tar.gz"
)
SEED = 20261226
SPLITS = {"calibration": (10, 60), "evaluation": (24, 120)}  # speakers, sentences per speaker


def zip64_fields(extra, *fields):
    """Replace fields that are 0xFFFFFFFF by their 64-bit value from the extra data."""
    pos, out = 0, list(fields)
    while pos + 4 <= len(extra):
        kind, size = struct.unpack_from("<HH", extra, pos)
        if kind == 1:
            at = pos + 4
            for i, f in enumerate(out):
                if f == 0xFFFFFFFF:
                    out[i] = struct.unpack_from("<Q", extra, at)[0]
                    at += 8
        pos += 4 + size
    return out


def directory():
    tail = _get(URL, ZIP_SIZE - 70000, ZIP_SIZE - 1)
    end = tail.rfind(b"PK\x06\x06")
    size, start = struct.unpack_from("<QQ", tail, end + 40)
    raw, pos, files = _get(URL, start, start + size - 1), 0, {}
    while raw[pos : pos + 4] == b"PK\x01\x02":
        csize, usize, nl, xl, cl = struct.unpack_from("<IIHHH", raw, pos + 20)
        offset = struct.unpack_from("<I", raw, pos + 42)[0]
        name = raw[pos + 46 : pos + 46 + nl].decode()
        _, csize, offset = zip64_fields(raw[pos + 46 + nl : pos + 46 + nl + xl], usize, csize, offset)
        files[name] = (offset, csize)
        pos += 46 + nl + xl + cl
    return files


def main():
    rng = random.Random(SEED)
    files = directory()
    info = fetch_zip_member(URL, "speaker-info.txt", *files["speaker-info.txt"]).decode()
    gender = {f[0]: f[2] for f in (line.split() for line in info.splitlines()[1:]) if len(f) > 2}
    by_speaker = {}
    for name in files:
        m = re.fullmatch(r"wav48_silence_trimmed/(p\d+)/\1_(\d+)_mic2\.flac", name)
        if m and int(m[2]) > 24:
            by_speaker.setdefault(m[1], []).append(name)
    usable = {g: sorted(s for s in by_speaker if len(by_speaker[s]) >= 200 and gender.get(s) == g) for g in "FM"}
    for g in "FM":
        rng.shuffle(usable[g])
    splits = {}
    for split, (n_speakers, n_files) in SPLITS.items():
        chosen = []
        for g in "FM":
            for s in [usable[g].pop() for _ in range(n_speakers // 2)]:
                chosen += sorted(rng.sample(sorted(by_speaker[s]), n_files))
        with ThreadPoolExecutor(8) as pool:
            data = list(pool.map(lambda n: fetch_zip_member(URL, n, *files[n]), chosen))
        splits[split] = [
            {
                "name": n.split("/")[-1],
                "offset": files[n][0],
                "size": files[n][1],
                "sha256": hashlib.sha256(d).hexdigest(),
            }
            for n, d in zip(chosen, data, strict=True)
        ]
    write(
        "vctk-subset.json",
        {
            "title": "CSTR VCTK Corpus 0.92, microphone 2, subset",
            "page": "https://datashare.ed.ac.uk/handle/10283/3443",
            "licence": "CC BY 4.0, stated in README.txt and license_text.txt on that page (read 2026-12-26)",
            "attribution": "Christophe Veaux, Junichi Yamagishi, Kirsten MacDonald, The Centre for Speech "
            "Technology Research (CSTR), University of Edinburgh",
            "url": URL,
            "splits": splits,
        },
    )

    blob = Path(sys.argv[1]).read_bytes() if len(sys.argv) > 1 else _get(PLC_URL)
    with tarfile.open(fileobj=io.BytesIO(blob)) as tar:
        wavs = {m.name: m for m in tar if m.name.endswith(".wav")}
        chosen = rng.sample(sorted(wavs), 48)
        rows = [
            {"name": n.split("/")[-1], "sha256": hashlib.sha256(tar.extractfile(wavs[n]).read()).hexdigest()}
            for n in chosen
        ]
    write(
        "plc-challenge.json",
        {
            "title": "INTERSPEECH 2022 PLC Challenge, clean references of the blind set, 48 clips",
            "page": "https://github.com/microsoft/PLC-Challenge",
            "licence": "Repository MIT. The challenge paper in that repository says the speech comes from a public "
            "domain podcast dataset (LibriVox Community Podcasts); no separate data licence is stated "
            "(read 2026-12-26)",
            "attribution": "Diener et al., INTERSPEECH 2022 Audio Deep Packet Loss Concealment Challenge",
            "url": PLC_URL,
            "sha256": hashlib.sha256(blob).hexdigest(),
            "splits": {"calibration": rows[:16], "evaluation": rows[16:]},
        },
    )


def write(name, value):
    text = json.dumps(value, indent=1)
    (MANIFESTS / name).write_text(re.sub(r"\n   +|\n  (?=\})", " ", text) + "\n", newline="\n")


if __name__ == "__main__":
    main()
