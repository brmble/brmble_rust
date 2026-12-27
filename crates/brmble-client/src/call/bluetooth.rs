//! Keeps the microphone of a Bluetooth headset closed until the user agrees.
//!
//! Opening it puts the whole headset in the quality of a telephone, for every program. It does not
//! matter how it became the device: chosen, the default from the start, or the default since the headset
//! was switched on during a call. So this stands between the call and the devices, where all of these
//! come together.
//!
//! Only a device that says that it is Bluetooth has to ask. [`Connection::Unknown`] can be one too, but
//! it can be anything.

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
}

impl State {
    fn may_open(&self, device: &DeviceInfo) -> bool {
        device.connection != Connection::Bluetooth || self.allowed.contains(&device.id)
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
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The user chose a microphone. Call it before the stream hears of it.
    pub fn choose(&self, selection: Selection) {
        let mut state = self.state();
        if state.selection != selection {
            // Whoever comes back to the default means the present one, and not that of before.
            state.used = None;
        }
        state.selection = selection;
    }

    /// The headset that would be used now if it was allowed.
    pub fn question(&self) -> Option<DeviceInfo> {
        let state = self.state();
        let refused = state.refused.as_ref()?;
        let wanted = match &state.selection {
            Selection::Fixed(device) => *device == refused.id,
            Selection::Default(_) => true,
        };
        (wanted && !state.may_open(refused)).then(|| refused.clone())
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

    fn find(&self, device: &DeviceId) -> Result<Option<DeviceInfo>, Failure> {
        let devices = self.inner.devices(Direction::Capture)?;
        Ok(devices.into_iter().find(|info| info.id == *device))
    }

    /// The default microphone, for a call that follows it. A headset that may not open does not take
    /// the place of a microphone that works: the user goes on speaking, and can answer later.
    fn default_microphone(&self, role: Role) -> Result<Option<DeviceId>, Failure> {
        let default = self.inner.default_device(Direction::Capture, role)?;
        let used = self.state().used.clone();
        let refused = match &default {
            // It is open, so it may be.
            Some(device) if used.as_ref() == Some(device) => None,
            Some(device) => self
                .find(device)?
                .filter(|info| !self.state().may_open(info)),
            None => None,
        };
        let stays = used.filter(|used| {
            let is_present = || self.inner.is_present(Direction::Capture, used);
            refused.is_some() && is_present() == Ok(true)
        });
        self.state().refused = refused;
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
        self.inner.devices(direction)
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
            if !state.may_open(&device) {
                state.refused = Some(device);
                return Err(Failure::Denied);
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

    struct Desk {
        fake: Arc<Fake>,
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
            let guard = Arc::new(Guard::new(fake.clone(), selection.clone(), vec![]));
            let config = StreamConfig {
                device: selection,
                ..StreamConfig::default()
            };
            let (tell, events) = channel();
            let (driver, reader) = capture(guard.clone(), config, move |event| {
                let _ = tell.send(event);
            });
            let mut this = Self {
                stream: driver.handle(),
                fake,
                guard,
                driver,
                events,
                _reader: reader,
                usb,
                headset,
            };
            this.run(100);
            this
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
        struct NoList(Arc<Fake>, Mutex<Result<Vec<DeviceInfo>, Failure>>);
        impl Backend for NoList {
            fn now(&self) -> Time {
                self.0.now()
            }
            fn stamp(&self, time: Time) -> u64 {
                self.0.stamp(time)
            }
            fn devices(&self, _: Direction) -> Result<Vec<DeviceInfo>, Failure> {
                self.1.lock().unwrap().clone()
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
                _: &OpenRequest,
                _: Connect<CaptureIn>,
                _: Arc<Wake>,
            ) -> Result<Box<dyn Running>, Failure> {
                panic!("opened")
            }
            fn open_playback(
                &self,
                _: &OpenRequest,
                _: Connect<PlaybackOut>,
                _: Arc<Wake>,
            ) -> Result<Box<dyn Running>, Failure> {
                panic!("opened")
            }
        }

        let fake = Fake::new(1);
        let device = fake.add(Direction::Capture, "headset", Spec::default());
        fake.set_default(Direction::Capture, Some(&device));
        for answer in [Ok(vec![]), Err(Failure::NoService)] {
            for selection in [DEFAULT, Selection::Fixed(device.clone())] {
                let list = NoList(fake.clone(), Mutex::new(answer.clone()));
                let guard = Arc::new(Guard::new(Arc::new(list), selection.clone(), vec![]));
                let config = StreamConfig {
                    device: selection,
                    ..StreamConfig::default()
                };
                let (mut driver, _reader) = capture(guard, config, |_| {});
                for second in 1..20 {
                    driver.step(Duration::from_secs(second));
                }
                let status = driver.handle().status();
                assert!(matches!(status, Status::Stopped { .. }), "{status:?}");
            }
        }
    }
}
