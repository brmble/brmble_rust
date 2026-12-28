"""Does the model of Mumble's microphone give the sound that is in recordings of official Mumble?

    python mumble_proof.py reach PROGRAM SPEECH
    python mumble_proof.py check PROGRAM RECORDINGS [SPEAKER...]
    python mumble_proof.py prove PROGRAM RECORDINGS TEXT [SPEAKER...]

PROGRAM is the example `mumble_microphone`, SPEECH comes from `score.py prepare`, and RECORDINGS has what the rig
recorded: `default_calibration_*` and `tuned_calibration_*`. Nothing is recorded here.

The model gets the left channel of a recording, which is what the microphone gave. Behind it comes Opus as Mumble
sets it. The result has to be as loud as the right channel in every 10 ms. Three things are not known and are searched:
which frame of 10 ms begins a packet, the delay, and how long the client was open before the recording. The last one
only in the 100 ms after the time in the logs. Where the frames begin follows from the rig.

The rule was fixed before the first recording was opened. `reach` is where it comes from: the model against itself with
the last bit of one in ten samples changed, and against models that are wrong. The sound itself is no good for this,
because Opus makes another packet of the smallest change.

`check` comes before `prove`. It judges recordings that the model makes itself, from the microphone of text 0. Those
with the suppression of default Mumble have to pass, and those with another one have to fail. TEXT 1 decides: nothing of
those recordings was opened while this was made. Text 0 is only reported.
"""

import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np
import soundfile as sf
from brmble_harness import opus, rig

SR, FRAME = 48_000, 480
# The rule, for each recording of default Mumble: of the pieces of 10 ms, 90% are at most so many dB louder or softer
# than in the recording. Soft pieces are those where the microphone is below SOFT: there suppression does the most.
# With another noise suppression in the model it must not be so, or this would not notice a wrong model.
LOUD_DB, SOFT_DB = 1.0, 2.0
SOFT, SILENT = -60.0, -90.0  # dBFS. Digital silence is not compared
# {settings: (suppression, samples in a block of the sound device)}. The recorder and Mumble both begin with a block of
# the device, and frames follow each other without a gap. So the frames of Mumble begin at a whole number of blocks in
# the recording: with 10 ms that is always 0. Default Mumble makes the blocks 10 ms and tuned Mumble 0.5 ms: see the
# latency in `source-outputs.txt` next to each recording. This does not hold for recordings since 538d6c5 (2026-12-27),
# because the rig now makes the blocks 0.5 ms for everybody.
VARIANTS = {"default": ("speex", FRAME), "tuned": ("off", 24)}
FIRST = 8 * SR  # the search for the delay only looks at the first seconds
SEARCH, BEFORE = SR, int(0.3 * SR)  # and compares one second of loud speech, after what the encoder hears before it
# How many frames the client was open before the recording is only searched from the number in the logs to so many more.
# The logs say when the rig had waited enough, and the recorder starts a little later. Each number has to be tried on
# the whole recording. Speex makes up its idea of the noise in rounds, which get longer after 100 and 1000 frames. So
# one that is three frames off can be as wrong as any other, and one that is a round off is right at first and wrong
# later.
LATER = 10


def model(program, sound, noise, empty=(500, 501), places=(0, 1), part=None):
    """What the encoder of Mumble gets: one row for each number of empty frames and each place."""
    start, end = part or (0, len(sound))
    with tempfile.TemporaryDirectory() as folder:
        given, got = Path(folder) / "in.f32", Path(folder) / "out.s16"
        np.asarray(sound, "<f4").tofile(given)
        ranges = ["..".join(map(str, numbers)) for numbers in (empty, places)]
        subprocess.run([program, given, got, noise, *ranges, str(start), str(end)], check=True)
        return np.fromfile(got, "<i2").reshape(-1, end - start) / 32768


def level(x):
    """dBFS of each 10 ms."""
    n = len(x) // FRAME * FRAME
    return 10 * np.log10(np.mean(x[:n].reshape(-1, FRAME) ** 2, 1) + 1e-10)


def off_by(rec, ref, sound, codec):
    """(loud, soft): how many dB 90% of the pieces are off at most. All three begin at the same moment, and with a
    packet."""
    late = opus.lookahead(codec[0])
    given = level(np.concatenate([np.zeros(late), ref])[: len(ref)])
    n = min(len(rec), len(ref), len(sound)) // FRAME
    d = np.abs(level(rec)[:n] - level(opus.roundtrip(sound, *codec))[:n])
    given = given[:n]
    parts = (given >= SOFT, (given < SOFT) & (given > SILENT))
    return tuple(float(np.percentile(d[part], 90)) for part in parts)


def is_right(found):
    return found[0] <= LOUD_DB and found[1] <= SOFT_DB


def likeness(long, short):
    """How well `short` fits at each place in `long`, 1 if it is the same."""
    room, n = len(long) - len(short), len(long) + len(short)
    fits = np.fft.irfft(np.fft.rfft(long, n) * np.fft.rfft(short, n).conj(), n)[:room]
    power = np.concatenate([[0], np.cumsum(long**2)])
    return fits / np.sqrt((power[len(short) :][:room] - power[:room]) * np.sum(short**2) + 1e-12)


def fit(program, ref, rec, variant, opened):
    """(first sample of a packet, place, empty frames, delay). `opened` is how many empty frames there are at least."""
    (noise, block), codec = VARIANTS[variant], rig.codec(variant)
    # Each recording begins with a chirp, which is louder than speech and says nothing about the rest.
    start = int(np.flatnonzero(ref)[0]) + SR // 2
    at = max(range(start, FIRST - SEARCH, FRAME), key=lambda n: np.sum(ref[n : n + SEARCH] ** 2))
    low = at - BEFORE - 2 * FRAME
    halves = SR * codec[1] // 1000 // FRAME  # frames in a packet

    def heard(place):
        row = model(program, ref, noise, (opened, opened + 1), (place, place + 1), (low, at + SEARCH))[0]
        start = (-place - low) % FRAME
        return opus.roundtrip(row[start:], *codec)[at - low - start :][:SEARCH]

    lag = int(np.argmax(likeness(rec[at : at + SEARCH + SR // 2], heard(0))))
    if noise == "off":
        # How long the client was open does not matter: the volume control has forgotten it.
        want = rec[at + lag : at + lag + SEARCH]
        place = min(range(0, FRAME, block), key=lambda place: np.sum((want - heard(place)) ** 2))
        return -place % FRAME, place, opened, lag
    assert block == FRAME and halves == 2
    best = (np.inf,)
    for empty, row in enumerate(model(program, ref, noise, (opened, opened + LATER + 1)), opened):
        for first in (0, FRAME):
            best = min(best, (sum(off_by(rec[first + lag :], ref[first:], row[first:], codec)), first, empty))
    _, first, empty = best
    return first, 0, empty, lag


def follow(rec, sound, codec):
    """`rec`, but with the delay of each second that fits best. Only for `tuned`: its jitter buffer is so small that the
    delay changes during a call. For `default`, which decides, one delay has to be right for everything."""
    heard, parts = opus.roundtrip(sound, *codec), []
    rec = np.pad(rec, 2 * FRAME)
    for n in range(0, len(heard) - SR, SR):
        tries = [rec[n + shift :][:SR] for shift in range(0, 5 * FRAME, FRAME)]
        parts.append(min(tries, key=lambda x: np.sum((x - heard[n : n + SR][: len(x)]) ** 2)))
    return np.concatenate(parts)


def judge(program, ref, rec, variant, opened):
    """Whether the recording is what the model gives, and with another suppression is not: (answer, what was found)"""
    (noise, _), codec = VARIANTS[variant], rig.codec(variant)
    first, place, empty, shift = fit(program, ref, rec, variant, opened)
    found = {}
    for other in ("speex", "off", "rnnoise"):
        sound = model(program, ref, other, (empty, empty + 1), (place, place + 1))[0]
        heard = rec[first + shift :]
        if variant == "tuned":
            heard = follow(heard, sound[first:], codec)
        found[other] = off_by(heard, ref[first:], sound[first:], codec)
    right = found.pop(noise)
    passes = is_right(right) and not any(map(is_right, found.values()))
    others = ", ".join(f"with {k} {v[0]:.1f} and {v[1]:.1f}" for k, v in found.items())
    where = f"place {place}, packet {first}, {empty} frames before, delay {shift / 48:.2f} ms"
    return passes, f"{right[0]:.2f} and {right[1]:.2f} dB, {others}: {'yes' if passes else 'NO'} ({where}"


def recordings(folder, variant, text, speakers):
    for path in sorted(Path(folder).glob(f"{variant}_calibration_*.{text}_r1")):
        name = path.name.split("_")[2].split(".")[0]
        if not speakers or name in speakers:
            yield name, sorted(path.glob("try*"))[-1]


def logged(path):
    """How many frames the client was open before the recording, by its log and that of the server. The rig waits `warm`
    seconds after both clients are in."""

    def moment(line):
        hours, minutes, seconds = re.search(r" (\d\d):(\d\d):(\d\d\.\d+) ", line).groups()
        return 3600 * int(hours) + 60 * int(minutes) + float(seconds)

    def lines(name, text):
        return [moment(x) for x in (path / name).read_text(errors="replace").splitlines() if text in x]

    ready = max(lines("server.log", "Authenticated")) + json.loads((path / "run.json").read_text())["warm"]
    return round(100 * (ready - lines("A.log", "Initialized mixer for")[0]))


def prove(program, folder, text, speakers):
    good = []
    for variant, (noise, _) in VARIANTS.items():
        print(f"{variant}, text {text}, noise suppression {noise}. 90% of the pieces are at most so far off:")
        for name, path in recordings(folder, variant, text, speakers):
            ref, rec = sf.read(path / "rec.wav", dtype="float64")[0].T
            opened = logged(path)
            passes, found = judge(program, ref, rec, variant, opened)
            if variant == "default":
                good.append(passes)
            print(f"  {name}: {found}, {opened} by the log)", flush=True)
    right = bool(good) and all(good)
    print(f"{sum(good)} of {len(good)}. " + ("The model is right." if right else "So there is no comparison."))
    return right


def check(program, folder, speakers):
    """Recordings that the model makes itself. The place is fixed, and what is searched is random."""
    good = []
    codec = rig.codec("default")
    for name, path in recordings(folder, "default", 0, speakers):
        ref = sf.read(path / "rec.wav", dtype="float64")[0].T[0]
        rng = np.random.default_rng(int(name[1:]))
        for made in ("speex", "off", "rnnoise"):
            first, empty, lag = FRAME * int(rng.integers(2)), int(rng.integers(20, 450)), int(rng.integers(2000, 12000))
            sent = model(program, ref, made, (empty, empty + 1))[0]
            sent += (rng.random(len(sent)) < 0.1) * rng.choice([-1, 1], len(sent)) / 32768
            rec = np.concatenate([np.zeros(first + lag), opus.roundtrip(sent[first:], *codec)])[: len(ref)]
            passes, found = judge(program, ref, rec, "default", empty - int(rng.integers(LATER + 1)))
            good.append(passes == (made == "speex"))
            text = f"made with {made}, packet {first}, {empty} frames before, delay {lag / 48:.2f} ms"
            print(f"  {name}, {text}: {found}), {'as it should' if good[-1] else 'WRONG'}", flush=True)
    print(f"{sum(good)} of {len(good)} as they should.")
    return bool(good) and all(good)


def reach(program, folder):
    rng = np.random.default_rng(1)
    print("90% of the pieces are off by at most, loud and soft, in dB")
    for speaker in sorted(Path(folder).iterdir()):
        sound = np.concatenate([np.fromfile(f, "<f4") for f in sorted(speaker.iterdir())[:10]])
        for variant, (noise, _) in VARIANTS.items():
            codec = rig.codec(variant)
            sent = model(program, sound, noise)[0]
            rec = opus.roundtrip(sent, *codec)
            bits = sent + (rng.random(len(sent)) < 0.1) * rng.choice([-1, 1], len(sent)) / 32768
            tries = {"last bits": bits, "1 dB louder": sent * 10**0.05}
            tries["open for 4 s more"] = model(program, sound, noise, (900, 901))[0]
            tries |= {k: model(program, sound, k)[0] for k in ("speex", "off", "rnnoise") if k != noise}
            found = {k: off_by(rec, sound, y, codec) for k, y in tries.items()}
            text = ", ".join(f"{k} {a:.1f} {b:.1f}{'' if is_right((a, b)) else ' x'}" for k, (a, b) in found.items())
            print(f"  {speaker.name}, {variant}: {text}", flush=True)


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["reach", program, folder]:
            reach(program, folder)
        case ["check", program, folder, *speakers]:
            sys.exit(not check(program, folder, speakers))
        case ["prove", program, folder, text, *speakers]:
            sys.exit(not prove(program, folder, int(text), speakers))
        case _:
            sys.exit(__doc__)
