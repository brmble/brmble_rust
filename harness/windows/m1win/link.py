"""The harness side of the plugin: shared memory, and the rules that keep the real microphone inside the PC.

Two independent rules. The plugin overwrites every frame, with silence if it can do nothing better. And the
talker gets no connection to the server until the harness has seen the plugin replace its frames.

The second one works because Mumble sends every frame through the plugin before it is connected as well, and
throws it away after that (AudioInput.cpp:1095). A `Gate` in front of the server holds the connection back.
"""

from __future__ import annotations

import contextlib
import mmap
import os
import secrets
import socket
import struct
import threading
import time
from collections.abc import Callable

import numpy as np

from .bursts import FRAME

MAGIC = struct.unpack("<Q", b"M1WIN-02")[0]
HEADER_BYTES, CAPACITY = 64, 100 * 60 * 5  # frames: five minutes, far more than one run
READY, COUNT, REFUSED, LOST = 24, 32, 40, 48  # offsets in the header, see plugin/src/lib.rs
PROOF_FRAMES = 50  # this many frames in a row must be replaced before the talker may connect
PROOF_LIMIT_SECONDS = 10.0
STALL_SECONDS = 0.1  # without a new frame for this long, the talker is cut off


class PluginMemory:
    """The block that the plugin shares with us. It lives in memory only, and is gone when both close it."""

    def __init__(self, samples: np.ndarray) -> None:
        if len(samples) == 0 or len(samples) % FRAME:
            raise ValueError("the signal must be a whole number of frames")
        self.name = f"Local\\m1win-{os.getpid()}-{secrets.token_hex(8)}"
        sound = np.asarray(samples, "<i2").tobytes()
        self._map = mmap.mmap(-1, HEADER_BYTES + 12 * CAPACITY + len(sound), tagname=self.name)
        self._map[HEADER_BYTES + 12 * CAPACITY :] = sound
        self._map[:HEADER_BYTES] = struct.pack("<8Q", MAGIC, CAPACITY, len(samples), 0, 0, 0, 0, 0)

    def _number(self, offset: int) -> int:
        return struct.unpack_from("<Q", self._map, offset)[0]

    @property
    def ready(self) -> bool:
        return self._number(READY) == 1

    @property
    def count(self) -> int:
        """Frames that now hold the test signal."""
        return self._number(COUNT)

    @property
    def refused(self) -> int:
        """Frames that the plugin could only silence."""
        return self._number(REFUSED)

    @property
    def broken(self) -> bool:
        """The plugin itself does not work here. Otherwise a frame that is missing was lost by the client."""
        return not self.ready or self.refused > self._number(LOST)

    def handled(self) -> np.ndarray:
        """When each frame was replaced, in ticks of the performance counter."""
        first = HEADER_BYTES
        return np.frombuffer(self._map[first : first + 8 * self.count], "<i8")

    def levels(self) -> np.ndarray:
        """Mean square of each frame of the microphone, just before it was replaced."""
        first = HEADER_BYTES + 8 * CAPACITY
        return np.frombuffer(self._map[first : first + 4 * self.count], "<f4").astype(float)

    def close(self) -> None:
        self._map[HEADER_BYTES : HEADER_BYTES + 12 * CAPACITY] = bytes(12 * CAPACITY)
        self._map.close()

    def __enter__(self) -> PluginMemory:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()


class Gate:
    """TCP port in front of the server. Closed, it takes connections and passes nothing on.

    Only TCP goes through here: login and control. Voice uses UDP, straight to the server, but the server
    takes voice only from a user who is logged in, and drops the user when TCP closes.
    """

    def __init__(self, host: str, port: int, target: tuple[str, int]) -> None:
        self._target = target
        self._open, self._ended = threading.Event(), threading.Event()
        self._sockets: set[socket.socket] = set()
        self._lock = threading.Lock()
        self._listener = socket.create_server((host, port))
        threading.Thread(target=self._accept, name="Gate", daemon=True).start()

    def open(self) -> None:
        self._open.set()

    def shut(self) -> None:
        """Hold back new connections and end the present ones."""
        with self._lock:
            self._open.clear()
            for connection in self._sockets:
                with contextlib.suppress(OSError):
                    connection.shutdown(socket.SHUT_RDWR)
            self._sockets.clear()

    def close(self) -> None:
        self._ended.set()
        self.shut()
        self._listener.close()

    def _accept(self) -> None:
        while not self._ended.is_set():
            try:
                client, _ = self._listener.accept()
            except OSError:
                return
            with self._lock:
                self._sockets.add(client)
            threading.Thread(target=self._serve, args=(client,), daemon=True).start()

    def _serve(self, client: socket.socket) -> None:
        with client:
            while not self._open.wait(0.02):
                if self._ended.is_set():
                    return
            with contextlib.suppress(OSError):
                with socket.create_connection(self._target, 5) as server:
                    server.settimeout(None)
                    with self._lock:
                        if not self._open.is_set() or client not in self._sockets:
                            return  # shut in the meantime
                        self._sockets.add(server)
                    back = threading.Thread(target=self._pump, args=(server, client), daemon=True)
                    back.start()
                    self._pump(client, server)
                    back.join()

    @staticmethod
    def _pump(source: socket.socket, sink: socket.socket) -> None:
        with contextlib.suppress(OSError):
            while data := source.recv(65536):
                sink.sendall(data)
        for end in (source, sink):
            with contextlib.suppress(OSError):
                end.shutdown(socket.SHUT_RDWR)


def wait_for_proof(memory: PluginMemory, pause: Callable[[float], None]) -> str:
    """Empty when the plugin demonstrably replaces every frame, else why the talker may not connect."""
    deadline = time.monotonic() + PROOF_LIMIT_SECONDS
    while memory.count < PROOF_FRAMES:
        if memory.refused:
            return "the plugin cannot replace the sound of the microphone"
        if time.monotonic() > deadline:
            return "the plugin did not replace the sound of the microphone in time"
        pause(0.02)
    return (
        "" if memory.ready and not memory.refused else "the plugin cannot replace the sound of the microphone"
    )


class PluginWatch:
    """While the talker is connected: if the plugin refuses a frame or gets no more frames, cut it off."""

    def __init__(self, memory: PluginMemory, cut_off: Callable[[], None]) -> None:
        self._memory, self._cut_off = memory, cut_off
        self._closed = threading.Event()
        self.alarm = ""
        self._thread = threading.Thread(target=self._poll, name="PluginWatch", daemon=True)
        self._thread.start()

    def _poll(self) -> None:
        count, changed = self._memory.count, time.monotonic()
        while not self._closed.wait(0.01):
            now, latest = time.monotonic(), self._memory.count
            if latest != count:
                count, changed = latest, now
            if self._memory.refused:
                self.alarm = "the plugin could not replace a frame"
            elif now - changed > STALL_SECONDS:
                self.alarm = f"no frame went through the plugin for {STALL_SECONDS:g} s"
            if self.alarm:
                self._cut_off()
                return

    def close(self) -> None:
        self._closed.set()
        self._thread.join(2)
