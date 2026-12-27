//! Windows: WASAPI in shared mode, driven by events.
//!
//! This file finds and watches devices, [`stream`] opens them.
//!
//! Sources, all in Microsoft's documentation: "Core Audio APIs", "Low Latency Audio",
//! "Recovering from an Invalid-Device Error", "Device Events" and the pages of each interface.

use std::sync::Arc;

use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName,
};
use windows::Win32::Foundation::{
    E_ACCESSDENIED, E_INVALIDARG, ERROR_NOT_FOUND, ERROR_SERVICE_NOT_ACTIVE, HANDLE, PROPERTYKEY,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_RESOURCES_INVALIDATED,
    AUDCLNT_E_SERVICE_NOT_RUNNING, AUDCLNT_E_UNSUPPORTED_FORMAT, DEVICE_STATE, DEVICE_STATE_ACTIVE,
    EDataFlow, ERole, Headphones, Headset, IMMDevice, IMMDeviceEnumerator, IMMEndpoint,
    IMMNotificationClient, IMMNotificationClient_Impl, LineLevel, MMDeviceEnumerator, Microphone,
    PKEY_AudioEndpoint_FormFactor, SPDIF, Speakers, eCapture, eCommunications, eMultimedia,
    eRender,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, CoCreateInstance, CoIncrementMTAUsage, CoTaskMemFree, STGM_READ,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};
use windows::core::{BSTR, Error, HSTRING, Interface, PCWSTR, PWSTR, implement, w};

use crate::backend::{
    Backend, Connect, Connection, DeviceId, DeviceInfo, Direction, Failure, Kind, OpenRequest,
    Role, Running,
};
use crate::capture::CaptureIn;
use crate::playback::PlaybackOut;
use crate::wake::Wake;
use crate::{Priority, Time};

mod silence;
mod stream;

/// `RPC_S_SERVER_UNAVAILABLE`: the audio service went away during a call.
const SERVER_UNAVAILABLE: u32 = 1722;

fn failure(error: Error) -> Failure {
    let code = error.code();
    // How an HRESULT holds a plain error number of Windows.
    let plain = |number: u32| code.0 as u32 == 0x8007_0000 | number;
    match code {
        AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_RESOURCES_INVALIDATED => Failure::Changed,
        AUDCLNT_E_DEVICE_IN_USE => Failure::Busy,
        AUDCLNT_E_UNSUPPORTED_FORMAT => Failure::Unsupported,
        AUDCLNT_E_SERVICE_NOT_RUNNING => Failure::NoService,
        E_ACCESSDENIED => Failure::Denied,
        _ if plain(ERROR_NOT_FOUND.0) => Failure::NoDevice,
        _ if plain(ERROR_SERVICE_NOT_ACTIVE.0) || plain(SERVER_UNAVAILABLE) => Failure::NoService,
        _ => Failure::Other(code.0),
    }
}

/// The performance counter of Windows. WASAPI uses it for its time stamps as well.
#[derive(Debug, Clone, Copy)]
struct Clock {
    /// Ticks per second.
    frequency: i64,
    /// In units of 100 ns, as WASAPI counts.
    start: u64,
}

impl Clock {
    fn new() -> Self {
        let mut clock = Self {
            frequency: 0,
            start: 0,
        };
        // SAFETY: the pointer is valid during the call. It never fails since Windows XP.
        let _ = unsafe { QueryPerformanceFrequency(&mut clock.frequency) };
        clock.frequency = clock.frequency.max(1);
        clock.start = clock.units();
        clock
    }

    fn units(self) -> u64 {
        let mut ticks = 0;
        // SAFETY: the pointer is valid during the call. It never fails since Windows XP.
        let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
        (i128::from(ticks) * 10_000_000 / i128::from(self.frequency)) as u64
    }

    fn now(self) -> Time {
        self.time(self.units())
    }

    /// A time stamp of WASAPI on our clock.
    fn time(self, units: u64) -> Time {
        let units = units.saturating_sub(self.start);
        Time::new(units / 10_000_000, (units % 10_000_000) as u32 * 100)
    }
}

/// Raises the priority of the current thread, with the Multimedia Class Scheduler Service.
pub(crate) struct Boost(HANDLE);

impl Boost {
    pub(crate) fn new() -> Option<Self> {
        let mut task = 0;
        // SAFETY: the name is a constant with a zero at the end, and `task` lives long enough.
        let handle = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) };
        handle.ok().map(Self)
    }
}

impl Drop for Boost {
    fn drop(&mut self) {
        // SAFETY: the handle came from this thread, because this type cannot leave it.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator, Failure> {
    // SAFETY: `Wasapi` keeps the multithreaded apartment alive, so every thread is in one.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(failure)
}

fn flow(direction: Direction) -> EDataFlow {
    match direction {
        Direction::Capture => eCapture,
        Direction::Playback => eRender,
    }
}

/// Takes over a text that COM allocated.
///
/// # Safety
///
/// `text` must come from a COM function that leaves freeing it to the caller.
unsafe fn take_text(text: PWSTR) -> Option<String> {
    // SAFETY: COM returns a text with a zero at the end.
    let result = unsafe { text.to_string() }.ok();
    // SAFETY: it belongs to us, and nobody uses it after this.
    unsafe { CoTaskMemFree(Some(text.0.cast_const().cast())) };
    result
}

fn id(device: &IMMDevice) -> Result<DeviceId, Failure> {
    // SAFETY: a plain call. The text is ours, as the documentation says.
    let text = unsafe { device.GetId().map(|text| take_text(text)) }.map_err(failure)?;
    text.map(DeviceId).ok_or(Failure::Unsupported)
}

/// Reads a property. This does not open the device.
fn property(device: &IMMDevice, key: &PROPERTYKEY) -> Option<PROPVARIANT> {
    // SAFETY: plain calls with a valid key.
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        store.GetValue(key).ok()
    }
}

fn kind(device: &IMMDevice) -> Kind {
    let factor = property(device, &PKEY_AudioEndpoint_FormFactor);
    let factor = factor.and_then(|value| u32::try_from(&value).ok());
    let known = [
        (Speakers, Kind::Speakers),
        (Headphones, Kind::Headphones),
        (Headset, Kind::Headset),
        (Microphone, Kind::Microphone),
        (LineLevel, Kind::Line),
        (SPDIF, Kind::Line),
    ];
    let found = known.iter().find(|(code, _)| Some(code.0 as u32) == factor);
    found.map_or(Kind::Unknown, |(_, kind)| *kind)
}

/// Empty if the device has no such text, and `None` if Windows did not answer.
fn text(device: &IMMDevice, key: &PROPERTYKEY) -> Option<String> {
    let text = BSTR::try_from(&property(device, key)?).ok()?;
    Some(String::from_utf16_lossy(&text))
}

/// Tells the connection from the name of the part of Windows that found the device.
fn connection(enumerator: Option<&str>) -> Connection {
    let Some(name) = enumerator else {
        // A headset that is unknown for a moment would open without a question.
        return Connection::Unread;
    };
    let name = name.to_ascii_uppercase();
    match name.as_str() {
        "HDAUDIO" => Connection::BuiltIn,
        "USB" => Connection::Usb,
        "ROOT" => Connection::Virtual,
        // There are several: BTHENUM, BTHHFENUM, BTHLE...
        _ if name.starts_with("BTH") => Connection::Bluetooth,
        // Newer laptops have other names for built-in sound. The same chips can also do the work
        // for a Bluetooth headset, so a guess could be wrong in the bad direction.
        _ => Connection::Unknown,
    }
}

fn describe(device: &IMMDevice, direction: Direction) -> Result<DeviceInfo, Failure> {
    let id = id(device)?;
    let name = text(device, &PKEY_Device_FriendlyName).filter(|name| !name.is_empty());
    let enumerator = text(device, &PKEY_Device_EnumeratorName);
    Ok(DeviceInfo {
        name: name.unwrap_or_else(|| id.0.clone()),
        kind: kind(device),
        connection: connection(enumerator.as_deref()),
        id,
        direction,
    })
}

/// The device with this id, if it is there and switched on. An error if it is for the other
/// direction. WASAPI would open and start it without complaint.
fn find(id: &DeviceId, direction: Direction) -> Result<Option<IMMDevice>, Failure> {
    let enumerator = enumerator()?;
    let name = HSTRING::from(id.0.as_str());
    // SAFETY: `name` is a text with a zero at the end and lives during the call.
    let device = match unsafe { enumerator.GetDevice(PCWSTR(name.as_ptr())) } {
        Ok(device) => device,
        // A text that is no id at all, for example from a settings file.
        Err(error) if error.code() == E_INVALIDARG => return Ok(None),
        Err(error) => match failure(error) {
            Failure::NoDevice => return Ok(None),
            other => return Err(other),
        },
    };
    // SAFETY: plain calls.
    let (found, state) = unsafe {
        let endpoint: IMMEndpoint = device.cast().map_err(failure)?;
        let found = endpoint.GetDataFlow().map_err(failure)?;
        (found, device.GetState().map_err(failure)?)
    };
    if found != flow(direction) {
        return Err(Failure::WrongDirection);
    }
    Ok((state == DEVICE_STATE_ACTIVE).then_some(device))
}

/// The audio system of Windows 10 and later.
pub struct Wasapi {
    clock: Clock,
}

impl Default for Wasapi {
    fn default() -> Self {
        Self::new()
    }
}

impl Wasapi {
    /// Opens nothing.
    pub fn new() -> Self {
        // Every thread that does not choose an apartment itself is now in the multithreaded one,
        // for as long as the program runs. The other objects here rely on that, so this is never
        // undone. If it fails, every later call reports an error.
        // SAFETY: a plain call.
        let _ = unsafe { CoIncrementMTAUsage() };
        Self {
            clock: Clock::new(),
        }
    }
}

impl Backend for Wasapi {
    fn raise_priority(&self) -> Option<Priority> {
        crate::raise_priority()
    }

    fn now(&self) -> Time {
        self.clock.now()
    }

    fn stamp(&self, time: Time) -> u64 {
        (self.clock.start * 100).saturating_add(time.as_nanos() as u64)
    }

    fn devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, Failure> {
        let enumerator = enumerator()?;
        // SAFETY: plain calls.
        let (list, count) = unsafe {
            let list = enumerator
                .EnumAudioEndpoints(flow(direction), DEVICE_STATE_ACTIVE)
                .map_err(failure)?;
            let count = list.GetCount().map_err(failure)?;
            (list, count)
        };
        let devices = (0..count).filter_map(|index| {
            // SAFETY: a plain call with an index below the count.
            let device = unsafe { list.Item(index) }.ok()?;
            // One that disappears at this moment is just left out.
            describe(&device, direction).ok()
        });
        Ok(devices.collect())
    }

    fn default_device(
        &self,
        direction: Direction,
        role: Role,
    ) -> Result<Option<DeviceId>, Failure> {
        let role = match role {
            Role::Voice => eCommunications,
            Role::Media => eMultimedia,
        };
        let enumerator = enumerator()?;
        // SAFETY: a plain call.
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(flow(direction), role) };
        match device.map_err(failure) {
            Ok(device) => id(&device).map(Some),
            Err(Failure::NoDevice) => Ok(None),
            Err(other) => Err(other),
        }
    }

    fn is_present(&self, direction: Direction, device: &DeviceId) -> Result<bool, Failure> {
        find(device, direction).map(|device| device.is_some())
    }

    fn watch(&self, wake: Arc<Wake>) -> Result<Box<dyn Send>, Failure> {
        let enumerator = enumerator()?;
        let client: IMMNotificationClient = Listener { wake }.into();
        // SAFETY: `Watch` keeps the client alive until after it is unregistered.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.map_err(failure)?;
        Ok(Box::new(Watch { enumerator, client }))
    }

    fn open_capture(
        &self,
        request: &OpenRequest,
        connect: Connect<CaptureIn>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        stream::open(request, connect, wake, self.clock)
    }

    fn open_playback(
        &self,
        request: &OpenRequest,
        connect: Connect<PlaybackOut>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        stream::open(request, connect, wake, self.clock)
    }
}

/// Windows calls this on a thread of its own, where it must not wait or use WASAPI. So it only
/// passes the news on.
#[implement(IMMNotificationClient)]
struct Listener {
    wake: Arc<Wake>,
}

impl IMMNotificationClient_Impl for Listener_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        self.wake.call();
        Ok(())
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        self.wake.call();
        Ok(())
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        self.wake.call();
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        _: EDataFlow,
        _: ERole,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        self.wake.call();
        Ok(())
    }

    /// Comes often and says nothing that a stream does not notice itself.
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

struct Watch {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

// SAFETY: both objects live in the multithreaded apartment, where every thread may use and release
// them. `Listener` itself is safe to share: it only holds an `Arc<Wake>`.
unsafe impl Send for Watch {}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the same client that was registered.
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}

#[cfg(test)]
mod tests {
    use windows::core::HRESULT;

    use super::*;

    #[test]
    fn errors_of_windows_get_a_meaning() {
        let code = |code: u32| failure(Error::from_hresult(HRESULT(code as i32)));
        assert_eq!(code(0x8889_0004), Failure::Changed);
        assert_eq!(code(0x8889_0026), Failure::Changed);
        assert_eq!(code(0x8889_000a), Failure::Busy);
        assert_eq!(code(0x8889_0008), Failure::Unsupported);
        assert_eq!(code(0x8889_0010), Failure::NoService);
        assert_eq!(code(0x8007_0426), Failure::NoService);
        assert_eq!(code(0x8007_06ba), Failure::NoService);
        assert_eq!(code(0x8007_0490), Failure::NoDevice);
        assert_eq!(code(0x8007_0005), Failure::Denied);
        assert_eq!(code(0x8000_4005), Failure::Other(0x8000_4005_u32 as i32));
    }

    #[test]
    fn every_kind_of_bluetooth_is_recognised_and_nothing_is_guessed() {
        for name in ["BTHENUM", "BTHHFENUM", "BTHLEDevice", "bthenum"] {
            assert_eq!(connection(Some(name)), Connection::Bluetooth);
        }
        assert_eq!(connection(Some("HDAUDIO")), Connection::BuiltIn);
        assert_eq!(connection(Some("USB")), Connection::Usb);
        assert_eq!(connection(Some("ROOT")), Connection::Virtual);
        for name in ["", "INTELAUDIO", "SWD"] {
            assert_eq!(connection(Some(name)), Connection::Unknown);
        }
        assert_eq!(connection(None), Connection::Unread, "no answer");
    }

    #[test]
    fn the_clock_runs_and_knows_the_time_stamps_of_windows() {
        let backend = Wasapi::new();
        let clock = backend.clock;
        let before = clock.now();
        let units = clock.units();
        let after = clock.now();
        assert!(before <= clock.time(units) && clock.time(units) <= after);
        // Back to what another program would read.
        assert_eq!(backend.stamp(clock.time(units)), units * 100);
        assert!(after < Time::from_secs(60));
        std::thread::sleep(Time::from_millis(20));
        assert!(clock.now() >= after + Time::from_millis(19));
        assert_eq!(clock.time(0), Time::ZERO);
    }

    /// Only lists what is there and opens nothing. It has to work with and without devices.
    #[test]
    fn listing_devices_opens_nothing_and_works_without_any() {
        let backend = Wasapi::new();
        let sides = [Direction::Capture, Direction::Playback];
        for (direction, other) in sides.into_iter().zip(sides.into_iter().rev()) {
            let devices = match backend.devices(direction) {
                Ok(devices) => devices,
                // A server without the audio service.
                Err(why) => {
                    println!("{direction:?}: {why}");
                    continue;
                }
            };
            println!("{direction:?}: {} devices", devices.len());
            for device in &devices {
                assert_eq!(backend.is_present(direction, &device.id), Ok(true));
                let refused = backend.is_present(other, &device.id);
                assert_eq!(refused, Err(Failure::WrongDirection));
                assert!(!device.name.is_empty());
            }
            for role in [Role::Voice, Role::Media] {
                let default = backend.default_device(direction, role).unwrap();
                assert_eq!(default.is_some(), !devices.is_empty());
                assert!(default.is_none_or(|id| devices.iter().any(|d| d.id == id)));
            }
        }
        let zeros = "{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}";
        for nonsense in ["", "x", zeros] {
            let present = backend.is_present(Direction::Capture, &DeviceId(nonsense.into()));
            assert!(!matches!(present, Ok(true)), "{nonsense}");
        }
        drop(backend.watch(Arc::new(Wake::new())));
    }
}
