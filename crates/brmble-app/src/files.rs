//! The thread for everything on the disk: what the user chose, the secrets, and the account of the old
//! client. `brmble_client::storage` waits for as long as another program holds a file. So the worker
//! leaves a job here and goes on.
//!
//! | In the folder | Contents |
//! |---|---|
//! | `settings.json` | [`Kept`]: servers, names and devices. Nothing secret |
//! | `secrets` | Our certificate, passwords and the certificates of servers, encrypted by the system |

use std::fs;
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use brmble_client::old_client::OldSettings;
use brmble_client::storage::{
    EncryptedFolder, Protector, Secret, Secrets, StorageError, Zeroizing,
};
use brmble_client::{Credentials, Fingerprint, Identity, ServerAddress};
use serde::{Deserialize, Serialize};

use crate::model::Login;

const SETTINGS: &str = "settings.json";
/// Larger than any list of servers. A larger file is not ours.
const LARGEST_SETTINGS: u64 = 1024 * 1024;
const MOST_SERVERS: usize = 50;
/// The profile of our own certificate, also if it came from the old account. It is not named in the
/// settings, so without those we are still the same person.
const OWN: &str = "own";

/// The profile of another certificate from the old account.
fn taken_over(id: &str) -> String {
    format!("old-{id}")
}

/// Where everything is.
#[derive(Debug, Clone)]
pub struct Folders {
    pub data: PathBuf,
    /// Of the old client. It is only read, and only after the user agreed.
    pub old: Option<PathBuf>,
}

impl Folders {
    /// `data` and `old` are what somebody asked for. Without them it is the place of the user, but not
    /// for a program that is only a test. `system` gives a folder of Windows by its name.
    ///
    /// The old client has `%AppData%\Brmble`, and its installer owns `%LocalAppData%\Brmble`.
    pub fn choose(
        data: Option<PathBuf>,
        old: Option<PathBuf>,
        test: bool,
        system: impl Fn(&str) -> Option<PathBuf>,
    ) -> Result<Self, String> {
        match (data, old) {
            (Some(data), old) => Ok(Self { data, old }),
            (None, Some(_)) => Err("--old-data needs --data".into()),
            (None, None) if test => Err("this build is for tests and needs --data DIR".into()),
            (None, None) => {
                let place = system("LOCALAPPDATA").ok_or("Windows names no folder for data")?;
                Ok(Self {
                    data: place.join("Brmble Voice"),
                    old: system("APPDATA").map(|place| place.join("Brmble")),
                })
            }
        }
    }
}

/// What the program remembers in plain text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    /// The newest first.
    pub servers: Vec<KeptServer>,
    /// The answer to the question about the old account.
    pub old_account: Option<bool>,
    pub microphone: Option<String>,
    pub loudspeaker: Option<String>,
    pub push_to_talk: bool,
    pub key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptServer {
    pub host: String,
    pub port: u16,
    pub name: String,
    /// The certificate that belongs to the name there, if it is not our own one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

impl KeptServer {
    pub fn is(&self, login: &Login) -> bool {
        self.login() == *login
    }

    fn login(&self) -> Login {
        Login {
            server: ServerAddress {
                host: self.host.clone(),
                port: self.port,
            },
            name: self.name.clone(),
        }
    }
}

impl Kept {
    pub fn logins(&self) -> Vec<Login> {
        self.servers.iter().map(KeptServer::login).collect()
    }

    /// Puts a login in front.
    pub fn remember(&mut self, login: &Login) {
        let profile = self.profile_for(login);
        self.servers.retain(|known| !known.is(login));
        let server = KeptServer {
            host: login.server.host.clone(),
            port: login.server.port,
            name: login.name.clone(),
            profile,
        };
        self.servers.insert(0, server);
        self.servers.truncate(MOST_SERVERS);
    }

    /// The certificate decides who we are on a server, whatever name we give. `None` is our own one.
    pub fn profile_for(&self, login: &Login) -> Option<String> {
        let here = |known: &&KeptServer| known.login().server == login.server;
        let known = self.servers.iter().find(|known| known.is(login));
        let known = known.or_else(|| self.servers.iter().find(here))?;
        known.profile.clone()
    }
}

/// Every job gets an answer, in the same order.
#[derive(Debug)]
pub enum Job {
    /// Get what a connection needs. `attempt` comes back, so that a late answer is noticed.
    Open {
        attempt: u64,
        login: Login,
        /// See [`Kept::profile_for`].
        profile: Option<String>,
        /// Without one, the password of the last time is used.
        typed: Option<Secret>,
    },
    /// The first certificate that a server had.
    Pin {
        attempt: u64,
        server: ServerAddress,
        certificate: Fingerprint,
    },
    /// The user trusts another certificate from now on.
    Trust {
        attempt: u64,
        server: ServerAddress,
        certificate: Fingerprint,
    },
    KeepPassword(ServerAddress, Secret),
    Keep(Kept),
    TakeOver(Kept),
}

/// An error is a sentence for people.
#[derive(Debug)]
pub enum Done {
    /// The first answer, without a job.
    Started {
        kept: Kept,
        /// There is an old account, and nobody said yet what to do with it.
        question: bool,
        problem: Option<String>,
    },
    Opened {
        attempt: u64,
        access: Result<Box<Access>, String>,
    },
    Pinned {
        attempt: u64,
        presented: Fingerprint,
        /// The one to trust. If it is another one, another program was here first.
        trusted: Result<Fingerprint, String>,
    },
    Trusted {
        attempt: u64,
        certificate: Fingerprint,
        saved: Result<(), String>,
    },
    Saved(Result<(), String>),
    /// With what is missing.
    TakenOver(Result<(Kept, Option<String>), String>),
    /// The thread is gone. Nobody answers any more.
    Stopped,
}

/// What a connection needs.
#[derive(Debug)]
pub struct Access {
    pub identity: Identity,
    pub credentials: Credentials,
    pub certificate: Option<Fingerprint>,
    /// Something was not found that the server may ask for.
    pub problem: Option<String>,
}

/// The side of the worker. It never waits.
pub struct Files {
    jobs: Sender<Job>,
    done: Receiver<Done>,
    open: usize,
    thread: JoinHandle<()>,
}

impl Files {
    pub fn start(folders: Folders, protector: Arc<dyn Protector>) -> io::Result<Self> {
        let (jobs, received) = mpsc::channel();
        let (answers, done) = mpsc::channel();
        let disk = Disk {
            folders,
            protector,
            secrets: None,
            read_only: false,
        };
        let thread = thread::Builder::new().name("brmble-files".into());
        let thread = thread.spawn(move || disk.run(&received, &answers))?;
        Ok(Self {
            jobs,
            done,
            open: 1,
            thread,
        })
    }

    pub fn send(&mut self, job: Job) {
        self.open += 1;
        // If the thread is gone, `answer` says so.
        let _ = self.jobs.send(job);
    }

    pub fn answer(&mut self) -> Option<Done> {
        if self.open == 0 {
            return None;
        }
        match self.done.try_recv() {
            Ok(done) => {
                self.open -= 1;
                Some(done)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.open = 0;
                Some(Done::Stopped)
            }
        }
    }

    pub fn is_busy(&self) -> bool {
        self.open > 0
    }

    /// Waits until everything is saved.
    pub fn finish(self) {
        drop(self.jobs);
        let _ = self.thread.join();
    }
}

struct Disk {
    folders: Folders,
    protector: Arc<dyn Protector>,
    secrets: Option<Secrets>,
    /// The settings are there and cannot be read now, so writing would lose them.
    read_only: bool,
}

struct System(Arc<dyn Protector>);

impl Protector for System {
    fn protect(&self, plain: &[u8], purpose: &[u8]) -> Result<Vec<u8>, String> {
        self.0.protect(plain, purpose)
    }

    fn unprotect(&self, encrypted: &[u8], purpose: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        self.0.unprotect(encrypted, purpose)
    }
}

impl Disk {
    fn run(mut self, jobs: &Receiver<Job>, done: &Sender<Done>) {
        let _ = done.send(self.start());
        while let Ok(first) = jobs.recv() {
            let mut waiting = vec![first];
            waiting.extend(jobs.try_iter());
            // After a file was held for long, only the last settings have to be written.
            let last = waiting.iter().rposition(|job| matches!(job, Job::Keep(_)));
            for (index, job) in waiting.into_iter().enumerate() {
                let old = matches!(job, Job::Keep(_)) && Some(index) != last;
                let answer = if old {
                    Done::Saved(Ok(()))
                } else {
                    self.work(job)
                };
                let _ = done.send(answer);
            }
        }
    }

    fn start(&mut self) -> Done {
        let (kept, problem) = match self.read_settings() {
            Ok(kept) => (kept, None),
            Err(problem) => (Kept::default(), Some(problem)),
        };
        let unanswered = kept.old_account.is_none();
        let has_old = || self.folders.old.as_deref().is_some_and(is_old_account);
        let question = unanswered
            && has_old()
            && matches!(self.secrets().map(|kept| kept.identity(OWN)), Ok(Ok(None)));
        Done::Started {
            kept,
            question,
            problem,
        }
    }

    fn work(&mut self, job: Job) -> Done {
        match job {
            Job::Open {
                attempt,
                login,
                profile,
                typed,
            } => Done::Opened {
                attempt,
                access: self.open(&login, profile.as_deref(), typed).map(Box::new),
            },
            Job::Pin {
                attempt,
                server,
                certificate,
            } => Done::Pinned {
                attempt,
                presented: certificate,
                trusted: self.with_secrets("The certificate of the server was not saved", |kept| {
                    kept.pin_server_certificate(&server, certificate)
                }),
            },
            Job::Trust {
                attempt,
                server,
                certificate,
            } => Done::Trusted {
                attempt,
                certificate,
                saved: self.with_secrets("The certificate of the server was not saved", |kept| {
                    kept.replace_server_certificate(&server, certificate)
                }),
            },
            Job::KeepPassword(server, password) => {
                Done::Saved(self.with_secrets("The password was not saved", |kept| {
                    kept.save_password(&server, Some(&password))
                }))
            }
            Job::Keep(kept) => Done::Saved(self.write_settings(&kept)),
            Job::TakeOver(kept) => Done::TakenOver(self.take_over(kept)),
        }
    }

    fn secrets(&mut self) -> Result<&Secrets, StorageError> {
        if self.secrets.is_none() {
            let folder = self.folders.data.join("secrets");
            let store = EncryptedFolder::new(folder, System(self.protector.clone()))?;
            self.secrets = Some(Secrets::new(store));
        }
        let secrets = self.secrets.as_ref();
        secrets.ok_or(StorageError::Io(ErrorKind::NotFound))
    }

    fn with_secrets<T>(
        &mut self,
        problem: &str,
        action: impl FnOnce(&Secrets) -> Result<T, StorageError>,
    ) -> Result<T, String> {
        let result = self.secrets().and_then(action);
        result.map_err(|error| format!("{problem}: {error}"))
    }

    fn open(
        &mut self,
        login: &Login,
        profile: Option<&str>,
        typed: Option<Secret>,
    ) -> Result<Access, String> {
        let server = &login.server;
        // Without this nobody can say whether it is still the same server.
        let certificate = self
            .with_secrets("The certificate of the server is unknown", |kept| {
                kept.server_certificate(server)
            })?;
        let name = profile.unwrap_or(OWN);
        let known = self.with_secrets("Your certificate cannot be used", |kept| {
            kept.identity(name)
        })?;
        let identity = match known {
            Some(identity) => identity,
            None if profile.is_some() => {
                return Err("The certificate of your old account is gone".into());
            }
            None => {
                let new = Identity::create().map_err(|error| error.to_string())?;
                // With one that is not saved, the server would not know us again.
                self.with_secrets("You need a certificate, and it was not saved", |kept| {
                    kept.save_first_identity(OWN, &new)
                })?
            }
        };
        let mut problem = None;
        let password = match typed {
            Some(typed) => Some(typed),
            None => self
                .with_secrets("The password was not found", |kept| kept.password(server))
                .unwrap_or_else(|error| {
                    problem = Some(error);
                    None
                }),
        };
        let channels = self
            .with_secrets("The passwords of channels were not found", |kept| {
                kept.channel_passwords(server)
            })
            .unwrap_or_else(|error| {
                problem = Some(error);
                Vec::new()
            });
        let credentials = Credentials {
            username: login.name.clone(),
            password: password.map(|password| password.expose().to_owned()),
            tokens: channels
                .iter()
                .map(|channel| channel.password.expose().to_owned())
                .collect(),
        };
        Ok(Access {
            identity,
            credentials,
            certificate,
            problem,
        })
    }

    /// Copies the old account. If something goes wrong, doing it again is harmless.
    fn take_over(&mut self, mut kept: Kept) -> Result<(Kept, Option<String>), String> {
        let folder = self.folders.old.clone().ok_or("There is no old account")?;
        let old = OldSettings::read(&folder, &*self.protector).map_err(|error| {
            let error = error.to_string();
            format!("Your old account cannot be read: {error}")
        })?;
        let active = |id: &String| old.profiles.iter().find(|profile| profile.id == *id);
        let main = old.active_profile.as_ref().and_then(active);
        let main = main.or_else(|| old.profiles.first());
        let mut missing: Vec<String> = old.problems.iter().map(ToString::to_string).collect();
        // Whoever goes on without it is somebody else on every server.
        if let Some(main) = main.filter(|main| main.identity.is_none()) {
            let reasons = missing.join(", ");
            return Err(format!(
                "The certificate of {} cannot be taken over ({reasons})",
                main.name
            ));
        }
        let failed = "Your old account was not taken over";
        let is_main = |id: &String| main.is_some_and(|main| main.id == *id);
        for profile in old.profiles.iter().filter(|other| !is_main(&other.id)) {
            if let Some(identity) = &profile.identity {
                self.with_secrets(failed, |kept| {
                    kept.save_first_identity(&taken_over(&profile.id), identity)
                })?;
            }
        }
        let mut servers = Vec::new();
        for server in &old.servers {
            let Some(address) = &server.address else {
                missing.push(format!("{} has no address", server.label));
                continue;
            };
            if let Some(password) = &server.password {
                self.with_secrets(failed, |kept| kept.save_password(address, Some(password)))?;
            }
            let entry = KeptServer {
                host: address.host.clone(),
                port: address.port,
                name: old.username_for(server).to_owned(),
                profile: old
                    .profile_for(server)
                    .filter(|used| !is_main(&used.id))
                    .map(|used| taken_over(&used.id)),
            };
            if old.last_server.as_ref() == Some(&server.id) {
                servers.insert(0, entry);
            } else {
                servers.push(entry);
            }
        }
        for (server, passwords) in &old.channel_passwords {
            self.with_secrets(failed, |kept| {
                kept.save_channel_passwords(server, passwords)
            })?;
        }
        servers.truncate(MOST_SERVERS);
        kept.servers = servers;
        kept.old_account = Some(true);
        if let Some(identity) = main.and_then(|main| main.identity.as_ref()) {
            self.with_secrets(failed, |kept| kept.save_first_identity(OWN, identity))?;
        }
        if let Err(problem) = self.write_settings(&kept) {
            // The user can still choose to be somebody new.
            self.with_secrets(failed, |kept| kept.remove_identity(OWN))?;
            return Err(problem);
        }
        let missing = (!missing.is_empty())
            .then(|| format!("Not everything was taken over: {}", missing.join(", ")));
        Ok((kept, missing))
    }

    fn read_settings(&mut self) -> Result<Kept, String> {
        let path = self.folders.data.join(SETTINGS);
        let content = match patiently(|| read(&path)) {
            Ok(Some(content)) => content,
            Ok(None) => return Ok(Kept::default()),
            Err(error) => {
                self.read_only = true;
                let kind = error.kind();
                return Err(format!(
                    "Your settings cannot be read ({kind}), so changes are not saved"
                ));
            }
        };
        serde_json::from_slice(&content).map_err(|_| {
            // Somebody can still look into it.
            self.read_only = fs::rename(&path, path.with_extension("damaged.json")).is_err();
            "Your settings are damaged. The program starts without them".into()
        })
    }

    fn write_settings(&self, kept: &Kept) -> Result<(), String> {
        let failed = |error: io::Error| format!("Your settings were not saved: {}", error.kind());
        if self.read_only {
            return Err("Your settings are not saved this time".into());
        }
        let content = serde_json::to_vec_pretty(kept).map_err(|error| failed(error.into()))?;
        let folder = &self.folders.data;
        fs::create_dir_all(folder).map_err(failed)?;
        // The old ones stay whole until the new ones are on the disk.
        let (new, path) = (folder.join("settings.new"), folder.join(SETTINGS));
        let write = || fs::write(&new, &content).and_then(|()| fs::rename(&new, &path));
        patiently(write).map_err(failed)
    }
}

/// Only whether there is something. Nothing is opened before the user agrees.
fn is_old_account(folder: &Path) -> bool {
    ["config.json", "servers.json", "identity.pfx"]
        .iter()
        .any(|file| folder.join(file).is_file())
}

/// Tries again for a second, because a virus scanner can hold a file for a moment.
fn patiently<T>(action: impl Fn() -> io::Result<T>) -> io::Result<T> {
    for _ in 0..20 {
        if let Ok(result) = action() {
            return Ok(result);
        }
        thread::sleep(Duration::from_millis(50));
    }
    action()
}

/// `None` if there is no such file.
fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = match fs::File::open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    let mut content = Vec::new();
    file.take(LARGEST_SETTINGS + 1).read_to_end(&mut content)?;
    if content.len() as u64 > LARGEST_SETTINGS {
        return Err(ErrorKind::FileTooLarge.into());
    }
    Ok(Some(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(host: &str, name: &str) -> Login {
        Login {
            server: ServerAddress {
                host: host.into(),
                port: 64738,
            },
            name: name.into(),
        }
    }

    #[test]
    fn the_last_server_comes_first_and_keeps_its_certificate() {
        let mut kept = Kept::default();
        kept.remember(&login("one", "Rook"));
        kept.servers[0].profile = Some("other".into());
        kept.remember(&login("two", "Rook"));
        kept.remember(&login("one", "Rook"));
        assert_eq!(kept.logins(), [login("one", "Rook"), login("two", "Rook")]);
        let profile = |host, name| kept.profile_for(&login(host, name));
        assert_eq!(profile("one", "Rook").unwrap(), "other");
        assert_eq!(profile("one", "Wren").unwrap(), "other", "the same server");
        assert_eq!(profile("two", "Rook"), None);
        assert_eq!(profile("new", "Rook"), None);
        for number in 0..100 {
            kept.remember(&login(&number.to_string(), "Rook"));
        }
        assert_eq!(kept.servers.len(), MOST_SERVERS);
    }

    #[test]
    fn a_test_never_gets_the_folder_of_a_user() {
        let system = |name: &str| Some(Path::new("made-up").join(name));
        let choose = |data: Option<&str>, old: Option<&str>, test| {
            let folders = Folders::choose(data.map(Into::into), old.map(Into::into), test, system);
            folders.map(|folders| (folders.data, folders.old))
        };
        assert!(choose(None, None, true).is_err());
        assert!(choose(None, Some("old"), true).is_err());
        assert!(choose(None, Some("old"), false).is_err());
        assert_eq!(choose(Some("a"), None, true).unwrap(), ("a".into(), None));
        assert_eq!(choose(Some("a"), None, false).unwrap(), ("a".into(), None));
        let user = Path::new("made-up");
        let (data, old) = choose(None, None, false).unwrap();
        assert_eq!(data, user.join("LOCALAPPDATA").join("Brmble Voice"));
        assert_eq!(old, Some(user.join("APPDATA").join("Brmble")));
    }

    #[test]
    fn settings_of_another_version_are_read_as_far_as_they_go() {
        let text = r#"{"servers": [{"host": "a", "port": 1, "name": "b"}], "later": [1]}"#;
        let kept: Kept = serde_json::from_str(text).unwrap();
        assert_eq!(kept.servers[0].name, "b");
        let again = serde_json::from_slice(&serde_json::to_vec(&kept).unwrap());
        assert_eq!(kept, again.unwrap());
    }
}
