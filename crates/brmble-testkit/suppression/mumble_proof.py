"""Does the model of Mumble's microphone give the sound that is in recordings of official Mumble?

    python mumble_proof.py reach PROGRAM SPEECH
    python mumble_proof.py prove PROGRAM RECORDINGS [SPEAKER...]

PROGRAM is the example `mumble_microphone`, SPEECH comes from `score.py prepare`, and RECORDINGS has what the rig
recorded: `default_calibration_*` and `tuned_calibration_*`. Nothing is recorded here.

The model gets the left channel of a recording, which is what the microphone gave. Behind it comes Opus as Mumble
sets it. The result has to be as loud as the right channel in every 10 ms. Four things are not known and are searched
in the first seconds: where the frames of 10 ms begin, which of them begins a packet, the delay, and how long the
client was open before the recording. Everything after that is one comparison of the whole recording.

The rule was fixed before the first recording was opened. `reach` is where it comes from: the model against itself with
the last bit of one in ten samples changed, and against models that are wrong. The sound itself is no good for this,
because Opus makes another packet of the smallest change.
"""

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
VARIANTS = {"default": "speex", "tuned": "off"}
FIRST = 8 * SR  # the search for the place only looks at the first seconds
SEARCH, BEFORE = SR, int(0.3 * SR)  # and compares one second of loud speech, after what the encoder hears before it
# The rig starts to record 2 to 5 s after both clients are in, and Mumble starts its microphone about 1.3 s after that
# (its log). So there are at most about 400 empty frames before it. Each number has to be tried on the whole recording:
# Speex makes up its idea of the noise in rounds, which get longer after 100 and 1000 frames. So one that is three
# frames off can be as wrong as any other, and one that is a round off is right at first and wrong later.
OPEN = 500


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


def fit(program, ref, rec, noise, codec):
    """(first sample of a packet, place, empty frames, delay)"""
    # Each recording begins with a chirp, which is louder than speech and says nothing about the rest.
    start = int(np.flatnonzero(ref)[0]) + SR // 2
    at = max(range(start, FIRST - SEARCH, FRAME), key=lambda n: np.sum(ref[n : n + SEARCH] ** 2))
    low = at - BEFORE - 2 * FRAME
    packet = SR * codec[1] // 1000

    def heard(row, place, half):
        start = (-place - low) % FRAME + half * FRAME
        return opus.roundtrip(row[start:], *codec)[at - low - start :][:SEARCH], (low + start) % packet

    empty, place = OPEN // 2, 0
    row = model(program, ref, noise, (empty, empty + 1), (0, 1), (low, at + SEARCH))[0]
    lag = int(np.argmax(likeness(rec[at : at + SEARCH + SR // 2], heard(row, 0, 0)[0])))
    likely = []
    # The best place depends a little on how long the client was open, and the other way around. So both twice.
    for _ in range(2):
        rows = model(program, ref, noise, (empty, empty + 1), (0, FRAME), (low, at + SEARCH))
        best = (np.inf,)
        for n, row in enumerate(rows):
            for half in range(packet // FRAME):
                y, begins = heard(row, n, half)
                for shift in range(lag - 1, lag + 2):
                    error = float(np.sum((rec[at + shift : at + shift + SEARCH] - y) ** 2))
                    best = min(best, (error, n, begins, shift))
        _, place, first, lag = best

        if noise == "off":
            break  # then the start does not matter: the volume control has forgotten it
        # Without Opus first, because that is fast.
        if not likely:
            want, far = level(rec[first + lag + opus.lookahead(codec[0]) :]), []
            for n in range(0, OPEN, 50):
                rows = model(program, ref, noise, (n, n + 50), (place, place + 1), (first, len(ref)))
                pairs = (level(row)[: len(want)] - want[: len(row) // FRAME] for row in rows)
                far += [np.mean(np.minimum(np.abs(pair), 10)) for pair in pairs]
            likely = [int(n) for n in np.argsort(far)[:20]]
        exact = []
        for n in likely:
            row = model(program, ref, noise, (n, n + 1), (place, place + 1), (first, len(ref)))[0]
            exact.append(sum(off_by(rec[first + lag :], ref[first:], row, codec)))
        empty = likely[int(np.argmin(exact))]
    return first, place, empty, lag


def follow(rec, sound, codec):
    """`rec`, but with the delay of each second that fits best. Only for `tuned`: its jitter buffer is so small that the
    delay changes during a call. For `default`, which decides, one delay has to be right for everything."""
    heard, parts = opus.roundtrip(sound, *codec), []
    rec = np.pad(rec, 2 * FRAME)
    for n in range(0, len(heard) - SR, SR):
        tries = [rec[n + shift :][:SR] for shift in range(0, 5 * FRAME, FRAME)]
        parts.append(min(tries, key=lambda x: np.sum((x - heard[n : n + SR][: len(x)]) ** 2)))
    return np.concatenate(parts)


def prove(program, folder, speakers):
    good = []
    for variant, noise in VARIANTS.items():
        codec = rig.codec(variant)
        print(f"{variant}, noise suppression {noise}, Opus {codec}. 90% of the pieces are at most so far off:")
        for path in sorted(Path(folder).glob(f"{variant}_calibration_*.0_r1")):
            name = path.name.split("_")[2].split(".")[0]
            if speakers and name not in speakers:
                continue
            ref, rec = sf.read(sorted(path.glob("try*"))[-1] / "rec.wav", dtype="float64")[0].T
            first, place, empty, shift = fit(program, ref, rec, noise, codec)
            found = {}
            for other in ("speex", "off", "rnnoise"):
                sound = model(program, ref, other, (empty, empty + 1), (place, place + 1))[0]
                heard = rec[first + shift :]
                if variant == "tuned":
                    heard = follow(heard, sound[first:], codec)
                found[other] = off_by(heard, ref[first:], sound[first:], codec)
            right = found.pop(noise)
            passes = is_right(right) and not any(map(is_right, found.values()))
            if variant == "default":
                good.append(passes)
            others = ", ".join(f"with {k} {v[0]:.1f} and {v[1]:.1f}" for k, v in found.items())
            print(
                f"  {name}: {right[0]:.2f} and {right[1]:.2f} dB, {others}: {'yes' if passes else 'NO'} "
                f"(place {place}, packet {first}, {empty} frames before, delay {shift / 48:.1f} ms)",
                flush=True,
            )
    right = bool(good) and all(good)
    print(f"{sum(good)} of {len(good)}. " + ("The model is right." if right else "So there is no comparison."))
    return right


def reach(program, folder):
    rng = np.random.default_rng(1)
    print("90% of the pieces are off by at most, loud and soft, in dB")
    for speaker in sorted(Path(folder).iterdir()):
        sound = np.concatenate([np.fromfile(f, "<f4") for f in sorted(speaker.iterdir())[:10]])
        for variant, noise in VARIANTS.items():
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
        case ["prove", program, folder, *speakers]:
            sys.exit(not prove(program, folder, speakers))
        case _:
            sys.exit(__doc__)
