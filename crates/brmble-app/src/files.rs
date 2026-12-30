//! The thread for everything on the disk: what the user chose, the secrets, and the account of the old
//! client. `brmble_client::storage` waits for as long as another program holds a file. So the worker
//! leaves a job here and goes on.
//!
//! | In the folder | Contents |
//! |---|---|
//! | `settings.json` | [`Kept`]: servers, names, devices and how loud others are. Nothing secret |
//! | `secrets` | Our certificate, the old account, passwords and the certificates of servers, encrypted by the system |
//! | `lock` | Nothing. The copy of the program that uses the folder holds it |
//!
//! **Who we are on a server is only in `secrets`**, see [`accounts`](crate::accounts). So the settings
//! can get lost without making the user somebody else.

use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use brmble_client::old_client::OldSettings;
use brmble_client::storage::{
    EncryptedFolder, Protector, Secret, Secrets, StorageError, Zeroizing,
};
use brmble_client::{Credentials, Fingerprint, Identity, ServerAddress};
use serde::{Deserialize, Serialize};

use crate::accounts::{self, Accounts, Who};
use crate::model::{Account, Login, Refusal};
use crate::sound::{Headsets, KeptDevice, People};

const SETTINGS: &str = "settings.json";
/// What settings get in place of `json` that nobody can use.
const DAMAGED: &str = "damaged.json";
/// Larger than any list of servers. A larger file is not ours.
const LARGEST_SETTINGS: u64 = 1024 * 1024;
const MOST_SERVERS: usize = 50;
/// The profile of the certificate that this program made. Somebody who took the old account along has
/// none.
const OWN: &str = "own";
const LOCK: &str = "lock";
/// A copy whose window is closed can still be saving. So the next one waits for this long.
pub const HANDOVER: Duration = Duration::from_secs(3);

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

/// The folders for this copy of the program alone.
///
/// Two of them would overwrite the settings of each other. The system ends the lock together with the
/// program, also after a crash.
#[derive(Debug)]
pub struct Place {
    folders: Folders,
    _lock: File,
}

impl Folders {
    /// Comes before anything is read or written.
    pub fn claim(self, patience: Duration) -> Result<Place, Refusal> {
        let failed = |error: io::Error| Refusal::Folder(error.kind().to_string());
        fs::create_dir_all(&self.data).map_err(failed)?;
        let path = self.data.join(LOCK);
        let mut options = File::options();
        let options = options.write(true).create(true).truncate(false);
        let lock = patiently(|| options.open(&path)).map_err(failed)?;
        let end = Instant::now() + patience;
        loop {
            match lock.try_lock() {
                Ok(()) => {
                    return Ok(Place {
                        folders: self,
                        _lock: lock,
                    });
                }
                Err(TryLockError::Error(error)) => return Err(failed(error)),
                Err(TryLockError::WouldBlock) if Instant::now() >= end => {
                    return Err(Refusal::RunsAlready);
                }
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(50)),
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
    /// Without one it is the default of the system.
    pub microphone: Option<KeptDevice>,
    pub loudspeaker: Option<KeptDevice>,
    pub headsets: Headsets,
    pub push_to_talk: bool,
    /// Text like the key: a name from a newer version must not cost the user all other settings.
    pub strictness: Option<String>,
    /// Steady noise gets softer in what others hear.
    pub suppress_noise: bool,
    pub key: Option<String>,
    pub people: People,
    /// The user does not want to know about new versions. This way round, so that older settings mean that
    /// he does.
    pub no_update_check: bool,
    /// The version that did not start here.
    pub failed_update: Option<String>,
    /// Older settings are lost, and with them how the user wants to talk. So every start is muted until
    /// the user unmutes once.
    pub lost: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptServer {
    pub host: String,
    pub port: u16,
    pub name: String,
}

impl From<&Login> for KeptServer {
    fn from(login: &Login) -> Self {
        Self {
            host: login.server.host.clone(),
            port: login.server.port,
            name: login.name.clone(),
        }
    }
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

    /// The old account came along, with these servers.
    fn take_over(&mut self, servers: &[Login]) {
        self.servers = servers.iter().map(KeptServer::from).collect();
        self.servers.truncate(MOST_SERVERS);
        self.old_account = Some(true);
    }

    /// Puts a login in front.
    pub fn remember(&mut self, login: &Login) {
        self.servers.retain(|known| !known.is(login));
        self.servers.insert(0, login.into());
        self.servers.truncate(MOST_SERVERS);
    }
}

/// Every job gets an answer, in the same order.
#[derive(Debug)]
pub enum Job {
    /// Get what a connection needs. `attempt` comes back, so that a late answer is noticed.
    Open {
        attempt: u64,
        login: Login,
        /// The old profile that the user chose for this server a moment ago.
        account: Option<String>,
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
    /// The same for the chat of that server.
    PinChat {
        attempt: u64,
        server: ServerAddress,
        certificate: Fingerprint,
    },
    TrustChat {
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
        access: Result<Opened, String>,
    },
    Pinned {
        attempt: u64,
        presented: Fingerprint,
        /// The one to trust. If it is another one, another program was here first.
        trusted: Result<Fingerprint, String>,
    },
    ChatPinned {
        attempt: u64,
        presented: Fingerprint,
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

#[derive(Debug)]
pub enum Opened {
    Ready(Box<Access>),
    /// First the user has to say who to be there.
    Which(Vec<Account>),
}

/// What a connection needs.
#[derive(Debug)]
pub struct Access {
    pub identity: Identity,
    pub credentials: Credentials,
    pub certificate: Option<Fingerprint>,
    /// That of the chat. If it cannot be read, nobody can say whether it is still the same one.
    pub chat_certificate: Result<Option<Fingerprint>, String>,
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
    pub fn start(place: Place, protector: Arc<dyn Protector>) -> io::Result<Self> {
        let (jobs, received) = mpsc::channel();
        let (answers, done) = mpsc::channel();
        let disk = Disk {
            place,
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
    place: Place,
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
        let (mut kept, problem) = match self.read_settings() {
            Ok(kept) => (kept, None),
            Err(problem) => (Kept::default(), Some(problem)),
        };
        let mut problems: Vec<_> = problem.into_iter().collect();
        let lose = |kept: &mut Kept, problems: &mut Vec<String>| {
            kept.lost = true;
            // Maybe he had switched it off, so nobody is asked before he says that he wants it.
            kept.no_update_check = true;
            problems.push("You are muted until you unmute yourself".into());
        };
        if !problems.is_empty() {
            lose(&mut kept, &mut problems);
        }
        let mut question = false;
        match self.accounts().map(|accounts| accounts.servers()) {
            Ok(None) => {
                let nobody = matches!(self.secrets().map(|kept| kept.identity(OWN)), Ok(Ok(None)));
                let old = self.place.folders.old.as_deref();
                question = nobody
                    && match kept.old_account {
                        None => old.is_some_and(is_old_account),
                        // It came along and is gone. To be somebody new is up to the user.
                        Some(took) => took,
                    };
                if question && kept.old_account.is_some() {
                    problems.push("The account that you took along is gone".into());
                }
            }
            // It came along, and the settings do not know it: they went, or were never written.
            Ok(Some(servers)) if kept.old_account != Some(true) => {
                if problems.is_empty() {
                    problems.push("Your settings are gone".into());
                    lose(&mut kept, &mut problems);
                }
                problems.push("The servers are those of your old account".into());
                kept.take_over(&servers);
                if !self.read_only {
                    problems.extend(self.write_settings(&kept).err());
                }
            }
            Ok(Some(_)) => {}
            Err(problem) => problems.push(problem),
        }
        Done::Started {
            kept,
            question,
            problem: sentences(&problems),
        }
    }

    fn accounts(&mut self) -> Result<Accounts, String> {
        self.with_secrets("Who you are on your servers cannot be read", Accounts::load)
    }

    fn work(&mut self, job: Job) -> Done {
        match job {
            Job::Open {
                attempt,
                login,
                account,
                typed,
            } => Done::Opened {
                attempt,
                access: self.open(&login, account, typed),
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
            Job::PinChat {
                attempt,
                server,
                certificate,
            } => Done::ChatPinned {
                attempt,
                presented: certificate,
                trusted: self.with_secrets("The certificate of the chat was not saved", |kept| {
                    kept.pin_chat_certificate(&server, certificate)
                }),
            },
            Job::TrustChat {
                server,
                certificate,
            } => Done::Saved(
                self.with_secrets("The certificate of the chat was not saved", |kept| {
                    kept.replace_chat_certificate(&server, certificate)
                }),
            ),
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
            let folder = self.place.folders.data.join("secrets");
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
        account: Option<String>,
        typed: Option<Secret>,
    ) -> Result<Opened, String> {
        let server = &login.server;
        // Without this nobody can say whether it is still the same server.
        let certificate = self
            .with_secrets("The certificate of the server is unknown", |kept| {
                kept.server_certificate(server)
            })?;
        let mut problems = Vec::new();
        let mut accounts = self.accounts()?;
        if let Some(account) = account {
            let chosen = accounts.choose(login, account);
            // Without it the question comes again.
            let saved = self.with_secrets("Your choice was not saved", |kept| {
                kept.save_chosen_profiles(chosen)
            });
            problems.extend(saved.err());
        }
        let identity = match accounts.on(login) {
            Who::Own => self.own_identity()?,
            Who::Old(Some(identity)) => identity,
            Who::Old(None) => return Err("The certificate of your old account is gone".into()),
            Who::Unknown(accounts) => return Ok(Opened::Which(accounts)),
        };
        let password = match typed {
            Some(typed) => Some(typed),
            None => {
                let saved =
                    self.with_secrets("The password was not found", |kept| kept.password(server));
                // A newer one that cannot be read is not the old one.
                let saved = saved.map(|saved| saved.or_else(|| accounts.password(login)));
                saved.unwrap_or_else(|error| {
                    problems.push(error);
                    None
                })
            }
        };
        let channels = self.with_secrets("The passwords of channels were not found", |kept| {
            kept.channel_passwords(server)
        });
        let mut channels = channels.unwrap_or_else(|error| {
            problems.push(error);
            Vec::new()
        });
        if channels.is_empty() {
            channels.extend_from_slice(accounts.channel_passwords(server));
        }
        let credentials = Credentials {
            username: login.name.clone(),
            password: password.map(|password| password.expose().to_owned()),
            tokens: channels
                .iter()
                .map(|channel| channel.password.expose().to_owned())
                .collect(),
        };
        let chat_certificate = self.with_secrets(
            "There is no chat, because its certificate is unknown",
            |kept| kept.chat_certificate(server),
        );
        Ok(Opened::Ready(Box::new(Access {
            identity,
            credentials,
            certificate,
            chat_certificate,
            problem: sentences(&problems),
        })))
    }

    fn own_identity(&mut self) -> Result<Identity, String> {
        let known =
            self.with_secrets("Your certificate cannot be used", |kept| kept.identity(OWN))?;
        if let Some(known) = known {
            return Ok(known);
        }
        let new = Identity::create().map_err(|error| error.to_string())?;
        // With one that is not saved, the server would not know us again.
        self.with_secrets("You need a certificate, and it was not saved", |kept| {
            kept.save_first_identity(OWN, &new)
        })
    }

    /// Copies the old account. All of it becomes one entry with the secrets, so there is no half of it
    /// to clean up, also not after a crash: it came along, or nothing changed and the question comes
    /// again.
    fn take_over(&mut self, mut kept: Kept) -> Result<(Kept, Option<String>), String> {
        let failed = "Your old account was not taken over";
        let folder = self.place.folders.old.clone();
        let folder = folder.ok_or("There is no old account")?;
        if self
            .with_secrets(failed, |kept| kept.identity(OWN))?
            .is_some()
        {
            return Err(format!(
                "{failed}: servers know you with another one already"
            ));
        }
        let old = OldSettings::read(&folder, &*self.protector).map_err(|error| {
            let error = error.to_string();
            format!("Your old account cannot be read: {error}")
        })?;
        let mut missing: Vec<String> = old.problems.iter().map(ToString::to_string).collect();
        // Whoever goes on without it is somebody else on every server.
        let main = accounts::main_profile(&old);
        if let Some(main) = main.filter(|main| main.identity.is_none()) {
            let reasons = missing.join(", ");
            return Err(format!(
                "The certificate of {} cannot be taken over ({reasons})",
                main.name
            ));
        }
        let old = self.with_secrets(failed, |kept| kept.save_first_old_settings(&old))?;
        let without = old.servers.iter().filter(|server| server.address.is_none());
        missing.extend(without.map(|server| format!("{} has no address", server.label)));

        kept.take_over(&accounts::servers(&old));
        let mut problems = Vec::new();
        if !missing.is_empty() {
            let missing = missing.join(", ");
            problems.push(format!("Not everything was taken over: {missing}"));
        }
        // The next start fills in the servers by itself.
        problems.extend(self.write_settings(&kept).err());
        Ok((kept, sentences(&problems)))
    }

    fn read_settings(&mut self) -> Result<Kept, String> {
        let damaged = || "Your settings are damaged. The program starts without them".to_owned();
        let path = self.place.folders.data.join(SETTINGS);
        let content = match patiently(|| read(&path)) {
            Ok(Some(content)) => content,
            // They were put aside, and nothing was saved after that.
            Ok(None) if path.with_extension(DAMAGED).exists() => return Err(damaged()),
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
            self.read_only = fs::rename(&path, path.with_extension(DAMAGED)).is_err();
            damaged()
        })
    }

    fn write_settings(&self, kept: &Kept) -> Result<(), String> {
        let failed = |error: io::Error| format!("Your settings were not saved: {}", error.kind());
        if self.read_only {
            return Err("Your settings are not saved this time".into());
        }
        let content = serde_json::to_vec_pretty(kept).map_err(|error| failed(error.into()))?;
        let folder = &self.place.folders.data;
        fs::create_dir_all(folder).map_err(failed)?;
        // The old ones stay whole until the new ones are on the disk.
        let (new, path) = (folder.join("settings.new"), folder.join(SETTINGS));
        let write = || fs::write(&new, &content).and_then(|()| fs::rename(&new, &path));
        patiently(write).map_err(failed)
    }
}

fn sentences(problems: &[String]) -> Option<String> {
    (!problems.is_empty()).then(|| problems.join(". "))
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
    fn the_last_server_comes_first() {
        let mut kept = Kept::default();
        kept.remember(&login("one", "Rook"));
        kept.remember(&login("two", "Rook"));
        kept.remember(&login("one", "Rook"));
        assert_eq!(kept.logins(), [login("one", "Rook"), login("two", "Rook")]);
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
        assert!(!kept.suppress_noise, "off unless somebody asks for it");
        let again = serde_json::from_slice(&serde_json::to_vec(&kept).unwrap());
        assert_eq!(kept, again.unwrap());
    }
}
