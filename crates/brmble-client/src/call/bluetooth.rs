//! Keeps the microphone of a Bluetooth headset closed until the user agrees.
//!
//! Opening it puts the whole headset in the quality of a telephone, for every program. It does not
//! matter how it became the device: chosen, the default from the start, or the default since the headset
//! was switched on during a call. So this stands between the call and the devices, where all of these
//! come together.
//!
//! Only a device that says that it is Bluetooth has to ask, and once is enough for the whole call.
//! [`Connection::Unknown`] can be one too, but it can be anything, so it opens. If the system did not
//! tell the connection at all, nobody can judge: the microphone stays closed and the stream tries again.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use brmble_device::{
    Backend, CaptureIn, Connect, Connection, DeviceId, DeviceInfo, Direction, Failure, OpenRequest,
    PlaybackOut, Priority, Role, Running, Selection, Time, Wake,
};

/// The devices of a call. Loudspeakers pass, also those of a headset.
pub(super) struct Guard {
    inner: Arc<dyn Backend>,
    state: Mutex<State>,
}

struct State {
    allowed: Vec<DeviceId>,
    /// What the user chose.
    selection: Selection,
    /// The headset that was refused last.
    refused: Option<DeviceInfo>,
    /// The microphone that opened last, if the call follows the default.
    used: Option<DeviceId>,
    /// Whatever said once that it is Bluetooth. A later answer can be worse.
    headsets: Vec<DeviceId>,
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Open,
    Ask,
    /// Nobody knows now. The next answer of the system counts.
    Wait,
}

impl State {
    fn judge(&self, device: &DeviceInfo) -> Verdict {
        match device.connection {
            _ if self.allowed.contains(&device.id) => Verdict::Open,
            Connection::Bluetooth => Verdict::Ask,
            Connection::Unread => Verdict::Wait,
            Connection::BuiltIn | Connection::Usb | Connection::Virtual | Connection::Unknown => {
                Verdict::Open
            }
        }
    }

    /// Adds what the device said before.
    fn remember(&mut self, device: &mut DeviceInfo) {
        let known = self.headsets.contains(&device.id);
        if known {
            device.connection = Connection::Bluetooth;
        } else if device.connection == Connection::Bluetooth {
            self.headsets.push(device.id.clone());
        }
    }
}

impl Guard {
    pub fn new(inner: Arc<dyn Backend>, selection: Selection, allowed: Vec<DeviceId>) -> Self {
        Self {
            inner,
            state: Mutex::new(State {
                allowed,
                selection,
                refused: None,
                used: None,
                headsets: vec![],
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The user chose a microphone. Call it before the stream hears of it. `false` if it is the same
    /// choice as before.
    pub fn choose(&self, selection: Selection) -> bool {
        let mut state = self.state();
        let is_new = state.selection != selection;
        if is_new {
            // Whoever comes back to the default means the present one, and not that of before.
            state.used = None;
        }
        state.selection = selection;
        is_new
    }

    /// The headset that would be used now if it was allowed.
    pub fn question(&self) -> Option<DeviceInfo> {
        let state = self.state();
        let refused = state.refused.as_ref()?;
        let wanted = match &state.selection {
            Selection::Fixed(device) => *device == refused.id,
            Selection::Default(_) => true,
        };
        (wanted && state.judge(refused) == Verdict::Ask).then(|| refused.clone())
    }

    /// The user agrees. Returns what has to be chosen again if the call waits for this one.
    pub fn allow(&self, device: DeviceId) -> Option<Selection> {
        let waits = self.question().is_some_and(|asked| asked.id == device);
        let mut state = self.state();
        if !state.allowed.contains(&device) {
            state.allowed.push(device);
        }
        waits.then(|| state.selection.clone())
    }

    fn microphones(&self) -> Result<Vec<DeviceInfo>, Failure> {
        let mut devices = self.inner.devices(Direction::Capture)?;
        let mut state = self.state();
        for device in &mut devices {
            state.remember(device);
        }
        Ok(devices)
    }

    fn find(&self, device: &DeviceId) -> Result<Option<DeviceInfo>, Failure> {
        let devices = self.microphones()?;
        Ok(devices.into_iter().find(|info| info.id == *device))
    }

    /// The default microphone, for a call that follows it. A headset that may not open does not take
    /// the place of a microphone that works: the user goes on speaking, and can answer later.
    fn default_microphone(&self, role: Role) -> Result<Option<DeviceId>, Failure> {
        let default = self.inner.default_device(Direction::Capture, role)?;
        let used = self.state().used.clone();
        let closed = match &default {
            // It is open, so it may be.
            Some(device) if used.as_ref() == Some(device) => None,
            Some(device) => self
                .find(device)?
                .filter(|info| self.state().judge(info) != Verdict::Open),
            None => None,
        };
        let stays = used.filter(|used| {
            let is_present = || self.inner.is_present(Direction::Capture, used);
            closed.is_some() && is_present() == Ok(true)
        });
        let mut state = self.state();
        state.refused = closed.filter(|info| state.judge(info) == Verdict::Ask);
        Ok(stays.or(default))
    }
}

impl Backend for Guard {
    fn now(&self) -> Time {
        self.inner.now()
    }

    fn stamp(&self, time: Time) -> u64 {
        self.inner.stamp(time)
    }

    fn devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, Failure> {
        match direction {
            Direction::Capture => self.microphones(),
            Direction::Playback => self.inner.devices(direction),
        }
    }

    fn default_device(
        &self,
        direction: Direction,
        role: Role,
    ) -> Result<Option<DeviceId>, Failure> {
        match direction {
            Direction::Capture => self.default_microphone(role),
            Direction::Playback => self.inner.default_device(direction, role),
        }
    }

    fn is_present(&self, direction: Direction, device: &DeviceId) -> Result<bool, Failure> {
        let present = self.inner.is_present(direction, device)?;
        let mut state = self.state();
        if !present && state.refused.as_ref().is_some_and(|it| it.id == *device) {
            // Nobody has to answer about a headset that was switched off.
            state.refused = None;
        }
        Ok(present)
    }

    fn watch(&self, wake: Arc<Wake>) -> Result<Box<dyn Send>, Failure> {
        self.inner.watch(wake)
    }

    fn open_capture(
        &self,
        request: &OpenRequest,
        connect: Connect<CaptureIn>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        // What is not in the list cannot be judged, so it does not open.
        let device = self.find(&request.device)?.ok_or(Failure::NoDevice)?;
        {
            let mut state = self.state();
            match state.judge(&device) {
                Verdict::Open => {}
                Verdict::Ask => {
                    state.refused = Some(device);
                    return Err(Failure::Denied);
                }
                // The stream tries again soon.
                Verdict::Wait => return Err(Failure::NoService),
            }
        }
        let running = self.inner.open_capture(request, connect, wake)?;
        let mut state = self.state();
        let follows = matches!(state.selection, Selection::Default(_));
        state.used = follows.then(|| request.device.clone());
        Ok(running)
    }

    fn open_playback(
        &self,
        request: &OpenRequest,
        connect: Connect<PlaybackOut>,
        wake: Arc<Wake>,
    ) -> Result<Box<dyn Running>, Failure> {
        self.inner.open_playback(request, connect, wake)
    }

    fn raise_priority(&self) -> Option<Priority> {
        self.inner.raise_priority()
    }
}

/// With the driver of a real stream, on the clock of an imagined computer.
#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use brmble_device::fake::{Fake, Spec};
    use brmble_device::{CaptureReader, Driver, Event, Status, Stream, StreamConfig, capture};

    use super::*;

    const DEFAULT: Selection = Selection::Default(Role::Voice);

    /// What the system says about its devices, in place of the truth.
    type Change = fn(Vec<DeviceInfo>) -> Result<Vec<DeviceInfo>, Failure>;

    struct Lies(Arc<Fake>, Mutex<Change>);

    impl Backend for Lies {
        fn now(&self) -> Time {
            self.0.now()
        }
        fn stamp(&self, time: Time) -> u64 {
            self.0.stamp(time)
        }
        fn devices(&self, direction: Direction) -> Result<Vec<DeviceInfo>, Failure> {
            let change = *self.1.lock().unwrap();
            change(self.0.devices(direction)?)
        }
        fn default_device(&self, d: Direction, r: Role) -> Result<Option<DeviceId>, Failure> {
            self.0.default_device(d, r)
        }
        fn is_present(&self, d: Direction, device: &DeviceId) -> Result<bool, Failure> {
            self.0.is_present(d, device)
        }
        fn watch(&self, wake: Arc<Wake>) -> Result<Box<dyn Send>, Failure> {
            self.0.watch(wake)
        }
        fn open_capture(
            &self,
            request: &OpenRequest,
            connect: Connect<CaptureIn>,
            wake: Arc<Wake>,
        ) -> Result<Box<dyn Running>, Failure> {
            self.0.open_capture(request, connect, wake)
        }
        fn open_playback(
            &self,
            request: &OpenRequest,
            connect: Connect<PlaybackOut>,
            wake: Arc<Wake>,
        ) -> Result<Box<dyn Running>, Failure> {
            self.0.open_playback(request, connect, wake)
        }
    }

    struct Desk {
        fake: Arc<Fake>,
        system: Arc<Lies>,
        guard: Arc<Guard>,
        driver: Driver,
        stream: Stream,
        events: Receiver<Event>,
        _reader: CaptureReader,
        usb: DeviceId,
        headset: DeviceId,
    }

    impl Desk {
        /// The headset is switched on. `default` says which of the two is the default.
        fn new(selection: impl Fn(&DeviceId) -> Selection, headset_is_default: bool) -> Self {
            let mut this = Self::before(selection, headset_is_default);
            this.run(100);
            this
        }

        /// The same, but nothing happened yet.
        fn before(selection: impl Fn(&DeviceId) -> Selection, headset_is_default: bool) -> Self {
            let fake = Fake::new(1);
            let add = |name, connection| {
                let spec = Spec {
                    connection,
                    ..Spec::default()
                };
                fake.add(Direction::Capture, name, spec)
            };
            let usb = add("usb", Connection::Usb);
            let headset = add("headset", Connection::Bluetooth);
            let default = if headset_is_default { &headset } else { &usb };
            fake.set_default(Direction::Capture, Some(default));
            let selection = selection(&headset);
            let system = Arc::new(Lies(fake.clone(), Mutex::new(Ok)));
            let guard = Arc::new(Guard::new(system.clone(), selection.clone(), vec![]));
            let config = StreamConfig {
                device: selection,
                ..StreamConfig::default()
            };
            let (tell, events) = channel();
            let (driver, reader) = capture(guard.clone(), config, move |event| {
                let _ = tell.send(event);
            });
            Self {
                stream: driver.handle(),
                fake,
                system,
                guard,
                driver,
                events,
                _reader: reader,
                usb,
                headset,
            }
        }

        fn says(&self, change: Change) {
            *self.system.1.lock().unwrap() = change;
        }

        fn run(&mut self, ms: u64) {
            for _ in 0..ms {
                self.fake
                    .advance(self.fake.now() + Duration::from_millis(1));
                self.driver.step(self.fake.now());
            }
        }

        fn select(&mut self, selection: Selection) {
            self.guard.choose(selection.clone());
            self.stream.select(selection);
            self.run(200);
        }

        fn allow(&mut self) {
            if let Some(selection) = self.guard.allow(self.headset.clone()) {
                self.stream.select(selection);
            }
            self.run(200);
        }

        fn asks(&self) -> bool {
            let question = self.guard.question();
            if let Some(asked) = &question {
                assert_eq!((&asked.id, &*asked.name), (&self.headset, "headset"));
            }
            question.is_some()
        }

        /// Never, not even for a moment.
        fn was_never_open(&self) -> bool {
            self.fake.opened(&self.headset) == 0
        }

        fn is_silent(&self) -> bool {
            !self.fake.is_open(&self.usb) && !self.fake.is_open(&self.headset)
        }
    }

    #[test]
    fn a_headset_waits_for_a_yes_and_then_opens() {
        let chosen = |headset: &DeviceId| Selection::Fixed(headset.clone());
        for (selection, is_default) in [
            (
                &(|_: &DeviceId| DEFAULT) as &dyn Fn(&DeviceId) -> Selection,
                true,
            ),
            (&chosen, true),
            (&chosen, false),
        ] {
            let mut desk = Desk::new(selection, is_default);
            desk.run(60_000);
            assert!(desk.was_never_open() && desk.is_silent() && desk.asks());
            let denied =
                |status| matches!(status, Status::Stopped { why, .. } if why == Failure::Denied);
            assert!(denied(desk.stream.status()));
            // Told once, and not at each of the attempts.
            assert_eq!(desk.events.try_iter().count(), 1);

            desk.allow();
            assert!(desk.fake.is_open(&desk.headset) && !desk.asks());
        }
    }

    #[test]
    fn a_headset_that_becomes_the_default_does_not_silence_the_microphone_in_use() {
        let mut desk = Desk::new(|_| DEFAULT, false);
        assert!(desk.fake.is_open(&desk.usb) && !desk.asks());
        desk.fake
            .set_default(Direction::Capture, Some(&desk.headset));
        desk.run(60_000);
        assert!(desk.was_never_open() && desk.asks());
        assert!(desk.fake.is_open(&desk.usb));
        assert_eq!(desk.fake.opened(&desk.usb), 1, "without a gap");

        // Another one takes over again, and there is nothing to ask any more.
        desk.fake.set_default(Direction::Capture, Some(&desk.usb));
        desk.run(6_000);
        assert!(!desk.asks() && desk.fake.is_open(&desk.usb));

        desk.fake
            .set_default(Direction::Capture, Some(&desk.headset));
        desk.run(6_000);
        assert!(desk.asks());
        desk.allow();
        assert!(desk.fake.is_open(&desk.headset) && !desk.asks());
        assert!(!desk.fake.is_open(&desk.usb));
    }

    #[test]
    fn a_lost_microphone_does_not_open_the_headset() {
        let mut desk = Desk::new(|_| DEFAULT, false);
        desk.fake
            .set_default(Direction::Capture, Some(&desk.headset));
        desk.fake.unplug(&desk.usb);
        desk.run(60_000);
        assert!(desk.was_never_open() && desk.is_silent() && desk.asks());
        // The call waits for the lost one, but the answer is about the headset.
        desk.allow();
        assert!(desk.fake.is_open(&desk.headset));
    }

    #[test]
    fn a_microphone_that_comes_back_goes_on() {
        let mut desk = Desk::new(|_| DEFAULT, false);
        desk.fake
            .set_default(Direction::Capture, Some(&desk.headset));
        desk.fake.unplug(&desk.usb);
        desk.run(6_000);
        assert!(desk.is_silent());
        desk.fake.plug_in(&desk.usb);
        desk.run(60_000);
        assert!(desk.fake.is_open(&desk.usb) && desk.asks());
        assert_eq!(desk.fake.opened(&desk.usb), 2, "once more, without a gap");
        assert!(desk.was_never_open());
    }

    #[test]
    fn another_choice_is_an_answer_too() {
        let mut desk = Desk::new(|_| DEFAULT, true);
        assert!(desk.asks());
        desk.select(Selection::Fixed(desk.usb.clone()));
        assert!(desk.fake.is_open(&desk.usb) && !desk.asks());
        desk.run(60_000);
        assert!(desk.was_never_open() && !desk.asks());

        // Whoever then chooses the default means the headset, so it asks and does not go on with the
        // other one.
        desk.select(DEFAULT);
        assert!(desk.was_never_open() && desk.is_silent() && desk.asks());
        // A yes for a headset that nobody waits for changes nothing now.
        desk.select(Selection::Fixed(desk.usb.clone()));
        desk.allow();
        assert!(desk.was_never_open() && desk.fake.is_open(&desk.usb));
        desk.select(Selection::Fixed(desk.headset.clone()));
        assert!(desk.fake.is_open(&desk.headset));
    }

    #[test]
    fn a_yes_is_for_one_headset() {
        let mut desk = Desk::new(|_| DEFAULT, true);
        let another = DeviceId("another headset".into());
        assert_eq!(desk.guard.allow(another), None);
        desk.run(6_000);
        assert!(desk.asks());
        desk.select(Selection::Fixed(desk.headset.clone()));
        assert!(desk.was_never_open() && desk.asks());
    }

    #[test]
    fn the_default_of_now_and_not_that_of_before() {
        let mut desk = Desk::new(|_| DEFAULT, false);
        desk.fake
            .set_default(Direction::Capture, Some(&desk.headset));
        // The same choice once more is no reason to be silent.
        desk.select(DEFAULT);
        assert!(desk.fake.is_open(&desk.usb) && desk.asks());

        // That one was left for another, which does not even work.
        desk.select(Selection::Fixed(DeviceId("gone".into())));
        assert!(desk.is_silent() && !desk.asks());
        desk.select(DEFAULT);
        assert!(desk.is_silent() && desk.asks() && desk.was_never_open());
    }

    #[test]
    fn a_headset_that_is_switched_off_asks_nothing() {
        let chosen = |headset: &DeviceId| Selection::Fixed(headset.clone());
        let mut desk = Desk::new(chosen, false);
        assert!(desk.asks());
        desk.fake.unplug(&desk.headset);
        desk.run(6_000);
        assert!(!desk.asks());
        desk.fake.plug_in(&desk.headset);
        desk.run(6_000);
        assert!(desk.asks() && desk.was_never_open());
    }

    /// Whatever is not known to be harmless stays closed.
    #[test]
    fn without_a_list_of_devices_nothing_opens() {
        let chosen = |headset: &DeviceId| Selection::Fixed(headset.clone());
        let default = |_: &DeviceId| DEFAULT;
        let nothing: Change = |_| Ok(vec![]);
        for change in [nothing, |_| Err(Failure::NoService)] {
            for selection in [&chosen as &dyn Fn(&DeviceId) -> Selection, &default] {
                let mut desk = Desk::before(selection, true);
                desk.says(change);
                desk.run(20_000);
                let status = desk.stream.status();
                assert!(matches!(status, Status::Stopped { .. }), "{status:?}");
                assert!(desk.was_never_open());
            }
        }
    }

    fn connected(devices: Vec<DeviceInfo>, connection: Connection) -> Vec<DeviceInfo> {
        let change = |device| match device {
            DeviceInfo { name, .. } if name == "headset" => DeviceInfo {
                name,
                connection,
                ..device
            },
            _ => device,
        };
        devices.into_iter().map(change).collect()
    }

    /// Windows did not tell how it is connected. That says nothing, so nothing opens and nobody is
    /// asked. The next answer counts.
    #[test]
    fn a_connection_that_could_not_be_read_is_asked_again() {
        let chosen = |headset: &DeviceId| Selection::Fixed(headset.clone());
        let default = |_: &DeviceId| DEFAULT;
        for selection in [&chosen as &dyn Fn(&DeviceId) -> Selection, &default] {
            let mut desk = Desk::before(selection, true);
            desk.says(|list| Ok(connected(list, Connection::Unread)));
            desk.run(20_000);
            assert!(desk.was_never_open() && desk.is_silent() && !desk.asks());
            desk.says(|list| Ok(connected(list, Connection::Usb)));
            desk.run(6_000);
            assert!(desk.fake.is_open(&desk.headset) && !desk.asks());
        }
    }

    #[test]
    fn a_microphone_in_use_goes_on_while_the_new_default_cannot_be_read() {
        let mut desk = Desk::before(|_| DEFAULT, false);
        desk.says(|list| Ok(connected(list, Connection::Unread)));
        desk.run(100);
        desk.fake
            .set_default(Direction::Capture, Some(&desk.headset));
        desk.run(20_000);
        assert!(desk.was_never_open() && desk.fake.is_open(&desk.usb) && !desk.asks());
        desk.says(Ok);
        desk.run(6_000);
        assert!(desk.was_never_open() && desk.fake.is_open(&desk.usb) && desk.asks());
        assert_eq!(desk.fake.opened(&desk.usb), 1, "without a gap");
    }

    /// A later answer can be worse than the first one.
    #[test]
    fn who_said_bluetooth_once_stays_bluetooth() {
        let chosen = |headset: &DeviceId| Selection::Fixed(headset.clone());
        let default = |_: &DeviceId| DEFAULT;
        for selection in [&chosen as &dyn Fn(&DeviceId) -> Selection, &default] {
            for change in [
                (|list| Ok(connected(list, Connection::Unknown))) as Change,
                |list| Ok(connected(list, Connection::Unread)),
            ] {
                let mut desk = Desk::new(selection, true);
                assert!(desk.asks());
                desk.says(change);
                desk.run(20_000);
                assert!(desk.was_never_open() && desk.is_silent() && desk.asks());
                desk.allow();
                assert!(desk.fake.is_open(&desk.headset));
            }
        }
        // Also if only the list for the user said so.
        let mut desk = Desk::before(|_| DEFAULT, false);
        desk.guard.devices(Direction::Capture).unwrap();
        desk.says(|list| Ok(connected(list, Connection::Unknown)));
        desk.select(Selection::Fixed(desk.headset.clone()));
        assert!(desk.was_never_open() && desk.asks());
    }
}
