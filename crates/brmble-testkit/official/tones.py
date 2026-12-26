"""A sound that survives a codec and can be recognised piece by piece: a row of tones.

usage: tones.py make FOLDER    writes tones.wav, and tones.jsonl with the same as Opus packets
       tones.py check FOLDER   looks for it in played.wav and in heard.jsonl

Only needs Python and libopus.
"""
import array
import ctypes
import json
import math
import pathlib
import sys
import wave

RATE = 48000
FRAME = RATE // 100  # 10 ms, the unit of Mumble's sequence numbers
FRAMES_PER_PACKET = 2
FREQUENCIES = [500, 700, 900, 1100, 1300, 1500, 1700, 1900, 2100, 2300]
# Every tone twice, in an order without a pattern that would also fit somewhere else.
ORDER = [0, 5, 2, 8, 1, 9, 4, 7, 3, 6, 2, 6, 0, 9, 3, 1, 8, 5, 7, 4]
FRAMES_PER_TONE = 30
LEAD_US = 1_500_000  # time for the recording to start
QUIET = 0.02  # amplitude below which a frame counts as silence
WANTED = 0.95  # part of the frames that must have the right tone at the right time

opus = ctypes.CDLL("libopus.so.0")
opus.opus_encoder_create.restype = ctypes.c_void_p
opus.opus_decoder_create.restype = ctypes.c_void_p


def make(folder):
    samples = array.array("h")
    for tone in ORDER:
        length = FRAMES_PER_TONE * FRAME
        for i in range(length):
            fade = min(1.0, i / 240, (length - i) / 240)
            samples.append(int(13000 * fade * math.sin(2 * math.pi * FREQUENCIES[tone] * i / RATE)))
    with wave.open(str(folder / "tones.wav"), "wb") as file:
        file.setparams((1, 2, RATE, 0, "NONE", ""))
        file.writeframes(samples.tobytes())

    encoder = ctypes.c_void_p(opus.opus_encoder_create(RATE, 1, 2048, None))
    opus.opus_encoder_ctl(encoder, 4002, ctypes.c_int(40000))
    size = FRAME * FRAMES_PER_PACKET
    packet = ctypes.create_string_buffer(1000)
    with open(folder / "tones.jsonl", "w", encoding="utf-8") as file:
        for start in range(0, len(samples), size):
            pcm = (ctypes.c_int16 * size)(*samples[start:start + size])
            length = opus.opus_encode(encoder, pcm, size, packet, len(packet))
            assert length > 0, length
            json.dump({
                "at_us": LEAD_US + start * 1_000_000 // RATE,
                "sequence": start // FRAME,
                "last": start + size >= len(samples),
                "opus": packet.raw[:length].hex(),
            }, file)
            file.write("\n")


def tone_of(frame):
    """Index of the loudest tone in 10 ms, or None for silence."""
    best, power = None, (QUIET * 32768 * len(frame) / 2) ** 2
    for index, frequency in enumerate(FREQUENCIES):
        step = 2 * math.pi * frequency / RATE
        real = sum(sample * math.cos(step * i) for i, sample in enumerate(frame))
        imaginary = sum(sample * math.sin(step * i) for i, sample in enumerate(frame))
        if real * real + imaginary * imaginary > power:
            best, power = index, real * real + imaginary * imaginary
    return best


def match(samples):
    """Best agreement with the row of tones at any delay, as (part of the frames, delay in ms)."""
    heard = [tone_of(samples[i:i + FRAME]) for i in range(0, len(samples) - FRAME + 1, FRAME)]
    # The frame on each side of a change of tone belongs to both.
    expected = [(at, ORDER[at // FRAMES_PER_TONE]) for at in range(len(ORDER) * FRAMES_PER_TONE)
                if 1 < at % FRAMES_PER_TONE < FRAMES_PER_TONE - 1]
    best = (0, 0)
    for delay in range(-50, len(heard)):
        right = sum(1 for at, tone in expected if 0 <= at + delay < len(heard) and heard[at + delay] == tone)
        best = max(best, (right / len(expected), delay * 10))
    return best


def decode(records):
    """Puts the packets where their sequence number says, with silence for what is missing."""
    decoder = ctypes.c_void_p(opus.opus_decoder_create(RATE, 1, None))
    first = records[0]["sequence"]
    output = array.array("h")
    pcm = (ctypes.c_int16 * 5760)()
    for record in records:
        data = bytes.fromhex(record["opus"])
        count = opus.opus_decode(decoder, data, len(data), pcm, 5760, 0)
        assert count > 0, count
        start = (record["sequence"] - first) * FRAME
        output.extend([0] * (start + count - len(output)))
        output[start:start + count] = array.array("h", pcm[:count])
    return output


def check(folder):
    with wave.open(str(folder / "played.wav"), "rb") as file:
        assert file.getframerate() == RATE and file.getnchannels() == 1
        played = array.array("h", file.readframes(file.getnframes()))
    ours, _ = match(played)
    print(f"our voice, played by the official client: {ours:.1%} of the frames right")

    records = [json.loads(line) for line in open(folder / "heard.jsonl", encoding="utf-8")]
    voice = [r for r in records if r["type"] == "received" and r["name"] == "official"]
    assert voice, "nothing from the official client"
    theirs, _ = match(decode(voice))
    steps = [b["sequence"] - a["sequence"] for a, b in zip(voice, voice[1:])]
    gaps = [(b["at_us"] - a["at_us"]) / 1000 for a, b in zip(voice, voice[1:])]
    print(f"its voice, received by us: {theirs:.1%} of the frames right, {len(voice)} packets, "
          f"steps of {sorted(set(steps))}, {sum(r['udp'] for r in voice)} over UDP, "
          f"longest time between two {max(gaps):.1f} ms")
    late = sorted(r["at_us"] - p["at_us"] for r, p in zip(
        (r for r in records if r["type"] == "sent"),
        (json.loads(line) for line in open(folder / "tones.jsonl", encoding="utf-8"))))
    print(f"our packets left {late[len(late) // 2] / 1000:.3f} ms late in the middle of the row, "
          f"{late[-1] / 1000:.3f} ms at worst")
    print("at the end:", next(r for r in records if r["type"] == "end"))
    return ours >= WANTED and theirs >= WANTED


command, folder = sys.argv[1], pathlib.Path(sys.argv[2])
if command == "make":
    make(folder)
else:
    sys.exit(0 if check(folder) else 1)
