//! Certificates of users: new ones, and those of the existing client.

mod common;

use brmble_client::*;
use brmble_testkit::fake_server::{FakeServer, Seen};
use common::*;

/// Logs in and returns the hash by which the server knows the user.
fn hash_seen_by_the_server(identity: Identity) -> [u8; 20] {
    let fake = FakeServer::start("").unwrap();
    let server = Server {
        address: fake.address(),
        password: String::new(),
    };
    let mut config = config(&server, "anna");
    config.identity = identity;
    TestUser::start(config).wait("login", SOON, |event| matches!(event, Event::Online { .. }));
    let hash = fake.seen().into_iter().find_map(|(_, seen)| match seen {
        Seen::Handshake { identity } => identity,
        _ => None,
    });
    hash.expect("the client showed a certificate")
}

#[test]
fn a_new_identity_is_a_new_user() {
    let anna = Identity::create().unwrap();
    let ben = Identity::create().unwrap();
    assert_ne!(anna.hash(), ben.hash());
    assert_eq!(hash_seen_by_the_server(anna.clone()), anna.hash());
}

#[test]
fn identities_do_not_show_their_key() {
    let text = format!("{:?}", Identity::create().unwrap());
    assert!(
        text.starts_with("Identity { hash: \"") && text.len() < 80,
        "{text}"
    );
}

#[test]
fn broken_certificate_files_are_refused() {
    for file in [
        &b""[..],
        b"not a certificate",
        &[0x30, 0x84, 0xff, 0xff, 0xff, 0xff],
    ] {
        let error = Identity::from_pfx(file, "").unwrap_err();
        assert!(matches!(error, IdentityError::Unreadable(_)), "{error}");
    }
}

/// A file made by the .NET call of the existing client. It has no password at all, which is not the
/// same as an empty one.
#[cfg(windows)]
#[test]
fn reads_the_certificate_of_the_existing_client() {
    let folder = TemporaryFolder::new("identity");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/old-client.ps1");
    let output = std::process::Command::new("pwsh")
        .args(["-NoProfile", "-File", script])
        .arg(folder.path())
        .output()
        .expect("this test needs PowerShell 7 (pwsh)");
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    let thumbprint = String::from_utf8(output.stdout).unwrap().trim().to_owned();

    let path = folder.path().join("identity.pfx");
    let file = std::fs::read(&path).unwrap();
    let identity = Identity::from_pfx(&file, "").unwrap();
    let hash: String = identity.hash().iter().map(|b| format!("{b:02X}")).collect();
    assert_eq!(hash, thumbprint);
    // TLS can sign with the key, and the server recognises the user.
    assert_eq!(hash_seen_by_the_server(identity.clone()), identity.hash());

    assert_eq!(
        Identity::from_pfx(&file, "wrong").unwrap_err(),
        IdentityError::WrongPassword
    );
    for length in 0..file.len() {
        assert!(Identity::from_pfx(&file[..length], "").is_err());
    }
}
