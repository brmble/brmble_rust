//! Runs the lines with which the workflow for releases signs and publishes, with a key of this test and without GitHub. So
//! whoever changes them hears here whether a program would still take what comes out, and what is published when.
#![cfg(target_os = "linux")]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use brmble_update::Version;
use brmble_update::signed::{Key, Refusal, Zip};
use ring::digest::{SHA256, digest};

const TAG: &str = "v0.1.0-test.15";

fn workflow() -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap()
}

/// The lines under `run: |` of this step.
fn script(step: &str) -> String {
    let workflow = workflow();
    let name = format!("- name: {step}\n");
    let (_, step) = workflow.split_once(&name).expect("no such step");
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

    fn write_hash(&self) {
        let zip = format!("Brmble-{TAG}.zip");
        self.write_hash_of("", &zip);
    }

    fn write_hash_of(&self, folder: &str, name: &str) {
        let mut command = Command::new("bash");
        command.args(["-c", &format!("sha256sum {name} > {name}.sha256")]);
        command.current_dir(self.0.join(folder));
        assert!(command.status().unwrap().success());
    }

    /// Of the zip that is there now.
    fn hash(&self) -> String {
        let zip = fs::read(self.0.join(format!("Brmble-{TAG}.zip"))).unwrap();
        let hash = digest(&SHA256, &zip);
        hash.as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn sign(&self, secret: &str) -> Output {
        let mut command = Command::new("bash");
        command
            .args(["-e", "-c", &script("Sign")])
            .current_dir(&self.0);
        command.env("NAME", TAG).env("KEY", secret);
        command.output().unwrap()
    }

    /// What was asked of GitHub, and whether the step went well. GitHub refuses what begins with `refuses`.
    fn publish(&self, refuses: &str) -> (Vec<String>, bool) {
        self.publish_with(refuses, &self.hash())
    }

    /// `made_from` is the hash of the zip from which the installer was made.
    fn publish_with(&self, refuses: &str, made_from: &str) -> (Vec<String>, bool) {
        let gh =
            "gh() { echo \"$*\" >> asked; [ -z \"$REFUSES\" ] || [[ \"$*\" != \"$REFUSES\"* ]]; }";
        let mut command = Command::new("bash");
        let lines = format!("{gh}\n{}", script("Publish"));
        command.args(["-e", "-c", &lines]).current_dir(&self.0);
        command.env("NAME", TAG).env("REFUSES", refuses);
        command.env("GH_REPO", "a/b").env("GITHUB_SHA", "c0de");
        command.env("MADE_FROM", made_from);
        let went_well = command.output().unwrap().status.success();
        let asked = fs::read_to_string(self.0.join("asked")).unwrap_or_default();
        (asked.lines().map(Into::into).collect(), went_well)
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

/// A folder with everything that the last job gets, each in its own place.
fn signed_release(name: &str) -> Folder {
    let (folder, zip) = (Folder::new(name), format!("Brmble-{TAG}.zip"));
    folder.write(&zip, b"the zip");
    assert!(folder.sign(&key().0).status.success());
    folder.write_hash();
    for place in ["signed", "setup"] {
        fs::create_dir(folder.0.join(place)).unwrap();
    }
    let update = format!("Brmble-{TAG}.update");
    let to = folder.0.join("signed").join(&update);
    fs::rename(folder.0.join(&update), to).unwrap();
    folder.write("setup/Brmble-Setup.exe", b"the installer");
    folder.write_hash_of("setup", "Brmble-Setup.exe");
    folder
}

#[test]
fn a_release_has_its_tag_first_and_then_all_five_files() {
    let folder = signed_release("publish");
    let (asked, went_well) = folder.publish("");
    assert!(went_well);
    assert_eq!(asked.len(), 2, "{asked:?}");
    let tag = format!("api repos/a/b/git/refs -f ref=refs/tags/{TAG} -f sha=c0de");
    assert!(asked[0].starts_with(&tag), "{asked:?}");
    let files = format!(
        " README.txt setup/Brmble-Setup.exe setup/Brmble-Setup.exe.sha256 \
         Brmble-{TAG}.zip Brmble-{TAG}.zip.sha256 signed/Brmble-{TAG}.update"
    );
    let release = format!("release create {TAG} --verify-tag --prerelease ");
    assert!(
        asked[1].starts_with(&release) && asked[1].ends_with(&files),
        "{asked:?}"
    );
}

#[test]
fn nothing_is_published_without_a_signed_file_for_this_very_zip() {
    let update = format!("signed/Brmble-{TAG}.update");
    let zip = format!("Brmble-{TAG}.zip");
    let folder = signed_release("missing");
    fs::remove_file(folder.0.join(&update)).unwrap();
    assert_eq!(folder.publish(""), (vec![], false));
    // The hash next to it is right, but this is not the zip that was signed.
    let folder = signed_release("other-zip");
    folder.write(&zip, b"another");
    folder.write_hash();
    assert_eq!(folder.publish(""), (vec![], false));
    let folder = signed_release("other-hash");
    folder.write(&zip, b"another");
    assert_eq!(folder.publish(""), (vec![], false));
    let folder = signed_release("other-version");
    let signed = fs::read_to_string(folder.0.join(&update)).unwrap();
    folder.write(&update, signed.replace("test.15", "test.14").as_bytes());
    assert_eq!(folder.publish(""), (vec![], false));
}

#[test]
fn nothing_is_published_with_an_installer_of_another_zip() {
    let folder = signed_release("made-from");
    for made_from in ["", &"0".repeat(64)] {
        assert_eq!(folder.publish_with("", made_from), (vec![], false));
    }
    let folder = signed_release("damaged-installer");
    folder.write("setup/Brmble-Setup.exe", b"another");
    assert_eq!(folder.publish(""), (vec![], false));
    // A right hash, but of another file.
    let folder = signed_release("hash-of-another");
    folder.write("setup/Brmble-Setup.exe", b"another");
    let zip = format!("Brmble-{TAG}.zip.sha256");
    let hash = fs::read(folder.0.join(zip)).unwrap();
    folder.write("setup/Brmble-Setup.exe.sha256", &hash);
    assert_eq!(folder.publish(""), (vec![], false));
}

/// The job that makes the installer runs a program of others. Whatever else that puts beside the installer, a zip that
/// fits its own hash and its own signed file for example, goes nowhere.
#[test]
fn nothing_is_published_with_more_files_than_there_should_be() {
    let (zip, update) = (format!("Brmble-{TAG}.zip"), format!("Brmble-{TAG}.update"));
    let folder = signed_release("more-files");
    folder.write(&format!("setup/{zip}"), b"a bad zip");
    folder.write_hash_of("setup", &zip);
    let hash = digest(&SHA256, b"a bad zip");
    let hash: String = hash
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let signed = format!("version {}\nsha256 {hash}\n", &TAG[1..]);
    folder.write(&format!("setup/{update}"), signed.as_bytes());
    assert_eq!(folder.publish(""), (vec![], false));
    for (n, extra) in [
        format!("setup/{zip}"),
        "setup/.hidden".into(),
        "signed/more.update".into(),
    ]
    .iter()
    .enumerate()
    {
        let folder = signed_release(&format!("one-more-{n}"));
        folder.write(extra, b"more");
        assert_eq!(folder.publish(""), (vec![], false), "{extra}");
    }
}

/// Of the files that one job gets, those of `installer` can only be where nothing else is.
#[test]
fn what_others_made_has_a_folder_of_its_own() {
    let workflow = workflow();
    let number = |name: &str| format!("artifact-ids: ${{{{ needs.{name} }}}}\n");
    let own = |place: &str| format!("          merge-multiple: true\n          path: {place}\n");
    for (name, place, times) in [
        ("installer.outputs.setup", "setup", 1),
        ("sign.outputs.signed", "signed", 2),
    ] {
        let download = number(name) + &own(place);
        assert_eq!(workflow.matches(&number(name)).count(), times, "{name}");
        assert_eq!(workflow.matches(&download).count(), times, "{name}");
    }
}

/// Somebody starts the last job again. That needs no new approval, and the signed files are still there.
#[test]
fn a_release_that_was_deleted_stays_away_as_long_as_its_tag_is_there() {
    let folder = signed_release("deleted");
    assert!(folder.publish("").1);
    // The release is deleted, and its tag is not. So GitHub refuses to make that one.
    fs::remove_file(folder.0.join("asked")).unwrap();
    let (asked, went_well) = folder.publish("api repos/a/b/git/refs ");
    assert!(!went_well && asked.len() == 1, "{asked:?}");
    assert!(
        asked[0].contains(&format!("ref=refs/tags/{TAG} ")),
        "{asked:?}"
    );
    // Without its tag the same files go out once more.
    fs::remove_file(folder.0.join("asked")).unwrap();
    let (asked, went_well) = folder.publish("");
    assert!(went_well && asked.len() == 2, "{asked:?}");
}

/// A release with this number is there already, or GitHub refuses the release after its tag.
#[test]
fn a_tag_that_is_there_stays_as_it_is() {
    let folder = signed_release("again");
    let (asked, went_well) = folder.publish("api ");
    assert!(!went_well && asked.len() == 1, "{asked:?}");
    let folder = signed_release("half");
    let (asked, went_well) = folder.publish("release ");
    assert!(!went_well && asked.len() == 2, "{asked:?}");
}

/// The workflow has no key of its own to compare with: the program that was built has the only one.
#[test]
fn the_program_itself_checks_what_was_signed() {
    let workflow = workflow();
    let start = workflow.find("\n  verify:\n").unwrap();
    let end = workflow.find("\n  publish:\n").unwrap();
    assert!(workflow[start..end].contains(
        "'--check-update', \"signed/Brmble-$env:NAME.update\", \"Brmble-$env:NAME.zip\""
    ));
    let app = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../brmble-app/src/update.rs");
    let app = fs::read_to_string(app).unwrap();
    let (_, key) = app.split_once("\nconst KEY: &str = \"").unwrap();
    let key = key.split('"').next().unwrap();
    assert!(brmble_update::signed::key(key).is_some() && !workflow.contains(key));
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
    let needs = "\n  publish:\n    needs: [build, installer, sign, verify]\n";
    assert!(workflow.contains(needs));
    assert!(workflow.contains("\n  verify:\n    needs: [build, sign]\n"));
}

/// `installer` runs a program of others before anybody allowed the release. It can delete the zip and upload another one
/// with that name, but not with that number. An empty number means everything for the action.
#[test]
fn every_download_is_the_file_of_one_job_and_no_name() {
    let workflow = workflow();
    let mut jobs = workflow.split("\n    runs-on: ");
    let mut head = jobs.next().unwrap();
    let mut downloads = 0;
    for job in jobs {
        let needs = head
            .rsplit_once("\n    needs: ")
            .map_or("", |(_, rest)| rest);
        let needs = needs.lines().next().unwrap_or_default();
        let needs: Vec<_> = needs.trim_matches(['[', ']']).split(", ").collect();
        let mut parts = job.split("uses: actions/download-artifact@");
        let before = parts.next().unwrap();
        for part in parts {
            let step = part.split("\n      - ").next().unwrap();
            let (_, number) = step.split_once("\n          artifact-ids: ").expect(step);
            let number = number.lines().next().unwrap();
            let from = number.strip_prefix("${{ needs.").expect(number);
            assert!(needs.contains(&from.split('.').next().unwrap()), "{number}");
            // The step before looks at this very number.
            let (variable, _) = before.split_once(&format!(": {number}\n")).expect(number);
            let variable = variable.rsplit(' ').next().unwrap();
            let (_, looks) = before.split_once("for number in ").expect(number);
            let looked = looks.lines().next().unwrap();
            assert!(looked.contains(&format!("\"${variable}\"")), "{number}");
            assert!(looks.contains("[[ \"$number\" =~ ^[0-9]+$ ]] || exit 1"));
            assert!(
                !step.contains(" name:") && !step.contains("pattern:"),
                "{step}"
            );
            assert!(step.contains("merge-multiple: true"), "{step}");
            downloads += 1;
        }
        head = job;
    }
    assert_eq!(downloads, 7);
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
