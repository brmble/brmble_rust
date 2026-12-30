//! A program that replaces itself while it runs, with real processes in a folder of their own. No window,
//! no sound and no network: `src/bin/update-stand-in.rs` takes the place of `Brmble.exe`.
#![cfg(windows)]

use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

const STAND_IN: &str = env!("CARGO_BIN_EXE_update-stand-in");
const OLD: &str = "0.1.0";
const NEW: &str = "0.2.0";

struct Folder(PathBuf);

impl Folder {
    /// With the old version as `Brmble.exe`, its texts, and the new version in a file next to it.
    fn new(name: &str, new_does: &str) -> Self {
        let folder =
            std::env::temp_dir().join(format!("brmble-swap-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("licences")).unwrap();
        fs::write(folder.join("README.txt"), "of 0.1.0").unwrap();
        fs::write(folder.join("mine.txt"), "of the user").unwrap();
        fs::write(folder.join("Brmble.exe"), program(OLD, "runs")).unwrap();
        fs::write(folder.join("new-version"), program(NEW, new_does)).unwrap();
        Self(folder)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Starts the program and waits until `ends` copies of it ended by themselves. Gives the log.
    fn update(&self, more: &[OsString], ends: usize) -> Vec<String> {
        let mut command = Command::new(self.path("Brmble.exe"));
        command
            .arg("--update-with")
            .arg(self.path("new-version"))
            .args(more);
        // It waits for the new one itself, and then ends.
        assert!(command.current_dir(&self.0).status().unwrap().success());
        let end = Instant::now() + Duration::from_secs(40);
        loop {
            let log = fs::read_to_string(self.path("log.txt")).unwrap_or_default();
            if log.matches(" ends\n").count() == ends {
                return log.lines().map(String::from).collect();
            }
            assert!(Instant::now() < end, "{log}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn text(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    fn is(&self, version: &str, does: &str) -> bool {
        fs::read(self.path("Brmble.exe")).unwrap() == program(version, does)
    }

    /// Everything but the files of the test.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != "log.txt" && name != "new-version")
            .collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // The last program can still be on its way out.
        for _ in 0..40 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
}

fn program(version: &str, does: &str) -> Vec<u8> {
    let mut bytes = fs::read(Path::new(STAND_IN)).unwrap();
    bytes.extend_from_slice(&[b' '; 60]);
    bytes.extend_from_slice(format!("\n#stand-in {version} {does}").as_bytes());
    bytes
}

fn has(log: &[String], line: &str) -> bool {
    log.iter().any(|found| found == line)
}

const ALL: [&str; 4] = ["Brmble.exe", "README.txt", "licences", "mine.txt"];

#[test]
fn the_new_version_takes_over() {
    for does in ["runs", "runs-late"] {
        let folder = Folder::new(does, does);
        let log = folder.update(&[], 2);
        assert!(has(&log, "0.1.0 outcome the new one runs"), "{log:#?}");
        assert!(has(&log, "0.2.0 tidy true"), "{log:#?}");
        assert!(folder.is(NEW, does));
        assert_eq!(folder.names(), ALL);
        assert_eq!(folder.text("README.txt"), "of 0.2.0");
        assert_eq!(folder.text("licences/a.txt"), "of 0.2.0");
        assert_eq!(folder.text("mine.txt"), "of the user");
    }
}

#[test]
fn the_old_version_comes_back_if_the_new_one_does_not_start() {
    for does in ["crashes", "ends", "hangs", "says-another", "talks"] {
        let folder = Folder::new(does, does);
        // The new one ends without a word in the log.
        let log = folder.update(&[], 2);
        assert!(
            has(&log, "0.1.0 outcome the old one again: true"),
            "{does}: {log:#?}"
        );
        let last = log.iter().rfind(|line| line.contains("starts")).unwrap();
        assert!(
            last.starts_with("0.1.0") && last.contains(r#""--update-failed", "0.2.0"]"#),
            "{last}"
        );
        assert!(has(&log, "0.1.0 tidy true"), "{does}: {log:#?}");
        assert!(folder.is(OLD, "runs"), "{does}");
        assert_eq!(folder.names(), ALL, "{does}");
        assert_eq!(folder.text("README.txt"), "of 0.1.0");
        assert_eq!(folder.text("licences/a.txt"), "");
    }
}

/// A file that is no program at all, as after a mistake in the workflow.
#[test]
fn the_old_version_comes_back_if_windows_cannot_start_the_new_one() {
    let folder = Folder::new("no-program", "runs");
    fs::write(
        folder.path("new-version"),
        format!("{}\n#stand-in {NEW} runs", " ".repeat(60)),
    )
    .unwrap();
    let log = folder.update(&[], 2);
    assert!(
        has(&log, "0.1.0 outcome the old one again: true"),
        "{log:#?}"
    );
    assert!(folder.is(OLD, "runs"));
    assert_eq!(folder.names(), ALL);
}

/// The next version has to use the same folder for its data as this one.
#[test]
fn the_next_one_gets_the_very_same_arguments() {
    // Half of a letter, which no text in Rust can have.
    let odd = OsString::from_wide(&[0xd83d, u16::from(b'x')]);
    let plain = [
        "--data",
        "a b",
        "",
        r"C:\with space\",
        r#"say "hi""#,
        r#"\\"\"#,
        "\u{e9}\u{4e16}",
        "%PATH%",
        "^&|",
    ];
    let mut more: Vec<OsString> = plain.map(OsString::from).to_vec();
    // An update that failed before this one. Nobody is told of it again.
    let before = ["--update-failed", "0.0.9"];
    more.extend(before.map(OsString::from));
    more.push(odd);
    for (does, last) in [
        ("runs", ["--updated-from", OLD]),
        ("crashes", ["--update-failed", NEW]),
    ] {
        let folder = Folder::new(&format!("arguments-{does}"), does);
        let log = folder.update(&more, 2);
        let starts: Vec<_> = log
            .iter()
            .filter(|line| line.contains(" starts "))
            .collect();
        let first = starts[0].split_once(" starts ").unwrap().1;
        assert!(
            first.contains(r#""a b", "", "C:\\with space\\""#),
            "{first}"
        );
        let before = format!(", {:?}, {:?}", before[0], before[1]);
        assert!(first.contains(&before), "{first}");
        let expected = first
            .replace(&before, "")
            .replace("] in ", &format!(", {:?}, {:?}] in ", last[0], last[1]));
        let found = starts.last().unwrap().split_once(" starts ").unwrap().1;
        assert_eq!(found, expected, "{log:#?}");
    }
}

/// It goes on undisturbed, also in the middle of a call.
#[test]
fn another_copy_that_runs_from_the_old_file_is_left_alone() {
    let folder = Folder::new("other-copy", "runs");
    fs::create_dir_all(folder.path("Brmble update")).unwrap();
    let other = folder.path("Brmble update/old.exe");
    fs::write(&other, program("0.0.1", "hangs")).unwrap();
    let mut other = Command::new(other)
        .args(["--updated-from", "0.0.0"])
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(500));
    let log = folder.update(&[], 1);
    assert!(has(&log, "0.1.0 outcome OtherCopy"), "{log:#?}");
    assert!(folder.is(OLD, "runs"));
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
}
