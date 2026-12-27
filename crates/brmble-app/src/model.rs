//! All that the window shows, and what it says about it. No clock, no threads, no input or output.

use std::collections::{BTreeMap, BTreeSet};

use brmble_client::{Channel, ROOT_CHANNEL, User, VoiceBlocked};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    /// Name of the server, for people.
    pub server: String,
    /// Our own session.
    pub me: u32,
    pub users: BTreeMap<u32, User>,
    pub channels: BTreeMap<u32, Channel>,
    /// The others that we hear right now, by session.
    pub talking: BTreeSet<u32>,
    /// `None` without a call.
    pub voice: Option<Voice>,
}

/// Our own voice, as the engine says it is and never as somebody asked for it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Voice {
    /// The engine keeps back all that we say now, whatever the reason.
    pub silent: bool,
    /// It does so because we muted ourselves.
    pub muted: bool,
    /// The engine plays nothing.
    pub deafened: bool,
    pub sending: bool,
    /// Why the server gets nothing from us.
    pub blocked: Option<VoiceBlocked>,
    /// Name of the key to hold, or `None` with voice activation.
    pub key: Option<String>,
    /// The microphone does not work.
    pub no_microphone: bool,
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
    HoldKey(String),
    Ready,
}

impl Voice {
    /// `known` is whether the worker still gives signs of life. Without them all of this is old.
    pub fn state(&self, known: bool) -> VoiceState {
        if !known {
            VoiceState::Unknown
        } else if self.deafened {
            VoiceState::Deafened
        } else if self.silent && self.muted {
            VoiceState::Muted
        } else if self.silent {
            VoiceState::Kept(self.blocked)
        } else if self.no_microphone {
            VoiceState::NoMicrophone
        } else if self.sending {
            VoiceState::Sending
        } else if let Some(key) = &self.key {
            VoiceState::HoldKey(key.clone())
        } else {
            VoiceState::Ready
        }
    }
}

impl VoiceState {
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
            Self::HoldKey(key) => format!("Hold {key} to talk"),
            Self::Ready => "Speak to send".into(),
        }
    }
}

/// What the window says about one person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonState {
    Unknown,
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

    pub fn channel_name(&self, id: u32) -> &str {
        self.channels.get(&id).map_or("", |channel| &channel.name)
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
    /// we are sending comes from the engine. For `known` see [`Voice::state`].
    pub fn person(&self, session: u32, known: bool) -> PersonState {
        let Some(user) = self.users.get(&session).filter(|_| known) else {
            return PersonState::Unknown;
        };
        let speaks = if session == self.me {
            let voice = self.voice.as_ref();
            voice.is_some_and(|voice| voice.state(known) == VoiceState::Sending)
        } else {
            self.talking.contains(&session)
        };
        if user.deaf {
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
    use super::*;

    fn voice() -> Voice {
        Voice::default()
    }

    fn user(name: &str, channel: u32) -> User {
        User {
            name: name.into(),
            channel,
            self_mute: false,
            self_deaf: false,
            mute: false,
            deaf: false,
            suppress: false,
            hash: None,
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
        let cases = [
            (voice(), VoiceState::Ready),
            (
                Voice {
                    sending: true,
                    ..voice()
                },
                VoiceState::Sending,
            ),
            (
                Voice {
                    key: Some("F13".into()),
                    ..voice()
                },
                VoiceState::HoldKey("F13".into()),
            ),
            (
                Voice {
                    key: Some("F13".into()),
                    sending: true,
                    ..voice()
                },
                VoiceState::Sending,
            ),
            (
                Voice {
                    muted: true,
                    ..silent.clone()
                },
                VoiceState::Muted,
            ),
            // The engine is not silent, so whoever asked for the mute is still heard.
            (
                Voice {
                    muted: true,
                    sending: true,
                    ..voice()
                },
                VoiceState::Sending,
            ),
            (
                Voice {
                    deafened: true,
                    ..silent.clone()
                },
                VoiceState::Deafened,
            ),
            (
                Voice {
                    blocked: Some(VoiceBlocked::ServerMuted),
                    ..silent.clone()
                },
                VoiceState::Kept(Some(VoiceBlocked::ServerMuted)),
            ),
            (
                Voice {
                    no_microphone: true,
                    ..voice()
                },
                VoiceState::NoMicrophone,
            ),
        ];
        for (voice, state) in cases {
            assert_eq!(voice.state(true), state, "{voice:?}");
            assert_eq!(voice.state(false), VoiceState::Unknown, "{voice:?}");
        }
    }

    #[test]
    fn only_a_silent_engine_gives_a_text_that_says_so() {
        for bits in 0..64_u32 {
            let bit = |index: u32| bits & (1 << index) != 0;
            let voice = Voice {
                silent: bit(0) || bit(2),
                muted: bit(1),
                deafened: bit(2),
                sending: bit(3),
                blocked: bit(4).then_some(VoiceBlocked::Offline),
                key: None,
                no_microphone: bit(5),
            };
            for known in [true, false] {
                let text = voice.state(known).text();
                let claims = ["You are", "Nobody"]
                    .iter()
                    .any(|start| text.starts_with(start));
                assert_eq!(claims, voice.silent && known, "{voice:?}, {known}: {text}");
            }
        }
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
        assert_eq!(model.person(9, true), PersonState::Unknown);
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
    }
}
