"""Whether a listener who does not know our copies hears anything of them.

    cargo run --release -p brmble-testkit --example two_ways -- SPEECH.wav TRACE.json PACKETS.txt
    python decoders.py PACKETS.txt LIBOPUS...

Each LIBOPUS is a shared library of some version. Two of its decoders get the same call, one with the copies in the
packets and one without, and have to give the same samples to the last bit. A packet that got lost is concealed. That
is done in the three ways in which clients use libopus: floats, as Mumble does, whole numbers, as the first Brmble does,
and with error correction from the next packet. What a jitter buffer asks about a packet has to be the same too.
"""
import ctypes
import sys

RATE, FRAME, MOST = 48_000, 480, 5760


class Library:
    def __init__(self, path):
        self.lib = lib = ctypes.CDLL(path)
        lib.opus_get_version_string.restype = ctypes.c_char_p
        lib.opus_decoder_create.restype = ctypes.c_void_p
        lib.opus_decoder_create.argtypes = [ctypes.c_int32, ctypes.c_int, ctypes.POINTER(ctypes.c_int)]
        lib.opus_decoder_destroy.argtypes = [ctypes.c_void_p]
        for name in ("opus_decode", "opus_decode_float"):
            getattr(lib, name).argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int32, ctypes.c_void_p,
                                           ctypes.c_int, ctypes.c_int]
        self.version = lib.opus_get_version_string().decode()

    def about(self, packet):
        lib = self.lib
        return (lib.opus_packet_get_nb_frames(packet, len(packet)), lib.opus_packet_get_samples_per_frame(packet, RATE),
                lib.opus_packet_get_nb_samples(packet, len(packet), RATE), lib.opus_packet_get_bandwidth(packet),
                lib.opus_packet_get_nb_channels(packet))


class Decoder:
    def __init__(self, library, floats):
        self.lib, error = library.lib, ctypes.c_int()
        self.decoder = self.lib.opus_decoder_create(RATE, 1, ctypes.byref(error))
        assert error.value == 0
        self.decode = self.lib.opus_decode_float if floats else self.lib.opus_decode
        self.out = ((ctypes.c_float if floats else ctypes.c_int16) * MOST)()
        self.size = ctypes.sizeof(self.out) // MOST

    def take(self, packet, room=MOST, fec=0):
        """The samples as bytes, or an error of libopus as a number."""
        count = self.decode(self.decoder, packet, len(packet or b""), self.out, room, fec)
        return bytes(memoryview(self.out).cast("B")[:count * self.size]) if count >= 0 else count

    def close(self):
        self.lib.opus_decoder_destroy(self.decoder)


def play(library, call, floats, fec):
    """How many packets were decoded and concealed, and the first line that sounds different."""
    ours, plain = Decoder(library, floats), Decoder(library, floats)
    decoded = concealed = 0
    different = None
    for n, (came, with_copy, without) in enumerate(call):
        if came:
            decoded += 1
            sounds = ours.take(with_copy), plain.take(without)
        else:
            concealed += 1
            after = call[n + 1] if fec and n + 1 < len(call) and call[n + 1][0] else (0, None, None)
            sounds = ours.take(after[1], FRAME, int(fec)), plain.take(after[2], FRAME, int(fec))
        if isinstance(sounds[0], int) or sounds[0] != sounds[1] or len(sounds[0]) != FRAME * ours.size:
            different = n
            break
    ours.close()
    plain.close()
    return decoded, concealed, different


def damaged(call):
    """The same call with one wrong byte of sound in the middle, in the one with copies."""
    n = next(n for n in range(len(call) // 2, len(call)) if call[n][0])
    came, with_copy, without = call[n]
    # Behind the first byte, the number of frames and the length of the padding.
    place = 6 if with_copy != without else 3
    with_copy = with_copy[:place] + bytes([with_copy[place] ^ 0x55]) + with_copy[place + 1:]
    return [*call[:n], (came, with_copy, without), *call[n + 1:]], n


def main():
    call = []
    with open(sys.argv[1], encoding="ascii") as lines:
        for line in lines:
            _, came, with_copy, without = line.split()
            call.append((came == "1", bytes.fromhex(with_copy), bytes.fromhex(without)))
    copies = sum(with_copy != without for _, with_copy, without in call)
    assert copies > 1000, "hardly any copies in this call"
    print(f"{len(call)} packets, {copies} with a copy, {sum(not came for came, _, _ in call)} lost")
    wrong = 0
    for path in sys.argv[2:]:
        library = Library(path)
        about = [n for n, (_, *both) in enumerate(call) if len(set(map(library.about, both))) > 1]
        said = [] if not about else [f"packet {about[0]} looks different"]
        ways = [("floats", True, False), ("whole numbers", False, False), ("correction", False, True)]
        for name, floats, fec in ways:
            decoded, concealed, different = play(library, call, floats, fec)
            if different is None:
                said.append(f"{name} the same ({decoded} decoded, {concealed} concealed)")
            else:
                said.append(f"{name} DIFFERENT from packet {different}")
            wrong += different is not None
        wrong += bool(about)
        other, place = damaged(call)
        found = play(library, other, True, False)[2]
        assert found == place, f"one wrong byte in packet {place} was found at {found}"
        print(f"{library.version}: {'; '.join(said)}. One wrong byte is found")
    sys.exit(wrong > 0)


if __name__ == "__main__":
    main()
