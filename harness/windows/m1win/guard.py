"""What keeps the owner's PC safe: checks before a run, watching during it, and clean-up in every case.

- Child processes live in a job object that Windows closes when this process ends, however it ends.
- They run on their own hidden desktop: no window, focus change, tray icon or notification for the owner.
- Default devices are compared before, during and after. We never change one, and stop when one changes.
- What must end does so at once, without a word first, see `ending.py`.
"""

from __future__ import annotations

import concurrent.futures
import contextlib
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
from .ending import LIMIT_CODE, STUCK_CODE, Lease, avoid_crash_reports, end_now, makes_crash_reports

SOFTWARE_BUSES = ("ROOT", "SWD")
SLEEP_SECONDS = 15.0  # a poll of one second that takes this long means that the PC slept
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


def missing_endpoints(route: Route) -> list[str]:
    """Parts of the route that are not active at this moment. Mumble would then take the default device."""
    active = ca.active_ids()
    return [part for part, device_id, _ in route.items() if device_id and device_id not in active]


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
        self.ours: set[int] = set()

    def pause(self, seconds: float) -> None:
        """Sleep, but keep looking."""
        end = time.monotonic() + seconds
        while (left := end - time.monotonic()) > 0:
            self.check()
            time.sleep(min(left, 0.5))

    def check(self) -> None:
        changed = [role for role, device in ca.default_devices().items() if device != self.start[role]]
        if changed:
            raise Refused(f"the default device changed during the run ({', '.join(changed)}); stopped")


class TimeLimit:
    """Ends this process at a fixed time of the clock, also if it hangs, and at once after sleep of the PC.

    Only the exit code says so. A word before that could wait for ever, with an open microphone.
    """

    def __init__(self, seconds: float) -> None:
        self._deadline, self._lease = time.time() + seconds, Lease(seconds)
        self._cancelled = threading.Event()
        threading.Thread(target=self._run, name="TimeLimit", daemon=True).start()

    def _run(self) -> None:
        last = time.time()
        while not self._cancelled.wait(min(1.0, max(0.05, self._deadline - time.time()))):
            now = time.time()
            slept = now - last > SLEEP_SECONDS or now < last - SLEEP_SECONDS  # or somebody set the clock
            if slept or now >= self._deadline:
                end_now(LIMIT_CODE)
            last = now

    def cancel(self) -> None:
        self._cancelled.set()
        self._lease.end()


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


def new_job() -> int:
    """A job object. All its processes end when its last handle closes, so at the latest with this process."""
    job = win32job.CreateJobObject(None, "")
    limits = win32job.QueryInformationJobObject(job, win32job.JobObjectExtendedLimitInformation)
    limits["BasicLimitInformation"]["LimitFlags"] = (
        win32job.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | win32job.JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
    )
    win32job.SetInformationJobObject(job, win32job.JobObjectExtendedLimitInformation, limits)
    return job


def start_in_job(
    job: int,
    arguments: list[str],
    folder: Path,
    environment: dict[str, str],
    flags: int = 0,
    startup=None,
) -> Child:
    """Start suspended, put into the job, then resume: the child is never outside our control."""
    avoid_crash_reports()  # it inherits this
    process, thread, pid, _ = win32process.CreateProcess(
        None,
        subprocess.list2cmdline(arguments),
        None,
        None,
        startup is not None,  # only then there is a handle for it
        win32con.CREATE_SUSPENDED | win32con.CREATE_UNICODE_ENVIRONMENT | flags,
        environment,
        str(folder),
        startup or win32process.STARTUPINFO(),
    )
    try:
        win32job.AssignProcessToJobObject(job, process)
        if makes_crash_reports(process):
            raise Refused("a crash of this program could write its memory to disk; it did not run")
    except BaseException:
        win32process.TerminateProcess(process, 1)
        raise
    win32process.ResumeThread(thread)
    return Child(process, pid)


def end_job(job: int, code: int = 1, seconds: float = 5) -> bool:
    """End everything in the job. Says if it is all gone.

    Windows takes a process out of the job some milliseconds before it has ended (9 ms was measured), so
    this waits for the processes themselves too.
    """
    ending = []
    for pid in win32job.QueryInformationJobObject(job, win32job.JobObjectBasicProcessIdList):
        with contextlib.suppress(pywintypes.error):  # it ended just now
            access = win32con.SYNCHRONIZE | win32con.PROCESS_QUERY_LIMITED_INFORMATION
            process = win32api.OpenProcess(access, False, pid)
            if win32job.IsProcessInJob(process, job):  # and not another one that got its number
                ending.append(process)
    win32job.TerminateJobObject(job, code)
    deadline = time.monotonic() + seconds
    while win32job.QueryInformationJobObject(job, win32job.JobObjectBasicProcessIdList):
        if time.monotonic() > deadline:
            return False
        time.sleep(0.01)
    for process in ending:
        most = max(0, round(1000 * (deadline - time.monotonic())))
        if win32event.WaitForSingleObject(process, most) != win32event.WAIT_OBJECT_0:
            return False
    return True


# Windows 11 itself adds this keyboard layout indicator to programs on a desktop without a taskbar.
WINDOWS_OWN_WINDOWS = ("UAC_InputIndicatorOverlayWnd", "UAC Input Indicator")


class Sandbox:
    """A job object and a hidden desktop for the clients. Nothing we start outlives this process."""

    def __init__(self, visible: bool = False) -> None:
        self._job = new_job()
        self._name = f"m1win-{os.getpid()}"
        self._desktop = (
            None if visible else win32service.CreateDesktop(self._name, 0, win32con.GENERIC_ALL, None)
        )
        self.children: list[Child] = []

    def __enter__(self) -> Sandbox:
        return self

    def __exit__(self, kind: type | None, *_: object) -> None:
        # Asking politely takes seconds. After a refusal the clients must be gone at once.
        self.close(patience=0 if kind and issubclass(kind, Refused) else 5)

    def start(self, arguments: list[str], folder: Path, output: Path, without: tuple[str, ...] = ()) -> Child:
        """Start a client. It gets our environment, but not the variables in `without`."""
        environment = {name: value for name, value in os.environ.items() if name not in without}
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
            no_window = win32con.CREATE_NO_WINDOW
            child = start_in_job(self._job, arguments, folder, environment, no_window, startup)
        finally:
            log.Close()
        self.children.append(child)
        return child

    def processes(self) -> tuple[int, ...]:
        """Everything that runs in the job: the clients and what they started themselves."""
        return win32job.QueryInformationJobObject(self._job, win32job.JobObjectBasicProcessIdList)

    def processor_time(self) -> int:
        """Used so far by all of them, also those that ended, in units of 100 ns."""
        used = win32job.QueryInformationJobObject(self._job, win32job.JobObjectBasicAccountingInformation)
        return used["TotalUserTime"] + used["TotalKernelTime"]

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
                kind = win32gui.GetClassName(handle)
                if pid in ours and win32gui.IsWindowVisible(handle) and kind not in WINDOWS_OWN_WINDOWS:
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
        failure = ""
        try:
            if patience and any(child.running for child in self.children):
                self.close_windows()
        except Exception as error:  # noqa: BLE001
            failure, patience = str(error), 0
        deadline = time.monotonic() + patience
        for child in self.children:
            if child.wait(max(0.0, deadline - time.monotonic())) is None:
                win32process.TerminateProcess(child.handle, 1)
                child.wait(5)
        self.children = []
        if failure:  # told last, because telling can take for ever
            print(f"could not ask the clients to quit ({failure}); ended them")

    def close(self, patience: float = 5) -> None:
        """Afterwards every client is gone, and with it its microphone. Otherwise this process ends too."""
        try:
            self.stop_children(patience)
        finally:
            if not end_job(self._job):
                end_now(STUCK_CODE)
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
