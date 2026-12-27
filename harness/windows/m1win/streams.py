"""Playing and recording through WASAPI. This is the only module that opens audio devices.

The recorder and the player use large buffers and simple polling. Their own latency does not matter: every
block carries the time at which the audio engine handled it, on the clock that all devices share (QPC).
Only `Relay` has to be fast, because it stands in for a client.
"""

from __future__ import annotations

import contextlib
import ctypes
import dataclasses
import threading
import time
import traceback
from ctypes import HRESULT, POINTER, byref, c_uint64
from ctypes import wintypes as w
from typing import ClassVar

import numpy as np
import win32event
from comtypes import COMMETHOD, GUID, IUnknown

from . import coreaudio as ca
from .ending import STUCK_CODE, end_now
from .timeline import RATE, Block, FirstSample

BUFFER_SECONDS = 1.0


class IAudioClock(IUnknown):
    _iid_ = GUID("{CD63314F-3FBA-4a1b-812C-EF96358728E7}")
    _methods_ = [
        COMMETHOD([], HRESULT, "GetFrequency", (["out"], POINTER(c_uint64))),
        COMMETHOD([], HRESULT, "GetPosition", (["out"], POINTER(c_uint64)), (["out"], POINTER(c_uint64))),
        COMMETHOD([], HRESULT, "GetCharacteristics", (["out"], POINTER(w.DWORD))),
    ]


def _open(device_id: str, flags: int, buffer_seconds: float):
    """A shared-mode stream in the device's mix format. Returns client, channels and buffer frames."""
    client = ca.activate(ca.device(device_id), ca.IAudioClient)
    mix = client.GetMixFormat()
    channels, rate, bits = mix.contents.channels, mix.contents.rate, mix.contents.bits
    if rate != RATE or bits != 32:
        raise RuntimeError(f"unexpected mix format {ca.describe_format(mix.contents)}")
    client.Initialize(ca.SHARED, flags, int(buffer_seconds * 1e7), 0, mix, None)
    return client, channels, client.GetBufferSize()


def _service(client, interface):
    return client.GetService(byref(interface._iid_)).QueryInterface(interface)


def _read_blocks(capture, channels: int) -> list[Block]:
    blocks = []
    while capture.GetNextPacketSize() > 0:
        data, frames, flags, position, clock = capture.GetBuffer()
        if flags & ca.BUFFERFLAGS_SILENT:
            samples = np.zeros(frames, np.float32)
        else:
            raw = np.ctypeslib.as_array(ctypes.cast(data, POINTER(ctypes.c_float)), (frames * channels,))
            samples = raw.reshape(frames, channels).mean(axis=1)
        capture.ReleaseBuffer(frames)
        blocks.append(
            Block(
                clock / 1e7,
                samples,
                position,
                bool(flags & ca.BUFFERFLAGS_DISCONTINUITY),
                bool(flags & ca.BUFFERFLAGS_TIMESTAMP_ERROR),
            )
        )
    return blocks


def limited(sound: np.ndarray, loudest: float) -> np.ndarray:
    """The last step before a playback device: no sample goes beyond `loudest`, and there is no nonsense."""
    return np.clip(np.nan_to_num(sound, nan=0.0), -loudest, loudest).astype(np.float32)


def performance_counter() -> float:
    """The clock of all WASAPI time stamps, in seconds."""
    count = ctypes.c_int64()
    ctypes.windll.kernel32.QueryPerformanceCounter(byref(count))
    return count.value / COUNTER_FREQUENCY


def _counter_frequency() -> int:
    frequency = ctypes.c_int64()
    ctypes.windll.kernel32.QueryPerformanceFrequency(byref(frequency))
    return frequency.value


COUNTER_FREQUENCY = _counter_frequency()


STOP_SECONDS = 5.0


class _Worker:
    """A thread with its own COM apartment that reports its failure to whoever stops it.

    One that does not stop ends the whole process, whatever else went wrong: its stream may still be open.
    """

    running: ClassVar[set[_Worker]] = set()

    def __init__(self) -> None:
        self._stop, self.ready = threading.Event(), threading.Event()
        self.failure: BaseException | None = None
        self._thread = threading.Thread(target=self._guarded, name=type(self).__name__, daemon=True)

    def start(self):
        self.running.add(self)
        self._thread.start()
        if not self.ready.wait(STOP_SECONDS):
            self.stop()
            raise RuntimeError(f"{type(self).__name__} did not start in time")
        if self.failure is not None:
            raise self.failure
        return self

    def __enter__(self):
        return self.start()

    def __exit__(self, kind, *_: object) -> None:
        try:
            self.stop()
        except Exception:
            if kind is None:  # do not hide the failure that brought us here
                raise

    def stop(self) -> None:
        self._stop.set()
        self._thread.join(STOP_SECONDS)
        if self._thread.is_alive():
            end_now(STUCK_CODE)
        self.running.discard(self)
        if self.failure is not None:
            raise self.failure

    def _guarded(self) -> None:
        try:
            ca.initialise_com()
            self._run()
        except BaseException as error:  # noqa: BLE001 - handed to the caller
            traceback.clear_frames(error.__traceback__)  # they hold the stream, so it would not close
            self.failure = error
        finally:
            self.ready.set()

    def _run(self) -> None:
        raise NotImplementedError


def require_all_closed() -> None:
    """Afterwards none of our streams is open. If that is not certain, this process ends here."""
    for worker in list(_Worker.running):
        with contextlib.suppress(Exception):  # it was told before, or something else went wrong first
            worker.stop()


class Recorder(_Worker):
    """Records one endpoint as mono: a recording device, or with `loopback` what a playback device plays."""

    def __init__(self, device_id: str, loopback: bool = False) -> None:
        super().__init__()
        self._device, self._flags = device_id, ca.FLAG_LOOPBACK if loopback else 0
        self.blocks: list[Block] = []

    def _run(self) -> None:
        client, channels, _ = _open(self._device, self._flags, BUFFER_SECONDS)
        capture = _service(client, ca.IAudioCaptureClient)
        client.Start()
        try:
            self.ready.set()
            while not self._stop.is_set():
                self.blocks += _read_blocks(capture, channels)
                time.sleep(0.01)
            self.blocks += _read_blocks(capture, channels)
        finally:
            client.Stop()


class PacketClock(_Worker):
    """When each packet of a microphone was recorded and when it became available. It keeps no sound.

    It does keep one number per packet, the mean square as Mumble would see it: mono, in 16 bits. That
    stays in memory and shows which packet Mumble put in which frame (`bursts.packets_between`).
    """

    def __init__(self, device_id: str) -> None:
        super().__init__()
        self._device = device_id
        self.packets: list[Block] = []  # silent
        self.levels: list[float] = []
        self.arrived: list[float] = []
        self.stamps: list[float] = []  # as Windows gave them, see `FirstSample`

    def _run(self) -> None:
        client, channels, _ = _open(self._device, ca.FLAG_EVENT, 0)  # as Mumble does (WASAPI.cpp:499)
        capture, silence = _service(client, ca.IAudioCaptureClient), np.zeros(480, np.float32)
        first_sample = FirstSample()
        event = win32event.CreateEvent(None, False, False, None)
        client.SetEventHandle(int(event))
        client.Start()
        self.ready.set()
        try:
            while not self._stop.is_set():
                win32event.WaitForSingleObject(event, 100)
                while capture.GetNextPacketSize() > 0:
                    data, frames, flags, position, clock = capture.GetBuffer()
                    level = 0.0
                    if not flags & ca.BUFFERFLAGS_SILENT:
                        sound = np.ctypeslib.as_array(
                            ctypes.cast(data, POINTER(ctypes.c_float)), (frames * channels,)
                        )
                        mono = np.trunc(sound.reshape(frames, channels).mean(axis=1) * 32768)
                        level = float(np.mean(mono**2))
                    capture.ReleaseBuffer(frames)
                    self.levels.append(level)
                    if frames != len(silence):
                        raise RuntimeError(f"a packet of {frames} samples instead of {len(silence)}")
                    self.arrived.append(performance_counter())
                    lost = bool(flags & ca.BUFFERFLAGS_DISCONTINUITY)
                    bad = bool(flags & ca.BUFFERFLAGS_TIMESTAMP_ERROR)
                    moment = clock / 1e7
                    self.stamps.append(moment)
                    if not bad:
                        moment = first_sample(moment, self.arrived[-1], frames / RATE)
                    self.packets.append(Block(moment, silence, position, lost, bad))
        finally:
            client.Stop()


class Period(_Worker):
    """Keeps the engine of a playback device at a shorter period, as a client that asks for one does.

    It writes no sound at all.
    """

    def __init__(self, device_id: str, frames: int) -> None:
        super().__init__()
        self._device, self._frames = device_id, frames

    def _run(self) -> None:
        client = ca.activate(ca.device(self._device), ca.IAudioClient3)
        client.InitializeSharedAudioStream(0, self._frames, client.GetMixFormat(), None)
        client.Start()
        self.ready.set()
        try:
            self._stop.wait()
        finally:
            client.Stop()


class Line(_Worker):
    """Keeps a playback device running: silence, or the mono samples given to `play`, on every channel.

    The silence matters: without it a virtual cable may stop delivering, and the talker would warm up on
    nothing. No sample goes beyond `loudest`, whatever it is given.
    """

    def __init__(self, device_id: str, loudest: float = 1.0) -> None:
        super().__init__()
        self._device, self._lock, self._loudest = device_id, threading.Lock(), loudest
        self._pending = np.zeros(0, np.float32)
        self._last = -1  # position just after the last queued sample, once it is written
        self._written: list[np.ndarray] = []
        self._clock: list[tuple[float, float]] = []
        self.starved = 0
        self.finished = threading.Event()

    def play(self, samples: np.ndarray) -> None:
        self.finished.clear()
        with self._lock:
            self._pending, self._last = np.asarray(samples, np.float32), -1

    def blocks(self, shift: float = 0) -> list[Block]:
        """What was played, timed by the device's own clock: when each sample left, plus `shift` seconds."""
        moments, positions = np.array(self._clock).T
        moving = np.concatenate([[False], np.diff(positions) > 0])
        slope, start = np.polyfit(positions[moving], moments[moving] - moments[0], 1)
        played, first = np.concatenate(self._written), int(positions[moving][0])
        return [
            Block(moments[0] + start + slope * index + shift, played[index : index + 480], index)
            for index in range(first, int(positions[-1]) - 480, 480)
        ]

    def _run(self) -> None:
        client, channels, size = _open(self._device, 0, BUFFER_SECONDS / 2)
        render, clock = _service(client, ca.IAudioRenderClient), _service(client, IAudioClock)
        frequency = clock.GetFrequency()
        total = self._fill(render, channels, 0, size)
        client.Start()
        self.ready.set()
        try:
            while not self._stop.is_set():
                padding = client.GetCurrentPadding()
                self.starved += padding == 0
                position, moment = clock.GetPosition()
                now = position / frequency * RATE
                self._clock.append((moment / 1e7, now))
                if 0 <= self._last <= now:
                    self.finished.set()
                total = self._fill(render, channels, total, size - padding)
                time.sleep(0.02)
        finally:
            client.Stop()
            self.finished.set()

    def _fill(self, render, channels: int, total: int, room: int) -> int:
        if room == 0:
            return total
        with self._lock:
            part, self._pending = self._pending[:room], self._pending[room:]
            if len(part) and not len(self._pending):
                self._last = total + len(part)
        part = limited(np.concatenate([part, np.zeros(room - len(part), np.float32)]), self._loudest)
        target = render.GetBuffer(room)
        block = np.repeat(part, channels)
        ctypes.memmove(target, block.ctypes.data, block.nbytes)
        render.ReleaseBuffer(room, 0)
        self._written.append(part)
        return total + room


class Relay(_Worker):
    """The shortest path a client could have: microphone to output, event driven, with Windows' own buffers.

    It opens its streams exactly as tuned Mumble does (WASAPI.cpp:499 and :1019 with output delay 1:
    shared, event driven, duration 0). What it measures is the share of Windows
    and the cable in the delay.

    With `signal` it replaces the sound of the microphone, exactly as the plugin does in Mumble, and keeps
    for each packet when it was handled and which one it really was. No sample goes beyond `loudest`.
    """

    def __init__(
        self, mic_id: str, sink_id: str, signal: np.ndarray | None = None, loudest: float = 1.0
    ) -> None:
        super().__init__()
        self._signal, self._loudest = signal, loudest
        self.handled: list[float] = []
        self.recorded: list[float] = []
        self._mic, self._sink = mic_id, sink_id
        self._insert, self._inserted, self._moment = 0, threading.Event(), 0.0
        self.input_buffer = self.output_buffer = self.underruns = 0

    def insert(self, samples: int) -> float:
        """Make the path longer by an exact amount, to prove a measuring method. Returns when, in seconds."""
        self._insert = samples
        if not self._inserted.wait(2):
            raise RuntimeError("the relay does not run")
        return self._moment

    def _run(self) -> None:
        avrt = ctypes.windll.avrt
        avrt.AvSetMmThreadCharacteristicsW.restype = w.HANDLE
        task = w.DWORD()
        priority = avrt.AvSetMmThreadCharacteristicsW("Pro Audio", byref(task))
        source, source_channels, self.input_buffer = _open(self._mic, ca.FLAG_EVENT, 0)
        output, output_channels, self.output_buffer = _open(self._sink, ca.FLAG_EVENT, 0)
        capture, render = _service(source, ca.IAudioCaptureClient), _service(output, ca.IAudioRenderClient)
        events = [win32event.CreateEvent(None, False, False, None) for _ in range(2)]
        source.SetEventHandle(int(events[0]))
        output.SetEventHandle(int(events[1]))
        waiting, first_sample = np.zeros(0, np.float32), FirstSample()
        playing = False
        try:
            source.Start()
            output.Start()
            self.ready.set()
            while not self._stop.is_set():
                win32event.WaitForMultipleObjects(events, False, 100)
                for block in _read_blocks(capture, source_channels):
                    arrived = performance_counter()
                    if not block.bad_time:
                        moment = first_sample(block.time, arrived, len(block.samples) / RATE)
                        block = dataclasses.replace(block, time=moment)  # noqa: PLW2901
                    if self._signal is not None:
                        first = len(self.handled) * 480 % len(self._signal)
                        sound = self._signal[first : first + 480].astype(np.float32) / 32768
                        block = dataclasses.replace(block, samples=sound)  # noqa: PLW2901
                        self.handled.append(arrived)
                        self.recorded.append(block.time)
                    waiting = np.concatenate([waiting, np.zeros(self._insert, np.float32), block.samples])
                    if self._insert:
                        self._insert, self._moment = 0, block.time
                        self._inserted.set()
                room = self.output_buffer - output.GetCurrentPadding()
                count = min(room, len(waiting))
                if count == 0:
                    self.underruns += playing and room == self.output_buffer
                    continue
                playing = True
                target = render.GetBuffer(count)
                block = np.repeat(limited(waiting[:count], self._loudest), output_channels)
                ctypes.memmove(target, block.ctypes.data, block.nbytes)
                render.ReleaseBuffer(count, 0)
                waiting = waiting[count:]
        finally:
            source.Stop()
            output.Stop()
            if priority:
                avrt.AvRevertMmThreadCharacteristics(w.HANDLE(priority))
