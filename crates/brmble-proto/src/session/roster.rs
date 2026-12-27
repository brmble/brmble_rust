//! Users and channels of the server, as far as voice needs them.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use crate::control::messages::{ChannelState, UserState};

/// More users or channels than this are ignored. Mumble's defaults are 1,000 of each.
const MAX_ENTRIES: usize = 10_000;

/// Longest text we keep, in bytes. Mumble's own names are far shorter.
const MAX_TEXT: usize = 1024;

/// The channel that always exists.
pub const ROOT_CHANNEL: u32 = 0;

/// SHA-1 of the certificate of a user in DER form, as the server tells it. It stays the same under
/// another name and after a new login, so what we remember about somebody belongs to this. That it is
/// true is the word of the server.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UserHash(pub [u8; 20]);

/// Not 40 hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoUserHash;

impl fmt::Display for NoUserHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the hash of a user has 40 hexadecimal digits")
    }
}

impl std::error::Error for NoUserHash {}

impl TryFrom<&[u8]> for UserHash {
    type Error = NoUserHash;

    /// From text that anybody can have written.
    fn try_from(text: &[u8]) -> Result<Self, NoUserHash> {
        let digit = |byte: u8| char::from(byte).to_digit(16).ok_or(NoUserHash);
        let mut hash = [0; 20];
        if text.len() != 2 * hash.len() {
            return Err(NoUserHash);
        }
        for (byte, digits) in hash.iter_mut().zip(text.chunks_exact(2)) {
            *byte = (digit(digits[0])? << 4 | digit(digits[1])?) as u8;
        }
        Ok(Self(hash))
    }
}

impl FromStr for UserHash {
    type Err = NoUserHash;

    fn from_str(text: &str) -> Result<Self, NoUserHash> {
        text.as_bytes().try_into()
    }
}

impl fmt::Display for UserHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for UserHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "UserHash({self})")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    /// Untrusted text.
    pub name: String,
    /// `None` for somebody without a certificate, or if the server says something impossible.
    pub hash: Option<UserHash>,
    pub channel: u32,
    /// Muted or deafened by the user.
    pub self_mute: bool,
    pub self_deaf: bool,
    /// Muted or deafened by an administrator.
    pub mute: bool,
    pub deaf: bool,
    /// Not allowed to speak in this channel.
    pub suppress: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    /// Untrusted text.
    pub name: String,
    /// `None` only for the root channel. Following parents always ends there.
    pub parent: Option<u32>,
    /// Channels with the same parent are sorted by this, then by name.
    pub position: i32,
}

pub(super) struct Roster {
    pub users: BTreeMap<u32, User>,
    pub channels: BTreeMap<u32, Channel>,
}

impl Default for Roster {
    fn default() -> Self {
        let root = Channel {
            name: "Root".into(),
            parent: None,
            position: 0,
        };
        Self {
            users: BTreeMap::new(),
            channels: BTreeMap::from([(ROOT_CHANNEL, root)]),
        }
    }
}

impl Roster {
    /// Returns the session id if the message says something about a user we keep.
    pub fn update_user(&mut self, state: &UserState) -> Option<u32> {
        let session = state.session?;
        if !self.users.contains_key(&session) {
            // Like Mumble: somebody new needs a name.
            let name = text(state.name.as_ref()?);
            if self.users.len() >= MAX_ENTRIES {
                return None;
            }
            let user = User {
                name,
                hash: None,
                channel: ROOT_CHANNEL,
                self_mute: false,
                self_deaf: false,
                mute: false,
                deaf: false,
                suppress: false,
            };
            self.users.insert(session, user);
        }
        let user = self.users.get_mut(&session)?;
        if let Some(name) = &state.name {
            user.name = text(name);
        }
        if let Some(hash) = &state.hash {
            user.hash = UserHash::try_from(&hash[..]).ok();
        }
        if let Some(channel) = state.channel_id {
            let known = self.channels.contains_key(&channel);
            user.channel = if known { channel } else { ROOT_CHANNEL };
        }
        for (field, value) in [
            (&mut user.self_mute, state.self_mute),
            (&mut user.self_deaf, state.self_deaf),
            (&mut user.mute, state.mute),
            (&mut user.deaf, state.deaf),
            (&mut user.suppress, state.suppress),
        ] {
            *field = value.unwrap_or(*field);
        }
        user.self_mute |= user.self_deaf;
        user.mute |= user.deaf;
        Some(session)
    }

    /// Returns the channel id if the message says something about a channel we keep.
    pub fn update_channel(&mut self, state: &ChannelState) -> Option<u32> {
        let id = state.channel_id?;
        let parent = state
            .parent
            .filter(|parent| self.channels.contains_key(parent));
        if !self.channels.contains_key(&id) {
            // Like Mumble: a new channel needs a known parent and a name.
            let channel = Channel {
                name: text(state.name.as_ref()?),
                parent: Some(parent?),
                position: 0,
            };
            if self.channels.len() >= MAX_ENTRIES {
                return None;
            }
            self.channels.insert(id, channel);
        } else if let Some(parent) = parent {
            if id == ROOT_CHANNEL || self.is_inside(parent, id) {
                return None;
            }
            self.channels.get_mut(&id)?.parent = Some(parent);
        }
        let channel = self.channels.get_mut(&id)?;
        if let Some(name) = &state.name {
            channel.name = text(name);
        }
        channel.position = state.position.unwrap_or(channel.position);
        Some(id)
    }

    /// Removes a channel. The server empties it first; what is still in it moves to the root.
    pub fn remove_channel(&mut self, id: u32) -> bool {
        if id == ROOT_CHANNEL || self.channels.remove(&id).is_none() {
            return false;
        }
        for channel in self.channels.values_mut() {
            if channel.parent == Some(id) {
                channel.parent = Some(ROOT_CHANNEL);
            }
        }
        for user in self.users.values_mut() {
            if user.channel == id {
                user.channel = ROOT_CHANNEL;
            }
        }
        true
    }

    /// Whether `channel` is `ancestor` or below it.
    fn is_inside(&self, channel: u32, ancestor: u32) -> bool {
        let mut current = Some(channel);
        while let Some(id) = current {
            if id == ancestor {
                return true;
            }
            current = self.channels.get(&id).and_then(|channel| channel.parent);
        }
        false
    }
}

/// Text from the server, repaired and cut to a sane length.
pub(super) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_TEXT)]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn channel(id: u32, parent: Option<u32>, name: Option<&str>) -> ChannelState {
        ChannelState {
            channel_id: Some(id),
            parent,
            name: name.map(Into::into),
            ..Default::default()
        }
    }

    fn user(session: u32, channel: u32) -> UserState {
        UserState {
            session: Some(session),
            name: Some("name".into()),
            channel_id: Some(channel),
            ..Default::default()
        }
    }

    #[test]
    fn number_of_entries_and_length_of_names_are_limited() {
        let mut roster = Roster::default();
        for id in 1..=MAX_ENTRIES as u32 + 10 {
            roster.update_user(&user(id, 0));
            roster.update_channel(&channel(id, Some(0), Some("channel")));
        }
        assert_eq!(roster.users.len(), MAX_ENTRIES);
        assert_eq!(roster.channels.len(), MAX_ENTRIES);

        let long = "x".repeat(5000);
        roster.update_channel(&channel(1, None, Some(&long)));
        assert_eq!(roster.channels[&1].name.len(), MAX_TEXT);
    }

    #[test]
    fn unknown_users_and_channels_need_a_name() {
        let mut roster = Roster::default();
        let nameless = UserState {
            session: Some(1),
            ..Default::default()
        };
        assert_eq!(roster.update_user(&nameless), None);
        assert_eq!(roster.update_channel(&channel(1, Some(0), None)), None);
        assert_eq!(roster.update_channel(&channel(1, Some(9), Some("a"))), None);
        assert_eq!(roster.channels.len(), 1);

        roster.update_user(&user(1, 77));
        assert_eq!(roster.users[&1].channel, ROOT_CHANNEL, "unknown channel");
    }

    #[test]
    fn a_hash_is_only_kept_if_it_can_be_one() {
        const HASH: &str = "00112233445566778899aabbccddeeff01234567";
        let known: UserHash = HASH.parse().unwrap();
        assert_eq!((known.0[1], known.0[15], known.0[19]), (0x11, 0xff, 0x67));
        assert_eq!(known.to_string(), HASH);
        assert_eq!(HASH.to_uppercase().parse(), Ok(known));

        let mut roster = Roster::default();
        let mut state = user(1, 0);
        roster.update_user(&state);
        assert_eq!(roster.users[&1].hash, None);
        let mut told = |hash: Option<&[u8]>| {
            state.hash = hash.map(Into::into);
            roster.update_user(&state);
            roster.users[&1].hash
        };
        assert_eq!(told(Some(HASH.as_bytes())), Some(known));
        assert_eq!(told(None), Some(known), "said once is enough");

        let long = "0".repeat(1_000_000);
        for wrong in [
            "",
            &HASH[1..],
            &HASH[2..],
            &format!("{HASH}0"),
            &format!("{HASH}00"),
            &long,
            &HASH.replace("00", "0x"),
            &HASH.replace("00", "+0"),
            &HASH.replace("00", " 0"),
            &HASH.replace("00", "é"),
        ] {
            assert_eq!(told(Some(HASH.as_bytes())), Some(known));
            assert_eq!(told(Some(wrong.as_bytes())), None, "{wrong:.50}");
        }
        assert_eq!(told(Some(&[0xff; 40])), None);
    }

    /// At login the server says only "deaf" about somebody who is also muted.
    #[test]
    fn deaf_users_are_muted_as_well() {
        let mut roster = Roster::default();
        let mut state = user(1, 0);
        state.self_deaf = Some(true);
        state.deaf = Some(true);
        roster.update_user(&state);
        let user = &roster.users[&1];
        assert!(user.self_mute && user.mute);
    }

    #[test]
    fn removed_channel_leaves_nothing_behind() {
        let mut roster = Roster::default();
        roster.update_channel(&channel(1, Some(0), Some("a")));
        roster.update_channel(&channel(2, Some(1), Some("b")));
        roster.update_user(&user(1, 1));
        assert!(roster.remove_channel(1));
        assert_eq!(roster.channels[&2].parent, Some(ROOT_CHANNEL));
        assert_eq!(roster.users[&1].channel, ROOT_CHANNEL);
        assert!(!roster.remove_channel(1) && !roster.remove_channel(ROOT_CHANNEL));
    }

    proptest! {
        #[test]
        fn channels_always_form_a_tree(
            steps in prop::collection::vec((0..8u32, 0..8u32, any::<bool>(), any::<bool>()), 0..60),
        ) {
            let mut roster = Roster::default();
            for (id, parent, named, remove) in steps {
                if remove {
                    roster.remove_channel(id);
                } else {
                    roster.update_channel(&channel(id, Some(parent), named.then_some("name")));
                }
                for id in roster.channels.keys() {
                    let mut current = *id;
                    for _ in 0..8 {
                        current = roster.channels[&current].parent.unwrap_or(ROOT_CHANNEL);
                    }
                    prop_assert_eq!(current, ROOT_CHANNEL);
                }
            }
        }
    }
}
