"""Core Audio bindings: endpoints, engine periods, sessions and streams.

Everything in `inventory()` and `default_devices()` is read-only: it activates `IAudioClient` to ask for
formats and periods, but never initialises a stream, so no device is opened. Only `streams.py` opens one.
"""

from __future__ import annotations

import ctypes
import dataclasses
from ctypes import HRESULT, POINTER, byref, c_float, c_int, c_int64, c_uint32, c_uint64, c_void_p, c_wchar_p
from ctypes import wintypes as w

import comtypes
from comtypes import CLSCTX_ALL, COMMETHOD, GUID, IUnknown

RENDER, CAPTURE = 0, 1
FLOW_NAMES = {RENDER: "render", CAPTURE: "capture"}
ROLES = {"console": 0, "multimedia": 1, "communications": 2}
STATES = {1: "active", 2: "disabled", 4: "not present", 8: "unplugged"}
ALL_STATES = 0xF

SHARED = 0
FLAG_LOOPBACK = 0x00020000
FLAG_EVENT = 0x00040000
BUFFERFLAGS_DISCONTINUITY = 1
BUFFERFLAGS_SILENT = 2
BUFFERFLAGS_TIMESTAMP_ERROR = 4

ole32 = ctypes.OleDLL("ole32")


class PROPERTYKEY(ctypes.Structure):
    _fields_ = [("fmtid", GUID), ("pid", w.DWORD)]


class PROPVARIANT(ctypes.Structure):
    class _Value(ctypes.Union):
        class _Blob(ctypes.Structure):
            _fields_ = [("size", w.ULONG), ("data", c_void_p)]

        _fields_ = [("text", c_wchar_p), ("uint", w.ULONG), ("blob", _Blob)]

    _fields_ = [("vt", w.USHORT), ("r1", w.USHORT), ("r2", w.USHORT), ("r3", w.USHORT), ("value", _Value)]


VT_LPWSTR, VT_UI4, VT_BLOB = 31, 19, 65


def _key(fmtid: str, pid: int) -> PROPERTYKEY:
    return PROPERTYKEY(GUID(fmtid), pid)


PKEY_FRIENDLY_NAME = _key("{a45c254e-df1c-4efd-8020-67d146a850e0}", 14)
PKEY_ADAPTER_NAME = _key("{026e516e-b814-414b-83cd-856d6fef4822}", 2)
PKEY_ENUMERATOR = _key("{a45c254e-df1c-4efd-8020-67d146a850e0}", 24)
PKEY_DEVICE_FORMAT = _key("{f19f064d-082c-4e27-bc73-6882a1bb8e4c}", 0)


class WAVEFORMATEX(ctypes.Structure):
    _pack_ = 1
    _layout_ = "ms"
    _fields_ = [
        ("tag", w.WORD),
        ("channels", w.WORD),
        ("rate", w.DWORD),
        ("bytes_per_second", w.DWORD),
        ("block_align", w.WORD),
        ("bits", w.WORD),
        ("extra", w.WORD),
    ]


class IPropertyStore(IUnknown):
    _iid_ = GUID("{886d8eeb-8cf2-4446-8d02-cdba1dbdcf99}")
    _methods_ = [
        COMMETHOD([], HRESULT, "GetCount", (["out"], POINTER(w.DWORD))),
        COMMETHOD([], HRESULT, "GetAt", (["in"], w.DWORD), (["out"], POINTER(PROPERTYKEY))),
        COMMETHOD([], HRESULT, "GetValue", (["in"], POINTER(PROPERTYKEY)), (["in"], POINTER(PROPVARIANT))),
    ]


class IMMDevice(IUnknown):
    _iid_ = GUID("{D666063F-1587-4E43-81F1-B948E807363F}")
    _methods_ = [
        COMMETHOD(
            [],
            HRESULT,
            "Activate",
            (["in"], POINTER(GUID)),
            (["in"], w.DWORD),
            (["in"], c_void_p),
            (["out"], POINTER(POINTER(IUnknown))),
        ),
        COMMETHOD(
            [], HRESULT, "OpenPropertyStore", (["in"], w.DWORD), (["out"], POINTER(POINTER(IPropertyStore)))
        ),
        COMMETHOD([], HRESULT, "GetId", (["out"], POINTER(c_void_p))),
        COMMETHOD([], HRESULT, "GetState", (["out"], POINTER(w.DWORD))),
    ]


class IMMDeviceCollection(IUnknown):
    _iid_ = GUID("{0BD7A1BE-7A1A-44DB-8397-CC5392387B5E}")
    _methods_ = [
        COMMETHOD([], HRESULT, "GetCount", (["out"], POINTER(w.UINT))),
        COMMETHOD([], HRESULT, "Item", (["in"], w.UINT), (["out"], POINTER(POINTER(IMMDevice)))),
    ]


class IMMDeviceEnumerator(IUnknown):
    _iid_ = GUID("{A95664D2-9614-4F35-A746-DE8DB63617E6}")
    _methods_ = [
        COMMETHOD(
            [],
            HRESULT,
            "EnumAudioEndpoints",
            (["in"], c_int),
            (["in"], w.DWORD),
            (["out"], POINTER(POINTER(IMMDeviceCollection))),
        ),
        COMMETHOD(
            [],
            HRESULT,
            "GetDefaultAudioEndpoint",
            (["in"], c_int),
            (["in"], c_int),
            (["out"], POINTER(POINTER(IMMDevice))),
        ),
        COMMETHOD([], HRESULT, "GetDevice", (["in"], c_wchar_p), (["out"], POINTER(POINTER(IMMDevice)))),
    ]


class IAudioClient(IUnknown):
    _iid_ = GUID("{1CB9AD4C-DBFA-4c32-B178-C2F568A703B2}")
    _methods_ = [
        COMMETHOD(
            [],
            HRESULT,
            "Initialize",
            (["in"], c_int),
            (["in"], w.DWORD),
            (["in"], c_int64),
            (["in"], c_int64),
            (["in"], POINTER(WAVEFORMATEX)),
            (["in"], c_void_p),
        ),
        COMMETHOD([], HRESULT, "GetBufferSize", (["out"], POINTER(c_uint32))),
        COMMETHOD([], HRESULT, "GetStreamLatency", (["out"], POINTER(c_int64))),
        COMMETHOD([], HRESULT, "GetCurrentPadding", (["out"], POINTER(c_uint32))),
        COMMETHOD(
            [],
            HRESULT,
            "IsFormatSupported",
            (["in"], c_int),
            (["in"], POINTER(WAVEFORMATEX)),
            (["in"], c_void_p),
        ),
        COMMETHOD([], HRESULT, "GetMixFormat", (["out"], POINTER(POINTER(WAVEFORMATEX)))),
        COMMETHOD([], HRESULT, "GetDevicePeriod", (["out"], POINTER(c_int64)), (["out"], POINTER(c_int64))),
        COMMETHOD([], HRESULT, "Start"),
        COMMETHOD([], HRESULT, "Stop"),
        COMMETHOD([], HRESULT, "Reset"),
        COMMETHOD([], HRESULT, "SetEventHandle", (["in"], w.HANDLE)),
        COMMETHOD([], HRESULT, "GetService", (["in"], POINTER(GUID)), (["out"], POINTER(POINTER(IUnknown)))),
    ]


class IAudioClient2(IAudioClient):
    _iid_ = GUID("{726778CD-F60A-4eda-82DE-E47610CD78AA}")
    _methods_ = [
        COMMETHOD([], HRESULT, "IsOffloadCapable", (["in"], c_int), (["out"], POINTER(w.BOOL))),
        COMMETHOD([], HRESULT, "SetClientProperties", (["in"], c_void_p)),
        COMMETHOD(
            [],
            HRESULT,
            "GetBufferSizeLimits",
            (["in"], POINTER(WAVEFORMATEX)),
            (["in"], w.BOOL),
            (["out"], POINTER(c_int64)),
            (["out"], POINTER(c_int64)),
        ),
    ]


class IAudioClient3(IAudioClient2):
    _iid_ = GUID("{7ED4EE07-8E67-4CD4-8C1A-2B7A5987AD42}")
    _methods_ = [
        COMMETHOD(
            [],
            HRESULT,
            "GetSharedModeEnginePeriod",
            (["in"], POINTER(WAVEFORMATEX)),
            (["out"], POINTER(c_uint32)),
            (["out"], POINTER(c_uint32)),
            (["out"], POINTER(c_uint32)),
            (["out"], POINTER(c_uint32)),
        ),
        COMMETHOD(
            [],
            HRESULT,
            "GetCurrentSharedModeEnginePeriod",
            (["out"], POINTER(POINTER(WAVEFORMATEX))),
            (["out"], POINTER(c_uint32)),
        ),
        COMMETHOD(
            [],
            HRESULT,
            "InitializeSharedAudioStream",
            (["in"], c_uint32),
            (["in"], c_uint32),
            (["in"], POINTER(WAVEFORMATEX)),
            (["in"], c_void_p),
        ),
    ]


class IAudioRenderClient(IUnknown):
    _iid_ = GUID("{F294ACFC-3146-4483-A7BF-ADDCA7C260E2}")
    _methods_ = [
        COMMETHOD([], HRESULT, "GetBuffer", (["in"], c_uint32), (["out"], POINTER(c_void_p))),
        COMMETHOD([], HRESULT, "ReleaseBuffer", (["in"], c_uint32), (["in"], w.DWORD)),
    ]


class IAudioCaptureClient(IUnknown):
    _iid_ = GUID("{C8ADBD64-E71E-48a0-A4DE-185C395CD317}")
    _methods_ = [
        COMMETHOD(
            [],
            HRESULT,
            "GetBuffer",
            (["out"], POINTER(c_void_p)),
            (["out"], POINTER(c_uint32)),
            (["out"], POINTER(w.DWORD)),
            (["out"], POINTER(c_uint64)),
            (["out"], POINTER(c_uint64)),
        ),
        COMMETHOD([], HRESULT, "ReleaseBuffer", (["in"], c_uint32)),
        COMMETHOD([], HRESULT, "GetNextPacketSize", (["out"], POINTER(c_uint32))),
    ]


class IAudioSessionControl2(IUnknown):
    """IAudioSessionControl and IAudioSessionControl2 in one, in vtable order."""

    _iid_ = GUID("{bfb7ff88-7239-4fc9-8fa2-07c950be9c6d}")
    _methods_ = [
        COMMETHOD([], HRESULT, "GetState", (["out"], POINTER(c_int))),
        COMMETHOD([], HRESULT, "GetDisplayName", (["out"], POINTER(c_void_p))),
        COMMETHOD([], HRESULT, "SetDisplayName", (["in"], c_wchar_p), (["in"], c_void_p)),
        COMMETHOD([], HRESULT, "GetIconPath", (["out"], POINTER(c_void_p))),
        COMMETHOD([], HRESULT, "SetIconPath", (["in"], c_wchar_p), (["in"], c_void_p)),
        COMMETHOD([], HRESULT, "GetGroupingParam", (["out"], POINTER(GUID))),
        COMMETHOD([], HRESULT, "SetGroupingParam", (["in"], c_void_p), (["in"], c_void_p)),
        COMMETHOD([], HRESULT, "RegisterAudioSessionNotification", (["in"], c_void_p)),
        COMMETHOD([], HRESULT, "UnregisterAudioSessionNotification", (["in"], c_void_p)),
        COMMETHOD([], HRESULT, "GetSessionIdentifier", (["out"], POINTER(c_void_p))),
        COMMETHOD([], HRESULT, "GetSessionInstanceIdentifier", (["out"], POINTER(c_void_p))),
        COMMETHOD([], HRESULT, "GetProcessId", (["out"], POINTER(w.DWORD))),
    ]


class IAudioSessionEnumerator(IUnknown):
    _iid_ = GUID("{E2F5BB11-0570-40CA-ACDD-3AA01277DEE8}")
    _methods_ = [
        COMMETHOD([], HRESULT, "GetCount", (["out"], POINTER(c_int))),
        COMMETHOD([], HRESULT, "GetSession", (["in"], c_int), (["out"], POINTER(POINTER(IUnknown)))),
    ]


class IAudioSessionManager2(IUnknown):
    _iid_ = GUID("{77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F}")
    _methods_ = [
        COMMETHOD(
            [],
            HRESULT,
            "GetAudioSessionControl",
            (["in"], c_void_p),
            (["in"], w.DWORD),
            (["out"], POINTER(POINTER(IUnknown))),
        ),
        COMMETHOD(
            [],
            HRESULT,
            "GetSimpleAudioVolume",
            (["in"], c_void_p),
            (["in"], w.DWORD),
            (["out"], POINTER(POINTER(IUnknown))),
        ),
        COMMETHOD([], HRESULT, "GetSessionEnumerator", (["out"], POINTER(POINTER(IAudioSessionEnumerator)))),
    ]


class IAudioEndpointVolume(IUnknown):
    """Only the read methods are named; the setters are placeholders so that nobody calls them by accident."""

    _iid_ = GUID("{5CDF2C82-841E-4546-9722-0CF74078229A}")
    _methods_ = [
        COMMETHOD([], HRESULT, "_RegisterControlChangeNotify", (["in"], c_void_p)),
        COMMETHOD([], HRESULT, "_UnregisterControlChangeNotify", (["in"], c_void_p)),
        COMMETHOD([], HRESULT, "GetChannelCount", (["out"], POINTER(w.UINT))),
        COMMETHOD([], HRESULT, "_SetMasterVolumeLevel", (["in"], c_float), (["in"], c_void_p)),
        COMMETHOD([], HRESULT, "_SetMasterVolumeLevelScalar", (["in"], c_float), (["in"], c_void_p)),
        COMMETHOD([], HRESULT, "GetMasterVolumeLevel", (["out"], POINTER(c_float))),
        COMMETHOD([], HRESULT, "GetMasterVolumeLevelScalar", (["out"], POINTER(c_float))),
        COMMETHOD(
            [], HRESULT, "_SetChannelVolumeLevel", (["in"], w.UINT), (["in"], c_float), (["in"], c_void_p)
        ),
        COMMETHOD(
            [],
            HRESULT,
            "_SetChannelVolumeLevelScalar",
            (["in"], w.UINT),
            (["in"], c_float),
            (["in"], c_void_p),
        ),
        COMMETHOD([], HRESULT, "_GetChannelVolumeLevel", (["in"], w.UINT), (["out"], POINTER(c_float))),
        COMMETHOD([], HRESULT, "_GetChannelVolumeLevelScalar", (["in"], w.UINT), (["out"], POINTER(c_float))),
        COMMETHOD([], HRESULT, "_SetMute", (["in"], w.BOOL), (["in"], c_void_p)),
        COMMETHOD([], HRESULT, "GetMute", (["out"], POINTER(w.BOOL))),
    ]


CLSID_MMDEVICE_ENUMERATOR = GUID("{BCDE0395-E52F-467C-8E3D-C4579291692E}")


@dataclasses.dataclass(frozen=True)
class Endpoint:
    id: str
    flow: int
    state: str
    name: str
    adapter: str
    bus: str = ""  # ROOT for software devices; USB, HDAUDIO and so on for real hardware
    device_format: str = ""
    mix_format: str = ""
    default_period_ms: float = 0.0
    minimum_period_ms: float = 0.0
    engine_frames: tuple[int, ...] = ()  # default, fundamental, minimum, maximum
    current_frames: int = 0
    volume: float | None = None
    muted: bool | None = None

    @property
    def active(self) -> bool:
        return self.state == "active"


def initialise_com() -> None:
    """Join the multithreaded apartment. Every thread that touches COM calls this once."""
    try:
        comtypes.CoInitializeEx(comtypes.COINIT_MULTITHREADED)
    except OSError as error:  # the thread already has an apartment
        if (error.winerror or 0) & 0xFFFFFFFF != 0x80010106:
            raise


def _take_string(pointer: int | None) -> str:
    if not pointer:
        return ""
    text = ctypes.wstring_at(pointer)
    ctypes.windll.ole32.CoTaskMemFree(c_void_p(pointer))
    return text


def _enumerator() -> IMMDeviceEnumerator:
    return comtypes.CoCreateInstance(CLSID_MMDEVICE_ENUMERATOR, IMMDeviceEnumerator, CLSCTX_ALL)


def device(device_id: str) -> IMMDevice:
    return _enumerator().GetDevice(device_id)


def activate(device: IMMDevice, interface: type[IUnknown]):
    return device.Activate(byref(interface._iid_), CLSCTX_ALL, None).QueryInterface(interface)


def describe_format(fmt: WAVEFORMATEX) -> str:
    kind = {1: "int", 3: "float", 0xFFFE: "ext"}.get(fmt.tag, hex(fmt.tag))
    return f"{fmt.rate} Hz, {fmt.channels} ch, {fmt.bits} bit {kind}"


def _property(store: IPropertyStore, key: PROPERTYKEY) -> str:
    value = PROPVARIANT()
    try:
        store.GetValue(byref(key), byref(value))
    except comtypes.COMError:
        return ""
    try:
        if value.vt == VT_LPWSTR:
            return value.value.text or ""
        if value.vt == VT_BLOB and value.value.blob.size >= ctypes.sizeof(WAVEFORMATEX):
            return describe_format(WAVEFORMATEX.from_address(value.value.blob.data))
        return str(value.value.uint) if value.vt == VT_UI4 else ""
    finally:
        ole32.PropVariantClear(byref(value))


def _describe(device: IMMDevice, flow: int) -> Endpoint:
    store = device.OpenPropertyStore(0)
    state = STATES.get(device.GetState(), "?")
    facts: dict = {
        "id": _take_string(device.GetId()),
        "flow": flow,
        "state": state,
        "name": _property(store, PKEY_FRIENDLY_NAME),
        "adapter": _property(store, PKEY_ADAPTER_NAME),
        "bus": _property(store, PKEY_ENUMERATOR),
        "device_format": _property(store, PKEY_DEVICE_FORMAT),
    }
    if state != "active":
        return Endpoint(**facts)
    try:
        client = activate(device, IAudioClient)
        mix = client.GetMixFormat()
        default, minimum = client.GetDevicePeriod()
        facts |= {
            "mix_format": describe_format(mix.contents),
            "default_period_ms": default / 1e4,
            "minimum_period_ms": minimum / 1e4,
        }
        try:
            facts["engine_frames"] = tuple(
                client.QueryInterface(IAudioClient3).GetSharedModeEnginePeriod(mix)
            )
            current_format, current = client.QueryInterface(IAudioClient3).GetCurrentSharedModeEnginePeriod()
            facts["current_frames"] = current
            ctypes.windll.ole32.CoTaskMemFree(current_format)
        except (comtypes.COMError, OSError):
            pass
        ctypes.windll.ole32.CoTaskMemFree(mix)
        volume = activate(device, IAudioEndpointVolume)
        facts |= {"volume": round(volume.GetMasterVolumeLevelScalar(), 3), "muted": bool(volume.GetMute())}
    except (comtypes.COMError, OSError) as error:
        facts["mix_format"] = f"unavailable ({error})"
    return Endpoint(**facts)


def inventory(states: int = ALL_STATES) -> list[Endpoint]:
    """Every audio endpoint, without opening any stream."""
    found = []
    for flow in (RENDER, CAPTURE):
        collection = _enumerator().EnumAudioEndpoints(flow, states)
        found += [_describe(collection.Item(i), flow) for i in range(collection.GetCount())]
    return found


def active_ids() -> list[str]:
    found = []
    for flow in (RENDER, CAPTURE):
        collection = _enumerator().EnumAudioEndpoints(flow, 1)
        found += [_take_string(collection.Item(i).GetId()) for i in range(collection.GetCount())]
    return found


def endpoint(device_id: str) -> Endpoint:
    flow = CAPTURE if device_id.startswith("{0.0.1.") else RENDER
    return _describe(device(device_id), flow)


def default_devices() -> dict[str, str]:
    """Ids of the default device per flow and role, for example {'render/console': '{0.0.0...}'}."""
    devices, enumerator = {}, _enumerator()
    for flow, flow_name in FLOW_NAMES.items():
        for role, number in ROLES.items():
            try:
                devices[f"{flow_name}/{role}"] = _take_string(
                    enumerator.GetDefaultAudioEndpoint(flow, number).GetId()
                )
            except comtypes.COMError:
                devices[f"{flow_name}/{role}"] = ""
    return devices


def sessions(device_id: str) -> list[tuple[int, str]]:
    """(process id, state) of every audio session on an endpoint."""
    manager = activate(device(device_id), IAudioSessionManager2)
    listing = manager.GetSessionEnumerator()
    result = []
    for index in range(listing.GetCount()):
        control = listing.GetSession(index).QueryInterface(IAudioSessionControl2)
        try:
            pid = control.GetProcessId()
        except (comtypes.COMError, OSError):  # AUDCLNT_S_NO_SINGLE_PROCESS and friends
            pid = 0
        result.append((pid, {0: "inactive", 1: "active", 2: "expired"}.get(control.GetState(), "?")))
    return result
