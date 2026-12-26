"""What keeps the owner's PC safe: checks before a run, watching during it, and clean-up in every case.

- Child processes live in a job object that Windows closes when this process ends, however it ends.
- They run on their own hidden desktop: no window, focus change, tray icon or notification for the owner.
- Default devices are compared before, during and after. We never change one, and stop when one changes.
"""

from __future__ import annotations

import concurrent.futures
import ctypes
import dataclasses
import os
import subprocess
import threading
import time
from collections.abc import Callable, Iterable
from pathlib import Path

import pywintypes
import win32api
import win32con
import win32event
import win32file
import win32gui
import win32job
import win32process
import win32service

from . import coreaudio as ca

SOFTWARE_BUSES = ("ROOT", "SWD")
NO_PACKAGE = 15700  # APPMODEL_ERROR_NO_PACKAGE


class Refused(RuntimeError):
    """Going on could disturb the owner or give a worthless measurement."""


@dataclasses.dataclass(frozen=True)
class Route:
    """Endpoint ids: `feed` is what we play into, `mic` its recording side, `sink` where the clients play."""

    feed: str
    mic: str
    sink: str

    def items(self) -> Iterable[tuple[str, str, int]]:
        return ("feed", self.feed, ca.RENDER), ("mic", self.mic, ca.CAPTURE), ("sink", self.sink, ca.RENDER)


def route_problems(
    route: Route,
    endpoints: dict[str, ca.Endpoint],
    defaults: dict[str, str],
    users: Callable[[str], list[tuple[int, str]]] = lambda _: [],
) -> list[str]:
    """Every reason not to use this route. Pure, so that all refusals are tested without audio."""
    problems = []
    for part, device_id, flow in route.items():
        found = endpoints.get(device_id)
        if found is None:
            problems.append(f"{part}: no endpoint has this id")
            continue
        if found.flow != flow:
            problems.append(f"{part}: must be a {ca.FLOW_NAMES[flow]} endpoint")
        roles = [role for role, current in defaults.items() if current == device_id]
        if roles:
            problems.append(f"{part}: is the default device for {', '.join(roles)}")
        if found.bus.upper() not in SOFTWARE_BUSES:
            problems.append(
                f"{part}: is real hardware (bus {found.bus or 'unknown'}); only virtual devices are allowed"
            )
        if "voicemeeter" in found.adapter.lower():
            problems.append(f"{part}: belongs to Voicemeeter, which carries the owner's own sound")
        if not found.active:
            problems.append(f"{part}: is {found.state}; the owner has to enable it first")
            continue
        if not found.mix_format.startswith("48000 Hz") or " 32 bit" not in found.mix_format:
            problems.append(f"{part}: mix format is '{found.mix_format}', expected 48000 Hz float")
        if found.muted or (found.volume is not None and found.volume < 0.99):
            problems.append(f"{part}: volume is {found.volume}, muted {found.muted}; that changes the level")
        active = [pid for pid, state in users(device_id) if state == "active"]
        if active:
            problems.append(f"{part}: another program is using it (process {active})")
    if len({route.feed, route.mic, route.sink}) < 3:
        problems.append("feed, mic and sink must be three different endpoints")
    feed, mic, sink = (endpoints.get(i) for i in (route.feed, route.mic, route.sink))
    if feed and mic and feed.adapter != mic.adapter:
        problems.append("feed and mic belong to different devices, so nothing would reach the talker")
    if feed and sink and feed.adapter == sink.adapter:
        problems.append("the sink shares a device with the feed, so the talker could hear the listener")
    return problems


@dataclasses.dataclass(frozen=True)
class OwnerState:
    """What belongs to the owner and must be the same afterwards."""

    defaults: dict[str, str]
    endpoints: dict[str, tuple]

    @classmethod
    def read(cls) -> OwnerState:
        return cls(ca.default_devices(), {e.id: (e.name, e.state, e.volume, e.muted) for e in ca.inventory()})

    def differences(self, later: OwnerState) -> list[str]:
        changes = [
            f"default device {role} changed"
            for role, device in self.defaults.items()
            if later.defaults.get(role) != device
        ]
        for device_id in self.endpoints.keys() | later.endpoints.keys():
            before, after = self.endpoints.get(device_id), later.endpoints.get(device_id)
            if before != after:
                name = (before or after)[0]
                changes.append(
                    f"{name}: {before[1:] if before else 'absent'} -> {after[1:] if after else 'absent'}"
                )
        return changes


class DefaultsWatch:
    """Polls the default devices. `check()` raises as soon as one differs from the start."""

    def __init__(self) -> None:
        self.start = ca.default_devices()

    def check(self) -> None:
        changed = [role for role, device in ca.default_devices().items() if device != self.start[role]]
        if changed:
            raise Refused(f"the default device changed during the run ({', '.join(changed)}); stopped")


class TimeLimit:
    """Ends this process when it takes too long, also if it hangs inside a Windows call."""

    def __init__(self, seconds: float, on_expiry: Callable[[], None]) -> None:
        self._on_expiry = on_expiry
        self._timer = threading.Timer(seconds, self._expire)
        self._timer.daemon = True
        self._timer.start()

    def _expire(self) -> None:
        print("time limit reached: stopping everything", flush=True)
        try:
            self._on_expiry()
        finally:
            os._exit(4)  # closes the job object, which ends the clients

    def cancel(self) -> None:
        self._timer.cancel()


class Child:
    def __init__(self, handle: int, pid: int) -> None:
        self.handle, self.pid = handle, pid

    @property
    def running(self) -> bool:
        return win32event.WaitForSingleObject(self.handle, 0) == win32con.WAIT_TIMEOUT

    def wait(self, seconds: float) -> int | None:
        """Exit code, or None when it still runs."""
        if win32event.WaitForSingleObject(self.handle, int(1000 * seconds)) == win32con.WAIT_TIMEOUT:
            return None
        return win32process.GetExitCodeProcess(self.handle)


class Sandbox:
    """A job object and a hidden desktop for the clients. Nothing we start outlives this process."""

    def __init__(self, visible: bool = False) -> None:
        self._job = win32job.CreateJobObject(None, "")
        limits = win32job.QueryInformationJobObject(self._job, win32job.JobObjectExtendedLimitInformation)
        limits["BasicLimitInformation"]["LimitFlags"] = (
            win32job.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | win32job.JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
        )
        win32job.SetInformationJobObject(self._job, win32job.JobObjectExtendedLimitInformation, limits)
        self._name = f"m1win-{os.getpid()}"
        self._desktop = (
            None if visible else win32service.CreateDesktop(self._name, 0, win32con.GENERIC_ALL, None)
        )
        self.children: list[Child] = []

    def __enter__(self) -> Sandbox:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def start(self, arguments: list[str], folder: Path, output: Path) -> Child:
        """Start suspended, put into the job, then resume: the child is never outside our control."""
        environment = dict(os.environ)
        # Ignore a uiAccess request in the program's manifest (see Mumble's os_early_win.cpp).
        environment["__COMPAT_LAYER"] = "RunAsInvoker"
        inherit = pywintypes.SECURITY_ATTRIBUTES()
        inherit.bInheritHandle = True
        log = win32file.CreateFile(
            str(output),
            win32con.GENERIC_WRITE,
            win32con.FILE_SHARE_READ,
            inherit,
            win32con.CREATE_ALWAYS,
            win32con.FILE_ATTRIBUTE_NORMAL,
            None,
        )
        startup = win32process.STARTUPINFO()
        startup.dwFlags = win32con.STARTF_USESTDHANDLES
        startup.hStdOutput = startup.hStdError = log
        if self._desktop is not None:
            startup.lpDesktop = self._name
        try:
            process, thread, pid, _ = win32process.CreateProcess(
                None,
                subprocess.list2cmdline(arguments),
                None,
                None,
                True,
                win32con.CREATE_SUSPENDED | win32con.CREATE_NO_WINDOW | win32con.CREATE_UNICODE_ENVIRONMENT,
                environment,
                str(folder),
                startup,
            )
        finally:
            log.Close()
        try:
            win32job.AssignProcessToJobObject(self._job, process)
        except pywintypes.error:
            win32process.TerminateProcess(process, 1)
            raise
        win32process.ResumeThread(thread)
        child = Child(process, pid)
        self.children.append(child)
        return child

    def processes(self) -> tuple[int, ...]:
        """Everything that runs in the job: the clients and what they started themselves."""
        return win32job.QueryInformationJobObject(self._job, win32job.JobObjectBasicProcessIdList)

    def windows(self) -> list[tuple[int, str, int]]:
        """(process id, title, handle) of every visible top-level window on the hidden desktop."""
        return self._on_desktop(self._list_windows)

    def close_windows(self) -> None:
        """Ask the clients to quit, as if the user closed the window."""

        def close() -> None:
            for _, _, handle in self._list_windows():
                win32gui.PostMessage(handle, win32con.WM_CLOSE, 0, 0)

        self._on_desktop(close)

    def _list_windows(self) -> list[tuple[int, str, int]]:
        handles: list[int] = []
        try:
            if self._desktop is None:
                win32gui.EnumWindows(lambda handle, _: handles.append(handle) or True, None)
            else:
                handles = list(self._desktop.EnumDesktopWindows())
        except pywintypes.error as error:
            if error.winerror:  # 0 means: no window yet
                raise
        ours, found = self.processes(), []
        for handle in handles:
            try:
                pid = win32process.GetWindowThreadProcessId(handle)[1]
                if pid in ours and win32gui.IsWindowVisible(handle):
                    found.append((pid, win32gui.GetWindowText(handle), handle))
            except pywintypes.error:  # closed in the meantime
                continue
        return found

    def _on_desktop(self, action: Callable):
        """Window messages only reach windows on the desktop of the calling thread, so use a thread there."""
        with concurrent.futures.ThreadPoolExecutor(1) as pool:

            def work():
                if self._desktop is not None:
                    self._desktop.SetThreadDesktop()
                return action()

            return pool.submit(work).result(10)  # a failure must not look like "no windows"

    def stop_children(self, patience: float = 5) -> None:
        """Ask first, then end what still runs. A failed question never prevents the second step."""
        try:
            if any(child.running for child in self.children):
                self.close_windows()
        except Exception as error:  # noqa: BLE001
            print(f"could not ask the clients to quit ({error}); ending them")
            patience = 0
        deadline = time.monotonic() + patience
        for child in self.children:
            if child.wait(max(0.0, deadline - time.monotonic())) is None:
                win32process.TerminateProcess(child.handle, 1)
                child.wait(5)
        self.children = []

    def close(self) -> None:
        try:
            self.stop_children()
        finally:
            win32api.CloseHandle(self._job)
        if self._desktop is not None:
            self._desktop.CloseDesktop()


def refuse_store_python() -> None:
    """Python from the Microsoft Store starts its real process outside our job, and gives its children the
    identity of a Store app. Clean-up and microphone rights would then not be what we tested."""
    length = ctypes.c_uint32(0)
    if ctypes.windll.kernel32.GetCurrentPackageFullName(ctypes.byref(length), None) != NO_PACKAGE:
        raise Refused("this is Python from the Microsoft Store; use another one, see README.md")


def accept_ctrl_c() -> None:
    """Some shells and tools start programs with Ctrl+C switched off, and children inherit that."""
    ctypes.windll.kernel32.SetConsoleCtrlHandler(None, False)


def process_alive(pid: int) -> bool:
    handle = ctypes.windll.kernel32.OpenProcess(win32con.SYNCHRONIZE, False, pid)
    if not handle:
        return False
    try:
        return ctypes.windll.kernel32.WaitForSingleObject(handle, 0) == win32con.WAIT_TIMEOUT
    finally:
        ctypes.windll.kernel32.CloseHandle(handle)
