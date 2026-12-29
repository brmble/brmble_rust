"""Gets only the losses of the validation set of the PLC Challenge of 2022, for exam_traces.py.

    python -I fetch_losses.py OUT

The set is a zip in 15 parts of together 10 GB. This reads only the pieces of it that it needs. Nothing of the archive
is written but text files with a safe name. exam_traces.py checks the hash of all of them together."""

import collections
import io
import re
import sys
import urllib.request
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

BASE = ("https://crowdsourcedatapub.blob.core.windows.net/crowdsource-data/plc_challenge_data_downloads/plc2022/split/"
        "test_train.zip.")
PART, LAST, PARTS = 734_003_200, 436_684_774, 15
SIZE = PART * (PARTS - 1) + LAST
MOST = 200_000_000
BLOCK = 1 << 16
SAFE = re.compile(r"[0-9]+_is_lost\.txt")
FOLDER = "test_train/test/lossy_signals"
THREADS = 6


class Remote(io.RawIOBase):
    """The 15 parts behind each other as one file."""

    def __init__(self):
        self.at, self.read_bytes, self.blocks = 0, 0, collections.OrderedDict()

    def seekable(self):
        return True

    def readable(self):
        return True

    def tell(self):
        return self.at

    def seek(self, offset, whence=0):
        self.at = offset + (0, self.at, SIZE)[whence]
        return self.at

    def fetch(self, start, end):
        """[start, end) of the whole."""
        parts = []
        while start < end:
            part, first = divmod(start, PART)
            last = min(end - part * PART, PART)
            request = urllib.request.Request(f"{BASE}{part + 1:03}", headers={"Range": f"bytes={first}-{last - 1}"})
            with urllib.request.urlopen(request, timeout=60) as answer:
                if answer.status != 206:
                    sys.exit(f"the server sends no part of a file: {answer.status}")
                parts.append(answer.read())
            start += last - first
        data = b"".join(parts)
        self.read_bytes += len(data)
        if self.read_bytes > MOST:
            sys.exit("more than planned, stopped")
        return data

    def read(self, count=-1):
        end = SIZE if count is None or count < 0 else min(self.at + count, SIZE)
        if end <= self.at:
            return b""
        if end - self.at > BLOCK:
            data = self.fetch(self.at, end)
        else:
            data = b""
            for block in range(self.at // BLOCK, (end - 1) // BLOCK + 1):
                if block not in self.blocks:
                    self.blocks[block] = self.fetch(block * BLOCK, min((block + 1) * BLOCK, SIZE))
                    if len(self.blocks) > 64:
                        self.blocks.popitem(last=False)
                data += self.blocks[block]
            skip = self.at % BLOCK
            data = data[skip : skip + end - self.at]
        self.at = end
        return data

    def readinto(self, buffer):
        data = self.read(len(buffer))
        buffer[: len(data)] = data
        return len(data)


def get(out, part):
    """Each thread has its own archive and every sixth file."""
    remote = Remote()
    archive = zipfile.ZipFile(remote)
    wanted = []
    for entry in archive.infolist():
        folder, _, name = entry.filename.rpartition("/")
        if folder == FOLDER and SAFE.fullmatch(name) and entry.file_size < 20_000:
            wanted.append((name, entry))
    for name, entry in wanted[part::THREADS]:
        (out / name).write_bytes(archive.read(entry))
    return remote.read_bytes


def main():
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    with ThreadPoolExecutor(THREADS) as pool:
        read = sum(pool.map(lambda part: get(out, part), range(THREADS)))
    print(f"{len(list(out.iterdir()))} files, {read / 1e6:.1f} MB read")


if __name__ == "__main__":
    main()
