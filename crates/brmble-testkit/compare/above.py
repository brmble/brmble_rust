"""How far the sound above 8 kHz is from the original, by the page above-8-khz.md. That page has the rule and the reasons.

    python above.py SPEECH.wav FRAMES.json SOUND.wav OUT.json

SPEECH.wav has SPEECH.json next to it, see speech.py. FRAMES.json and SOUND.wav are what the example `loud` wrote. OUT.json
gets for each band and speaker the sums of L, S, T and of S in pieces of 500 Hz, and how many frames that are."""

import json
import sys
from pathlib import Path

import numpy as np
import soundfile as sf

SR, FRAME, WINDOW = 48000, 480, 960
STEP = SR / WINDOW
BANDS = {
    "8-12": [8000, 9000, 10000, 11000, 12000],
    "12-16": [12000, 13350, 14650, 16000],
    "16-20": [16000, 18000, 20000],
}
FINE = 500
# The original is so many times louder than the noise, which is 10 dB.
STANDS_OUT = 10
# Frames without speech that a speaker needs to have a noise of his own.
ENOUGH_NOISE = 100
# So many exact zeros in a row were added by us, and have no noise. It is 1 ms.
ZEROS = 48
FAR_OFF = 6
MEASURES = ["L", "S", "T", "fine", "frames"]


def powers(sound, edges):
    """For each frame of 10 ms the power between each two of the edges, which are in Hz."""
    steps = [round(edge / STEP) for edge in edges]
    window = 0.5 - 0.5 * np.cos(2 * np.pi * np.arange(WINDOW) / WINDOW)
    padded = np.pad(np.asarray(sound, float), ((WINDOW - FRAME) // 2, WINDOW))
    found = np.empty((len(sound) // FRAME, len(steps) - 1))
    for numbers in np.array_split(np.arange(len(found)), len(found) // 4096 + 1):
        pieces = padded[numbers[:, None] * FRAME + np.arange(WINDOW)] * window
        spectrum = np.abs(np.fft.rfft(pieces)) ** 2
        found[numbers] = np.add.reduceat(spectrum[:, : steps[-1]], steps[:-1], axis=1)
    return found


def fine(edges):
    return list(range(edges[0], edges[-1] + 1, FINE))


def near_zeros(sound):
    """Which frames have a row of ZEROS in their window, or within 10 ms of it."""
    edges = np.flatnonzero(np.diff(np.concatenate([[False], np.asarray(sound) == 0, [False]])))
    inside = np.zeros(len(sound) + 1, int)
    for start, end in edges.reshape(-1, 2):
        if end - start >= ZEROS:
            inside[start:end] = 1
    before = np.concatenate([[0], np.cumsum(inside)])
    first = np.arange(len(sound) // FRAME) * FRAME - (WINDOW - FRAME) // 2 - FRAME
    from_, to = (np.clip(place, 0, len(sound)) for place in (first, first + WINDOW + 2 * FRAME))
    return before[to] > before[from_]


class Original:
    """What was said: which frames count, and how loud the noise of each speaker is."""

    def __init__(self, sound, clips, sent):
        """`sent` are the numbers of the frames that were sent."""
        count = len(sound) // FRAME
        self.speakers = sorted({clip["speaker"] for clip in clips})
        # For each frame whose clip it is in, or -1.
        self.who = np.full(count, -1)
        numbers = np.arange(count)
        for clip in clips:
            inside = (numbers >= clip["start_s"] * 100) & (numbers <= clip["end_s"] * 100)
            self.who[inside] = self.speakers.index(clip["speaker"])
        self.sent = np.isin(numbers, sent)
        self.quiet = (self.who >= 0) & ~self.sent & ~near_zeros(sound)
        # How many frames of noise each speaker has, and who has enough of his own.
        self.noises = np.bincount(self.who[self.quiet], minlength=len(self.speakers))
        self.has_noise = self.noises >= ENOUGH_NOISE
        if not self.has_noise.any():
            raise ValueError("nobody has enough frames without speech")
        self.bands = {name: self.band(sound, edges) for name, edges in BANDS.items()}

    def band(self, sound, edges):
        wide, narrow = powers(sound, edges), powers(sound, fine(edges))
        noises = [self.noise(found) for found in (wide, narrow)]
        # Each frame gets the noise of its speaker. Those outside the clips never count.
        noises = [noise[self.who] for noise in noises]
        stands_out = wide.sum(axis=1) >= STANDS_OUT * noises[0].sum(axis=1)
        return (wide, noises[0]), (narrow, noises[1]), self.sent & (self.who >= 0) & stands_out

    def noise(self, found):
        """The mean power for each speaker and piece. Who has too little gets the median of the others."""
        means = np.array([
            found[self.quiet & (self.who == speaker)].mean(axis=0) if enough else np.full(found.shape[1], np.nan)
            for speaker, enough in enumerate(self.has_noise)
        ])
        means[~self.has_noise] = np.nanmedian(means, axis=0)
        return means

    def compare(self, heard):
        """For each band and speaker the sums of MEASURES."""
        result = {}
        for name, (wide, narrow, counts) in self.bands.items():
            (level, shape), (_, detail) = (
                off(powers(heard, edges), *original)
                for edges, original in ((BANDS[name], wide), (fine(BANDS[name]), narrow))
            )
            each = np.stack([level, shape, level > FAR_OFF, detail, np.ones(len(level))], axis=1)
            result[name] = {
                speaker: each[counts & (self.who == number)].sum(axis=0).tolist()
                for number, speaker in enumerate(self.speakers)
            }
        return result


def off(heard, original, noise):
    """In dB for each frame: how far the level is off, and the root of the mean square over the pieces."""
    level = 10 * np.log10((heard + noise).sum(axis=1) / (original + noise).sum(axis=1))
    pieces = 10 * np.log10((heard + noise) / (original + noise))
    return np.abs(level), np.sqrt((pieces**2).mean(axis=1))


def read(speech, frames):
    """The original of a file of `loud`."""
    sound, rate = sf.read(speech)
    if rate != SR:
        sys.exit(f"{speech} is not 48 kHz")
    clips = json.loads(Path(speech).with_suffix(".json").read_text(encoding="utf-8"))["clips"]
    rows = json.loads(Path(frames).read_text(encoding="utf-8"))
    return Original(sound, clips, [row[0] for row in rows if row[4]])


def main():
    if len(sys.argv) != 5:
        sys.exit(__doc__)
    speech, frames, sound, out = sys.argv[1:]
    original = read(speech, frames)
    heard = sf.read(sound, always_2d=True)[0][:, 0]
    # The end was moved to the front by the delay of the coder.
    heard = np.pad(heard, (0, WINDOW))[: len(original.who) * FRAME]
    found = {"measures": MEASURES, "bands": original.compare(heard)}
    Path(out).write_text(json.dumps(found, indent=1) + "\n", encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
