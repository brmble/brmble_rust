"""Speech material: which files, where they come from, and proof that they are the right ones.

The manifests in harness/corpus/ list every file with its SHA-256. Nothing else is ever used, and the
audio itself is never committed.
"""

import functools
import hashlib
import io
import json
import os
import struct
import tarfile
import time
import urllib.request
import zlib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np
import soundfile as sf

ROOT = Path(__file__).resolve().parents[2]
MANIFESTS = ROOT / "corpus"
SR = 48000


class CorpusError(RuntimeError):
    """The speech material is missing or not what the manifest says: a broken harness, not a failed gate."""


def data_dir():
    return Path(os.environ.get("BRMBLE_HARNESS_DATA", ROOT / "data"))


@functools.cache
def vctk(name="vctk-subset.json"):
    return json.loads((MANIFESTS / name).read_text())


FALSE_ALARMS = "vctk-false-alarms.json"  # only `false-alarms` needs these files
REHEARSAL = "vctk-rehearsal.json"
SLR83 = "slr83.json"  # another collection: the next rehearsals, and speakers to check it with


@functools.cache
def _splits():
    return vctk()["splits"] | vctk(REHEARSAL)["splits"] | vctk(FALSE_ALARMS)["splits"] | vctk(SLR83)["splits"]


@functools.cache
def plc_challenge():
    return json.loads((MANIFESTS / "plc-challenge.json").read_text())


def _get(url, first=None, last=None):
    headers = {"User-Agent": "corpus-fetch/1.0"}
    if first is not None:
        headers["Range"] = f"bytes={first}-{last}"
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=120) as f:
        if first is not None and f.status != 206:
            raise CorpusError(f"{url} ignored the range request; refusing to download the whole file")
        return f.read()


def fetch_zip_member(url, name, offset, size):
    """One deflated file out of a remote zip, without downloading the rest."""
    raw = _get(url, offset, offset + 30 + len(name) + 64 + size)
    if raw[:4] != b"PK\x03\x04":
        raise CorpusError(f"no zip entry at {offset} for {name}")
    name_len, extra_len = struct.unpack_from("<HH", raw, 26)
    start = 30 + name_len + extra_len
    return zlib.decompressobj(-15).decompress(raw[start : start + size])


def _path(entry):
    return data_dir() / ("slr83" if "archive" in entry else "vctk") / entry["name"]


def _fetch_vctk(entry):
    path = _path(entry)
    if path.exists() and hashlib.sha256(path.read_bytes()).hexdigest() == entry["sha256"]:
        return 0
    if "archive" in entry:  # the list leaves out the first underscore of the name there
        url, member = f"{vctk(SLR83)['url']}/{entry['archive']}.zip", f"{entry['name'][:3]}_{entry['name'][3:]}"
    else:
        url, member = vctk()["url"], f"wav48_silence_trimmed/{entry['name'].split('_')[0]}/{entry['name']}"
    for rest in (1, 5, 20, 60, 180, None):
        try:
            data = fetch_zip_member(url, member, entry["offset"], entry["size"])
            break
        except OSError:
            if rest is None:
                raise
            time.sleep(rest)
    if hashlib.sha256(data).hexdigest() != entry["sha256"]:
        raise CorpusError(f"checksum of {entry['name']} does not match the manifest")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return len(data)


def _wanted(false_alarms, also):
    """The splits that are needed: the count and SLR83 only for who asks, because their speech is large."""
    apart = {"false_alarms": false_alarms} | dict.fromkeys(vctk(SLR83)["splits"], False)
    return [s for s in _splits() if s in also or apart.get(s, True)]


def fetch_vctk(false_alarms=False, slr83=False):
    names = _wanted(false_alarms, vctk(SLR83)["splits"] if slr83 else ())
    files = [e for split in names for e in _splits()[split]]
    with ThreadPoolExecutor(8) as pool:
        got = sum(pool.map(_fetch_vctk, [e for e in files if "archive" not in e]))
    # That server refuses when it is asked for much at once.
    got += sum(_fetch_vctk(e) for e in files if "archive" in e)
    return {"files": len(files), "downloaded_mb": round(got / 1e6, 1)}


def fetch_plc_challenge(archive=None):
    """The clean references of the PLC Challenge blind set, 233 MB. Only the listed clips are kept."""
    m = plc_challenge()
    want = {f"X_CleanReference/{e['name']}": e for split in m["splits"].values() for e in split}
    target = data_dir() / "plc-challenge"
    if all(_sha(target / e["name"]) == e["sha256"] for e in want.values()):
        return {"files": len(want), "downloaded_mb": 0}
    blob = Path(archive).read_bytes() if archive else _get(m["url"])
    if hashlib.sha256(blob).hexdigest() != m["sha256"]:
        raise CorpusError("checksum of the PLC Challenge archive does not match the manifest")
    target.mkdir(parents=True, exist_ok=True)
    with tarfile.open(fileobj=io.BytesIO(blob)) as tar:
        for info in tar:
            if info.name in want and info.isfile():
                data = tar.extractfile(info).read()
                if hashlib.sha256(data).hexdigest() != want[info.name]["sha256"]:
                    raise CorpusError(f"checksum of {info.name} does not match the manifest")
                (target / want[info.name]["name"]).write_bytes(data)
    return {"files": len(want), "downloaded_mb": round(len(blob) / 1e6, 1)}


def _sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else None


@functools.cache
def verify(false_alarms=False, also=()):
    """Check every file against the manifests. Cached per process, takes about a second. `also`: splits of SLR83."""
    names = _wanted(false_alarms, also)
    entries = [(_path(e), e) for s in names for e in _splits()[s]]
    entries += [(data_dir() / "plc-challenge" / e["name"], e) for s in plc_challenge()["splits"].values() for e in s]
    with ThreadPoolExecutor(8) as pool:
        hashes = list(pool.map(lambda pe: _sha(pe[0]), entries))
    bad = [e["name"] for h, (_, e) in zip(hashes, entries, strict=True) if h != e["sha256"]]
    if bad:
        how = "harness fetch --false-alarms" if false_alarms else "harness fetch"
        how += " --slr83" if set(also) & set(vctk(SLR83)["splits"]) else ""
        raise CorpusError(f"{len(bad)} speech files missing or changed, first {bad[0]}. Run: {how}")
    return len(entries)


def load_vctk(entry):
    """The only way to the sound of a sentence. What is kept for another command stays closed, whoever asks."""
    from . import closed

    closed.may_be_heard([entry["name"]])
    x, sr = sf.read(_path(entry), dtype="float64")
    if sr != SR or x.ndim != 1:
        raise CorpusError(f"{entry['name']} is not 48 kHz mono")
    return x


def only_in(name):
    """The entries of one list, as it is in the manifest."""
    return _splits()[name]


def splits(name):
    """The split "false_alarms" also takes the sentences in "evaluation": together 10 hours."""
    return [*_splits()["evaluation"], *_splits()[name]] if name == "false_alarms" else _splits()[name]


@functools.cache
def _by_speaker(split):
    out = {}
    for e in splits(split):
        out.setdefault(e["name"].split("_")[0], []).append(e)
    return out


def utterances(split, speaker=None):
    """Entries of one split, in manifest order. See corpus/make_manifest.py for what each split is for."""
    return _by_speaker(split)[speaker] if speaker else splits(split)


def speakers(split):
    return list(_by_speaker(split))


@functools.cache
def _by_name():
    return {e["name"]: e for split in _splits().values() for e in split}


def entry(name):
    return _by_name()[name]


def load_plc_challenge(entry):
    x, sr = sf.read(data_dir() / "plc-challenge" / entry["name"], dtype="float64")
    if sr != 16000:
        raise CorpusError(f"{entry['name']} is not 16 kHz")
    return x if x.ndim == 1 else np.mean(x, 1)
