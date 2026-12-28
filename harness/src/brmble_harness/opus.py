"""libopus through ctypes, with the control that a fault injector needs: packets, PLC calls and order.

The library is the one inside the PyAV wheel, which uv.lock pins by hash. It is version 1.6.1, the same
as in the rig image. `configured like Mumble` means the settings in docs/research/02, section A.2.
"""

import ctypes
import functools
import glob
import os
import sys
from ctypes import POINTER, byref, c_char_p, c_float, c_int, c_int16, c_int32, c_ubyte, c_void_p

import numpy as np

SR = 48000
VOIP, AUDIO, RESTRICTED_LOWDELAY = 2048, 2049, 2051
_SET_BITRATE, _SET_VBR = 4002, 4006
EXPECTED_VERSION = "libopus 1.6.1"


@functools.cache
def lib():
    import av

    root = os.path.dirname(os.path.dirname(av.__file__))
    found = glob.glob(os.path.join(root, "av.libs", "libopus*"))
    if len(found) != 1:
        raise RuntimeError(f"expected one libopus in the PyAV wheel, found {found}")
    if sys.platform == "win32":
        os.add_dll_directory(os.path.dirname(found[0]))
    o = ctypes.CDLL(found[0])
    o.opus_get_version_string.restype = c_char_p
    o.opus_encoder_create.restype = c_void_p
    o.opus_encoder_create.argtypes = [c_int32, c_int, c_int, POINTER(c_int)]
    o.opus_encoder_destroy.argtypes = [c_void_p]
    o.opus_encode.argtypes = [c_void_p, POINTER(c_int16), c_int, POINTER(c_ubyte), c_int32]
    o.opus_encode_float.argtypes = [c_void_p, POINTER(c_float), c_int, POINTER(c_ubyte), c_int32]
    o.opus_decoder_create.restype = c_void_p
    o.opus_decoder_create.argtypes = [c_int32, c_int, POINTER(c_int)]
    o.opus_decoder_destroy.argtypes = [c_void_p]
    o.opus_decode.argtypes = [c_void_p, c_char_p, c_int32, POINTER(c_int16), c_int, c_int]
    return o


def version():
    return lib().opus_get_version_string().decode()


def _check(code):
    if code < 0:
        raise RuntimeError(f"libopus error {code}")
    return code


def application(bitrate):
    """The mode Mumble picks for a bitrate (AudioInput.cpp:227-235)."""
    return RESTRICTED_LOWDELAY if bitrate >= 64000 else AUDIO if bitrate >= 32000 else VOIP


def modes(x, bitrate, frame_ms, mode=None):
    """How every packet is coded: S for SILK, H for hybrid, C for CELT (RFC 6716, section 3.1)."""
    config = [bytes(p)[0] >> 3 for p in encode(x, bitrate, frame_ms, mode)]
    return np.array(["S" if c < 12 else "H" if c < 16 else "C" for c in config])


def encode(x, bitrate=40000, frame_ms=10, mode=None, as_float=False):
    """Encode mono float audio to a list of packets, configured like Mumble: CBR, no FEC, no DTX.

    `mode` is for another one than Mumble picks for this bitrate. Mumble gives whole numbers to Opus, and our program
    gives what `as_float` does.
    """
    n = SR * frame_ms // 1000
    pcm = np.asarray(x, np.float32) if as_float else to_int16(x)
    pcm = np.pad(pcm, (0, -len(pcm) % n))
    err = c_int()
    enc = lib().opus_encoder_create(SR, 1, mode or application(bitrate), byref(err))
    _check(err.value)
    try:
        ctl = lib().opus_encoder_ctl  # variadic, so arguments are wrapped by hand
        _check(ctl(c_void_p(enc), c_int(_SET_BITRATE), c_int32(bitrate)))
        _check(ctl(c_void_p(enc), c_int(_SET_VBR), c_int32(0)))
        buf = (c_ubyte * 1500)()
        packets = []
        for i in range(0, len(pcm), n):
            frame = pcm[i : i + n].ctypes.data_as(POINTER(c_float if as_float else c_int16))
            size = _check((lib().opus_encode_float if as_float else lib().opus_encode)(enc, frame, n, buf, 1500))
            packets.append(bytes(buf[:size]))
        return packets
    finally:
        lib().opus_encoder_destroy(enc)


class Decoder:
    def __init__(self):
        err = c_int()
        self._d = lib().opus_decoder_create(SR, 1, byref(err))
        _check(err.value)
        self._buf = np.zeros(5760, np.int16)

    def __del__(self):
        if getattr(self, "_d", None):
            lib().opus_decoder_destroy(self._d)
            self._d = None

    def decode(self, packet, samples=5760):
        """Decode a packet, or conceal `samples` samples when packet is None. Returns int16."""
        out = self._buf.ctypes.data_as(POINTER(c_int16))
        size = 0 if packet is None else len(packet)
        n = _check(lib().opus_decode(self._d, packet, size, out, samples, 0))
        return self._buf[:n].copy()


class Coder:
    """An encoder and a decoder in one, as in `encode` with `as_float`: frame after frame of 10 ms. A copy goes on from
    the same moment, so that several ways to go on can be tried."""

    def __init__(self, bitrate):
        self.bitrate, self._decoder, err = bitrate, Decoder(), c_int()
        self._e = lib().opus_encoder_create(SR, 1, application(bitrate), byref(err))
        _check(err.value)
        ctl = lib().opus_encoder_ctl
        _check(ctl(c_void_p(self._e), c_int(_SET_BITRATE), c_int32(bitrate)))
        _check(ctl(c_void_p(self._e), c_int(_SET_VBR), c_int32(0)))
        self._packet = (c_ubyte * 1500)()

    def __del__(self):
        if getattr(self, "_e", None):
            lib().opus_encoder_destroy(self._e)
            self._e = None

    def copy(self):
        # opus.h: the state of an encoder or a decoder "is position independent and can be freely copied".
        new = Coder(self.bitrate)
        ctypes.memmove(new._e, self._e, lib().opus_encoder_get_size(1))
        ctypes.memmove(new._decoder._d, self._decoder._d, lib().opus_decoder_get_size(1))
        return new

    def step(self, frame):
        """What a listener gets for this frame."""
        frame = np.ascontiguousarray(frame, np.float32)
        sound = frame.ctypes.data_as(POINTER(c_float))
        size = _check(lib().opus_encode_float(self._e, sound, len(frame), self._packet, 1500))
        return to_float(self._decoder.decode(bytes(self._packet[:size])))


def decode(packets, frame_ms=10):
    """Decode packets in order; None is concealed for one frame, as Mumble does."""
    dec, n = Decoder(), SR * frame_ms // 1000
    return to_float(np.concatenate([dec.decode(p, n if p is None else 5760) for p in packets]))


def roundtrip(x, bitrate=40000, frame_ms=10, mode=None):
    return decode(encode(x, bitrate, frame_ms, mode), frame_ms)[: len(x)]


def lookahead(bitrate):
    """Codec delay in samples: 6.5 ms, or 2.5 ms in low-delay mode."""
    return 120 if application(bitrate) == RESTRICTED_LOWDELAY else 312


def to_int16(x):
    return np.clip(np.round(np.asarray(x) * 32768), -32768, 32767).astype(np.int16)


def to_float(x):
    return x.astype(np.float64) / 32768
