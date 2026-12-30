"""Draw the speakers and lines of the next rehearsals from SLR83, by the rule in docs/research/03, section 8.4, H.

usage: uv run python corpus/make_slr83.py FOLDER          the draw, from names, texts and sizes. Fetches no sound
       uv run python corpus/make_slr83.py FOLDER --second-check  lines for the speakers who were for checks and not used
       uv run python corpus/make_slr83.py FOLDER --files  fetches the files of the lists and adds their SHA-256

FOLDER is where everything from the web comes. The draw happens once: a second one is an owner decision. What the rule
leaves open and is fixed here, before the draw: one random.Random(20261230) decides everything, in the order in which
this file asks it, and the speakers of a list stand in a shuffled order. Otherwise the four talkers of a mix would come
from one archive.

The second check was agreed on 2026-12-30, after the first one had failed. It leaves nothing to choose: the draw is done
again from its beginning, has to give the lists that are committed, and goes on with the same random numbers.
"""

import csv
import hashlib
import io
import json
import random
import re
import struct
import sys
import time
import zipfile
import zlib
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import soundfile as sf

from brmble_harness import material
from brmble_harness.corpus import MANIFESTS, _get, fetch_zip_member

URL = "https://www.openslr.org/resources/83"
ACCENTS = {"ir": "irish", "mi": "midlands", "no": "northern", "sc": "scottish", "so": "southern", "we": "welsh"}
MANIFEST = MANIFESTS / "slr83.json"
SEED = 20261230
SPEAKERS, OUTSIDE_WALES = 120, 101
LISTS, IN_A_LIST, PIECES = ("rehearsal-3", "rehearsal-4", "rehearsal-5"), 30, 4
CHECK, SECOND_CHECK, CHECK_PIECES, FEWEST = "check", "check-2", 12, 96
HEADER = 44  # bytes before the samples of a plain wav file. Every file that is fetched is held against this


class Remote(io.RawIOBase):
    """A file on the server, read in ranges, so that `zipfile` can read the directory of an archive."""

    def __init__(self, url, size):
        self.url, self.size, self.at = url, size, 0

    def readable(self):
        return True

    def seekable(self):
        return True

    def tell(self):
        return self.at

    def seek(self, offset, whence=0):
        self.at = offset + (0, self.at, self.size)[whence]
        return self.at

    def readinto(self, into):
        n = min(len(into), self.size - self.at)
        if n <= 0:
            return 0
        into[:n] = _get(self.url, self.at, self.at + n - 1)
        self.at += n
        return n


def size_of(url):
    import urllib.request

    request = urllib.request.Request(url, method="HEAD", headers={"User-Agent": "corpus-fetch/1.0"})
    with urllib.request.urlopen(request, timeout=60) as f:
        return int(f.headers["Content-Length"])


def archive(speaker):
    """The archive of a speaker such as "sof02484"."""
    return f"{ACCENTS[speaker[:2]]}_english_{'female' if speaker[2] == 'f' else 'male'}"


def local(name):
    """The harness wants everything before the first "_" to be the speaker. "sof_02484_0123" becomes "sof02484_0123"."""
    return name.replace("_", "", 1)


def plain(text):
    return " ".join(re.findall(r"[a-z0-9']+", text.lower()))


def index(folder):
    """{speaker: {file: text}} from the index of the whole collection."""
    path = folder / "line_index_all.csv"
    if not path.exists():
        path.write_bytes(_get(f"{URL}/{path.name}"))
    out = {}
    for _, name, text in csv.reader(path.read_text(encoding="utf-8").splitlines(), skipinitialspace=True):
        out.setdefault(local(name.strip()).split("_")[0], {})[local(name.strip()) + ".wav"] = plain(text)
    return out


def directory(name):
    """What the archive says about its files: {file: where, how large, and its CRC-32}. No sound is read."""
    url = f"{URL}/{name}.zip"
    with zipfile.ZipFile(io.BufferedReader(Remote(url, size_of(url)), 1 << 20)) as z:
        infos = [i for i in z.infolist() if i.filename.endswith(".wav")]
    if wrong := [i.filename for i in infos if i.compress_type != zipfile.ZIP_DEFLATED or (i.file_size - HEADER) % 2]:
        sys.exit(f"{name}: {len(wrong)} files are packed in an unknown way, first {wrong[0]}")
    return {
        local(i.filename.split("/")[-1]): {
            "name": local(i.filename.split("/")[-1]),
            "archive": name,
            "offset": i.header_offset,
            "size": i.compress_size,
            "samples": (i.file_size - HEADER) // 2,
            "crc32": f"{i.CRC:08x}",
        }
        for i in infos
    }


def deal(speakers, rng):
    """({list: speakers}, speakers of the check) out of [(speaker, archive)], steps 3 to 6 of the rule."""
    by_archive = {}
    for s in sorted(speakers):
        by_archive.setdefault(archive(s), []).append(s)
    order = []
    for name in sorted(by_archive, key=lambda n: (n.endswith("_male"), n)):
        rng.shuffle(by_archive[name])
        order += by_archive[name]
    n, c = len(order), len(order) - len(LISTS) * IN_A_LIST
    checks = [s for i, s in enumerate(order) if (i + 1) * c // n > i * c // n]
    rest = [s for s in order if s not in checks]
    lists = [rest[k :: len(LISTS)] for k in range(len(LISTS))]
    rng.shuffle(lists)
    for those in lists:
        rng.shuffle(those)
    women, men = ([s for s in checks if (s[2] == "f") == female] for female in (True, False))
    rng.shuffle(women)
    rng.shuffle(men)
    chosen = women[:3] + men[: 6 - len(women[:3])]
    return dict(zip(LISTS, lists, strict=True)), chosen, [s for s in checks if s not in chosen]


def lines(split, speakers, number, texts, files, rng):
    """Step 7: the lines of every speaker in one list, without a text that somebody before has."""
    said, out = set(), []
    for s in speakers:
        names, known = sorted(texts[s]), []
        rng.shuffle(names)
        for n in names:
            if material.pieces_in(split, s, known) >= number:
                break
            if texts[s][n] not in said:
                said.add(texts[s][n])
                known.append(files[n])
        if (got := material.pieces_in(split, s, known)) < number:
            sys.exit(f"{s} in {split} has {got} pieces and not {number}. Nothing is drawn.")
        out += known
    return out


def draw(folder):
    if MANIFEST.exists():
        sys.exit("The lists are drawn already. A second draw is an owner decision.")
    write(_draw(folder)[0])


def draw_second_check(folder):
    """12 pieces of each speaker who was for checks and was not used. No new choice, see the top of this file."""
    known = json.loads(MANIFEST.read_text())["splits"]
    if SECOND_CHECK in known:
        sys.exit("The second check is drawn already.")
    splits, unused, texts, files, rng = _draw(folder)
    if {k: [e["name"] for e in v] for k, v in splits.items()} != {k: [e["name"] for e in v] for k, v in known.items()}:
        sys.exit("The first draw does not come out as it is committed. Nothing is drawn.")
    entries = lines(SECOND_CHECK, unused, CHECK_PIECES, texts, files, rng)
    print(f"{SECOND_CHECK}: {', '.join(unused)}: {len(entries)} lines, {sum(e['size'] for e in entries) / 1e6:.0f} MB")
    write(known | {SECOND_CHECK: entries})


def _draw(folder):
    """(the lists and the check, who was not used, and what a draw goes on with: texts, files, random numbers)"""
    texts = index(folder)
    away = [s for s in texts if archive(s).startswith("welsh")]
    if len(texts) != SPEAKERS or len(texts) - len(away) != OUTSIDE_WALES:
        sys.exit(f"{len(texts)} speakers, {len(away)} of them Welsh. Nothing is drawn.")
    texts = {s: t for s, t in texts.items() if s not in away}
    names = sorted({archive(s) for s in texts})
    with ThreadPoolExecutor(2) as pool:
        files = {n: e for got in pool.map(directory, names) for n, e in got.items()}
    if missing := [n for t in texts.values() for n in t if n not in files]:
        sys.exit(f"{len(missing)} lines of the index are in no archive, first {missing[0]}. Nothing is drawn.")
    enough = [
        s for s, t in texts.items() if material.pieces_in(CHECK, s, [files[n] for n in sorted(t)]) >= CHECK_PIECES
    ]
    print(f"{len(enough)} of {len(texts)} speakers have {CHECK_PIECES} pieces")
    if len(enough) < FEWEST:
        sys.exit("That is too few. Nothing is drawn.")

    rng = random.Random(SEED)
    lists, checks, unused = deal(enough, rng)
    splits = {k: lines(k, those, PIECES, texts, files, rng) for k, those in lists.items()}
    splits[CHECK] = lines(CHECK, checks, CHECK_PIECES, texts, files, rng)
    for k, entries in splits.items():
        those = list(dict.fromkeys(e["name"].split("_")[0] for e in entries))
        sorts = dict(sorted(Counter(s[:3] for s in those).items()))
        print(f"{k}: {len(those)} speakers {sorts}, {len(entries)} lines, "
              f"{sum(e['size'] for e in entries) / 1e6:.0f} MB")  # fmt: skip
    print(f"not used: {', '.join(unused)}; left out: {', '.join(sorted(set(texts) - set(enough))) or 'nobody'}")
    return splits, unused, texts, files, rng


def politely(*what):
    """One file after the other. The server says 503 when it is asked too much, and then it gets a rest."""
    for rest in (5, 20, 60, 180, None):
        try:
            return fetch_zip_member(*what)
        except OSError as e:
            if rest is None:
                raise
            print(f"{e}: waiting {rest} s", flush=True)
            time.sleep(rest)


def fetch(folder):
    """The files of all lists. They are held against the draw and get their SHA-256. Nobody measures or hears them."""
    manifest = json.loads(MANIFEST.read_text())

    def one(entry):
        path = folder / "wav" / entry["name"]
        if not path.exists():
            member = entry["name"][:3] + "_" + entry["name"][3:]
            data = politely(f"{URL}/{entry['archive']}.zip", member, entry["offset"], entry["size"])
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        data = path.read_bytes()
        about = sf.info(io.BytesIO(data))
        if (
            f"{zlib.crc32(data):08x}" != entry["crc32"]
            or (about.samplerate, about.channels, about.subtype, about.frames) != (48000, 1, "PCM_16", entry["samples"])
            or data[36:40] != b"data"
            or struct.unpack_from("<I", data, 40)[0] != 2 * entry["samples"]
        ):
            sys.exit(f"{entry['name']} is not what the archive said: {about}")
        digest = hashlib.sha256(data).hexdigest()
        if entry.get("sha256", digest) != digest:
            sys.exit(f"{entry['name']} has changed")
        return entry | {"sha256": digest}

    splits = {k: [one(e) for e in those] for k, those in manifest["splits"].items()}
    write(splits)
    print({k: len(v) for k, v in splits.items()})


def write(splits):
    about = {
        "title": "Crowdsourced high-quality UK and Ireland English Dialect speech data set (SLR83), selected lines",
        "page": "https://www.openslr.org/83/",
        "licence": "CC BY-SA 4.0, stated on that page and in its file LICENSE (read 2026-12-29)",
        "attribution": "Isin Demirsahin, Oddur Kjartansson, Alexander Gutkin and Clara Rivera, Open-source "
        "Multi-speaker Corpora of the English Accents in the British Isles, LREC 2020. Copyright "
        "2018, 2019 Google, Inc.",
        "url": URL,
        "names": "as in the archive, without the first underscore",
        "splits": splits,
    }
    text = json.dumps(about, indent=1)
    MANIFEST.write_text(re.sub(r"\n   +|\n  (?=\})", " ", text) + "\n", newline="\n")


if __name__ == "__main__":
    what = {"--files": fetch, "--second-check": draw_second_check}
    next((f for name, f in what.items() if name in sys.argv[2:]), draw)(Path(sys.argv[1]))
