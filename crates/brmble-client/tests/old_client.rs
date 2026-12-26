//! Import of the settings of the existing C# client.

mod common;

use std::fs;

use brmble_client::old_client::*;
use brmble_client::storage::Protector;
use common::*;
use ring::digest;
use serde_json::{Value, json};

/// `SecurePasswordStorage.Encrypt`, with another key.
fn encrypted(text: &str) -> String {
    let mut payload = digest::digest(&digest::SHA256, text.as_bytes())
        .as_ref()
        .to_vec();
    payload.extend_from_slice(text.as_bytes());
    encrypted_payload(&payload)
}

fn encrypted_payload(payload: &[u8]) -> String {
    use base64ct::{Base64, Encoding};
    let content = TestProtector.protect(payload, b"Brmble.SecureStorage.v1");
    format!("DPAPI:v1:{}", Base64::encode_string(&content.unwrap()))
}

fn import(settings: &Value) -> OldSettings {
    let folder = TemporaryFolder::new("import");
    fs::write(folder.path().join("config.json"), settings.to_string()).unwrap();
    OldSettings::read(folder.path(), &TestProtector).unwrap()
}

fn server(id: &str, password: &str) -> Value {
    json!({"id": id, "label": id, "host": "voice.example", "port": 64738, "password": password})
}

#[test]
fn reads_passwords_with_and_without_encryption() {
    let settings = import(&json!({"servers": [
        server("encrypted", &encrypted("pässword")),
        server("plain", "from a time without encryption"),
        server("none", ""),
        server("encrypted nothing", &encrypted("")),
    ]}));
    let passwords: Vec<_> = settings
        .servers
        .iter()
        .map(|server| server.password.as_ref().map(|password| password.expose()))
        .collect();
    let plain = "from a time without encryption";
    assert_eq!(passwords, [Some("pässword"), Some(plain), None, None]);
    assert_eq!(settings.problems, []);
}

/// The existing client then uses the encrypted text as the password, and sends it to the server.
#[test]
fn unreadable_passwords_are_no_passwords() {
    let mut wrong_hash = vec![0; 32];
    wrong_hash.extend_from_slice(b"text");
    let damaged = [
        "DPAPI:v1:".to_owned(),
        "DPAPI:v1:no base64!".into(),
        "DPAPI:v1:AAAA".into(),
        encrypted_payload(b"too short"),
        encrypted_payload(&wrong_hash),
        encrypted("text").replace("DPAPI:v1:", "DPAPI:v1:AAAA"),
    ];
    let servers: Vec<_> = damaged.iter().map(|text| server("s", text)).collect();
    let settings = import(&json!({"servers": servers}));
    assert_eq!(settings.servers.len(), damaged.len());
    for server in &settings.servers {
        assert_eq!(server.password, None);
    }
    let problem = ImportProblem::UnreadablePassword("s".into());
    assert_eq!(settings.problems, vec![problem; damaged.len()]);
}

#[test]
fn one_damaged_entry_does_not_stop_the_rest() {
    let settings = import(&json!({
        "servers": [
            server("first", ""),
            {"label": "no id", "password": "do-not-show"},
            {"id": "port", "host": "voice.example", "port": 70000, "password": "do-not-show"},
            "do-not-show",
            server("last", ""),
        ],
        "profiles": "do-not-show",
        "channelPasswords": [
            {"serverKey": "no port", "channelId": 1, "password": "do-not-show"},
            {"serverKey": "voice.example:64738", "channelId": -1, "password": "do-not-show"},
            {"serverKey": "voice.example:64738", "channelId": 1, "channelName": "A", "password": "a"},
            {"serverKey": "::1:64738", "channelId": 2, "channelName": "B", "password": "b"},
            {"serverKey": "voice.example:64738", "channelId": 3, "channelName": "C", "password": " c "},
            {"serverKey": "voice.example:64738", "channelId": 4, "channelName": "D", "password": " "},
        ],
    }));
    let ids: Vec<_> = settings
        .servers
        .iter()
        .map(|server| &server.id[..])
        .collect();
    assert_eq!(ids, ["first", "last"]);
    let damaged = |list, index| ImportProblem::DamagedEntry { list, index };
    assert_eq!(
        settings.problems,
        [
            damaged("servers", 1),
            damaged("servers", 2),
            damaged("servers", 3),
            damaged("channelPasswords", 0),
            damaged("channelPasswords", 1),
            ImportProblem::DamagedList("profiles"),
        ]
    );
    let channels: Vec<_> = settings
        .channel_passwords
        .iter()
        .map(|(server, passwords)| {
            let ids: Vec<_> = passwords.iter().map(|password| password.channel).collect();
            (server.host.as_str(), ids)
        })
        .collect();
    assert_eq!(channels, [("voice.example", vec![1, 3]), ("::1", vec![2])]);
    let third = &settings.channel_passwords[0].1[1];
    assert_eq!(third.password.expose(), "c");
    assert!(!format!("{settings:?}").contains("do-not-show"));
}

#[test]
fn damaged_files_are_errors() {
    let folder = TemporaryFolder::new("import");
    let read = || OldSettings::read(folder.path(), &TestProtector).map(|_| ());
    assert_eq!(read(), Err(ImportError::NotFound));
    let file = folder.path().join("config.json");
    for (content, line) in [("", 1), ("{\n\"servers\": [", 2), ("{\n\n\"password", 3)] {
        fs::write(&file, content).unwrap();
        assert_eq!(read(), Err(ImportError::Damaged { line }), "{content:?}");
    }
    // Files without anything for us are fine, also with a byte order mark.
    for content in ["{}", "null", "[]", "\u{feff}{\"servers\": null}"] {
        fs::write(&file, content).unwrap();
        assert_eq!(read(), Ok(()), "{content:?}");
    }
}

#[test]
fn profiles_without_a_usable_certificate_are_reported() {
    let folder = TemporaryFolder::new("import");
    let settings = json!({"profiles": [
        {"id": "1", "name": "missing"},
        {"id": "2", "name": "damaged"},
        {"id": "../outside", "name": "outside"},
        {"id": "", "name": "empty"},
    ]});
    fs::write(folder.path().join("config.json"), settings.to_string()).unwrap();
    fs::write(folder.path().join("outside.pfx"), "not for us").unwrap();
    fs::create_dir(folder.path().join("certs")).unwrap();
    for name in ["damaged_2.pfx", "other_11.pfx", "_.pfx", "x_1.txt"] {
        fs::write(folder.path().join("certs").join(name), "no certificate").unwrap();
    }
    let settings = OldSettings::read(folder.path(), &TestProtector).unwrap();
    assert_eq!(settings.profiles.len(), 4);
    assert!(settings.profiles.iter().all(|p| p.identity.is_none()));
    let missing = |name: &str| ImportProblem::NoCertificate(name.into());
    assert_eq!(settings.problems.len(), 4);
    assert_eq!(settings.problems[0], missing("missing"));
    assert!(matches!(
        &settings.problems[1],
        ImportProblem::UnreadableCertificate { profile, .. } if profile == "damaged"
    ));
    assert_eq!(
        settings.problems[2..],
        [missing("outside"), missing("empty")]
    );
}

#[test]
fn usernames_are_those_of_the_old_client() {
    let mut registered = server("registered", "");
    registered["registered"] = true.into();
    registered["registeredName"] = "AnnaRegistered".into();
    let mut with_profile = registered.clone();
    with_profile["defaultProfileId"] = "2".into();
    let mut unknown_profile = registered.clone();
    unknown_profile["defaultProfileId"] = "9".into();
    let mut no_longer = registered.clone();
    no_longer["registered"] = false.into();
    let mut settings = json!({
        "servers": [server("new", ""), registered, with_profile, unknown_profile, no_longer],
        "profiles": [{"id": "1", "name": "Anna"}, {"id": "2", "name": "Ben"}],
        "activeProfileId": "1",
    });
    let names = |settings: &OldSettings| -> Vec<String> {
        let names = settings.servers.iter().map(|s| settings.username_for(s));
        names.map(Into::into).collect()
    };
    let expected = ["Anna", "AnnaRegistered", "Ben", "Anna", "Anna"];
    assert_eq!(names(&import(&settings)), expected);
    settings["activeProfileId"] = Value::Null;
    assert_eq!(names(&import(&settings))[0], "Brmble User");
}

#[cfg(windows)]
mod with_dotnet {
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    use brmble_client::storage::{Dpapi, EncryptedFolder, Secrets};
    use brmble_client::*;
    use brmble_testkit::fake_server::{FakeServer, Seen};

    use super::*;

    /// Everything in a folder, to see that the import changes nothing.
    fn snapshot(folder: &Path) -> Vec<(PathBuf, Vec<u8>, SystemTime)> {
        let mut files = Vec::new();
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(snapshot(&path));
            } else {
                let changed = fs::metadata(&path).unwrap().modified().unwrap();
                files.push((path.clone(), fs::read(&path).unwrap(), changed));
            }
        }
        files
    }

    /// Settings made with the .NET calls of the existing client: import, store, start again and log in.
    #[test]
    fn a_user_moves_from_the_existing_client() {
        const PASSWORD: &str = "pässword + \"quotes\" ☕";
        const CHANNEL_PASSWORD: &str = "only for the team";
        let folder = TemporaryFolder::new("import");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/old-settings.ps1");
        let output = std::process::Command::new("pwsh")
            .args(["-NoProfile", "-File"])
            .arg(script)
            .arg(folder.path())
            .args([PASSWORD, CHANNEL_PASSWORD])
            .output()
            .expect("this test needs PowerShell 7 (pwsh)");
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        let thumbprints = String::from_utf8(output.stdout).unwrap();

        let before = snapshot(folder.path());
        let old = OldSettings::read(folder.path(), &Dpapi).unwrap();
        assert_eq!(snapshot(folder.path()), before);
        assert_eq!(old.problems, []);
        let hashes: Vec<String> = old
            .profiles
            .iter()
            .map(|profile| profile.identity.as_ref().unwrap().hash())
            .map(|hash| hash.iter().map(|b| format!("{b:02X}")).collect())
            .collect();
        assert_eq!(hashes, thumbprints.split_whitespace().collect::<Vec<_>>());

        let [home, work] = &old.servers[..] else {
            panic!("{:?}", old.servers);
        };
        assert_eq!(old.last_server.as_deref(), Some("s1"));
        let address = home.address.clone().unwrap();
        assert_eq!(address.to_string(), "Voice.Example:64738");
        assert_eq!(home.password.as_ref().unwrap().expose(), PASSWORD);
        assert_eq!(old.username_for(home), "AnnaRegistered");
        assert_eq!(old.profile_for(home).unwrap().name, "Anna K");
        assert_eq!(work.api_url.as_deref(), Some("https://brmble.example"));
        assert_eq!((&work.address, &work.password), (&None, &None));
        assert_eq!(old.username_for(work), "Ben");

        // Into our own storage, and back after a restart.
        let own = folder.path().join("own");
        let open = || Secrets::new(EncryptedFolder::new(&own, Dpapi).unwrap());
        let profile = old.profile_for(home).unwrap();
        let identity = profile.identity.as_ref().unwrap();
        open().save_first_identity(&profile.id, identity).unwrap();
        open()
            .save_password(&address, home.password.as_ref())
            .unwrap();
        for (server, passwords) in &old.channel_passwords {
            open().save_channel_passwords(server, passwords).unwrap();
        }

        let fake = FakeServer::start(PASSWORD).unwrap();
        let server = Server {
            address: fake.address(),
            password: String::new(),
        };
        let mut config = config(&server, old.username_for(home));
        config.identity = open().identity(&profile.id).unwrap().unwrap();
        let password = open().password(&address).unwrap().unwrap();
        config.credentials.password = Some(password.expose().into());
        let channels = open().channel_passwords(&address).unwrap();
        assert_eq!(channels[0].password.expose(), CHANNEL_PASSWORD);
        TestUser::start(config).wait("login", SOON, |event| matches!(event, Event::Online { .. }));
        let hash = identity.hash();
        let shown = |seen: &Seen| {
            *seen
                == Seen::Handshake {
                    identity: Some(hash),
                }
        };
        assert_eq!(fake.count(shown), 1);
    }
}
