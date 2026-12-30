//! All that the window shows, and what it says about it. No clock, no threads, no input or output.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use brmble_client::call::Level;
use brmble_client::talk_key::{KeyKind, Why};
use brmble_client::{Channel, Fingerprint, ROOT_CHANNEL, ServerAddress, User, VoiceBlocked};

use crate::chat::{Chat, New, Person};
use crate::key::{self, Choice, KeyNow};
use crate::notice::Notice;
use crate::words::{Offline, clean, shown};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    pub stage: Stage,
    /// Where and as whom we were connected before, the newest first.
    pub recent: Vec<Login>,
    pub settings: Settings,
    /// Everything is ready for the new version, and the user wants it. So the window closes.
    pub restarts: bool,
    /// At most one of each kind. The window adds the one that belongs to the stage.
    pub other_notices: Vec<Notice>,
    /// Name of the server, for people.
    pub server: String,
    /// Our own session.
    pub me: u32,
    pub users: BTreeMap<u32, User>,
    pub channels: BTreeMap<u32, Channel>,
    /// The others that we hear right now, by session.
    pub talking: BTreeSet<u32>,
    /// How loud the engine makes the others, by session. Whoever is not here has the usual level.
    pub levels: BTreeMap<u32, Level>,
    /// `None` without a call.
    pub voice: Option<Voice>,
    /// Shared, because every round of the worker copies the model.
    pub chat: Arc<Chat>,
    /// Name of the microphone that is open now. That can be before we are connected.
    pub microphone: Option<String>,
}

/// Which page the window shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Stage {
    /// This copy of the program does nothing.
    Refused(Refusal),
    /// The settings are not read yet.
    Starting,
    /// There is an account of the old client, and the user decides about it. With the reason if it
    /// did not work.
    OldAccount(Option<String>),
    /// Nobody wants a connection.
    #[default]
    Connect,
    /// The first attempt failed, and the client does not try again by itself.
    Failed(Offline),
    /// Nobody was contacted, because only the user knows who to be on this server.
    Account {
        server: ServerAddress,
        accounts: Vec<Account>,
    },
    /// The first attempt goes on.
    Connecting(ServerAddress),
    /// The server has another certificate than before. Nothing was sent to it.
    Certificate {
        server: ServerAddress,
        old: Fingerprint,
        new: Fingerprint,
    },
    Online,
    /// We were online, and the client tries again by itself in this many seconds.
    Reconnecting(Offline, u64),
    /// We were online, and only the user can connect again.
    Ended(Offline),
}

/// Why the program does not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Another copy uses the same folder.
    RunsAlready,
    /// The folder for our data is of no use, with the reason.
    Folder(String),
}

impl Refusal {
    pub fn title(&self) -> &'static str {
        match self {
            Self::RunsAlready => "Brmble runs already",
            Self::Folder(_) => "Brmble cannot start",
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::RunsAlready => {
                "Look for its window in the taskbar. If you closed it just now, it is \
                                  still busy. Then start it again in a moment."
                    .into()
            }
            Self::Folder(reason) => {
                format!("The folder for its settings cannot be used: {reason}.")
            }
        }
    }
}

/// One of several that came along from the old client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
    /// The servers that know it, by which people recognise it.
    pub used_on: Vec<String>,
}

impl Account {
    pub fn known_on(&self) -> String {
        match &self.used_on[..] {
            [] => "Not used yet".into(),
            [one] => format!("Used on {}", clean(one)),
            [one, rest @ ..] => format!("Used on {} and {} more", clean(one), rest.len()),
        }
    }
}

/// A server and who we are there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Login {
    pub server: ServerAddress,
    pub name: String,
}

impl Login {
    /// Part of an id in the window, and different for every login.
    pub fn key(&self) -> String {
        format!("{}@{}", self.name, shown(&self.server))
    }
}

/// When others hear us.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Talk {
    /// While we speak.
    #[default]
    Voice,
    /// While we hold a key, with its name. Without one there is only the button in the window.
    Key(Option<String>),
}

/// How much a sound must stand out before it counts as speech.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Strictness {
    Low,
    #[default]
    Normal,
    High,
}

impl Strictness {
    pub const ALL: [Self; 3] = [Self::Low, Self::Normal, Self::High];

    /// For the settings that are kept, and part of an id in the window. It never changes.
    pub fn key(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }

    /// The usual one for a name that this version does not know.
    pub fn from_key(key: Option<&str>) -> Self {
        let known = Self::ALL.into_iter().find(|this| Some(this.key()) == key);
        known.unwrap_or_default()
    }

    /// For people.
    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "Lets more through",
            Self::Normal => "Normal",
            Self::High => "Keeps out more noise",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub microphones: Vec<Device>,
    pub loudspeakers: Vec<Device>,
    /// How loud the microphone is, from 0 to 1. Only while somebody looks at it.
    pub level: Option<f32>,
    /// Whether what the microphone hears now counts as speech. It does not say that others hear it. Comes and
    /// goes with the level.
    pub speech: Option<bool>,
    pub talk: Talk,
    /// Only counts for [`Talk::Voice`].
    pub strictness: Strictness,
    /// Steady noise gets softer in what others hear. It also counts for [`Talk::Key`].
    pub suppresses_noise: bool,
    /// The program can hear a talk key, also while another window has the keyboard. Without that the
    /// page offers only the button.
    pub hears_keys: bool,
    pub choice: Choice,
    /// What the talk key does besides opening the microphone.
    pub kind: Option<KeyKind>,
    /// `None` if this build never looks for a new version.
    pub updates: Option<Looks>,
}

/// Whether the program looks for new versions of itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Looks {
    pub on: bool,
    /// So many minutes ago GitHub answered.
    pub answered: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Empty for the one that the system chooses.
    pub id: String,
    /// For people.
    pub name: String,
    pub chosen: bool,
    /// It is open now. That can be another one than was chosen, for example while a question is open.
    pub used: bool,
}

impl Device {
    /// Part of an id in the window, and different for every device.
    pub fn key(&self) -> &str {
        if self.id.is_empty() {
            "default"
        } else {
            &self.id
        }
    }
}

/// Our own voice, as the engine says it is and never as somebody asked for it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Voice {
    /// The engine keeps back all that we say now, whatever the reason. **This goes before
    /// [`Voice::sending`]**: a mute is complete before the thread that sends knows of it.
    pub silent: bool,
    /// It does so because we muted ourselves.
    pub muted: bool,
    /// The engine plays nothing.
    pub deafened: bool,
    /// What the thread that sends said last. If it hangs, this is old.
    pub sending: bool,
    /// Why the server gets nothing from us.
    pub blocked: Option<VoiceBlocked>,
    /// The microphone does not work.
    pub no_microphone: bool,
    /// What the talk key does. Only important if there is one.
    pub key: KeyNow,
    /// Why the microphone was closed although the user held the key. He may not know that yet.
    pub closed: Option<Why>,
}

/// What the voice bar says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceState {
    /// Nobody answers for our voice any more, so others may hear us.
    Unknown,
    Deafened,
    Muted,
    /// Nobody hears us, although we did not ask for that. With the reason, if there is one.
    Kept(Option<VoiceBlocked>),
    NoMicrophone,
    Sending,
    /// A press opens the microphone: of this key, or only of the button in the window.
    HoldKey(Option<String>),
    /// Nobody listens to this key yet.
    Starts(String),
    /// This key is down, and nothing is sent.
    InVain(String),
    /// This key is down, and counts again when it was up.
    LetGo(String),
    /// The user writes a message, and this key is a part of that.
    Types(String),
    Ready,
}

impl Voice {
    /// Others hear us.
    pub fn is_sending(&self) -> bool {
        self.sending && !self.silent
    }

    /// `known` is whether the worker still gives signs of life. Without them all of this is old.
    pub fn state(&self, talk: &Talk, known: bool) -> VoiceState {
        if !known {
            VoiceState::Unknown
        } else if self.silent && self.deafened {
            VoiceState::Deafened
        } else if self.silent && self.muted {
            VoiceState::Muted
        } else if self.silent {
            VoiceState::Kept(self.blocked)
        } else if self.sending {
            VoiceState::Sending
        } else if self.no_microphone {
            VoiceState::NoMicrophone
        } else if let Talk::Key(key) = talk {
            match (key.clone(), self.key) {
                (Some(key), KeyNow::Works) => VoiceState::HoldKey(Some(key)),
                (Some(key), KeyNow::Starts) => VoiceState::Starts(key),
                (Some(key), KeyNow::InVain) => VoiceState::InVain(key),
                (Some(key), KeyNow::LetGo) => VoiceState::LetGo(key),
                (Some(_), KeyNow::Off) | (None, _) => VoiceState::HoldKey(None),
            }
        } else {
            VoiceState::Ready
        }
    }
}

impl VoiceState {
    /// The same while the user writes with a key that types.
    pub fn while_writing(self) -> Self {
        match self {
            Self::HoldKey(Some(key)) | Self::LetGo(key) => Self::Types(key),
            other => other,
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::Unknown => "State unknown. Others may hear you".into(),
            Self::Deafened => "You are deafened".into(),
            Self::Muted => "You are muted".into(),
            Self::Kept(reason) => match reason {
                Some(VoiceBlocked::Offline) => "Nobody hears you: not connected",
                Some(VoiceBlocked::Rejoining) => "Nobody hears you: returning to your channel",
                Some(VoiceBlocked::NotInChannel) => "Nobody hears you: not back in your channel",
                Some(VoiceBlocked::ServerMuted) => "Nobody hears you: muted by an administrator",
                Some(VoiceBlocked::Suppressed) => "Nobody hears you: not allowed to speak here",
                Some(VoiceBlocked::SelfMuted | VoiceBlocked::KeyUp | VoiceBlocked::Invalid(_))
                | None => "Nobody hears you",
            }
            .into(),
            Self::NoMicrophone => "No microphone".into(),
            Self::Sending => "Sending".into(),
            Self::HoldKey(Some(key)) => format!("Hold {} to talk", clean(key)),
            Self::HoldKey(None) => "Hold the button to talk".into(),
            Self::Starts(key) => format!("{} is not ready yet", clean(key)),
            Self::InVain(key) => format!("{} is down, but nothing is sent", clean(key)),
            Self::LetGo(key) => format!("Let go of {} first", clean(key)),
            Self::Types(key) => format!(
                "{} only types now. Click outside the text to talk",
                clean(key)
            ),
            Self::Ready => "Speak to send".into(),
        }
    }
}

/// What the window says about one person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonState {
    Unknown,
    /// We do not want to hear this person.
    MutedByUs,
    Deafened,
    DeafenedByAdministrator,
    Muted,
    MutedByAdministrator,
    NotAllowed,
    Speaking,
    Quiet,
}

impl PersonState {
    pub fn text(self) -> &'static str {
        match self {
            Self::Unknown => "State unknown",
            Self::MutedByUs => "Muted by you",
            Self::Deafened => "Deafened",
            Self::DeafenedByAdministrator => "Deafened by an administrator",
            Self::Muted => "Muted",
            Self::MutedByAdministrator => "Muted by an administrator",
            Self::NotAllowed => "Not allowed to speak here",
            Self::Speaking => "Speaking",
            Self::Quiet => "Not speaking",
        }
    }
}

/// A line of the channel list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub item: Item,
    /// 0 for the root channel and for the channels in it.
    pub depth: usize,
    /// Whether its contents are visible, or `None` if there are none.
    pub open: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Item {
    Channel(u32),
    User(u32),
}

impl Model {
    pub fn own_channel(&self) -> Option<u32> {
        self.users.get(&self.me).map(|user| user.channel)
    }

    /// The session of this person now. Somebody else with his old session is not him.
    ///
    /// One certificate is one person, for us and for Mumble. If he is here twice, either of the two is him, and two
    /// people who share a certificate cannot be told apart by anybody.
    pub fn session_of(&self, person: &Person) -> Option<u32> {
        let is_he = |session: &u32| {
            let user = self.users.get(session);
            *session != self.me && user.is_some_and(|user| user.hash == Some(person.hash))
        };
        let others = || self.users.keys().copied().find(is_he);
        Some(person.session).filter(is_he).or_else(others)
    }

    /// What he is called now, or `None` if he is not here. The name of a message says who wrote it then, and somebody
    /// else can have it by now. So if others show the same name, this says which of them he is.
    pub fn name_of(&self, person: &Person) -> Option<String> {
        let session = self.session_of(person)?;
        let name = self.user_name(session);
        let others = self.same_name(person, &name);
        if others.is_empty() {
            return Some(name);
        }
        let place = |session| {
            let channel = self.users.get(&session).map(|user| user.channel);
            channel.map(|channel| self.channel_name(channel))
        };
        let here = place(session);
        let mut clear = format!("{name} in {}", here.as_deref().unwrap_or("no channel"));
        if others.into_iter().any(|other| place(other) == here) {
            let [a, b, c, d, ..] = person.hash.0;
            clear = format!("{clear}, with certificate {a:02x}{b:02x}{c:02x}{d:02x}");
        }
        Some(clear)
    }

    /// Whether somebody else here shows this name of his.
    pub fn is_name_taken(&self, person: &Person) -> bool {
        !self.same_name(person, &person.name).is_empty()
    }

    fn same_name(&self, person: &Person, name: &str) -> Vec<u32> {
        let name = name.to_lowercase();
        let others = self
            .users
            .iter()
            .filter(|(_, user)| user.hash != Some(person.hash));
        let others = others.map(|(session, _)| *session);
        others
            .filter(|session| self.plain_name(*session).to_lowercase() == name)
            .collect()
    }

    /// How many messages the user did not see, in all channels together.
    pub fn new_messages(&self) -> New {
        self.chat.all_new()
    }

    /// The channels with something new among this one and those in it, this one first.
    pub fn new_inside(&self, channel: u32) -> Vec<u32> {
        let is_inside = |id: &u32| {
            let mut around = Some(*id);
            // Channels can be in a circle.
            for _ in 0..=self.channels.len() {
                match around {
                    Some(id) if id == channel => return true,
                    Some(id) => around = self.channels.get(&id).and_then(|it| it.parent),
                    None => return false,
                }
            }
            false
        };
        let new = self.chat.new_channels().into_iter();
        let mut new: Vec<_> = new.filter(is_inside).collect();
        new.sort_by_key(|id| *id != channel);
        new
    }

    pub fn server_name(&self) -> String {
        clean(&self.server)
    }

    /// All names go through here, because the server decides what is in them.
    pub fn channel_name(&self, id: u32) -> String {
        let name = self.channels.get(&id).map(|channel| clean(&channel.name));
        name.filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("Channel {id}"))
    }

    fn plain_name(&self, session: u32) -> String {
        let name = self.users.get(&session).map(|user| clean(&user.name));
        name.filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("User {session}"))
    }

    pub fn user_name(&self, session: u32) -> String {
        let name = self.plain_name(session);
        if session == self.me {
            format!("{name} (you)")
        } else {
            name
        }
    }

    /// What the voice bar says, or `None` without a call.
    pub fn voice_state(&self, known: bool) -> Option<VoiceState> {
        self.voice
            .as_ref()
            .map(|voice| voice.state(&self.settings.talk, known))
    }

    /// Why Brmble closed the microphone while the user held the key, as long as he may not know it. It
    /// stands next to the state, so it is gone while that says something that he did himself.
    pub fn closed(&self, known: bool) -> Option<String> {
        let (Talk::Key(Some(_)), Some(voice)) = (&self.settings.talk, &self.voice) else {
            return None;
        };
        let is_news = matches!(
            voice.state(&self.settings.talk, known),
            VoiceState::HoldKey(_)
                | VoiceState::Starts(_)
                | VoiceState::InVain(_)
                | VoiceState::LetGo(_)
                | VoiceState::Kept(_)
        );
        voice.closed.filter(|_| is_news).map(key::reason)
    }

    /// The messages above the page, the most urgent one first. Nothing may say that nobody hears us
    /// while the voice bar does not say so. So the ones about this moment are gone if the model is too
    /// old, for which see [`Voice::state`], and "nobody hears you" is gone while we send.
    pub fn notices(&self, known: bool) -> Vec<Notice> {
        let mut notices = Vec::new();
        if let Stage::Reconnecting(offline, seconds) = &self.stage {
            notices.push(Notice::Reconnecting(offline.clone(), *seconds));
        }
        notices.extend(self.other_notices.iter().cloned());
        let sending = self.voice.as_ref().is_some_and(Voice::is_sending);
        notices.retain(|notice| match notice {
            Notice::Microphone(_) => known && !sending,
            _ => known || !notice.is_about_now(),
        });
        notices
    }

    /// The people in a channel, by name.
    pub fn people(&self, channel: u32) -> Vec<(u32, &User)> {
        let mut people: Vec<_> = self
            .users
            .iter()
            .filter(|(_, user)| user.channel == channel)
            .map(|(session, user)| (*session, user))
            .collect();
        people.sort_by_cached_key(|(session, user)| (user.name.to_lowercase(), *session));
        people
    }

    /// Mute and deafen are what the server says, also for ourselves, because others see that. Whether
    /// we are sending comes from the engine, and then that is what counts for us. For `known` see
    /// [`Voice::state`]. Without a connection nobody knows anything about the others.
    pub fn person(&self, session: u32, known: bool) -> PersonState {
        let known = known && !matches!(self.stage, Stage::Reconnecting(..));
        let Some(user) = self.users.get(&session).filter(|_| known) else {
            return PersonState::Unknown;
        };
        let own = session == self.me;
        let sends = own && self.voice_state(known) == Some(VoiceState::Sending);
        let speaks = sends || (!own && self.talking.contains(&session));
        if sends {
            PersonState::Speaking
        } else if !own && self.level(session).muted {
            PersonState::MutedByUs
        } else if user.deaf {
            PersonState::DeafenedByAdministrator
        } else if user.self_deaf {
            PersonState::Deafened
        } else if user.mute {
            PersonState::MutedByAdministrator
        } else if user.self_mute {
            PersonState::Muted
        } else if user.suppress {
            PersonState::NotAllowed
        } else if speaks {
            PersonState::Speaking
        } else {
            PersonState::Quiet
        }
    }

    /// How loud the engine makes this person.
    pub fn level(&self, session: u32) -> Level {
        self.levels.get(&session).copied().unwrap_or_default()
    }

    /// The channel list: every channel, then its people, then the channels in it. Channels in `folded`
    /// keep their contents to themselves. The root channel hides only its people.
    pub fn rows(&self, folded: &BTreeSet<u32>) -> Vec<Row> {
        let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for (id, channel) in &self.channels {
            if let Some(parent) = channel.parent {
                children.entry(parent).or_default().push(*id);
            }
        }
        // Turned around, because the last one on the list below comes first.
        for list in children.values_mut() {
            list.sort_by_cached_key(|id| {
                let channel = &self.channels[id];
                std::cmp::Reverse((channel.position, channel.name.to_lowercase(), *id))
            });
        }
        let mut people: BTreeMap<u32, Vec<(String, u32)>> = BTreeMap::new();
        for (session, user) in &self.users {
            let key = (user.name.to_lowercase(), *session);
            people.entry(user.channel).or_default().push(key);
        }
        let mut rows = Vec::with_capacity(self.channels.len() + self.users.len());
        let mut waiting = Vec::new();
        if self.channels.contains_key(&ROOT_CHANNEL) {
            waiting.push((ROOT_CHANNEL, 0));
        }
        // A list and no recursion: the server decides how deep this goes.
        while let Some((id, depth)) = waiting.pop() {
            let root = id == ROOT_CHANNEL;
            let inside = children.remove(&id).unwrap_or_default();
            let mut here = people.remove(&id).unwrap_or_default();
            here.sort();
            let hides = !here.is_empty() || (!inside.is_empty() && !root);
            let open = !folded.contains(&id);
            rows.push(Row {
                item: Item::Channel(id),
                depth,
                open: hides.then_some(open),
            });
            if open {
                rows.extend(here.into_iter().map(|(_, session)| Row {
                    item: Item::User(session),
                    depth: depth + 1,
                    open: None,
                }));
            }
            if open || root {
                let depth = if root { 0 } else { depth + 1 };
                waiting.extend(inside.into_iter().map(|id| (id, depth)));
            }
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use brmble_client::{ReceivedText, TextFrom, TextPlace};

    use super::*;
    use crate::notice::Trouble;

    fn voice() -> Voice {
        Voice::default()
    }

    fn user(name: &str, channel: u32) -> User {
        User {
            name: name.into(),
            hash: None,
            channel,
            self_mute: false,
            self_deaf: false,
            mute: false,
            deaf: false,
            suppress: false,
        }
    }

    fn channel(name: &str, parent: Option<u32>, position: i32) -> Channel {
        Channel {
            name: name.into(),
            parent,
            position,
        }
    }

    #[test]
    fn the_bar_says_what_the_engine_says() {
        let silent = Voice {
            silent: true,
            ..voice()
        };
        let key = |name: Option<&str>| Talk::Key(name.map(str::to_owned));
        let hold = |name: Option<&str>| VoiceState::HoldKey(name.map(str::to_owned));
        let cases = [
            (voice(), Talk::Voice, VoiceState::Ready),
            // Nobody listens to the key.
            (voice(), key(Some("F13")), hold(None)),
            (voice(), key(None), hold(None)),
            (
                Voice {
                    key: KeyNow::Works,
                    ..voice()
                },
                key(Some("F13")),
                hold(Some("F13")),
            ),
            (
                Voice {
                    key: KeyNow::Starts,
                    ..voice()
                },
                key(Some("F13")),
                VoiceState::Starts("F13".into()),
            ),
            (
                Voice {
                    key: KeyNow::InVain,
                    ..voice()
                },
                key(Some("F13")),
                VoiceState::InVain("F13".into()),
            ),
            (
                Voice {
                    key: KeyNow::LetGo,
                    ..voice()
                },
                key(Some("F13")),
                VoiceState::LetGo("F13".into()),
            ),
            // The button in the window works next to the key.
            (
                Voice {
                    key: KeyNow::LetGo,
                    sending: true,
                    ..voice()
                },
                key(Some("F13")),
                VoiceState::Sending,
            ),
            (
                Voice {
                    key: KeyNow::LetGo,
                    muted: true,
                    ..silent.clone()
                },
                key(Some("F13")),
                VoiceState::Muted,
            ),
            (
                Voice {
                    sending: true,
                    ..voice()
                },
                Talk::Voice,
                VoiceState::Sending,
            ),
            (
                Voice {
                    sending: true,
                    ..voice()
                },
                key(None),
                VoiceState::Sending,
            ),
            (
                Voice {
                    muted: true,
                    ..silent.clone()
                },
                Talk::Voice,
                VoiceState::Muted,
            ),
            // The engine is not silent, so whoever asked for the mute is still heard.
            (
                Voice {
                    muted: true,
                    sending: true,
                    ..voice()
                },
                Talk::Voice,
                VoiceState::Sending,
            ),
            (
                Voice {
                    deafened: true,
                    ..silent.clone()
                },
                Talk::Voice,
                VoiceState::Deafened,
            ),
            (
                Voice {
                    blocked: Some(VoiceBlocked::ServerMuted),
                    ..silent.clone()
                },
                Talk::Voice,
                VoiceState::Kept(Some(VoiceBlocked::ServerMuted)),
            ),
            (
                Voice {
                    no_microphone: true,
                    ..voice()
                },
                Talk::Voice,
                VoiceState::NoMicrophone,
            ),
            // These say two things at once, and then the worst one is the safe one to show.
            (
                Voice {
                    no_microphone: true,
                    sending: true,
                    ..voice()
                },
                Talk::Voice,
                VoiceState::Sending,
            ),
            // The thread that sends hangs. What it said last is not true any more.
            (
                Voice {
                    muted: true,
                    sending: true,
                    ..silent.clone()
                },
                Talk::Voice,
                VoiceState::Muted,
            ),
            (
                Voice {
                    deafened: true,
                    sending: true,
                    ..silent.clone()
                },
                key(Some("F13")),
                VoiceState::Deafened,
            ),
            (
                Voice {
                    blocked: Some(VoiceBlocked::ServerMuted),
                    sending: true,
                    ..silent.clone()
                },
                Talk::Voice,
                VoiceState::Kept(Some(VoiceBlocked::ServerMuted)),
            ),
            (
                Voice {
                    deafened: true,
                    ..voice()
                },
                Talk::Voice,
                VoiceState::Ready,
            ),
        ];
        for (voice, talk, state) in cases {
            assert_eq!(voice.state(&talk, true), state, "{voice:?}");
            assert_eq!(voice.state(&talk, false), VoiceState::Unknown, "{voice:?}");
        }
    }

    #[test]
    fn only_a_silent_engine_gives_a_text_that_says_so() {
        for bits in 0..64_u32 {
            let bit = |index: u32| bits & (1 << index) != 0;
            let voice = Voice {
                silent: bit(0),
                muted: bit(1),
                deafened: bit(2),
                sending: bit(3),
                blocked: bit(4).then_some(VoiceBlocked::Offline),
                no_microphone: bit(5),
                ..Voice::default()
            };
            for known in [true, false] {
                let text = voice.state(&Talk::Voice, known).text();
                let claims = ["You are", "Nobody"]
                    .iter()
                    .any(|start| text.starts_with(start));
                assert_eq!(claims, voice.silent && known, "{voice:?}, {known}: {text}");
                assert_eq!(text == "Sending", voice.is_sending() && known, "{voice:?}");
                assert!(!(voice.is_sending() && voice.silent), "{voice:?}");
            }
        }
    }

    /// It says that the microphone is closed, so it may never stand next to "Sending".
    #[test]
    fn the_reason_goes_with_what_the_bar_says() {
        let mut model = Model {
            voice: Some(Voice {
                key: KeyNow::LetGo,
                closed: Some(Why::Silence),
                ..voice()
            }),
            ..Model::default()
        };
        model.settings.talk = Talk::Key(Some("F8".into()));
        let text = Some("Microphone closed: nobody spoke for 30 seconds".to_owned());
        assert_eq!(model.closed(true), text);
        assert_eq!(model.closed(false), None, "nobody knows");
        let with = |change: fn(&mut Voice)| {
            let mut model = model.clone();
            change(model.voice.as_mut().unwrap());
            model.closed(true)
        };
        assert_eq!(with(|voice| voice.key = KeyNow::Works), text);
        assert_eq!(with(|voice| voice.sending = true), None);
        assert_eq!(with(|voice| voice.closed = None), None);
        let muted = with(|voice| (voice.silent, voice.muted) = (true, true));
        assert_eq!(muted, None, "he did that himself");
        // The server did this one, and "why" helps.
        assert_eq!(with(|voice| voice.silent = true), text);
        model.settings.talk = Talk::Voice;
        assert_eq!(model.closed(true), None);
        model.voice = None;
        assert_eq!(model.closed(true), None);
    }

    #[test]
    fn no_message_promises_what_the_bar_does_not() {
        let offline = Offline {
            reason: brmble_client::OfflineReason::ConnectionLost,
            error: None,
        };
        let mut model = Model {
            stage: Stage::Reconnecting(offline, 4),
            other_notices: vec![
                Notice::Tunnel,
                Notice::Microphone(Trouble::Missing),
                Notice::SilentMicrophone,
                Notice::Loudspeaker(Trouble::InUse),
                Notice::Bluetooth {
                    id: "1".into(),
                    name: "Headset".into(),
                },
                Notice::Channel("You may not enter".into()),
                Notice::Storage("Nothing was saved".into()),
            ],
            voice: Some(voice()),
            ..Model::default()
        };
        let kinds = |model: &Model, known| -> Vec<_> {
            model.notices(known).iter().map(Notice::kind).collect()
        };
        assert_eq!(kinds(&model, true).len(), 8);
        assert_eq!(kinds(&model, false), ["bluetooth", "channel", "storage"]);
        for notice in model.notices(false) {
            let text = notice.text();
            assert!(!text.contains("obody"), "{text}");
        }
        model.voice.as_mut().unwrap().sending = true;
        assert!(!kinds(&model, true).contains(&"microphone"));
        // The thread that sends hangs, and this is what it said before the mute.
        model.voice.as_mut().unwrap().silent = true;
        assert!(kinds(&model, true).contains(&"microphone"));
        model.voice.as_mut().unwrap().silent = false;
        // Who holds the key of a microphone that is switched off sends silence, and has to know that.
        assert!(kinds(&model, true).contains(&"silent-microphone"));
    }

    #[test]
    fn a_person_is_what_the_server_says() {
        let mut model = Model {
            me: 1,
            voice: Some(voice()),
            ..Model::default()
        };
        model.users.insert(1, user("Rook", 0));
        model.users.insert(2, user("Fennel", 0));
        assert_eq!(model.person(2, true), PersonState::Quiet);
        model.talking.insert(2);
        assert_eq!(model.person(2, true), PersonState::Speaking);
        assert_eq!(model.person(2, false), PersonState::Unknown);
        model.users.get_mut(&2).unwrap().self_mute = true;
        assert_eq!(model.person(2, true), PersonState::Muted);
        model.users.get_mut(&2).unwrap().self_deaf = true;
        assert_eq!(model.person(2, true), PersonState::Deafened);

        model.voice.as_mut().unwrap().sending = true;
        assert_eq!(model.person(1, true), PersonState::Speaking);
        assert_eq!(model.person(1, false), PersonState::Unknown);
        // The server heard that we are muted, but the engine still sends.
        model.users.get_mut(&1).unwrap().self_mute = true;
        assert_eq!(model.person(1, true), PersonState::Speaking);
        model.voice.as_mut().unwrap().sending = false;
        assert_eq!(model.person(1, true), PersonState::Muted);
        assert_eq!(model.person(9, true), PersonState::Unknown);

        let reason = brmble_client::OfflineReason::ConnectionLost;
        model.stage = Stage::Reconnecting(
            Offline {
                reason,
                error: None,
            },
            4,
        );
        assert_eq!(model.person(1, true), PersonState::Unknown);
        assert_eq!(model.person(2, true), PersonState::Unknown);
        assert_eq!(model.notices(true).len(), 1);
    }

    #[test]
    fn a_name_cannot_play_tricks() {
        let mut model = Model {
            me: 1,
            ..Model::default()
        };
        model.users.insert(1, user("Ro\nok\u{202e}", 0));
        model.users.insert(2, user("\u{202e}\t", 0));
        model.channels.insert(5, channel("a\r\nb", Some(0), 0));
        assert_eq!(model.user_name(1), "Ro ok (you)");
        assert_eq!(model.user_name(2), "User 2");
        assert_eq!(model.channel_name(5), "a  b");
        assert_eq!(model.channel_name(6), "Channel 6");
    }

    #[test]
    fn the_list_follows_position_and_name() {
        let mut model = Model::default();
        model.channels.insert(0, channel("Root", None, 0));
        model.channels.insert(5, channel("beta", Some(0), 1));
        model.channels.insert(6, channel("Alpha", Some(0), 1));
        model.channels.insert(7, channel("First", Some(0), -1));
        model.channels.insert(8, channel("Inside", Some(7), 0));
        model.users.insert(1, user("zed", 7));
        model.users.insert(2, user("Ann", 7));
        model.users.insert(3, user("Guest", 0));
        let row = |item, depth, open| Row { item, depth, open };
        let all = vec![
            row(Item::Channel(0), 0, Some(true)),
            row(Item::User(3), 1, None),
            row(Item::Channel(7), 0, Some(true)),
            row(Item::User(2), 1, None),
            row(Item::User(1), 1, None),
            row(Item::Channel(8), 1, None),
            row(Item::Channel(6), 0, None),
            row(Item::Channel(5), 0, None),
        ];
        assert_eq!(model.rows(&BTreeSet::new()), all);
        let folded = model.rows(&BTreeSet::from([0, 7]));
        let items: Vec<_> = folded.iter().map(|row| row.item).collect();
        assert_eq!(items, [0, 7, 6, 5].map(Item::Channel));
        assert_eq!(folded[0].open, Some(false));
    }

    #[test]
    fn channels_in_a_circle_or_very_deep_do_no_harm() {
        let mut model = Model::default();
        model.channels.insert(0, channel("Root", None, 0));
        for id in 1..20_000 {
            model.channels.insert(id, channel("Down", Some(id - 1), 0));
        }
        model
            .channels
            .insert(30_000, channel("Round", Some(30_001), 0));
        model
            .channels
            .insert(30_001, channel("Round", Some(30_000), 0));
        assert_eq!(model.rows(&BTreeSet::new()).len(), 20_000);

        // Something new in each of these places.
        let chat = Arc::make_mut(&mut model.chat);
        for id in [30_001, 19_999, 5] {
            chat.enter(id);
            chat.receive(ReceivedText {
                from: TextFrom::Server,
                place: TextPlace::Private,
                text: "hello".into(),
                pictures: 0,
                cut: false,
            });
        }
        assert_eq!(model.new_inside(5), [5, 19_999]);
        assert_eq!(model.new_inside(6), [19_999]);
        assert_eq!(model.new_inside(30_000), [30_001]);
        assert_eq!(model.new_messages().count, 3);
    }
}
