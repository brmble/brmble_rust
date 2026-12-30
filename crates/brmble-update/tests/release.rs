//! Runs the lines with which the workflow for releases signs, with a key of this test. So whoever changes them
//! hears here whether a program would still take what comes out.
#![cfg(target_os = "linux")]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use brmble_update::Version;
use brmble_update::signed::{Key, Refusal, Zip};

const TAG: &str = "v0.1.0-test.15";

fn workflow() -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap()
}

/// The lines under `run: |` of the step "Sign".
fn script() -> String {
    let workflow = workflow();
    let (_, step) = workflow.split_once("- name: Sign\n").expect("no such step");
    let (_, lines) = step.split_once("        run: |\n").expect("no lines");
    let lines = lines
        .lines()
        .map_while(|line| line.strip_prefix("          "));
    let script: Vec<_> = lines.collect();
    assert!(script.len() > 10, "{script:?}");
    script.join("\n")
}

/// An empty folder that disappears again.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder =
            std::env::temp_dir().join(format!("brmble-sign-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn write(&self, name: &str, contents: &[u8]) {
        fs::write(self.0.join(name), contents).unwrap();
    }

    fn sign(&self, secret: &str) -> Output {
        let mut command = Command::new("bash");
        command.args(["-e", "-c", &script()]).current_dir(&self.0);
        command.env("NAME", TAG).env("KEY", secret);
        command.output().unwrap()
    }

    fn signed(&self) -> Vec<u8> {
        fs::read(self.0.join(format!("Brmble-{TAG}.update"))).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn openssl(arguments: &[&str], input: &str) -> Vec<u8> {
    use std::io::Write;

    let mut command = Command::new("openssl");
    command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    output.stdout
}

/// Made in the same way as the real one.
fn key() -> (String, Key) {
    let secret = String::from_utf8(openssl(&["genpkey", "-algorithm", "ed25519"], "")).unwrap();
    let public = openssl(&["pkey", "-pubout", "-outform", "DER"], &secret);
    (secret, *public.last_chunk().unwrap())
}

#[test]
fn a_program_takes_what_the_workflow_signs() {
    let (folder, (secret, public)) = (Folder::new("good"), key());
    let zip = vec![0x5a; 1_234_567];
    folder.write(&format!("Brmble-{TAG}.zip"), &zip);
    folder.write(&format!("Brmble-{TAG}.zip.sha256"), b"not looked at");
    let output = folder.sign(&secret);
    assert!(output.status.success(), "{output:?}");

    let (file, version) = (folder.signed(), Version::from_tag(TAG).unwrap());
    let signed = Zip::of_version(&file, &public, version).unwrap();
    assert_eq!((signed.version(), signed.size()), (version, 1_234_567));
    assert!(signed.is(&zip));
    let (_, another) = key();
    let found = Zip::of_version(&file, &another, version);
    assert_eq!(found, Err(Refusal::Signature));

    // Nothing of the key is in the log or on the disk.
    let lines: Vec<_> = secret
        .lines()
        .filter(|line| !line.starts_with('-'))
        .collect();
    let mut texts = vec![output.stdout, output.stderr];
    for entry in fs::read_dir(&folder.0).unwrap() {
        texts.push(fs::read(entry.unwrap().path()).unwrap());
    }
    for text in texts {
        let text = String::from_utf8_lossy(&text);
        assert!(!lines.iter().any(|line| text.contains(line)));
    }
}

#[test]
fn nothing_is_signed_if_the_zip_is_not_the_only_one_or_the_key_is_wrong() {
    let (secret, _) = key();
    for (name, zips, secret) in [
        ("another", vec!["Brmble-v0.1.0-test.14.zip"], &secret[..]),
        ("two", vec!["Brmble-v0.1.0-test.15.zip", "a.zip"], &secret),
        ("none", vec![], &secret),
        ("no-key", vec!["Brmble-v0.1.0-test.15.zip"], ""),
    ] {
        let folder = Folder::new(name);
        for zip in zips {
            folder.write(zip, b"zip");
        }
        assert!(!folder.sign(secret).status.success(), "{name}");
        let made = folder.0.join(format!("Brmble-{TAG}.update"));
        assert!(!made.exists(), "{name}");
    }
}

/// What keeps the key where it is. Nothing here can see the settings of the repository, only what the workflow asks for.
#[test]
fn only_one_step_sees_the_key() {
    let workflow = workflow();
    assert_eq!(workflow.matches("secrets.").count(), 1);
    let start = workflow.find("\n  sign:\n").unwrap();
    let end = workflow.find("\n  verify:\n").unwrap();
    let job = &workflow[start..end];
    for part in [
        "secrets.UPDATE_KEY",
        "    environment: release\n",
        "    permissions: {}\n",
        "    if: github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'\n",
    ] {
        assert!(job.contains(part), "{part}");
    }
    assert!(!job.contains("checkout"));
    // Nothing is published that the program itself did not check.
    assert!(workflow.contains("\n  publish:\n    needs: verify\n"));
    assert!(workflow.contains("\n  verify:\n    needs: sign\n"));
}

/// A tag can be moved to other code. `build` makes what is signed, and `publish` may change the repository, so this is about
/// all jobs.
#[test]
fn every_action_is_fixed_to_a_commit() {
    let workflow = workflow();
    let lines = workflow
        .lines()
        .map(|line| line.trim_start_matches([' ', '-']));
    let actions: Vec<_> = lines
        .filter_map(|line| line.strip_prefix("uses:"))
        .collect();
    assert_eq!(actions.len(), workflow.matches("uses:").count());
    assert!(actions.len() > 5, "{actions:?}");
    for action in actions {
        let commit = action.split(['@', ' ']).nth(2).unwrap_or_default();
        let is_commit = commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit());
        assert!(is_commit, "{action}");
    }
}
