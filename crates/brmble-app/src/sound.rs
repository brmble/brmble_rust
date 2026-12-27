//! What the window has to do with sound: the devices to choose from, why one does not work, and how
//! loud somebody is. The sound itself is all behind [`brmble_client::call`].

use std::io;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use brmble_client::UserHash;
use brmble_client::call::{
    Backend, Connection, DeviceId, DeviceInfo, Direction, Failure, Level, Role, Selection, Status,
};
use serde::{Deserialize, Serialize};

use crate::model::Device;
use crate::notice::Trouble;

/// The role of the default device that a call uses.
const ROLE: Role = Role::Voice;
/// A device that stops for less than this gives no message. It happens when one changes places with
/// another, or gets another rate.
const GAP: Duration = Duration::from_millis(500);
/// What the level meter shows as nothing, in dB of full scale. Speech is around -30.
const QUIET: f32 = -60.0;
/// The most that the window gives to one person. The engine can do more, but this is loud already.
pub const MOST: u32 = 200;
/// People whose volume or mute is remembered, less than the engine takes for one connection.
const MOST_PEOPLE: usize = 1000;
const _: () = assert!(MOST_PEOPLE < Level::MAX_CHOSEN);
/// Headsets that the user agreed to.
const MOST_HEADSETS: usize = 50;

/// A device that the user chose. It has a name here for the time that it is not connected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptDevice {
    pub id: String,
    pub name: String,
}

pub fn selection(chosen: Option<&KeptDevice>) -> Selection {
    match chosen {
        Some(device) => Selection::Fixed(DeviceId(device.id.clone())),
        None => Selection::Default(ROLE),
    }
}

/// The devices that are there.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Devices {
    pub microphones: Side,
    pub loudspeakers: Side,
}

/// Those of one direction.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Side {
    pub found: Vec<DeviceInfo>,
    /// The one that the system would give us.
    pub default: Option<DeviceId>,
}

impl Devices {
    /// Asks the system. That can take seconds, so it belongs to a [`Lister`].
    pub fn list(backend: &dyn Backend) -> Self {
        // Without an answer there is nothing to choose, and the call says what is wrong.
        let side = |direction| Side {
            found: backend.devices(direction).unwrap_or_default(),
            default: backend.default_device(direction, ROLE).ok().flatten(),
        };
        Self {
            microphones: side(Direction::Capture),
            loudspeakers: side(Direction::Playback),
        }
    }
}

impl Side {
    pub fn name(&self, device: &DeviceId) -> Option<&str> {
        let mut found = self.found.iter();
        found
            .find(|info| info.id == *device)
            .map(|info| &info.name[..])
    }

    pub fn is_bluetooth(&self, id: &str) -> bool {
        let mut found = self.found.iter();
        found.any(|info| info.id.0 == id && info.connection == Connection::Bluetooth)
    }

    /// The list to choose from. `used` is the one that is open now.
    pub fn choices(&self, chosen: Option<&KeptDevice>, used: Option<&DeviceId>) -> Vec<Device> {
        let name = self.default.as_ref().and_then(|device| self.name(device));
        let default = Device {
            id: String::new(),
            name: name.map_or("Default of Windows".into(), |name| {
                format!("Default of Windows ({name})")
            }),
            chosen: chosen.is_none(),
            used: false,
        };
        let found = self.found.iter().map(|info| Device {
            id: info.id.0.clone(),
            name: info.name.clone(),
            chosen: chosen.is_some_and(|device| device.id == info.id.0),
            used: used == Some(&info.id),
        });
        let gone = chosen.filter(|device| self.found.iter().all(|info| info.id.0 != device.id));
        let gone = gone.map(|device| Device {
            id: device.id.clone(),
            name: format!("{} (not connected)", device.name),
            chosen: true,
            used: false,
        });
        [default].into_iter().chain(found).chain(gone).collect()
    }
}

/// Lists the devices on a thread of its own.
pub struct Lister {
    ask: SyncSender<()>,
    answers: Receiver<Devices>,
    waiting: bool,
    /// Something changed since the question that is on its way.
    again: bool,
}

impl Lister {
    pub fn start(mut list: impl FnMut() -> Devices + Send + 'static) -> io::Result<Self> {
        let (ask, asked) = mpsc::sync_channel(1);
        let (tell, answers) = mpsc::channel();
        // Nobody waits for its end: an audio system that hangs would then hold the program.
        thread::Builder::new()
            .name("brmble-devices".into())
            .spawn(move || while asked.recv().is_ok() && tell.send(list()).is_ok() {})?;
        Ok(Self {
            ask,
            answers,
            waiting: false,
            again: false,
        })
    }

    pub fn ask(&mut self) {
        if self.waiting {
            self.again = true;
        } else {
            self.waiting = self.ask.try_send(()).is_ok();
        }
    }

    pub fn answer(&mut self) -> Option<Devices> {
        let answer = match self.answers.try_recv() {
            Ok(devices) => Some(devices),
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        self.waiting = false;
        if std::mem::take(&mut self.again) && answer.is_some() {
            self.ask();
        }
        answer
    }
}

/// Watches one device of a call, and leaves out the short gaps.
#[derive(Debug, Default)]
pub struct Watch {
    stopped: Option<Instant>,
}

impl Watch {
    /// Why it does not work, if that is worth a message.
    pub fn look(&mut self, status: Option<&Status>, now: Instant) -> Option<Failure> {
        let Some(Status::Stopped { why, .. }) = status else {
            self.stopped = None;
            return None;
        };
        let since = *self.stopped.get_or_insert(now);
        (now.saturating_duration_since(since) >= GAP).then_some(*why)
    }
}

/// The device that is open.
pub fn used(status: Option<&Status>) -> Option<&DeviceId> {
    match status {
        Some(Status::Running(info)) => Some(&info.device),
        _ => None,
    }
}

pub fn trouble(why: Failure, chosen: Option<&KeptDevice>) -> Trouble {
    match (why, chosen) {
        (Failure::NoDevice, Some(device)) => Trouble::Gone(device.name.clone()),
        (Failure::NoDevice, None) => Trouble::Missing,
        (Failure::Busy, _) => Trouble::InUse,
        (Failure::Denied, _) => Trouble::NotAllowed,
        (other, _) => Trouble::Other(other.to_string()),
    }
}

/// What the meter shows for this level in dB, from 0 to 1. Small steps cost pictures and tell nothing.
pub fn loudness(level: f32) -> f32 {
    if level.is_finite() {
        let part = (level - QUIET) / -QUIET;
        (part.clamp(0., 1.) * 50.).round() / 50.
    } else {
        0.
    }
}

pub fn percent(level: Level) -> u32 {
    (Level::limit(level.volume) * 100.).round() as u32
}

pub fn from_percent(volume: u32, muted: bool) -> Level {
    Level {
        volume: volume.min(MOST) as f32 / 100.,
        muted,
    }
}

/// How loud somebody is for us, remembered by the certificate. A name would be wrong: tomorrow it can
/// be somebody else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptPerson {
    /// Of the certificate, as the servers tell it.
    pub hash: String,
    /// In percent.
    pub volume: u32,
    pub muted: bool,
}

/// All of them, the last one that was changed first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct People(Vec<KeptPerson>);

impl People {
    pub fn level(&self, hash: UserHash) -> Option<Level> {
        let hash = hash.to_string();
        let mut people = self.0.iter();
        let person = people.find(|person| person.hash == hash)?;
        Some(from_percent(person.volume, person.muted))
    }

    pub fn remember(&mut self, hash: UserHash, level: Level) {
        let hash = hash.to_string();
        self.0.retain(|person| person.hash != hash);
        if level != Level::default() {
            let person = KeptPerson {
                hash,
                volume: percent(level),
                muted: level.muted,
            };
            self.0.insert(0, person);
            self.0.truncate(MOST_PEOPLE);
        }
    }
}

/// Bluetooth headsets whose microphone the user agreed to, by their id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Headsets(Vec<String>);

impl Headsets {
    pub fn agree(&mut self, id: String) {
        self.0.retain(|known| *known != id);
        self.0.insert(0, id);
        self.0.truncate(MOST_HEADSETS);
    }

    pub fn contains(&self, id: &str) -> bool {
        self.0.iter().any(|known| known == id)
    }

    pub fn ids(&self) -> Vec<DeviceId> {
        self.0.iter().cloned().map(DeviceId).collect()
    }
}

#[cfg(test)]
mod tests {
    use brmble_client::call::Next;
    use brmble_client::call::fake::{Fake, Spec};

    use super::*;

    fn kept(id: &DeviceId, name: &str) -> KeptDevice {
        KeptDevice {
            id: id.0.clone(),
            name: name.into(),
        }
    }

    #[test]
    fn the_list_has_the_default_and_the_one_that_is_not_here() {
        let fake = Fake::new(1);
        let add = |name: &str| fake.add(Direction::Capture, name, Spec::default());
        let (desk, headset) = (add("Desk"), add("Headset"));
        fake.set_default(Direction::Capture, Some(&desk));
        let choices = |chosen: Option<&KeptDevice>, used| {
            let side = Devices::list(&*fake).microphones;
            let choices = side.choices(chosen, used).into_iter();
            let text = |device: Device| {
                let mark = |on, mark| if on { mark } else { "" };
                let marks = (mark(device.chosen, "*"), mark(device.used, "!"));
                format!("{}{}{}", device.name, marks.0, marks.1)
            };
            choices.map(text).collect::<Vec<_>>()
        };
        let default = "Default of Windows (Desk)";
        assert_eq!(
            choices(None, Some(&desk)),
            [&format!("{default}*"), "Desk!", "Headset"]
        );
        let chosen = kept(&headset, "Headset");
        assert_eq!(
            choices(Some(&chosen), None),
            [default, "Desk", "Headset*"],
            "chosen, and not open yet"
        );
        fake.unplug(&headset);
        assert_eq!(
            choices(Some(&chosen), None),
            [default, "Desk", "Headset (not connected)*"]
        );
        fake.unplug(&desk);
        fake.set_default(Direction::Capture, None);
        assert_eq!(choices(None, None), ["Default of Windows*"]);
        // Without the audio service there is nothing to choose, and nothing breaks.
        fake.set_service(false);
        assert_eq!(choices(None, None), ["Default of Windows*"]);
    }

    #[test]
    fn a_slow_list_is_asked_again_after_a_change() {
        let (go, wait) = mpsc::channel::<()>();
        let mut count = 0;
        let mut lister = Lister::start(move || {
            let _ = wait.recv();
            count += 1;
            Devices {
                loudspeakers: Side::default(),
                microphones: Side {
                    found: vec![],
                    default: Some(DeviceId(count.to_string())),
                },
            }
        })
        .unwrap();
        let next = |lister: &mut Lister| {
            let start = Instant::now();
            loop {
                if let Some(devices) = lister.answer() {
                    return devices.microphones.default.unwrap().0;
                }
                assert!(start.elapsed() < Duration::from_secs(20), "no answer");
                thread::sleep(Duration::from_millis(1));
            }
        };
        lister.ask();
        assert_eq!(lister.answer(), None, "it does not wait");
        // Both came too late for the answer that is on its way, and one more is enough for them.
        lister.ask();
        lister.ask();
        go.send(()).unwrap();
        assert_eq!(next(&mut lister), "1");
        assert!(lister.waiting && !lister.again);
        go.send(()).unwrap();
        assert_eq!(next(&mut lister), "2");
        assert!(!lister.waiting);
    }

    #[test]
    fn a_short_gap_is_no_trouble() {
        let now = Instant::now();
        let stopped = |why| Status::Stopped {
            why,
            next: Next::Retry,
        };
        let mut watch = Watch::default();
        let gone = stopped(Failure::NoDevice);
        assert_eq!(watch.look(Some(&gone), now), None);
        assert_eq!(
            watch.look(Some(&stopped(Failure::Busy)), now + GAP / 2),
            None
        );
        assert_eq!(watch.look(Some(&gone), now + GAP), Some(Failure::NoDevice));
        // It ran, or was opened again, so the time starts again.
        assert_eq!(watch.look(Some(&Status::Starting), now + GAP), None);
        assert_eq!(watch.look(Some(&gone), now + GAP), None);
        assert_eq!(watch.look(None, now + GAP * 9), None);
    }

    #[test]
    fn the_reason_names_the_device_that_was_chosen() {
        let headset = kept(&DeviceId("1".into()), "Headset");
        let gone = trouble(Failure::NoDevice, Some(&headset));
        assert_eq!(gone, Trouble::Gone("Headset".into()));
        assert_eq!(trouble(Failure::NoDevice, None), Trouble::Missing);
        assert_eq!(trouble(Failure::Busy, Some(&headset)), Trouble::InUse);
        assert_eq!(trouble(Failure::Denied, None), Trouble::NotAllowed);
        let other = trouble(Failure::Other(-2004287484), None);
        assert!(matches!(other, Trouble::Other(text) if text.contains("0x88890004")));
    }

    #[test]
    fn the_meter_never_leaves_its_ends() {
        for (level, shown) in [
            (f32::NEG_INFINITY, 0.),
            (f32::NAN, 0.),
            (-100., 0.),
            (-60., 0.),
            (-30., 0.5),
            (0., 1.),
            (6., 1.),
        ] {
            assert_eq!(loudness(level), shown, "{level}");
        }
    }

    #[test]
    fn a_level_belongs_to_a_certificate() {
        let hash = |number| UserHash([number; 20]);
        let mut people = People::default();
        people.remember(hash(1), from_percent(150, false));
        people.remember(hash(2), from_percent(100, true));
        assert_eq!(people.level(hash(1)), Some(from_percent(150, false)));
        assert_eq!(people.level(hash(2)), Some(from_percent(100, true)));
        assert_eq!(people.level(hash(3)), None);
        // Whoever is as loud as everybody else needs no place.
        people.remember(hash(1), Level::default());
        assert_eq!((people.level(hash(1)), people.0.len()), (None, 1));

        for number in 0..=MOST_PEOPLE {
            let bytes = std::array::from_fn(|place| (number >> (8 * (place % 3))) as u8);
            people.remember(UserHash(bytes), from_percent(50, false));
        }
        assert_eq!(people.0.len(), MOST_PEOPLE);
        assert_eq!(people.level(hash(2)), None, "the oldest one goes");
    }

    /// Somebody can have changed the file.
    #[test]
    fn a_volume_from_the_file_is_limited() {
        let hash = UserHash([7; 20]);
        let text = format!(r#"[{{"hash": "{hash}", "volume": 4000000000, "muted": false}}]"#);
        let people: People = serde_json::from_str(&text).unwrap();
        assert_eq!(people.level(hash), Some(from_percent(MOST, false)));
        assert_eq!(percent(people.level(hash).unwrap()), MOST);
        let again = serde_json::to_string(&people).unwrap();
        assert_eq!(serde_json::from_str::<People>(&again).unwrap(), people);
    }

    #[test]
    fn a_connection_that_is_not_known_can_still_be_chosen() {
        let fake = Fake::new(1);
        let spec = Spec {
            connection: Connection::Unknown,
            ..Spec::default()
        };
        let device = fake.add(Direction::Capture, "Something", spec);
        let side = Devices::list(&*fake).microphones;
        assert_eq!(side.name(&device), Some("Something"));
        assert_eq!(side.name(&DeviceId("other".into())), None);
    }
}
