"""Read Voicemeeter's edition, version, levels and routing through its Remote API.

Only getters are bound. There is deliberately no binding for the functions that set parameters, send
macro commands or start, stop or restart Voicemeeter: it carries the owner's own sound.
"""

from __future__ import annotations

import ctypes
import time
import winreg
from pathlib import Path

UNINSTALL_KEY = (
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\VB:Voicemeeter {17359A74-1236-5467}"
)
EDITIONS = {1: "Voicemeeter (standard)", 2: "Voicemeeter Banana", 3: "Voicemeeter Potato"}
STRIPS = {
    1: (2, 1, ("A1", "B1")),
    2: (3, 2, ("A1", "A2", "A3", "B1", "B2")),
    3: (5, 3, ("A1", "A2", "A3", "A4", "A5", "B1", "B2", "B3")),
}


def _library() -> ctypes.WinDLL | None:
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, UNINSTALL_KEY) as key:
            folder = Path(winreg.QueryValueEx(key, "UninstallString")[0]).parent
    except OSError:
        return None
    path = folder / "VoicemeeterRemote64.dll"
    return ctypes.WinDLL(str(path)) if path.exists() else None


class Remote:
    def __init__(self, library: ctypes.WinDLL):
        self._library = library

    def number(self, name: str) -> float | None:
        value = ctypes.c_float()
        failed = self._library.VBVMR_GetParameterFloat(name.encode(), ctypes.byref(value))
        return None if failed else round(value.value, 2)

    def text(self, name: str) -> str:
        buffer = ctypes.create_unicode_buffer(512)
        return "" if self._library.VBVMR_GetParameterStringW(name.encode(), buffer) else buffer.value

    def level(self, kind: int, channel: int) -> float:
        value = ctypes.c_float()
        self._library.VBVMR_GetLevel(kind, channel, ctypes.byref(value))
        return round(value.value, 5)


def routing() -> dict | None:
    """Edition, version and routing, or None when Voicemeeter is absent or not running."""
    library = _library()
    if library is None:
        return None
    logged_in = library.VBVMR_Login()
    try:
        if logged_in != 0:  # 1 means: installed, but not running. We never start it.
            return None
        for _ in range(20):  # the first parameters arrive a moment after the login
            library.VBVMR_IsParametersDirty()
            time.sleep(0.02)
        kind, version = ctypes.c_long(), ctypes.c_long()
        library.VBVMR_GetVoicemeeterType(ctypes.byref(kind))
        library.VBVMR_GetVoicemeeterVersion(ctypes.byref(version))
        remote = Remote(library)
        hardware, virtual, buses = STRIPS.get(kind.value, STRIPS[1])
        names = ["mono", "mute", "gain", *buses]
        strips = {}
        for index in range(hardware + virtual):
            strips[index] = {
                "kind": "hardware" if index < hardware else "virtual",
                "label": remote.text(f"Strip[{index}].Label"),
                "device": remote.text(f"Strip[{index}].device.name"),
                "device_rate": remote.number(f"Strip[{index}].device.sr"),
                **{name: remote.number(f"Strip[{index}].{name}") for name in names},
            }
        outputs = {
            index: {
                "device": remote.text(f"Bus[{index}].device.name"),
                "device_rate": remote.number(f"Bus[{index}].device.sr"),
                "mute": remote.number(f"Bus[{index}].mute"),
                "gain": remote.number(f"Bus[{index}].gain"),
            }
            for index in range(len(buses))
        }
        return {
            "edition": EDITIONS.get(kind.value, f"type {kind.value}"),
            "version": ".".join(str(version.value >> shift & 255) for shift in (24, 16, 8, 0)),
            "engine_rate": remote.number("Option.sr"),
            "asio_rate": remote.number("Option.ASIOsr"),
            "buffer_mme": remote.number("Option.buffer.mme"),
            "buffer_wdm": remote.number("Option.buffer.wdm"),
            "buffer_ks": remote.number("Option.buffer.ks"),
            "strips": strips,
            "buses": outputs,
            "bus_names": buses,
        }
    finally:
        library.VBVMR_Logout()


def main() -> None:
    state = routing()
    if state is None:
        print("Voicemeeter is not installed or not running")
        return
    strips, buses = state.pop("strips"), state.pop("buses")
    print(state)
    for name, table in (("strip", strips), ("bus", buses)):
        for index, values in table.items():
            print(f"{name} {index}: {values}")


if __name__ == "__main__":
    main()
