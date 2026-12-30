//! Where keys, passwords and trusted certificates stay between two starts of the program.
//!
//! [`Secrets`] knows what there is to keep and a [`SecretStore`] keeps it. [`EncryptedFolder`] is the
//! store for a computer. It encrypts with a [`Protector`] of the system, which is `Dpapi` on Windows.
//!
//! Nothing in here writes plain text. When the system cannot encrypt, saving fails; keep the value in
//! a [`MemoryStore`] then, or ask the user again next time.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use brmble_proto::Fingerprint;
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
pub use zeroize::Zeroizing;

use crate::old_client::OldSettings;
use crate::{Identity, ServerAddress};

#[cfg(windows)]
pub use crate::windows::Dpapi;

/// Larger than any entry of ours. A larger file is neither written nor read.
const MAX_FILE: u64 = 1024 * 1024;
/// First byte of a file, not encrypted, so that a later version can change everything after it. In this
/// one that is the encryption of the SHA-256 of the content and the content.
const VERSION: u8 = 1;
/// A temporary file this old belongs to a save that never ended. A save takes milliseconds.
const LEFT_BEHIND: Duration = Duration::from_secs(24 * 60 * 60);

/// The first part of the name of an entry.
const CERTIFICATE: &str = "certificate";
const CHAT_CERTIFICATE: &str = "chat-certificate";

/// A password. Never shows itself in logs, and clears its memory.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(text: impl Into<String>) -> Self {
        Self(Zeroizing::new(text.into()))
    }

    /// The text itself, for [`Credentials`](crate::Credentials).
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

/// Password of a channel. Mumble calls it an access token and takes all of them at the login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelPassword {
    pub channel: u32,
    pub name: String,
    pub password: Secret,
}

/// The profile of the old client that the user chose for a name on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenProfile {
    pub server: ServerAddress,
    pub name: String,
    /// Its [`id`](crate::old_client::OldProfile::id).
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    Io(ErrorKind),
    /// The system could not encrypt. Nothing was written.
    NotEncrypted(String),
    /// More than fits into an entry. Nothing was written.
    TooLarge,
    /// There is an entry, but it is damaged or was made by another user or on another computer.
    ///
    /// This is not the same as no entry. Do not trust a new server certificate because of it, and do
    /// not create a new identity without asking.
    Unreadable(String),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(kind) => write!(f, "cannot reach the stored data: {kind}"),
            Self::NotEncrypted(error) => write!(f, "cannot encrypt, so nothing was saved: {error}"),
            Self::TooLarge => f.write_str("too much to save"),
            Self::Unreadable(error) => write!(f, "cannot read what was saved: {error}"),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<io::Error> for StorageError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

/// Keeps bytes under a name.
pub trait SecretStore: Send + Sync {
    /// `None` if there is no such entry.
    fn load(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError>;
    /// Replaces the entry, or leaves it as it was and fails.
    fn save(&self, name: &str, content: &[u8]) -> Result<(), StorageError>;
    /// Saves only if there is no such entry. `false` if there is one, readable or not. Of several
    /// programs that do this at the same time, one gets `true`.
    fn save_new(&self, name: &str, content: &[u8]) -> Result<bool, StorageError>;
    /// Succeeds as well if there is no such entry.
    fn remove(&self, name: &str) -> Result<(), StorageError>;
}

/// Encryption with a key that the system keeps for the current user. An error is text for people and
/// holds nothing of the content.
pub trait Protector: Send + Sync {
    /// The same `purpose` is needed to decrypt. It is no secret.
    fn protect(&self, plain: &[u8], purpose: &[u8]) -> Result<Vec<u8>, String>;
    fn unprotect(&self, encrypted: &[u8], purpose: &[u8]) -> Result<Zeroizing<Vec<u8>>, String>;
}

/// What the client keeps, in any store.
///
/// What belongs to a server is found by its address, in which capitals do not matter.
pub struct Secrets(Box<dyn SecretStore>);

impl Secrets {
    pub fn new(store: impl SecretStore + 'static) -> Self {
        Self(Box::new(store))
    }

    /// The certificate and key of a profile.
    pub fn identity(&self, profile: &str) -> Result<Option<Identity>, StorageError> {
        let Some(content) = self.0.load(&identity_name(profile))? else {
            return Ok(None);
        };
        let identity = Identity::from_bytes(&content);
        identity
            .map(Some)
            .map_err(|error| StorageError::Unreadable(error.to_string()))
    }

    /// Keeps the identity of a new profile, and returns the one to use.
    ///
    /// If the profile has one already, that one stays and comes back. Two programs that both start for
    /// the first time are then the same user, whoever was first.
    pub fn save_first_identity(
        &self,
        profile: &str,
        identity: &Identity,
    ) -> Result<Identity, StorageError> {
        let content = identity.to_bytes();
        while !self.0.save_new(&identity_name(profile), &content)? {
            // Nothing there means that somebody removed it at this moment.
            if let Some(existing) = self.identity(profile)? {
                return Ok(existing);
            }
        }
        Ok(identity.clone())
    }

    /// Only when the user chose to be somebody else in this profile. Like
    /// [`remove_identity`](Self::remove_identity), it takes away the old one for good.
    pub fn replace_identity(&self, profile: &str, identity: &Identity) -> Result<(), StorageError> {
        self.0.save(&identity_name(profile), &identity.to_bytes())
    }

    /// Without another copy of the certificate, the user can never be the same person again.
    pub fn remove_identity(&self, profile: &str) -> Result<(), StorageError> {
        self.0.remove(&identity_name(profile))
    }

    /// The certificate that the server had the first time, for
    /// [`ClientConfig::certificate`](crate::ClientConfig::certificate).
    pub fn server_certificate(
        &self,
        server: &ServerAddress,
    ) -> Result<Option<Fingerprint>, StorageError> {
        self.certificate(CERTIFICATE, server)
    }

    /// The same for the chat of that server, which has a certificate of its own. For
    /// [`ChatConfig::certificate`](crate::chat::ChatConfig::certificate).
    pub fn chat_certificate(
        &self,
        server: &ServerAddress,
    ) -> Result<Option<Fingerprint>, StorageError> {
        self.certificate(CHAT_CERTIFICATE, server)
    }

    fn certificate(
        &self,
        what: &str,
        server: &ServerAddress,
    ) -> Result<Option<Fingerprint>, StorageError> {
        let Some(content) = self.0.load(&server_name(what, server))? else {
            return Ok(None);
        };
        let hash = content.as_slice().try_into();
        hash.map(|hash| Some(Fingerprint(hash)))
            .map_err(|_| StorageError::Unreadable("not a fingerprint".into()))
    }

    /// Call it at [`Event::CertificatePinned`](crate::Event::CertificatePinned). Returns the
    /// certificate that is trusted from now on.
    ///
    /// If that is not `certificate`, another program connected to this server first and got another
    /// one. Then disconnect and ask the user, as after
    /// [`OfflineReason::CertificateChanged`](crate::OfflineReason::CertificateChanged).
    pub fn pin_server_certificate(
        &self,
        server: &ServerAddress,
        certificate: Fingerprint,
    ) -> Result<Fingerprint, StorageError> {
        self.pin(CERTIFICATE, server, certificate)
    }

    /// The same at [`Certificate::First`](crate::chat::Certificate::First).
    pub fn pin_chat_certificate(
        &self,
        server: &ServerAddress,
        certificate: Fingerprint,
    ) -> Result<Fingerprint, StorageError> {
        self.pin(CHAT_CERTIFICATE, server, certificate)
    }

    fn pin(
        &self,
        what: &str,
        server: &ServerAddress,
        certificate: Fingerprint,
    ) -> Result<Fingerprint, StorageError> {
        let name = server_name(what, server);
        while !self.0.save_new(&name, &certificate.0)? {
            if let Some(existing) = self.certificate(what, server)? {
                return Ok(existing);
            }
        }
        Ok(certificate)
    }

    /// Only when the user accepts another certificate, together with
    /// [`Client::trust_certificate`](crate::Client::trust_certificate).
    pub fn replace_server_certificate(
        &self,
        server: &ServerAddress,
        certificate: Fingerprint,
    ) -> Result<(), StorageError> {
        self.0
            .save(&server_name(CERTIFICATE, server), &certificate.0)
    }

    /// The same together with [`Chat::trust`](crate::chat::Chat::trust).
    pub fn replace_chat_certificate(
        &self,
        server: &ServerAddress,
        certificate: Fingerprint,
    ) -> Result<(), StorageError> {
        self.0
            .save(&server_name(CHAT_CERTIFICATE, server), &certificate.0)
    }

    pub fn password(&self, server: &ServerAddress) -> Result<Option<Secret>, StorageError> {
        let Some(content) = self.0.load(&server_name("password", server))? else {
            return Ok(None);
        };
        let text = std::str::from_utf8(&content);
        text.map(|text| Some(Secret::new(text)))
            .map_err(|_| StorageError::Unreadable("not a text".into()))
    }

    /// `None` forgets the password.
    pub fn save_password(
        &self,
        server: &ServerAddress,
        password: Option<&Secret>,
    ) -> Result<(), StorageError> {
        let name = server_name("password", server);
        match password {
            Some(password) => self.0.save(&name, password.expose().as_bytes()),
            None => self.0.remove(&name),
        }
    }

    pub fn channel_passwords(
        &self,
        server: &ServerAddress,
    ) -> Result<Vec<ChannelPassword>, StorageError> {
        let Some(content) = self.0.load(&server_name("channels", server))? else {
            return Ok(Vec::new());
        };
        // The error of the parser could quote a password.
        let stored: Vec<StoredChannel<'_>> = serde_json::from_slice(&content)
            .map_err(|_| StorageError::Unreadable("not a list of channels".into()))?;
        Ok(stored
            .into_iter()
            .map(|stored| ChannelPassword {
                channel: stored.channel,
                name: stored.name.into_owned(),
                password: Secret::new(stored.password),
            })
            .collect())
    }

    /// Replaces the whole list of this server.
    pub fn save_channel_passwords(
        &self,
        server: &ServerAddress,
        passwords: &[ChannelPassword],
    ) -> Result<(), StorageError> {
        let name = server_name("channels", server);
        if passwords.is_empty() {
            return self.0.remove(&name);
        }
        let stored: Vec<_> = passwords
            .iter()
            .map(|channel| StoredChannel {
                channel: channel.channel,
                name: channel.name.as_str().into(),
                password: channel.password.expose().into(),
            })
            .collect();
        let content = Zeroizing::new(serde_json::to_vec(&stored).expect("only text and numbers"));
        self.0.save(&name, &content)
    }

    /// Keeps what the old client had: certificates, passwords, and which of them belongs to which
    /// server. Returns the one to use. If there is one already, that one stays and comes back.
    ///
    /// It is one entry. So if this fails or the program ends, all of it is there or nothing, and
    /// nobody has to clean up. [`OldSettings::problems`] are not kept.
    pub fn save_first_old_settings(
        &self,
        settings: &OldSettings,
    ) -> Result<OldSettings, StorageError> {
        let content = settings.to_bytes();
        while !self.0.save_new(OLD_SETTINGS, &content)? {
            if let Some(existing) = self.old_settings()? {
                return Ok(existing);
            }
        }
        Ok(settings.clone())
    }

    pub fn old_settings(&self) -> Result<Option<OldSettings>, StorageError> {
        let Some(content) = self.0.load(OLD_SETTINGS)? else {
            return Ok(None);
        };
        let settings = OldSettings::from_bytes(&content);
        let damaged = || StorageError::Unreadable("not the settings of the old client".into());
        settings.map(Some).ok_or_else(damaged)
    }

    /// Who the user is on servers that the old client did not know.
    pub fn chosen_profiles(&self) -> Result<Vec<ChosenProfile>, StorageError> {
        let Some(content) = self.0.load(CHOSEN_PROFILES)? else {
            return Ok(Vec::new());
        };
        let stored: Vec<StoredChoice<'_>> = serde_json::from_slice(&content)
            .map_err(|_| StorageError::Unreadable("not a list of profiles".into()))?;
        let chosen = stored.into_iter().map(|stored| ChosenProfile {
            server: ServerAddress {
                host: stored.host.into_owned(),
                port: stored.port,
            },
            name: stored.name.into_owned(),
            profile: stored.profile.into_owned(),
        });
        Ok(chosen.collect())
    }

    /// Replaces the whole list.
    pub fn save_chosen_profiles(&self, chosen: &[ChosenProfile]) -> Result<(), StorageError> {
        let stored = chosen.iter().map(|chosen| StoredChoice {
            host: chosen.server.host.as_str().into(),
            port: chosen.server.port,
            name: chosen.name.as_str().into(),
            profile: chosen.profile.as_str().into(),
        });
        let stored: Vec<_> = stored.collect();
        let content = serde_json::to_vec(&stored).expect("only text and numbers");
        self.0.save(CHOSEN_PROFILES, &content)
    }

    /// Forgets the password, the channel passwords and the certificates of a server and of its chat. Who we
    /// are there stays, and so does what came from the old client.
    pub fn forget_server(&self, server: &ServerAddress) -> Result<(), StorageError> {
        self.save_password(server, None)?;
        self.save_channel_passwords(server, &[])?;
        self.0.remove(&server_name(CHAT_CERTIFICATE, server))?;
        self.0.remove(&server_name("certificate", server))
    }
}

const OLD_SETTINGS: &str = "old-settings";
const CHOSEN_PROFILES: &str = "chosen-profiles";

#[derive(Serialize, Deserialize)]
struct StoredChoice<'a> {
    host: std::borrow::Cow<'a, str>,
    port: u16,
    name: std::borrow::Cow<'a, str>,
    profile: std::borrow::Cow<'a, str>,
}

#[derive(Serialize, Deserialize)]
struct StoredChannel<'a> {
    channel: u32,
    name: std::borrow::Cow<'a, str>,
    password: std::borrow::Cow<'a, str>,
}

fn identity_name(profile: &str) -> String {
    format!("identity/{profile}")
}

fn server_name(what: &str, server: &ServerAddress) -> String {
    let host = server.host.trim().to_lowercase();
    format!("{what}/{host}:{}", server.port)
}

/// Keeps everything until the program ends.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, Zeroizing<Vec<u8>>>>);

impl SecretStore for MemoryStore {
    fn load(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError> {
        let entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(entries.get(name).cloned())
    }

    fn save(&self, name: &str, content: &[u8]) -> Result<(), StorageError> {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries.insert(name.into(), Zeroizing::new(content.to_vec()));
        Ok(())
    }

    fn save_new(&self, name: &str, content: &[u8]) -> Result<bool, StorageError> {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let is_new = !entries.contains_key(name);
        if is_new {
            entries.insert(name.into(), Zeroizing::new(content.to_vec()));
        }
        Ok(is_new)
    }

    fn remove(&self, name: &str) -> Result<(), StorageError> {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        entries.remove(name);
        Ok(())
    }
}

/// One encrypted file for each entry.
///
/// The name of a file is a hash, so that a list of files does not tell which servers somebody uses.
/// The name of the entry is part of the encryption: a file that was put in the place of another one
/// cannot be read.
///
/// Several programs may use the same folder at the same time. Whoever reads an entry gets all of what
/// one of them saved. For that they take turns, with a lock on an empty file that stays in the folder.
/// The system ends the lock of a program that crashes.
pub struct EncryptedFolder<P> {
    folder: PathBuf,
    protector: P,
}

impl<P: Protector> EncryptedFolder<P> {
    /// Creates the folder if needed, and removes what a crash left behind in it.
    pub fn new(folder: impl Into<PathBuf>, protector: P) -> io::Result<Self> {
        let folder = folder.into();
        fs::create_dir_all(&folder)?;
        for file in fs::read_dir(&folder)?.flatten() {
            let changed = || file.metadata().ok()?.modified().ok()?.elapsed().ok();
            if Temporary::is_name(&file.file_name().to_string_lossy())
                && changed().is_some_and(|age| age > LEFT_BEHIND)
            {
                let _ = fs::remove_file(file.path());
            }
        }
        Ok(Self { folder, protector })
    }

    fn path(&self, name: &str) -> PathBuf {
        let hash = digest::digest(&digest::SHA256, name.as_bytes());
        self.folder.join(hex(hash.as_ref()) + ".secret")
    }

    /// Waits for its turn, which lasts until the file is dropped. `how` is one of the two locks of
    /// [`File`].
    ///
    /// Replacing a file is not enough: Windows tells who opens it at that moment that there is none.
    fn lock(&self, how: fn(&File) -> io::Result<()>) -> io::Result<File> {
        let mut options = File::options();
        let options = options.write(true).create(true).truncate(false);
        let file = when_free(|| options.open(self.folder.join("lock")))?;
        how(&file)?;
        Ok(file)
    }

    fn write(&self, name: &str, content: &[u8]) -> Result<Temporary, StorageError> {
        let checksum = digest::digest(&digest::SHA256, content);
        let plain = Zeroizing::new([checksum.as_ref(), content].concat());
        let encrypted = self.protector.protect(&plain, &purpose(name));
        let encrypted = encrypted.map_err(StorageError::NotEncrypted)?;
        let file = [&[VERSION][..], &encrypted].concat();
        if file.len() as u64 > MAX_FILE {
            return Err(StorageError::TooLarge);
        }
        Ok(Temporary::write(&self.folder, &file)?)
    }

    /// The opposite of [`write`](Self::write). The error is for people.
    fn decrypt(&self, name: &str, file: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        let encrypted = match file {
            [VERSION, encrypted @ ..] => encrypted,
            [] => return Err("the file is empty".into()),
            _ => return Err("the file is damaged or from a newer version".into()),
        };
        let plain = self.protector.unprotect(encrypted, &purpose(name))?;
        match plain.split_first_chunk::<32>() {
            Some((checksum, content))
                if digest::digest(&digest::SHA256, content).as_ref() == checksum =>
            {
                Ok(Zeroizing::new(content.to_vec()))
            }
            _ => Err("the content is damaged".into()),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A complete new file under a name that nobody else uses. Dropping it removes that name.
struct Temporary(PathBuf);

impl Temporary {
    const START: &str = "new-";
    const RANDOM: usize = 16;

    fn write(folder: &Path, content: &[u8]) -> io::Result<Self> {
        let mut random = [0; Self::RANDOM];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| io::Error::other("no random numbers"))?;
        let path = folder.join(Self::START.to_owned() + &hex(&random));
        let mut file = File::create_new(&path)?;
        let temporary = Self(path);
        file.write_all(content)?;
        file.sync_all()?;
        Ok(temporary)
    }

    /// Whether [`write`](Self::write) makes such names.
    fn is_name(name: &str) -> bool {
        let is_random = |random: &str| {
            let digit = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
            random.len() == 2 * Self::RANDOM && random.bytes().all(digit)
        };
        name.strip_prefix(Self::START).is_some_and(is_random)
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        // After a rename nothing is there any more.
        let _ = when_free(|| fs::remove_file(&self.0));
    }
}

/// On Windows another program can keep us from a file for a moment, such as a virus scanner that looks
/// at what we just wrote. The longest that was measured is 1.3 s, so this tries again for 5 s.
fn when_free<T>(action: impl Fn() -> io::Result<T>) -> io::Result<T> {
    #[cfg(windows)]
    {
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            match action() {
                Err(error) if crate::windows::is_in_use(&error) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                result => return result,
            }
        }
    }
    action()
}

fn purpose(name: &str) -> Vec<u8> {
    format!("Brmble.Storage.v1/{name}").into_bytes()
}

impl<P: Protector> SecretStore for EncryptedFolder<P> {
    fn load(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError> {
        let lock = self.lock(File::lock_shared)?;
        let file = read_limited(&self.path(name), MAX_FILE)?;
        drop(lock);
        let Some(file) = file else {
            return Ok(None);
        };
        let content = self.decrypt(name, &file);
        content.map(Some).map_err(StorageError::Unreadable)
    }

    fn save(&self, name: &str, content: &[u8]) -> Result<(), StorageError> {
        // The old entry stays whole until the new one is on the disk.
        let new = self.write(name, content)?;
        let _lock = self.lock(File::lock)?;
        Ok(when_free(|| fs::rename(&new.0, self.path(name)))?)
    }

    fn save_new(&self, name: &str, content: &[u8]) -> Result<bool, StorageError> {
        let new = self.write(name, content)?;
        let path = self.path(name);
        // From looking until renaming, because renaming replaces what is there.
        let _lock = self.lock(File::lock)?;
        let is_new = !when_free(|| path.try_exists())?;
        if is_new {
            when_free(|| fs::rename(&new.0, &path))?;
        }
        Ok(is_new)
    }

    fn remove(&self, name: &str) -> Result<(), StorageError> {
        let _lock = self.lock(File::lock)?;
        match when_free(|| fs::remove_file(self.path(name))) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

/// `None` if there is no such file. A file above the limit is an error.
pub(crate) fn read_limited(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match when_free(|| File::open(path)) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    let mut content = Vec::new();
    file.take(limit + 1).read_to_end(&mut content)?;
    if content.len() as u64 > limit {
        return Err(ErrorKind::FileTooLarge.into());
    }
    Ok(Some(content))
}
