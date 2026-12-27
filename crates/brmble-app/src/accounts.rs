//! Who we are on a server. The certificate decides that, whatever name we give there, and with another
//! one the user has no rights and no registered name any more. So nothing in here guesses: what is
//! not known is a question for the user.
//!
//! What it knows is kept with the secrets, and neither with the settings nor with the list of servers
//! that were used last. Both of those can get lost or full.

use brmble_client::old_client::{OldProfile, OldServer, OldSettings};
use brmble_client::storage::{ChannelPassword, ChosenProfile, Secret, Secrets, StorageError};
use brmble_client::{Identity, ServerAddress};

use crate::model::{Account, Login};
use crate::words;

/// A server, a name there and the profile that belongs to them.
type Known<'a> = (&'a ServerAddress, &'a str, &'a str);

pub struct Accounts {
    /// What came along from the old client.
    old: Option<OldSettings>,
    /// What the user said about other servers since then.
    chosen: Vec<ChosenProfile>,
}

pub enum Who {
    /// The certificate of this program.
    Own,
    /// One from the old client. `None` if its certificate did not come along.
    Old(Option<Identity>),
    /// It has to be one of these, and only the user knows which one.
    Unknown(Vec<Account>),
}

impl Accounts {
    pub fn load(secrets: &Secrets) -> Result<Self, StorageError> {
        let old = secrets.old_settings()?;
        let chosen = match &old {
            Some(_) => secrets.chosen_profiles()?,
            None => Vec::new(),
        };
        Ok(Self { old, chosen })
    }

    /// The user says who to be there. Gives the whole list, to keep it.
    pub fn choose(&mut self, login: &Login, profile: String) -> &[ChosenProfile] {
        self.chosen
            .retain(|known| known.name != login.name || !same(&known.server, &login.server));
        self.chosen.push(ChosenProfile {
            server: login.server.clone(),
            name: login.name.clone(),
            profile,
        });
        &self.chosen
    }

    pub fn on(&self, login: &Login) -> Who {
        let Some(old) = self.old.as_ref().filter(|old| !old.profiles.is_empty()) else {
            return Who::Own;
        };
        let chosen = self.chosen.iter();
        let chosen = chosen.map(|known| (&known.server, &known.name[..], &known.profile[..]));
        let servers = old.servers.iter().filter_map(|server| {
            let profile = profile_for(old, server)?;
            let name = old.username_for(server);
            Some((server.address.as_ref()?, name, &profile.id[..]))
        });
        let here = |known: &Known<'_>| same(known.0, &login.server);
        let chosen: Vec<Known<'_>> = chosen.filter(here).collect();
        let servers: Vec<Known<'_>> = servers.filter(here).collect();
        let all = chosen.iter().chain(&servers).map(|known| known.2).collect();
        // What the user said counts first. Another name is no other person, unless this server knows
        // more than one of us.
        let name = &login.name;
        let mut steps = [named(&chosen, name), named(&servers, name), all].into_iter();
        let known = steps.find(|ids| !ids.is_empty());
        let id = match (known.as_deref(), &old.profiles[..]) {
            (Some([id, rest @ ..]), _) if rest.iter().all(|other| other == id) => *id,
            (None, [only]) => &only.id[..],
            _ => return Who::Unknown(usable(old)),
        };
        let profile = old.profiles.iter().find(|profile| profile.id == id);
        Who::Old(profile.and_then(|profile| profile.identity.clone()))
    }

    /// The password that the old client had.
    pub fn password(&self, login: &Login) -> Option<Secret> {
        let old = self.old.as_ref()?;
        let here = |server: &&OldServer| {
            let address = server.address.as_ref();
            address.is_some_and(|address| same(address, &login.server))
        };
        let here: Vec<_> = old.servers.iter().filter(here).collect();
        let exactly = here
            .iter()
            .find(|server| old.username_for(server) == login.name);
        let known = exactly.and_then(|server| server.password.as_ref());
        known
            .or_else(|| here.iter().find_map(|server| server.password.as_ref()))
            .cloned()
    }

    /// Those that the old client had.
    pub fn channel_passwords(&self, server: &ServerAddress) -> &[ChannelPassword] {
        let old = self.old.as_ref();
        let known = old.and_then(|old| {
            let mut all = old.channel_passwords.iter();
            all.find(|(known, _)| same(known, server))
        });
        known.map_or(&[], |(_, passwords)| passwords)
    }

    /// The servers of the old client, the last one first. `None` if nothing came along.
    pub fn servers(&self) -> Option<Vec<Login>> {
        self.old.as_ref().map(servers)
    }
}

/// The profiles for a name.
fn named<'a>(known: &[Known<'a>], name: &str) -> Vec<&'a str> {
    let named = known.iter().filter(|known| known.1 == name);
    named.map(|known| known.2).collect()
}

/// See [`Accounts::servers`].
pub fn servers(old: &OldSettings) -> Vec<Login> {
    let mut servers: Vec<_> = old
        .servers
        .iter()
        .filter(|server| server.address.is_some())
        .collect();
    // The rest stays in its order.
    servers.sort_by_key(|server| old.last_server.as_ref() != Some(&server.id));
    let login = |server: &OldServer| {
        Some(Login {
            server: server.address.clone()?,
            name: old.username_for(server).to_owned(),
        })
    };
    let mut logins: Vec<Login> = Vec::new();
    for login in servers.into_iter().filter_map(login) {
        if !logins.contains(&login) {
            logins.push(login);
        }
    }
    logins
}

/// The profile that the old client starts with.
pub fn main_profile(old: &OldSettings) -> Option<&OldProfile> {
    let active = |profile: &&OldProfile| Some(&profile.id) == old.active_profile.as_ref();
    old.profiles.iter().find(active).or(old.profiles.first())
}

fn profile_for<'a>(old: &'a OldSettings, server: &OldServer) -> Option<&'a OldProfile> {
    old.profile_for(server).or_else(|| main_profile(old))
}

/// The accounts that can be chosen, with a server by which people recognise them.
fn usable(old: &OldSettings) -> Vec<Account> {
    let mut accounts: Vec<Account> = Vec::new();
    for profile in old.profiles.iter().filter(|known| known.identity.is_some()) {
        if accounts.iter().any(|known| known.id == profile.id) {
            continue;
        }
        let used_on = old
            .servers
            .iter()
            .filter(|server| profile_for(old, server).is_some_and(|used| used.id == profile.id));
        accounts.push(Account {
            id: profile.id.clone(),
            name: profile.name.clone(),
            used_on: used_on
                .filter_map(|server| server.address.as_ref())
                .map(words::shown)
                .collect(),
        });
    }
    accounts
}

/// Capitals do not matter in a host name, as in [`Secrets`].
fn same(one: &ServerAddress, other: &ServerAddress) -> bool {
    let host = |server: &ServerAddress| server.host.trim().to_lowercase();
    one.port == other.port && host(one) == host(other)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(host: &str) -> ServerAddress {
        ServerAddress {
            host: host.into(),
            port: words::PORT,
        }
    }

    fn login(host: &str, name: &str) -> Login {
        Login {
            server: server(host),
            name: name.into(),
        }
    }

    /// Servers with the profile that they have, if any.
    fn accounts(servers: &[(&str, Option<&str>)], profiles: &[(&str, &str)]) -> Accounts {
        let servers = servers.iter().enumerate();
        let servers = servers.map(|(number, (host, profile))| OldServer {
            id: number.to_string(),
            label: (*host).into(),
            address: Some(server(host)),
            api_url: None,
            password: Some(Secret::new(format!("password {number}"))),
            registered_name: None,
            profile: profile.map(str::to_owned),
        });
        let profiles = profiles.iter().map(|(id, name)| OldProfile {
            id: (*id).into(),
            name: (*name).into(),
            identity: Some(Identity::create().unwrap()),
        });
        Accounts {
            old: Some(OldSettings {
                servers: servers.collect(),
                profiles: profiles.collect(),
                active_profile: Some("a".into()),
                last_server: Some("1".into()),
                ..OldSettings::default()
            }),
            chosen: Vec::new(),
        }
    }

    /// The id of the profile, or the names to choose from.
    fn who(accounts: &Accounts, login: &Login) -> Result<String, Vec<String>> {
        match accounts.on(login) {
            Who::Own => Ok("own".into()),
            Who::Old(identity) => {
                let hash = identity.unwrap().hash();
                let mut all = accounts.old.as_ref().unwrap().profiles.iter();
                let found = all.find(|known| known.identity.as_ref().unwrap().hash() == hash);
                Ok(found.unwrap().id.clone())
            }
            Who::Unknown(all) => Err(all.into_iter().map(|account| account.name).collect()),
        }
    }

    #[test]
    fn nobody_is_guessed() {
        const BOTH: [(&str, &str); 2] = [("a", "Anna"), ("b", "Ben")];
        let mut known = accounts(
            &[
                ("one", None),
                ("two", Some("b")),
                ("both", None),
                ("both", Some("b")),
            ],
            &BOTH,
        );
        let ask = || Err(vec!["Anna".to_owned(), "Ben".to_owned()]);
        let is = |id: &str| Ok(id.to_owned());
        assert_eq!(who(&known, &login("one", "Anna")), is("a"));
        assert_eq!(who(&known, &login("one", "Rook")), is("a"), "another name");
        assert_eq!(who(&known, &login("TWO", "Rook")), is("b"));
        // This server knows both of us.
        assert_eq!(who(&known, &login("both", "Anna")), is("a"));
        assert_eq!(who(&known, &login("both", "Ben")), is("b"));
        assert_eq!(who(&known, &login("both", "Rook")), ask());
        assert_eq!(who(&known, &login("new", "Rook")), ask());

        known.choose(&login("new", "Rook"), "a".into());
        let chosen = known.choose(&login("new", "Rook"), "b".into());
        assert_eq!(chosen.len(), 1);
        known.choose(&login("both", "Rook"), "a".into());
        assert_eq!(who(&known, &login("new", "Rook")), is("b"));
        assert_eq!(who(&known, &login("new", "Wren")), is("b"));
        assert_eq!(who(&known, &login("both", "Rook")), is("a"));
        assert_eq!(who(&known, &login("both", "Ben")), is("b"), "as before");
        assert_eq!(who(&known, &login("newer", "Rook")), ask());

        // The same name with two certificates: also the server is no help.
        let old = known.old.as_mut().unwrap();
        for server in &mut old.servers {
            server.registered_name = Some("Rook".into());
        }
        old.profiles[1].name = "Rook".into();
        assert_eq!(who(&known, &login("both", "Rook")), is("a"), "chosen");
        known.chosen.clear();
        let both = login("both", "Rook");
        assert_eq!(who(&known, &both), Err(vec!["Anna".into(), "Rook".into()]));
        let servers = known.servers().unwrap();
        assert_eq!(servers.iter().filter(|login| **login == both).count(), 1);

        let Who::Unknown(all) = known.on(&login("newer", "Rook")) else {
            unreachable!()
        };
        assert_eq!(all[0].used_on, ["one", "both"]);
        assert_eq!(all[1].used_on, ["two", "both"]);
    }

    #[test]
    fn one_account_needs_no_question() {
        let known = accounts(&[("one", None)], &[("a", "Anna")]);
        assert_eq!(who(&known, &login("new", "Rook")), Ok("a".into()));
        let nobody = accounts(&[("one", None)], &[]);
        assert_eq!(who(&nobody, &login("one", "Rook")), Ok("own".into()));
        let new = Accounts {
            old: None,
            chosen: Vec::new(),
        };
        assert_eq!(who(&new, &login("one", "Rook")), Ok("own".into()));
    }

    #[test]
    fn passwords_and_servers_are_those_of_the_old_client() {
        let known = accounts(
            &[("one", None), ("two", None), ("two", Some("b"))],
            &[("a", "Anna"), ("b", "Ben")],
        );
        let password = |host, name| {
            let secret = known.password(&login(host, name))?;
            Some(secret.expose().to_owned())
        };
        assert_eq!(password("Two", "Ben").unwrap(), "password 2");
        assert_eq!(password("two", "Rook").unwrap(), "password 1");
        assert_eq!(password("new", "Anna"), None);
        let expected = [
            login("two", "Anna"),
            login("one", "Anna"),
            login("two", "Ben"),
        ];
        assert_eq!(known.servers().unwrap(), expected);
    }
}
