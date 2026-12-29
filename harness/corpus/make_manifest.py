"""Choose the speech files and write the manifests. Run once; a new selection is an owner decision.

usage: uv run python corpus/make_manifest.py [PLC_CHALLENGE_ARCHIVE]
       uv run python corpus/make_manifest.py --extend     only the second part, from the lists that exist
       uv run python corpus/make_manifest.py --more-proof only the third part, more sentences of the proof speakers
       uv run python corpus/make_manifest.py --rehearsal  only the fourth part, all speakers that are left

No two splits share a speaker, except that "false_alarms" starts with the other sentences of "evaluation", and that its
four other speakers are in "rehearsal" too.

calibration    detector limits are made from these speakers, and detectors are repaired with them
evaluation     recordings of Mumble against Mumble, and part of the false-alarm count
false_alarms   the rest of that count, so that 10 hours do not repeat a sentence: the other sentences of those
               speakers and all of four more. A list of its own, 900 MB
proof          one group of speakers per independent trial of the self-test. Never used for repairs
rehearsal      the second rehearsal of the proof. All speakers that calibration, evaluation and proof do not have. A
               list of its own

VCTK sentences 1-24 are skipped, because every speaker reads the same text there. After "rehearsal" no speaker with
microphone 2 is left.
"""

import hashlib
import io
import json
import random
import re
import struct
import sys
import tarfile
import zlib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import soundfile as sf

from brmble_harness import material
from brmble_harness.corpus import MANIFESTS, _get, data_dir, fetch_zip_member

URL = "https://datashare.ed.ac.uk/server/api/core/bitstreams/535f4286-e54c-4038-838c-a02285e32cb2/content"
ZIP_SIZE = 11747302977
PLC_URL = (
    "https://crowdsourcedatapub.blob.core.windows.net/crowdsource-data/plc_challenge_data_downloads/"
    "plc2022/blind_set_reference.tar.gz"
)
SEED = 20261226
SPLITS = {"calibration": (10, 60), "evaluation": (24, 120)}  # speakers, sentences per speaker
PROOF = (64, 20)
MORE_FALSE_ALARMS = 4  # speakers
MORE_PROOF = 20  # sentences per speaker, and then as many as it takes to have this number of pieces
PROOF_PIECES = 8
MOST_MB = 250  # what the owner agreed to download for that
REHEARSAL = (10, 40, 12)  # speakers, sentences of each, and then as many as it takes for this number of pieces
REHEARSAL_MB = 80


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


def by_speaker_and_gender():
    """The usable files per speaker, and the speakers with enough of them per gender."""
    files = directory()
    info = fetch_zip_member(URL, "speaker-info.txt", *files["speaker-info.txt"]).decode()
    gender = {f[0]: f[2] for f in (line.split() for line in info.splitlines()[1:]) if len(f) > 2}
    by_speaker = {}
    for name in files:
        m = re.fullmatch(r"wav48_silence_trimmed/(p\d+)/\1_(\d+)_mic2\.flac", name)
        if m and int(m[2]) > 24:
            by_speaker.setdefault(m[1], []).append(name)
    usable = {g: sorted(s for s in by_speaker if len(by_speaker[s]) >= 200 and gender.get(s) == g) for g in "FM"}
    return files, by_speaker, usable


def entries(files, names):
    """Fetch the files, keep them in the data folder and describe them."""

    def one(name):
        path = data_dir() / "vctk" / name.split("/")[-1]
        if not path.exists():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(fetch_zip_member(URL, name, *files[name]))
        data = path.read_bytes()
        return {
            "name": path.name,
            "offset": files[name][0],
            "size": files[name][1],
            "samples": sf.info(io.BytesIO(data)).frames,
            "sha256": hashlib.sha256(data).hexdigest(),
        }

    with ThreadPoolExecutor(8) as pool:
        return list(pool.map(one, names))


def extend():
    """Add "proof" and "false_alarms". The first two splits keep their files; only the lengths are added."""
    files, by_speaker, usable = by_speaker_and_gender()
    full = {n.split("/")[-1]: n for names in by_speaker.values() for n in names}
    manifest = json.loads((MANIFESTS / "vctk-subset.json").read_text())
    splits = {k: entries(files, [full[e["name"]] for e in manifest["splits"][k]]) for k in SPLITS}
    before = {e["name"]: e["sha256"] for k in SPLITS for e in manifest["splits"][k]}
    assert before == {e["name"]: e["sha256"] for k in SPLITS for e in splits[k]}
    speakers = {k: {e["name"].split("_")[0] for e in v} for k, v in splits.items()}

    rng = random.Random(SEED + 1)
    free = sorted({s for g in usable.values() for s in g} - set().union(*speakers.values()))
    proof = rng.sample(free, PROOF[0])
    chosen = [n for s in proof for n in sorted(rng.sample(sorted(by_speaker[s]), PROOF[1]))]
    splits["proof"] = entries(files, chosen)
    write("vctk-subset.json", manifest | {"splits": splits})

    more = rng.sample([s for s in free if s not in proof], MORE_FALSE_ALARMS)
    speakers = [*sorted(speakers["evaluation"]), *more]
    rest = [n for s in speakers for n in sorted(by_speaker[s]) if n.split("/")[-1] not in before]
    title = "CSTR VCTK Corpus 0.92, microphone 2, sentences for the false-alarm count"
    write("vctk-false-alarms.json", manifest | {"title": title, "splits": {"false_alarms": entries(files, rest)}})


def length(files, name):
    """Samples in a file, from its first bytes alone: the choice never needs the sound."""
    offset, _ = files[name]
    raw = _get(URL, offset, offset + 2000)
    name_len, extra_len = struct.unpack_from("<HH", raw, 26)
    head = zlib.decompressobj(-15).decompress(raw[30 + name_len + extra_len :], 26)
    assert raw[:4] == b"PK\x03\x04" and head[:4] == b"fLaC" and head[4] & 0x7F == 0
    return int.from_bytes(head[18:26], "big") & (1 << 36) - 1


def more_proof():
    """More sentences of the same proof speakers, by the rule in docs/research/03, section 8.4."""
    lists = [json.loads((MANIFESTS / n).read_text()) for n in ("vctk-subset.json", "vctk-false-alarms.json")]
    used = {e["name"] for m in lists for split in m["splits"].values() for e in split}
    proof = {}
    for e in lists[0]["splits"]["proof"]:
        proof.setdefault(e["name"].split("_")[0], []).append(e)
    if any(len(have) != PROOF[1] for have in proof.values()):
        sys.exit("The proof speakers have more sentences already. A second draw is an owner decision.")

    files, by_speaker, _ = by_speaker_and_gender()
    rng = random.Random(SEED + 2)
    drawn = {}
    with ThreadPoolExecutor(8) as pool:
        for s, have in proof.items():
            free = sorted(n for n in by_speaker[s] if n.split("/")[-1] not in used)
            rng.shuffle(free)
            known = have + [
                {"name": n.split("/")[-1], "samples": k}
                for n, k in zip(free, pool.map(lambda n: length(files, n), free[:MORE_PROOF]), strict=False)
            ]
            for n in free[MORE_PROOF:]:
                if material.pieces_in("proof", s, known) >= PROOF_PIECES:
                    break
                known.append({"name": n.split("/")[-1], "samples": length(files, n)})
            if material.pieces_in("proof", s, known) < PROOF_PIECES:
                sys.exit(f"{s} has too few sentences. Nothing is changed.")
            drawn[s] = free[: len(known) - len(have)]
    names = [n for s in drawn for n in drawn[s]]
    mb = sum(files[n][1] for n in names) / 1e6
    print(
        f"{len(names)} sentences, {min(map(len, drawn.values()))} to {max(map(len, drawn.values()))} each, {mb:.0f} MB"
    )
    if mb > MOST_MB:
        sys.exit(f"More than {MOST_MB} MB. Nothing is downloaded or changed.")

    new = {}
    for e in entries(files, names):
        new.setdefault(e["name"].split("_")[0], []).append(e)
    both = [e for s, have in proof.items() for e in have + new[s]]
    write("vctk-subset.json", lists[0] | {"splits": lists[0]["splits"] | {"proof": both}})


def rehearsal():
    """The speech of the second rehearsal, by the rule in docs/research/03, section 8.4, G. Only names, sizes and
    lengths take part in the choice."""
    if (MANIFESTS / "vctk-rehearsal.json").exists():
        sys.exit("There is a list for the rehearsal already. A second draw is an owner decision.")
    manifest = json.loads((MANIFESTS / "vctk-subset.json").read_text())
    taken = {e["name"].split("_")[0] for split in manifest["splits"].values() for e in split}
    files, left = directory(), {}
    for name in files:
        # One speaker is called s5. The first three parts asked for a p, and for 200 sentences of each.
        m = re.fullmatch(r"wav48_silence_trimmed/([ps]\d+)/\1_(\d+)_mic2\.flac", name)
        if m and int(m[2]) > 24 and m[1] not in taken:
            left.setdefault(m[1], []).append(name)
    number, first, pieces = REHEARSAL
    if len(left) != number:
        sys.exit(f"{len(left)} speakers are left, and not {number}: {sorted(left)}. Nothing is changed.")

    rng = random.Random(SEED + 3)
    chosen = []
    with ThreadPoolExecutor(8) as pool:
        for s in sorted(left):
            names = sorted(left[s])
            rng.shuffle(names)
            known = [
                {"name": n.split("/")[-1], "samples": k}
                for n, k in zip(names, pool.map(lambda n: length(files, n), names[:first]), strict=False)
            ]
            for n in names[first:]:
                if material.pieces_in("rehearsal", s, known) >= pieces:
                    break
                known.append({"name": n.split("/")[-1], "samples": length(files, n)})
            if material.pieces_in("rehearsal", s, known) < pieces:
                sys.exit(f"{s} has too few sentences. Nothing is changed.")
            print(f"{s}: {len(known)} of {len(names)} sentences")
            chosen += names[: len(known)]
    mb = sum(files[n][1] for n in chosen) / 1e6
    print(f"{len(chosen)} sentences, {mb:.0f} MB")
    if mb > REHEARSAL_MB:
        sys.exit(f"More than {REHEARSAL_MB} MB. Nothing is downloaded or changed.")
    title = "CSTR VCTK Corpus 0.92, microphone 2, sentences for the second rehearsal"
    write("vctk-rehearsal.json", manifest | {"title": title, "splits": {"rehearsal": entries(files, chosen)}})


def main():
    rng = random.Random(SEED)
    files, by_speaker, usable = by_speaker_and_gender()
    for g in "FM":
        rng.shuffle(usable[g])
    splits = {}
    for split, (n_speakers, n_files) in SPLITS.items():
        chosen = []
        for g in "FM":
            for s in [usable[g].pop() for _ in range(n_speakers // 2)]:
                chosen += sorted(rng.sample(sorted(by_speaker[s]), n_files))
        splits[split] = entries(files, chosen)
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
    extend()


def write(name, value):
    text = json.dumps(value, indent=1)
    (MANIFESTS / name).write_text(re.sub(r"\n   +|\n  (?=\})", " ", text) + "\n", newline="\n")


if __name__ == "__main__":
    parts = {("--extend",): extend, ("--more-proof",): more_proof, ("--rehearsal",): rehearsal}
    parts.get(tuple(sys.argv[1:]), main)()
