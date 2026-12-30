//! Keys, passwords and trusted certificates between two starts.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, SystemTime};

use brmble_client::old_client::{OldProfile, OldServer, OldSettings};
use brmble_client::storage::*;
use brmble_client::*;
use brmble_testkit::fake_server::{FakeServer, ServerCertificate};
use common::*;

const PASSWORD: &str = "correct horse battery";
const CHANNEL_PASSWORD: &str = "only for the team";

fn address() -> ServerAddress {
    ServerAddress {
        host: "voice.example".into(),
        port: 64738,
    }
}

fn channel(password: &str) -> ChannelPassword {
    ChannelPassword {
        channel: 7,
        name: "Team \"A\" ☕".into(),
        password: Secret::new(password),
    }
}

/// All but the lock, which is empty and stays.
fn files(folder: &Path) -> Vec<PathBuf> {
    let files = fs::read_dir(folder).unwrap();
    let files = files.map(|file| file.unwrap().path());
    files.filter(|file| !file.ends_with("lock")).collect()
}

fn save_everything(secrets: &Secrets, identity: &Identity) {
    let server = address();
    let certificate = Fingerprint([7; 32]);
    let kept = secrets.save_first_identity("anna", identity).unwrap();
    assert_eq!(kept.hash(), identity.hash());
    let kept = secrets.pin_server_certificate(&server, certificate);
    assert_eq!(kept, Ok(certificate));
    let kept = secrets.pin_chat_certificate(&server, Fingerprint([8; 32]));
    assert_eq!(kept, Ok(Fingerprint([8; 32])));
    save_passwords(secrets);
}

fn save_passwords(secrets: &Secrets) {
    let server = address();
    secrets
        .save_password(&server, Some(&Secret::new(PASSWORD)))
        .unwrap();
    secrets
        .save_channel_passwords(&server, &[channel(CHANNEL_PASSWORD), channel("")])
        .unwrap();
}

fn check_everything(secrets: &Secrets, identity: &Identity) {
    // Capitals do not make another server.
    let server = ServerAddress {
        host: "Voice.Example".into(),
        ..address()
    };
    let loaded = secrets.identity("anna").unwrap().unwrap();
    assert_eq!(loaded.hash(), identity.hash());
    let certificate = secrets.server_certificate(&server).unwrap();
    assert_eq!(certificate, Some(Fingerprint([7; 32])));
    let certificate = secrets.chat_certificate(&server).unwrap();
    assert_eq!(certificate, Some(Fingerprint([8; 32])));
    let password = secrets.password(&server).unwrap().unwrap();
    assert_eq!(password.expose(), PASSWORD);
    let channels = secrets.channel_passwords(&server).unwrap();
    assert_eq!(channels, [channel(CHANNEL_PASSWORD), channel("")]);

    let other = ServerAddress {
        port: 1,
        ..address()
    };
    assert!(secrets.identity("ben").unwrap().is_none());
    assert_eq!(secrets.server_certificate(&other), Ok(None));
    assert_eq!(secrets.password(&other), Ok(None));
    assert_eq!(secrets.channel_passwords(&other), Ok(vec![]));
}

/// Saves, starts again, looks into the files, and then damages them.
fn encrypted_folder_works<P: Protector + Copy + 'static>(protector: P) {
    let folder = TemporaryFolder::new("storage");
    let open = || Secrets::new(EncryptedFolder::new(folder.path(), protector).unwrap());
    let identity = Identity::create().unwrap();
    save_everything(&open(), &identity);
    save_everything(&open(), &identity);
    check_everything(&open(), &identity);

    let stored = files(folder.path());
    assert_eq!(stored.len(), 5, "no temporary files: {stored:?}");
    for file in &stored {
        let name = file.file_name().unwrap().to_string_lossy();
        assert!(!name.contains("example") && !name.contains("anna"));
        let content = fs::read(file).unwrap();
        for secret in [PASSWORD, CHANNEL_PASSWORD, "voice.example"] {
            let mut parts = content.windows(secret.len());
            assert!(!parts.any(|part| part == secret.as_bytes()), "{name}");
        }
    }

    // Every file in the place of every other one, a changed one, and pieces of one.
    let contents: Vec<_> = stored.iter().map(|file| fs::read(file).unwrap()).collect();
    let all_unreadable = || {
        let (secrets, server) = (open(), address());
        let results = [
            secrets.identity("anna").map(|_| ()),
            secrets.server_certificate(&server).map(|_| ()),
            secrets.chat_certificate(&server).map(|_| ()),
            secrets.password(&server).map(|_| ()),
            secrets.channel_passwords(&server).map(|_| ()),
        ];
        for result in results {
            assert!(
                matches!(result, Err(StorageError::Unreadable(_))),
                "{result:?}"
            );
        }
    };
    for shift in 1..stored.len() {
        for (index, file) in stored.iter().enumerate() {
            fs::write(file, &contents[(index + shift) % contents.len()]).unwrap();
        }
        all_unreadable();
    }
    type Damage = fn(&[u8]) -> Vec<u8>;
    let damages: [Damage; 3] = [
        |content| content[..content.len() / 2].to_vec(),
        |_| Vec::new(),
        |content| {
            let mut content = content.to_vec();
            *content.last_mut().unwrap() ^= 1;
            content
        },
    ];
    for damage in damages {
        for (file, content) in stored.iter().zip(&contents) {
            fs::write(file, damage(content)).unwrap();
        }
        all_unreadable();
    }

    // Who we are and whom we trust is not replaced by the way, also not when it is damaged.
    let other = Fingerprint([8; 32]);
    let first = open().save_first_identity("anna", &identity);
    assert!(matches!(first, Err(StorageError::Unreadable(_))));
    let first = open().pin_server_certificate(&address(), other);
    assert!(matches!(first, Err(StorageError::Unreadable(_))));
    let first = open().pin_chat_certificate(&address(), other);
    assert!(matches!(first, Err(StorageError::Unreadable(_))));
    all_unreadable();

    // A damaged entry can be replaced, and removed.
    open().replace_identity("anna", &identity).unwrap();
    open()
        .replace_server_certificate(&address(), Fingerprint([7; 32]))
        .unwrap();
    open()
        .replace_chat_certificate(&address(), Fingerprint([8; 32]))
        .unwrap();
    save_passwords(&open());
    check_everything(&open(), &identity);
    open().forget_server(&address()).unwrap();
    open().forget_server(&address()).unwrap();
    assert_eq!(open().password(&address()), Ok(None));
    assert_eq!(files(folder.path()).len(), 1, "the identity");
    open().remove_identity("anna").unwrap();
    assert_eq!(files(folder.path()).len(), 0);
}

#[test]
fn encrypted_folder_keeps_everything() {
    encrypted_folder_works(TestProtector);
}

#[cfg(windows)]
#[test]
fn encrypted_folder_keeps_everything_with_dpapi() {
    encrypted_folder_works(Dpapi);
}

/// Every program has an object of its own, as here. Nobody may see half a file or lose one.
#[test]
fn programs_that_save_at_the_same_time_do_not_damage_each_other() {
    const SAVES: usize = 100;
    let folder = TemporaryFolder::new("storage");
    let open = || Secrets::new(EncryptedFolder::new(folder.path(), TestProtector).unwrap());
    // Of different length, so that a mix of two is noticed.
    let passwords: Vec<_> = (1..=3)
        .map(|n| Secret::new(format!("{n}").repeat(n * 5000)))
        .collect();
    open()
        .save_password(&address(), Some(&passwords[0]))
        .unwrap();
    let working = AtomicUsize::new(passwords.len());
    thread::scope(|scope| {
        for password in &passwords {
            let (open, working) = (&open, &working);
            scope.spawn(move || {
                let program = open();
                let results: Vec<_> = (0..SAVES)
                    .map(|_| program.save_password(&address(), Some(password)))
                    .collect();
                working.fetch_sub(1, Ordering::Relaxed);
                assert_eq!(results, vec![Ok(()); SAVES]);
            });
        }
        let program = open();
        while working.load(Ordering::Relaxed) > 0 {
            let password = program.password(&address()).unwrap().unwrap();
            assert!(passwords.contains(&password));
        }
    });
    assert_eq!(files(folder.path()).len(), 1, "no temporary files");
}

/// On Windows a file is gone for a moment while somebody replaces it. Without the lock a program that
/// looks right then would find no identity, and make a new one.
#[test]
fn everybody_waits_for_the_program_that_has_the_lock() {
    let folder = TemporaryFolder::new("storage");
    let secrets = Secrets::new(EncryptedFolder::new(folder.path(), TestProtector).unwrap());
    let (identity, password) = (Identity::create().unwrap(), Secret::new(PASSWORD));
    secrets.save_password(&address(), Some(&password)).unwrap();
    let other = ServerAddress {
        port: 1,
        ..address()
    };
    let load = || assert_eq!(secrets.password(&address()), Ok(Some(password.clone())));
    let save = || assert_eq!(secrets.save_password(&other, Some(&password)), Ok(()));
    let save_first = || drop(secrets.save_first_identity("anna", &identity).unwrap());
    let remove = || assert_eq!(secrets.remove_identity("ben"), Ok(()));
    let actions: [&(dyn Fn() + Sync); 4] = [&load, &save, &save_first, &remove];

    let mut options = fs::OpenOptions::new();
    let options = options.write(true).create(true).truncate(false);
    let program = options.open(folder.path().join("lock")).unwrap();
    program.lock().unwrap();
    let done = AtomicUsize::new(0);
    let too_early = thread::scope(|scope| {
        for action in actions {
            let done = &done;
            scope.spawn(move || {
                action();
                done.fetch_add(1, Ordering::Relaxed);
            });
        }
        thread::sleep(Duration::from_millis(200));
        let too_early = done.load(Ordering::Relaxed);
        program.unlock().unwrap();
        too_early
    });
    assert_eq!(too_early, 0);
    assert_eq!(done.into_inner(), actions.len());
}

/// The first one wins, everybody goes on with what it saved, and only an explicit call replaces it.
fn first_one_wins(stores: [Secrets; 4]) {
    for round in 0..20 {
        let profile = format!("profile {round}");
        let server = ServerAddress {
            port: round,
            ..address()
        };
        let start = Barrier::new(stores.len());
        let results = thread::scope(|scope| {
            let programs = [1, 2, 3, 4].map(|number| {
                let secrets = &stores[usize::from(number) - 1];
                let (start, profile, server) = (&start, &profile, &server);
                scope.spawn(move || {
                    let identity = Identity::create().unwrap();
                    start.wait();
                    let kept = secrets.save_first_identity(profile, &identity).unwrap();
                    let pin = secrets.pin_server_certificate(server, Fingerprint([number; 32]));
                    (kept.hash(), pin.unwrap())
                })
            });
            programs.map(|program| program.join().unwrap())
        });
        let identity = stores[0].identity(&profile).unwrap().unwrap().hash();
        let certificate = stores[0].server_certificate(&server).unwrap().unwrap();
        assert_eq!(results, [(identity, certificate); 4]);

        let (other, trusted) = (Identity::create().unwrap(), Fingerprint([9; 32]));
        stores[1].replace_identity(&profile, &other).unwrap();
        stores[1]
            .replace_server_certificate(&server, trusted)
            .unwrap();
        let identity = stores[0].identity(&profile).unwrap().unwrap();
        assert_eq!(identity.hash(), other.hash());
        assert_eq!(stores[0].server_certificate(&server), Ok(Some(trusted)));
    }
}

#[test]
fn programs_that_start_at_the_same_time_are_one_user() {
    let folder = TemporaryFolder::new("storage");
    first_one_wins(std::array::from_fn(|_| {
        Secrets::new(EncryptedFolder::new(folder.path(), TestProtector).unwrap())
    }));
    assert_eq!(files(folder.path()).len(), 40, "no temporary files");
}

#[test]
fn threads_that_share_the_memory_are_one_user() {
    #[derive(Clone, Default)]
    struct Shared(Arc<MemoryStore>);
    impl SecretStore for Shared {
        fn load(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError> {
            self.0.load(name)
        }
        fn save(&self, name: &str, content: &[u8]) -> Result<(), StorageError> {
            self.0.save(name, content)
        }
        fn save_new(&self, name: &str, content: &[u8]) -> Result<bool, StorageError> {
            self.0.save_new(name, content)
        }
        fn remove(&self, name: &str) -> Result<(), StorageError> {
            self.0.remove(name)
        }
    }
    let shared = Shared::default();
    first_one_wins(std::array::from_fn(|_| Secrets::new(shared.clone())));
}

/// A virus scanner opens a new file and shares it with nobody. Windows then refuses everything.
#[cfg(windows)]
#[test]
fn a_file_that_is_in_use_for_a_moment_is_no_error() {
    use std::os::windows::fs::OpenOptionsExt;

    let folder = TemporaryFolder::new("storage");
    let secrets = Secrets::new(EncryptedFolder::new(folder.path(), TestProtector).unwrap());
    let password = Secret::new(PASSWORD);
    secrets.save_password(&address(), Some(&password)).unwrap();
    let file = files(folder.path()).remove(0);
    let while_in_use = |action: &dyn Fn()| {
        let mut options = fs::OpenOptions::new();
        let scanner = options.read(true).share_mode(0).open(&file).unwrap();
        assert!(fs::read(&file).is_err(), "otherwise this proves nothing");
        thread::scope(|scope| {
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(500));
                drop(scanner);
            });
            action();
        });
    };
    while_in_use(&|| assert_eq!(secrets.password(&address()), Ok(Some(password.clone()))));
    let other = Secret::new("another");
    while_in_use(&|| assert_eq!(secrets.save_password(&address(), Some(&other)), Ok(())));
    assert_eq!(secrets.password(&address()), Ok(Some(other)));
    while_in_use(&|| assert_eq!(secrets.save_password(&address(), None), Ok(())));
    assert_eq!(files(folder.path()).len(), 0);
}

#[test]
fn only_our_own_old_leftovers_are_removed() {
    let folder = TemporaryFolder::new("storage");
    let random = "0123456789abcdef0123456789abcdef";
    let create = |name: &str, age: Duration| {
        let file = fs::File::create(folder.path().join(name)).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    };
    let day = secs(24 * 60 * 60);
    create(&format!("new-{random}"), day + secs(60));
    let kept = [
        (format!("new-{}", random.replace('0', "f")), secs(0)), // somebody saves right now
        (format!("new-{}", &random[1..]), day * 2),
        // Other digits, because Windows takes a name in capitals for the same file.
        (
            format!("new-{}", random.replace('1', "a").to_uppercase()),
            day * 2,
        ),
        (format!("{random}.new"), day * 2),
        ("notes.txt".into(), day * 2),
    ];
    for (name, age) in &kept {
        create(name, *age);
    }
    EncryptedFolder::new(folder.path(), TestProtector).unwrap();
    let mut left: Vec<_> = files(folder.path())
        .iter()
        .map(|file| file.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    let mut kept = kept.map(|(name, _)| name);
    left.sort();
    kept.sort();
    assert_eq!(left, kept);
}

#[test]
fn memory_keeps_everything_until_the_end() {
    let secrets = Secrets::new(MemoryStore::default());
    let identity = Identity::create().unwrap();
    save_everything(&secrets, &identity);
    check_everything(&secrets, &identity);
    secrets.forget_server(&address()).unwrap();
    assert_eq!(secrets.password(&address()), Ok(None));
}

fn old_settings(identity: &Identity) -> OldSettings {
    let server = OldServer {
        id: "s1".into(),
        label: "Home \u{2615}".into(),
        address: Some(address()),
        api_url: Some("https://brmble.example".into()),
        password: Some(Secret::new(PASSWORD)),
        registered_name: Some("Anna".into()),
        profile: Some("p2".into()),
    };
    let elsewhere = ServerAddress {
        host: "elsewhere.example".into(),
        port: 1,
    };
    let nothing = OldServer {
        id: "s2".into(),
        label: String::new(),
        address: None,
        api_url: None,
        password: None,
        registered_name: None,
        profile: None,
    };
    let profile = |id: &str, name: &str, identity: Option<&Identity>| OldProfile {
        id: id.into(),
        name: name.into(),
        identity: identity.cloned(),
    };
    OldSettings {
        servers: vec![server, nothing],
        profiles: vec![
            profile("p1", "Anna", Some(identity)),
            profile("p2", "Ben", None),
        ],
        active_profile: Some("p1".into()),
        last_server: Some("s1".into()),
        channel_passwords: vec![
            (address(), vec![channel(CHANNEL_PASSWORD), channel("other")]),
            (elsewhere, vec![channel(CHANNEL_PASSWORD)]),
        ],
        problems: Vec::new(),
    }
}

/// Everything in it, with what a secret hides.
fn told(old: &OldSettings) -> String {
    let passwords = old.servers.iter().map(|server| server.password.as_ref());
    let passwords: Vec<_> = passwords.map(|secret| secret.map(Secret::expose)).collect();
    let channels = old.channel_passwords.iter();
    let channels: Vec<_> = channels
        .flat_map(|(_, channels)| channels.iter().map(|channel| channel.password.expose()))
        .collect();
    let identities = old.profiles.iter().map(|profile| profile.identity.as_ref());
    let identities: Vec<_> = identities.map(|known| known.map(Identity::hash)).collect();
    format!("{old:?} {passwords:?} {channels:?} {identities:?}")
}

#[test]
fn the_old_account_is_one_entry_that_stays() {
    let folder = TemporaryFolder::new("storage");
    let open = || Secrets::new(EncryptedFolder::new(folder.path(), TestProtector).unwrap());
    let secrets = open();
    assert!(secrets.old_settings().unwrap().is_none());
    let old = old_settings(&Identity::create().unwrap());
    let kept = secrets.save_first_old_settings(&old).unwrap();
    assert_eq!(told(&kept), told(&old));
    assert_eq!(files(folder.path()).len(), 1);
    let kept = open().old_settings().unwrap().unwrap();
    assert_eq!(told(&kept), told(&old));
    let kept = secrets.save_first_old_settings(&OldSettings::default());
    assert_eq!(told(&kept.unwrap()), told(&old));

    assert_eq!(secrets.chosen_profiles(), Ok(vec![]));
    let chosen = [("Anna", "p1"), ("Ben", "p2")].map(|(name, profile)| ChosenProfile {
        server: address(),
        name: name.into(),
        profile: profile.into(),
    });
    secrets.save_chosen_profiles(&chosen).unwrap();
    assert_eq!(open().chosen_profiles(), Ok(chosen.to_vec()));

    // Who we are does not go with a server.
    secrets.forget_server(&address()).unwrap();
    assert_eq!(files(folder.path()).len(), 2);
}

/// The existing client writes plain text here.
#[test]
fn without_encryption_nothing_is_written() {
    struct Broken;
    impl Protector for Broken {
        fn protect(&self, _: &[u8], _: &[u8]) -> Result<Vec<u8>, String> {
            Err("no key".into())
        }
        fn unprotect(&self, content: &[u8], purpose: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
            TestProtector.unprotect(content, purpose)
        }
    }

    let folder = TemporaryFolder::new("storage");
    let broken = Secrets::new(EncryptedFolder::new(folder.path(), Broken).unwrap());
    let password = Secret::new(PASSWORD);
    let refused = Err(StorageError::NotEncrypted("no key".into()));
    assert_eq!(broken.save_password(&address(), Some(&password)), refused);
    let identity = Identity::create().unwrap();
    assert_eq!(broken.replace_identity("anna", &identity), refused);
    let first = broken.save_first_identity("anna", &identity);
    assert_eq!(first.map(|_| ()), refused);
    let old = broken.save_first_old_settings(&old_settings(&identity));
    assert_eq!(old.map(|_| ()), refused);
    assert_eq!(files(folder.path()).len(), 0);

    // What was there stays.
    let working = Secrets::new(EncryptedFolder::new(folder.path(), TestProtector).unwrap());
    working.save_password(&address(), Some(&password)).unwrap();
    let other = Secret::new("another");
    assert_eq!(broken.save_password(&address(), Some(&other)), refused);
    assert_eq!(broken.password(&address()), Ok(Some(password)));
}

/// Around the limit: whatever was saved can be read, and what was refused left the old entry alone.
#[test]
fn what_is_too_large_to_read_is_not_saved() {
    const LIMIT: usize = 1024 * 1024;
    let folder = TemporaryFolder::new("storage");
    let secrets = Secrets::new(EncryptedFolder::new(folder.path(), TestProtector).unwrap());
    let mut before = Secret::new("the old one");
    secrets.save_password(&address(), Some(&before)).unwrap();
    let mut refused = 0;
    for size in (LIMIT - 100..LIMIT + 10).step_by(5) {
        let password = Secret::new("x".repeat(size));
        match secrets.save_password(&address(), Some(&password)) {
            Ok(()) => before = password,
            Err(error) => {
                assert_eq!(error, StorageError::TooLarge);
                refused += 1;
            }
        }
        assert!(secrets.password(&address()) == Ok(Some(before.clone())));
    }
    assert!((2..22).contains(&refused), "{refused} of 22");
    assert_eq!(files(folder.path()).len(), 1);
}

/// The encryption need not notice damage: the format does.
#[test]
fn every_damaged_byte_is_noticed() {
    struct WithoutCheck;
    impl Protector for WithoutCheck {
        fn protect(&self, plain: &[u8], _: &[u8]) -> Result<Vec<u8>, String> {
            Ok(plain.iter().map(|byte| byte ^ 0x5a).collect())
        }
        fn unprotect(&self, content: &[u8], _: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
            let plain: Vec<u8> = content.iter().map(|byte| byte ^ 0x5a).collect();
            Ok(plain.into())
        }
    }

    let folder = TemporaryFolder::new("storage");
    let secrets = Secrets::new(EncryptedFolder::new(folder.path(), WithoutCheck).unwrap());
    let password = Secret::new(PASSWORD);
    secrets.save_password(&address(), Some(&password)).unwrap();
    let file = files(folder.path()).remove(0);
    let good = fs::read(&file).unwrap();
    let unreadable = |content: &[u8]| {
        fs::write(&file, content).unwrap();
        matches!(
            secrets.password(&address()),
            Err(StorageError::Unreadable(_))
        )
    };
    for index in 0..good.len() {
        let mut damaged = good.clone();
        damaged[index] ^= 1;
        assert!(unreadable(&damaged), "byte {index}");
        assert!(unreadable(&good[..index]), "only {index} bytes");
    }
    assert!(unreadable(&[&good[..], b"more"].concat()));
    fs::write(&file, &good).unwrap();
    assert_eq!(secrets.password(&address()), Ok(Some(password)));
}

#[test]
fn secrets_do_not_show_themselves() {
    let text = format!("{:?}", channel(CHANNEL_PASSWORD));
    assert!(text.contains("Team") && !text.contains(CHANNEL_PASSWORD));
}

/// The first start trusts the server, the second one remembers, and a server with another certificate
/// gets nothing.
#[test]
fn a_restart_remembers_the_server_and_the_user() {
    let fake = FakeServer::start("").unwrap();
    let server = Server {
        address: fake.address(),
        password: String::new(),
    };
    let folder = TemporaryFolder::new("storage");
    let open = || Secrets::new(EncryptedFolder::new(folder.path(), TestProtector).unwrap());

    let first = config(&server, "anna");
    let address = first.server.clone();
    open().save_first_identity("anna", &first.identity).unwrap();
    let mut anna = TestUser::start(first);
    let pinned = fake.certificate().fingerprint();
    anna.wait("pin", SOON, |event| {
        *event == Event::CertificatePinned(pinned)
    });
    let kept = open().pin_server_certificate(&address, pinned);
    assert_eq!(kept, Ok(pinned));
    drop(anna);

    fake.set_certificate(ServerCertificate::create());
    let mut second = config(&server, "anna");
    second.identity = open().identity("anna").unwrap().unwrap();
    second.certificate = open().server_certificate(&address).unwrap();
    assert_eq!(second.certificate, Some(pinned));
    let mut anna = TestUser::start(second);
    let (reason, _, retries) = anna.offline(SOON);
    assert!(
        matches!(reason, OfflineReason::CertificateChanged { .. }) && !retries,
        "{reason:?}"
    );
}
