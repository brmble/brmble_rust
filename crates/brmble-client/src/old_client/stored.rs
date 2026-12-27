//! [`OldSettings`] as one entry of [`Secrets`](crate::storage::Secrets), so that all of it is kept or
//! nothing.

use std::borrow::Cow;

use base64ct::{Base64, Encoding};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{OldProfile, OldServer, OldSettings};
use crate::storage::{ChannelPassword, Secret};
use crate::{Identity, ServerAddress};

type Text<'a> = Cow<'a, str>;

#[derive(Serialize, Deserialize)]
struct Settings<'a> {
    servers: Vec<Server<'a>>,
    profiles: Vec<Profile<'a>>,
    active_profile: Option<Text<'a>>,
    last_server: Option<Text<'a>>,
    channels: Vec<Channel<'a>>,
}

#[derive(Serialize, Deserialize)]
struct Server<'a> {
    id: Text<'a>,
    label: Text<'a>,
    address: Option<(Text<'a>, u16)>,
    api_url: Option<Text<'a>>,
    password: Option<Text<'a>>,
    registered_name: Option<Text<'a>>,
    profile: Option<Text<'a>>,
}

#[derive(Serialize, Deserialize)]
struct Profile<'a> {
    id: Text<'a>,
    name: Text<'a>,
    /// In base64.
    identity: Option<Text<'a>>,
}

#[derive(Serialize, Deserialize)]
struct Channel<'a> {
    server: (Text<'a>, u16),
    channel: u32,
    name: Text<'a>,
    password: Text<'a>,
}

fn text(text: &Option<String>) -> Option<Text<'_>> {
    text.as_deref().map(Cow::from)
}

fn owned(text: Option<Text<'_>>) -> Option<String> {
    text.map(Cow::into_owned)
}

fn place(server: &ServerAddress) -> (Text<'_>, u16) {
    (server.host.as_str().into(), server.port)
}

fn address((host, port): (Text<'_>, u16)) -> ServerAddress {
    let host = host.into_owned();
    ServerAddress { host, port }
}

impl OldSettings {
    /// Everything but the problems.
    pub(crate) fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let encode =
            |identity: &Identity| Zeroizing::new(Base64::encode_string(&identity.to_bytes()));
        let identities: Vec<_> = self
            .profiles
            .iter()
            .map(|profile| profile.identity.as_ref().map(encode))
            .collect();
        let servers = self.servers.iter().map(|server| Server {
            id: server.id.as_str().into(),
            label: server.label.as_str().into(),
            address: server.address.as_ref().map(place),
            api_url: text(&server.api_url),
            password: server
                .password
                .as_ref()
                .map(|secret| secret.expose().into()),
            registered_name: text(&server.registered_name),
            profile: text(&server.profile),
        });
        let profiles = self.profiles.iter().zip(&identities);
        let profiles = profiles.map(|(profile, identity)| Profile {
            id: profile.id.as_str().into(),
            name: profile.name.as_str().into(),
            identity: identity.as_ref().map(|encoded| encoded.as_str().into()),
        });
        let channels = self
            .channel_passwords
            .iter()
            .flat_map(|(server, channels)| {
                channels.iter().map(move |channel| Channel {
                    server: place(server),
                    channel: channel.channel,
                    name: channel.name.as_str().into(),
                    password: channel.password.expose().into(),
                })
            });
        let settings = Settings {
            servers: servers.collect(),
            profiles: profiles.collect(),
            active_profile: text(&self.active_profile),
            last_server: text(&self.last_server),
            channels: channels.collect(),
        };
        Zeroizing::new(serde_json::to_vec(&settings).expect("only text and numbers"))
    }

    /// `None` if it was not made by [`to_bytes`](Self::to_bytes).
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        // The error of the parser could quote a password.
        let stored: Settings<'_> = serde_json::from_slice(bytes).ok()?;
        let mut settings = Self {
            active_profile: owned(stored.active_profile),
            last_server: owned(stored.last_server),
            ..Self::default()
        };
        for server in stored.servers {
            settings.servers.push(OldServer {
                id: server.id.into_owned(),
                label: server.label.into_owned(),
                address: server.address.map(address),
                api_url: owned(server.api_url),
                password: server.password.map(Secret::new),
                registered_name: owned(server.registered_name),
                profile: owned(server.profile),
            });
        }
        for profile in stored.profiles {
            let identity = match profile.identity {
                Some(encoded) => {
                    let encoded = Zeroizing::new(encoded.into_owned());
                    let bytes = Zeroizing::new(Base64::decode_vec(&encoded).ok()?);
                    Some(Identity::from_bytes(&bytes).ok()?)
                }
                None => None,
            };
            settings.profiles.push(OldProfile {
                id: profile.id.into_owned(),
                name: profile.name.into_owned(),
                identity,
            });
        }
        for channel in stored.channels {
            let server = address(channel.server);
            let password = ChannelPassword {
                channel: channel.channel,
                name: channel.name.into_owned(),
                password: Secret::new(channel.password),
            };
            match settings.channel_passwords.last_mut() {
                Some((last, passwords)) if *last == server => passwords.push(password),
                _ => settings.channel_passwords.push((server, vec![password])),
            }
        }
        Some(settings)
    }
}
