//! Reads what the existing C# client stored: servers, profiles, passwords and certificates.
//!
//! It only reads. The old client can still be used afterwards, and importing twice is harmless.
//!
//! One damaged entry does not stop the rest; [`OldSettings::problems`] tells what is missing.
//!
//! The first versions had other files: `servers.json` instead of `config.json`, and one certificate
//! for everything in `identity.pfx`. They are read under the same conditions as in the old client,
//! which converts them when it starts (`Load` and `MigrateIdentityPfx` in `AppConfigService.cs`).

use std::fmt;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use base64ct::{Base64, Encoding};
use ring::digest;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::storage::{ChannelPassword, Protector, Secret, read_limited};
use crate::{Identity, ServerAddress};

mod stored;

const MAX_SETTINGS: u64 = 16 * 1024 * 1024;
const MAX_CERTIFICATE: u64 = 1024 * 1024;

/// `SecurePasswordStorage.cs`: this, then base64 of what DPAPI made of SHA-256(text) + text.
const ENCRYPTED: &str = "DPAPI:v1:";
const ENTROPY: &[u8] = b"Brmble.SecureStorage.v1";

/// The name that the old client uses without a profile.
const DEFAULT_NAME: &str = "Brmble User";

/// The profile for `identity.pfx`. The old client gives it a random id. Ours is always the same, so
/// that importing twice does not make two of it.
const FIRST_PROFILE: (&str, &str) = ("default", "Default");

#[derive(Debug, Clone, Default)]
pub struct OldSettings {
    pub servers: Vec<OldServer>,
    pub profiles: Vec<OldProfile>,
    /// Id of the profile in use.
    pub active_profile: Option<String>,
    /// Id of the server of the last time.
    pub last_server: Option<String>,
    pub channel_passwords: Vec<(ServerAddress, Vec<ChannelPassword>)>,
    pub problems: Vec<ImportProblem>,
}

#[derive(Debug, Clone)]
pub struct OldServer {
    pub id: String,
    pub label: String,
    /// `None` if only the address of the Brmble service was given.
    pub address: Option<ServerAddress>,
    pub api_url: Option<String>,
    pub password: Option<Secret>,
    /// The name that the server registered for the user.
    pub registered_name: Option<String>,
    /// Id of the profile to use here instead of the active one.
    pub profile: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OldProfile {
    pub id: String,
    pub name: String,
    pub identity: Option<Identity>,
}

/// Something that could not be taken over. Never holds a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportProblem {
    /// An entry of this list is damaged. The number counts from zero.
    DamagedEntry { list: &'static str, index: usize },
    /// The list itself is damaged.
    DamagedList(&'static str),
    /// The password of this server or channel cannot be decrypted, because it is damaged or belongs to
    /// another Windows user. Ask for it again.
    UnreadablePassword(String),
    /// The profile with this name has no certificate file.
    NoCertificate(String),
    /// The file is there and cannot be used. `reason` is for people.
    UnreadableCertificate { profile: String, reason: String },
    /// There are files with different certificates for this profile. A person has to choose.
    SeveralCertificates(String),
}

impl fmt::Display for ImportProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DamagedEntry { list, index } => {
                write!(f, "entry {} in the list of {list} is damaged", index + 1)
            }
            Self::DamagedList(list) => write!(f, "the list of {list} is damaged"),
            Self::UnreadablePassword(of) => write!(f, "cannot read the password of {of}"),
            Self::NoCertificate(profile) => write!(f, "{profile} has no certificate"),
            Self::UnreadableCertificate { profile, reason } => write!(f, "{profile}: {reason}"),
            Self::SeveralCertificates(profile) => {
                write!(f, "{profile} has more than one certificate")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// There is no `config.json`, `servers.json` or `identity.pfx`.
    NotFound,
    Io(ErrorKind),
    /// The file with the settings is damaged as a whole, at this line.
    Damaged {
        file: &'static str,
        line: usize,
    },
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("there are no settings of the old client"),
            Self::Io(kind) => write!(f, "cannot read the settings of the old client: {kind}"),
            Self::Damaged { file, line } => {
                write!(f, "{file} of the old client is damaged at line {line}")
            }
        }
    }
}

impl std::error::Error for ImportError {}

impl From<io::Error> for ImportError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl OldSettings {
    /// Reads the folder of the old client, which is `Brmble` in the roaming application data of the
    /// user. The passwords need `Dpapi` of the same Windows user.
    pub fn read(folder: &Path, protector: &dyn Protector) -> Result<Self, ImportError> {
        let mut settings = read_json(folder, "config.json")?;
        if settings.is_none()
            && let Some(mut old) = read_json(folder, "servers.json")?
        {
            let servers = old.get_mut("Servers").map(Value::take);
            settings = Some(json!({ "servers": servers }));
        }
        let first_certificate = first_certificate(folder);
        if settings.is_none() && matches!(first_certificate, Ok(None)) {
            return Err(ImportError::NotFound);
        }
        let settings = settings.unwrap_or_default();

        let mut result = Self {
            active_profile: text_of(&settings, "activeProfileId"),
            last_server: text_of(&settings, "lastConnectedServerId"),
            ..Self::default()
        };
        for entry in entries(&settings, "servers", &mut result.problems) {
            let server = result.server(entry, protector);
            result.servers.push(server);
        }
        for entry in entries(&settings, "channelPasswords", &mut result.problems) {
            result.channel_password(entry, protector);
        }
        let certificates = certificate_files(&folder.join("certs"))?;
        for ProfileEntry { id, name } in entries(&settings, "profiles", &mut result.problems) {
            let identity = identity(&certificates, &id, &name);
            let identity = identity
                .map_err(|problem| result.problems.push(problem))
                .ok();
            result.profiles.push(OldProfile { id, name, identity });
        }
        if result.profiles.is_empty() {
            result.first_profile(first_certificate);
        }
        Ok(result)
    }

    fn first_profile(&mut self, certificate: Result<Option<Identity>, ImportProblem>) {
        let identity = match certificate {
            Ok(None) => return,
            Ok(identity) => identity,
            Err(problem) => {
                self.problems.push(problem);
                None
            }
        };
        let (id, name) = FIRST_PROFILE;
        self.active_profile = Some(id.into());
        self.profiles.push(OldProfile {
            id: id.into(),
            name: name.into(),
            identity,
        });
    }

    /// The profile that the old client uses on a server.
    pub fn profile_for(&self, server: &OldServer) -> Option<&OldProfile> {
        let find = |id: &Option<String>| {
            let id = id.as_ref()?;
            self.profiles.iter().find(|profile| profile.id == *id)
        };
        find(&server.profile).or_else(|| find(&self.active_profile))
    }

    /// The name that the old client uses on a server (`App.tsx`). A registered name comes first, unless
    /// the server has a profile of its own.
    pub fn username_for<'a>(&'a self, server: &'a OldServer) -> &'a str {
        let registered = match server.profile {
            None => server.registered_name.as_deref(),
            Some(_) => None,
        };
        let profile = || self.profile_for(server).map(|profile| &profile.name[..]);
        let name = registered.or_else(profile);
        name.filter(|name| !name.is_empty()).unwrap_or(DEFAULT_NAME)
    }

    fn server(&mut self, entry: ServerEntry, protector: &dyn Protector) -> OldServer {
        let filled = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
        let label = entry.label.unwrap_or_default();
        let password = self.password(entry.password, || label.clone(), protector);
        let address = filled(entry.host).zip(entry.port);
        OldServer {
            id: entry.id,
            address: address.map(|(host, port)| ServerAddress {
                host: host.trim().into(),
                port,
            }),
            api_url: filled(entry.api_url),
            password,
            registered_name: filled(entry.registered_name).filter(|_| entry.registered),
            profile: filled(entry.default_profile_id),
            label,
        }
    }

    fn channel_password(&mut self, entry: ChannelEntry, protector: &dyn Protector) {
        let name = entry.channel_name.unwrap_or_default();
        let Some(password) = self.password(entry.password, || name.clone(), protector) else {
            return;
        };
        // As the old client does before it sends them (`GetChannelAccessTokens`).
        let password = Secret::new(password.expose().trim());
        if password.expose().is_empty() {
            return;
        }
        let ServerKey(server) = entry.server_key;
        let password = ChannelPassword {
            channel: entry.channel_id,
            name,
            password,
        };
        let known = self.channel_passwords.iter_mut();
        match known.into_iter().find(|(known, _)| *known == server) {
            Some((_, passwords)) => passwords.push(password),
            None => self.channel_passwords.push((server, vec![password])),
        }
    }

    /// `None` if there is none, or if it cannot be read, which becomes a problem.
    fn password(
        &mut self,
        stored: Option<String>,
        of: impl FnOnce() -> String,
        protector: &dyn Protector,
    ) -> Option<Secret> {
        let stored = Secret::new(stored?);
        let text = stored.expose();
        if text.is_empty() {
            return None;
        }
        // The old client falls back to plain text when it cannot encrypt.
        let Some(encoded) = text.strip_prefix(ENCRYPTED) else {
            return Some(stored);
        };
        let password = decrypt(encoded, protector);
        if password.is_none() {
            self.problems.push(ImportProblem::UnreadablePassword(of()));
        }
        password.filter(|password| !password.expose().is_empty())
    }
}

fn decrypt(encoded: &str, protector: &dyn Protector) -> Option<Secret> {
    let encrypted = Base64::decode_vec(encoded).ok()?;
    let content = protector.unprotect(&encrypted, ENTROPY).ok()?;
    let (hash, text) = content.split_first_chunk::<32>()?;
    if digest::digest(&digest::SHA256, text).as_ref() != hash {
        return None;
    }
    std::str::from_utf8(text).ok().map(Secret::new)
}

/// `None` if there is no such file.
fn read_json(folder: &Path, file: &'static str) -> Result<Option<Value>, ImportError> {
    let Some(content) = read_limited(&folder.join(file), MAX_SETTINGS)? else {
        return Ok(None);
    };
    let text = content.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&content);
    let settings = serde_json::from_slice(text).map_err(|error| ImportError::Damaged {
        file,
        line: error.line(),
    })?;
    Ok(Some(settings))
}

/// The other names are those of `servers.json`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerEntry {
    #[serde(alias = "Id")]
    id: String,
    #[serde(alias = "Label")]
    label: Option<String>,
    #[serde(alias = "ApiUrl")]
    api_url: Option<String>,
    #[serde(alias = "Host")]
    host: Option<String>,
    #[serde(alias = "Port")]
    port: Option<u16>,
    #[serde(alias = "Password")]
    password: Option<String>,
    #[serde(default, alias = "Registered")]
    registered: bool,
    #[serde(alias = "RegisteredName")]
    registered_name: Option<String>,
    #[serde(alias = "DefaultProfileId")]
    default_profile_id: Option<String>,
}

#[derive(Deserialize)]
struct ProfileEntry {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelEntry {
    server_key: ServerKey,
    channel_id: u32,
    channel_name: Option<String>,
    password: Option<String>,
}

/// `host:port`, without brackets around an IPv6 address (`BuildServerKey` in `MumbleAdapter.cs`).
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct ServerKey(ServerAddress);

impl TryFrom<String> for ServerKey {
    type Error = &'static str;

    fn try_from(key: String) -> Result<Self, Self::Error> {
        let (host, port) = key.rsplit_once(':').ok_or("no port")?;
        let port = port.parse().map_err(|_| "not a port")?;
        let host = host.into();
        Ok(Self(ServerAddress { host, port }))
    }
}

fn text_of(settings: &Value, key: &str) -> Option<String> {
    settings.get(key)?.as_str().map(Into::into)
}

/// The readable entries of a list. The errors of the parser are left out, because they quote values.
fn entries<T: for<'de> Deserialize<'de>>(
    settings: &Value,
    list: &'static str,
    problems: &mut Vec<ImportProblem>,
) -> Vec<T> {
    let values = match settings.get(list) {
        None | Some(Value::Null) => return Vec::new(),
        Some(Value::Array(values)) => values,
        Some(_) => {
            problems.push(ImportProblem::DamagedList(list));
            return Vec::new();
        }
    };
    let mut entries = Vec::new();
    for (index, value) in values.iter().enumerate() {
        match T::deserialize(value) {
            Ok(entry) => entries.push(entry),
            Err(_) => problems.push(ImportProblem::DamagedEntry { list, index }),
        }
    }
    entries
}

/// Name without extension, and path.
fn certificate_files(folder: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let files = match fs::read_dir(folder) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        files => files?,
    };
    let mut found = Vec::new();
    for file in files {
        let path = file?.path();
        let is_pfx = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("pfx"));
        if let Some(name) = path.file_stem().filter(|_| is_pfx) {
            found.push((name.to_string_lossy().into_owned(), path));
        }
    }
    Ok(found)
}

/// The certificate from before there were profiles, if there is one.
fn first_certificate(folder: &Path) -> Result<Option<Identity>, ImportProblem> {
    read_certificate(&folder.join("identity.pfx"), FIRST_PROFILE.1)
}

/// `None` if there is no such file.
fn read_certificate(path: &Path, profile: &str) -> Result<Option<Identity>, ImportProblem> {
    let unreadable = |reason: String| ImportProblem::UnreadableCertificate {
        profile: profile.into(),
        reason,
    };
    let file = read_limited(path, MAX_CERTIFICATE);
    let file = file.map_err(|error| unreadable(error.kind().to_string()))?;
    file.map(|file| Identity::from_pfx(&file, ""))
        .transpose()
        .map_err(|error| unreadable(error.to_string()))
}

/// The old client calls the file `NAME_ID.pfx`, and `ID.pfx` in older versions (`FindCertPath` in
/// `CertificateService.cs`). The id is enough, because it is unique, and only names of files that are
/// in the folder are compared with it.
fn identity(
    files: &[(String, PathBuf)],
    id: &str,
    profile: &str,
) -> Result<Identity, ImportProblem> {
    let belongs = |name: &str| {
        let before = name.strip_suffix(id);
        !id.is_empty() && before.is_some_and(|before| before.is_empty() || before.ends_with('_'))
    };
    let mut result: Option<Identity> = None;
    for (_, path) in files.iter().filter(|(name, _)| belongs(name)) {
        let Some(identity) = read_certificate(path, profile)? else {
            continue; // removed just now
        };
        if result.is_some_and(|other| other.hash() != identity.hash()) {
            return Err(ImportProblem::SeveralCertificates(profile.into()));
        }
        result = Some(identity);
    }
    result.ok_or_else(|| ImportProblem::NoCertificate(profile.into()))
}
