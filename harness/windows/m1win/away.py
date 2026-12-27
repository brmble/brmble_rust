"""Rules for a session on the owner's own devices while they are away. Any sign of them ends it at once."""

from __future__ import annotations

import ctypes
import os
import re
import threading
import time
from pathlib import Path

import pywintypes
import win32api
import win32con
import win32process

from . import coreaudio as ca
from .ending import OWNER_CODE, Lease, end_now
from .guard import Refused, Route, process_alive

MINIMUM_IDLE_SECONDS = 600.0
MAY_USE_AUDIO = ("voicemeeter.exe",)  # runs all day on this PC and carries no call by itself
POLL_SECONDS, PATIENCE_SECONDS = 0.25, 8.0
LONGEST_LOOK_SECONDS = 12.0  # without a new look within this time the guard outside ends us


class _LastInput(ctypes.Structure):
    _fields_ = [("size", ctypes.c_uint32), ("tick", ctypes.c_uint32)]


def last_input_tick() -> int:
    info = _LastInput(ctypes.sizeof(_LastInput))
    if not ctypes.windll.user32.GetLastInputInfo(ctypes.byref(info)):
        raise ctypes.WinError()
    return info.tick


def idle_seconds() -> float:
    return ((ctypes.windll.kernel32.GetTickCount() - last_input_tick()) & 0xFFFFFFFF) / 1000


def program(pid: int) -> str:
    if pid == 0:
        return "system sounds"
    try:
        handle = win32api.OpenProcess(win32con.PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        return win32process.GetModuleFileNameEx(handle, 0).rsplit("\\", 1)[-1].lower()
    except pywintypes.error:
        return f"process {pid}"


def active_sessions() -> set[int]:
    """Processes that play or record right now, on any device."""
    return {pid for device in ca.active_ids() for pid, state in ca.sessions(device) if state == "active"}


def owner_device_problems(
    route: Route, endpoints: dict[str, ca.Endpoint], using: list[str], idle: float
) -> list[str]:
    """Reasons not to start. Hardware and default devices are fine here: the owner agreed to that."""
    problems = [f"{name} uses audio now" for name in using if name not in MAY_USE_AUDIO]
    if idle < MINIMUM_IDLE_SECONDS:
        problems.append(f"somebody used this PC {idle:.0f} s ago")
    for part, device_id, flow in (("mic", route.mic, ca.CAPTURE), ("sink", route.sink, ca.RENDER)):
        found = endpoints.get(device_id)
        if found is None or found.flow != flow:
            problems.append(f"{part}: no {ca.FLOW_NAMES[flow]} endpoint has this id")
        elif not found.active:
            problems.append(f"{part}: is {found.state}, and enabling a device is not allowed")
        elif not found.mix_format.startswith("48000 Hz") or " 32 bit" not in found.mix_format:
            problems.append(f"{part}: mix format is '{found.mix_format}', expected 48000 Hz float")
        elif found.muted:
            problems.append(f"{part}: is muted")
    return problems


class AwayWatch:
    """Looks four times per second for input, new sound, and a changed default or list of devices.

    `check` and `pause` raise in the main thread as soon as there is a sign. If the main thread does not
    finish within a few seconds, this process ends itself. That closes the clients, streams and server. If
    this watch itself hangs, the guard outside does it.
    """

    def __init__(self) -> None:
        self.ours = {os.getpid()}
        self._defaults, self._input = ca.default_devices(), last_input_tick()
        self._devices, self.known = ca.active_ids(), active_sessions()
        self._sign = ""
        self._alarm, self._closed = threading.Event(), threading.Event()
        self._lease = Lease(LONGEST_LOOK_SECONDS)
        threading.Thread(target=self._poll, name="AwayWatch", daemon=True).start()

    def _look(self) -> str:
        if last_input_tick() != self._input:
            return "keyboard or mouse input"
        if ca.default_devices() != self._defaults:
            return "a default device changed"
        if ca.active_ids() != self._devices:
            return "an audio device came or went"
        if new := active_sessions() - self.known - self.ours:
            return f"new sound from {', '.join(program(pid) for pid in new)}"
        return ""

    def _poll(self) -> None:
        ca.initialise_com()
        while not self._closed.wait(POLL_SECONDS):
            self._lease.renew(LONGEST_LOOK_SECONDS)
            try:
                self._sign = self._look()
            except Exception as error:  # noqa: BLE001 - a blind watch must stop the session too
                self._sign = f"the watch failed ({error})"
            if self._sign:
                self._alarm.set()
                if not self._closed.wait(PATIENCE_SECONDS):
                    end_now(OWNER_CODE)
                break
        self._lease.end()

    def check(self) -> None:
        if self._alarm.is_set():
            raise Refused(f"stopped at once: {self._sign}")

    def pause(self, seconds: float) -> None:
        self._alarm.wait(seconds)
        self.check()

    def close(self) -> None:
        self._closed.set()


class QuietSign:
    """A file that asks the other agents on this PC to start no builds while it exists.

    One that is there already belongs to somebody else, so it stays as it is.
    """

    def __init__(self, path: Path | None) -> None:
        self._path = path if path and not path.exists() else None

    def __enter__(self) -> QuietSign:
        if self._path:
            self._path.write_text(f"{QUIET_TEXT}{os.getpid()}, since {time.strftime('%H:%M:%S')}\n")
        return self

    def __exit__(self, *_: object) -> None:
        if self._path:
            self._path.unlink(missing_ok=True)


QUIET_TEXT = "measuring, process "


def remove_quiet_sign_of_the_dead(path: Path) -> None:
    """Take away the sign of a session that could not do it itself. Never one of somebody else."""
    try:
        found = re.match(QUIET_TEXT + r"(\d+)", path.read_text(errors="replace"))
        if found and not process_alive(int(found[1])):
            path.unlink(missing_ok=True)
    except FileNotFoundError:
        pass


def system_times() -> tuple[int, int]:
    """(idle, total) processor time of the whole PC since the start of Windows."""
    idle, kernel, user = (ctypes.c_uint64() for _ in range(3))
    ctypes.windll.kernel32.GetSystemTimes(ctypes.byref(idle), ctypes.byref(kernel), ctypes.byref(user))
    return idle.value, kernel.value + user.value  # kernel includes idle


def wait_for_quiet(watch: AwayWatch, limit: float, highest: float, seconds: float = 10.0) -> float:
    """Wait until the load of the PC stays below `highest` for a while. Returns that load."""
    deadline = time.monotonic() + limit
    while True:
        idle, total = system_times()
        watch.pause(seconds)
        later_idle, later_total = system_times()
        load = 1 - (later_idle - idle) / max(1, later_total - total)
        if load <= highest:
            return load
        if time.monotonic() > deadline:
            raise Refused(f"the PC stays busy ({load:.0%})")
        print(f"waiting: the PC is at {load:.0%}", flush=True)


class RecentItems:
    """Mumble adds a shortcut to Windows' recent items when it connects (TaskList.cpp). Take ours away."""

    def __init__(self, folder: Path | None = None) -> None:
        self._folder = folder or Path(os.environ["APPDATA"], "Microsoft/Windows/Recent")
        self._before = self._read()

    def _read(self) -> dict[Path, int]:
        return {path: path.stat().st_mtime_ns for path in self._folder.rglob("*") if path.is_file()}

    def restore(self) -> dict:
        """Remove shortcuts that are new and name our test users. Everything else is only counted."""
        removed = 0
        for path in self._read().keys() - self._before.keys():
            content = path.read_bytes()
            ours = any("m1win-".encode(code) in content for code in ("ascii", "utf-16-le"))
            if path.suffix.lower() == ".lnk" and path.parent == self._folder and ours:
                path.unlink()
                removed += 1
        after = self._read()
        new = after.keys() - self._before.keys()
        changed = [path for path in after.keys() & self._before.keys() if after[path] != self._before[path]]
        return {"shortcuts_removed": removed, "files_new": len(new), "files_changed": len(changed)}
