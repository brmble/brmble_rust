//! With files that are no programs. The ones with real processes are in `tests/swap.rs`.

use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::SeqCst;

use super::*;
use crate::unpack::tests::zip_of;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder =
            std::env::temp_dir().join(format!("brmble-place-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(PROGRAM), "old").unwrap();
        Self(folder)
    }

    fn program(&self) -> PathBuf {
        self.0.join(PROGRAM)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn text(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.0.join(name)).ok()
    }

    fn claim(&self) -> Result<Place, Obstacle> {
        Place::claim_for(&self.program(), Duration::from_millis(200))
    }

    fn unpack(&self) -> Unpacked {
        let file = |name: &str, contents: &str| unpack::File {
            name: name.into(),
            contents: contents.into(),
        };
        let files = [
            file("LICENSE", "text"),
            file("licences/a", "a"),
            file(PROGRAM, "new"),
        ];
        self.claim().unwrap().unpack(&files, &|| true).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn no_links(_: &Path, _: &Path) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

/// A second name for the old file, and the way for a disk that has no such thing.
const WAYS: [(&str, Link); 2] = [
    ("link", |from, to| fs::hard_link(from, to)),
    ("renames", no_links),
];

#[test]
fn both_ways_exchange_the_two_and_put_them_back() {
    for (name, link) in WAYS {
        let folder = Folder::new(&format!("exchange-{name}"));
        let unpacked = folder.unpack();
        assert_eq!(folder.text(PROGRAM).as_deref(), Some("old"));
        unpacked.place.exchange(link).unwrap();
        assert_eq!(folder.text(PROGRAM).as_deref(), Some("new"));
        assert_eq!(folder.text("Brmble update/old.exe").as_deref(), Some("old"));
        // If it stays there, that is the one to start.
        let old = unpacked.place.old_version();
        assert_eq!(fs::read_to_string(&old).unwrap(), "old");
        assert!(is_left_behind(&old) && !is_left_behind(&folder.program()));
        assert_eq!(
            folder.text("Brmble update/texts/LICENSE").as_deref(),
            Some("text")
        );
        unpacked.place.put_back().unwrap();
        assert_eq!(unpacked.place.old_version(), folder.program());
        assert_eq!(folder.text(PROGRAM).as_deref(), Some("old"));
        assert_eq!(folder.text("Brmble update/old.exe"), None);
        drop(unpacked);
        assert!(tidy(&folder.program()));
        assert_eq!(
            folder.text("LICENSE"),
            None,
            "a text of the version that failed"
        );
    }
}

/// With a second name the old file is never renamed. Between two renames there would be no program.
#[test]
fn with_a_second_name_there_is_a_program_at_every_moment() {
    let folder = Folder::new("every-moment");
    let unpacked = folder.unpack();
    // Something else in its place, to see whether it is still there afterwards.
    let link: Link = |_, old| fs::write(old, "second name");
    unpacked.place.exchange(link).unwrap();
    assert_eq!(folder.text(PROGRAM).as_deref(), Some("new"));
    let old = folder.text("Brmble update/old.exe");
    assert_eq!(old.as_deref(), Some("second name"));
}

#[test]
fn after_an_exchange_that_fails_all_is_as_before() {
    for (name, link) in WAYS {
        let folder = Folder::new(&format!("fails-{name}"));
        let unpacked = folder.unpack();
        fs::remove_file(folder.0.join("Brmble update/new").join(PROGRAM)).unwrap();
        assert!(unpacked.place.exchange(link).is_err());
        assert_eq!(folder.text(PROGRAM).as_deref(), Some("old"), "{name}");
        assert_eq!(folder.text("Brmble update/old.exe"), None, "{name}");
    }
}

/// This is what the test itself runs as another program.
#[test]
#[ignore = "only waits"]
fn waits() {
    thread::sleep(Duration::from_secs(20));
}

/// A copy of this test that runs, and does nothing but that.
#[cfg(windows)]
fn waiting(copy: &Path) -> Child {
    let mut command = Command::new(copy);
    command.args(["--ignored", "--exact", "swap::tests::waits"]);
    let child = command.stdout(Stdio::null()).spawn().unwrap();
    thread::sleep(Duration::from_millis(300));
    child
}

/// Windows lets nobody replace or delete the file of a program that runs, if it has no other name.
#[cfg(windows)]
#[test]
fn both_ways_work_while_the_program_runs() {
    for (name, link) in WAYS {
        let folder = Folder::new(&format!("running-{name}"));
        fs::copy(std::env::current_exe().unwrap(), folder.program()).unwrap();
        let mut running = waiting(&folder.program());
        let unpacked = folder.unpack();
        unpacked.place.exchange(link).unwrap();
        assert_eq!(folder.text(PROGRAM).as_deref(), Some("new"), "{name}");
        drop(unpacked);
        // It runs from `old.exe` now.
        assert!(matches!(folder.claim(), Err(Obstacle::OtherCopy)), "{name}");
        assert!(running.try_wait().unwrap().is_none(), "{name}");
        running.kill().unwrap();
        running.wait().unwrap();
        assert!(folder.claim().is_ok(), "{name}");
    }
}

/// A scanner that looks at the new file, for a moment and for too long.
#[cfg(windows)]
#[test]
fn a_file_that_somebody_holds_is_waited_for() {
    use std::os::windows::fs::OpenOptionsExt;

    for (name, link) in WAYS {
        for (held, works) in [(300, true), (6000, false)] {
            let folder = Folder::new(&format!("held-{name}-{held}"));
            let mut unpacked = folder.unpack();
            unpacked.place.patience = Duration::from_millis(1500);
            let new = folder.0.join("Brmble update/new").join(PROGRAM);
            let holds = File::options().read(true).share_mode(0).open(new).unwrap();
            let holder = thread::spawn(move || {
                thread::sleep(Duration::from_millis(held));
                drop(holds);
            });
            let exchanged = unpacked.place.exchange(link);
            assert_eq!(exchanged.is_ok(), works, "{name}: {exchanged:?}");
            let expected = if works { "new" } else { "old" };
            assert_eq!(folder.text(PROGRAM).as_deref(), Some(expected), "{name}");
            holder.join().unwrap();
        }
    }
}

/// Somebody starts the new version by hand while the old one waits for it.
#[cfg(windows)]
#[test]
fn the_old_one_comes_back_while_somebody_runs_the_new_one() {
    let folder = Folder::new("runs-new");
    let unpacked = folder.unpack();
    let new = folder.0.join("Brmble update/new").join(PROGRAM);
    fs::copy(std::env::current_exe().unwrap(), new).unwrap();
    unpacked.place.exchange(WAYS[0].1).unwrap();
    let mut running = waiting(&folder.program());
    unpacked.place.put_back().unwrap();
    assert_eq!(folder.text(PROGRAM).as_deref(), Some("old"));
    assert!(folder.0.join("Brmble update/failed.exe").exists());
    drop(unpacked);
    assert!(!tidy(&folder.program()));
    running.kill().unwrap();
    running.wait().unwrap();
    assert!(tidy(&folder.program()));
    assert_eq!(folder.text(PROGRAM).as_deref(), Some("old"));
}

/// Somebody connects in the meantime. Then the disk is left alone after the file that is being written.
#[test]
fn whoever_does_not_want_it_any_more_gets_nothing() {
    let folder = Folder::new("stopped");
    let zip = zip_of(&[
        ("LICENSE", b"text"),
        (PROGRAM, b"new"),
        ("licences/a", b"a"),
    ]);
    let asked = AtomicU32::new(0);
    // Before the unpacking, before the lock, and before each of the three files.
    for most in 0..5 {
        asked.store(0, SeqCst);
        let go_on = || asked.fetch_add(1, SeqCst) < most;
        let found = prepare(&folder.program(), &zip, &go_on).map(drop);
        assert!(matches!(found, Err(Obstacle::Stopped)), "{most}: {found:?}");
        assert_eq!(asked.load(SeqCst), most + 1);
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1, "{most}");
    }
    asked.store(0, SeqCst);
    let go_on = || asked.fetch_add(1, SeqCst) < 5;
    let unpacked = prepare(&folder.program(), &zip, &go_on).unwrap();
    assert!(unpacked.is_whole());
    drop(unpacked);
    let found = prepare(&folder.program(), b"no zip", &|| true).map(drop);
    assert!(matches!(found, Err(Obstacle::Zip(_))), "{found:?}");
}

/// The texts of a version that never came into place.
#[test]
fn half_an_unpacking_changes_nothing() {
    let folder = Folder::new("half");
    folder.write("LICENSE", "text of the old one");
    let place = folder.claim().unwrap();
    // A folder with the name of the file, so it cannot be written.
    folder.write("Brmble update/new/licences/a/x", "in the way");
    let file = |name: &str| unpack::File {
        name: name.into(),
        contents: b"new".to_vec(),
    };
    let files = [file("LICENSE"), file("licences/a"), file(PROGRAM)];
    assert!(matches!(
        place.unpack(&files, &|| true),
        Err(Obstacle::Folder(_))
    ));
    assert!(tidy(&folder.program()));
    assert_eq!(
        folder.text("LICENSE").as_deref(),
        Some("text of the old one")
    );
    assert_eq!(folder.text(PROGRAM).as_deref(), Some("old"));
}

/// Without power at some moment. Each of these is what is on the disk then, and the next start.
#[test]
fn whatever_an_update_left_is_tidied() {
    let (new, old) = (r"Brmble update/new", "Brmble update/old.exe");
    // Before the exchange, and with the second name but without the exchange.
    for with_link in [false, true] {
        let folder = Folder::new(&format!("before-{with_link}"));
        folder.write(&format!("{new}/{PROGRAM}"), "new");
        folder.write(&format!("{new}/LICENSE"), "text of the new one");
        if with_link {
            fs::hard_link(folder.program(), folder.0.join(old)).unwrap();
        }
        assert!(tidy(&folder.program()));
        assert_eq!(folder.text(PROGRAM).as_deref(), Some("old"));
        assert_eq!(folder.text("LICENSE"), None);
        assert!(!folder.0.join(FOLDER).exists());
    }
    // After it: the new version starts, and its texts are not in place yet.
    let folder = Folder::new("after");
    folder.write(PROGRAM, "new");
    folder.write(old, "old");
    folder.write("LICENSE", "text of the old one");
    folder.write("mine", "of the user");
    folder.write("Brmble update/texts/LICENSE", "text of the new one");
    folder.write("Brmble update/texts/licences/a", "a");
    // Nobody signed these.
    folder.write("Brmble update/texts/mine", "of somebody else");
    folder.write("Brmble update/texts/Brmble.exe", "of somebody else");
    folder.write("Brmble update/texts/licences/a b", "of somebody else");
    assert!(tidy(&folder.program()));
    assert_eq!(folder.text(PROGRAM).as_deref(), Some("new"));
    assert_eq!(
        folder.text("LICENSE").as_deref(),
        Some("text of the new one")
    );
    assert_eq!(folder.text("licences/a").as_deref(), Some("a"));
    assert_eq!(folder.text("licences/a b"), None);
    assert_eq!(folder.text("mine").as_deref(), Some("of the user"));
    assert!(!folder.0.join(FOLDER).exists());
}

/// A virus scanner took the new program away before it came into place.
#[test]
fn texts_without_their_program_are_not_taken() {
    let folder = Folder::new("scanner");
    folder.write("LICENSE", "text of the old one");
    let unpacked = folder.unpack();
    fs::remove_file(folder.0.join("Brmble update/new").join(PROGRAM)).unwrap();
    drop(unpacked);
    assert!(tidy(&folder.program()));
    let text = folder.text("LICENSE");
    assert_eq!(text.as_deref(), Some("text of the old one"));
    assert_eq!(folder.text("licences/a"), None);
}

/// And the power fails before they are gone.
#[test]
fn the_old_version_never_takes_the_texts_of_the_one_that_failed() {
    let folder = Folder::new("failed-texts");
    folder.write("LICENSE", "text of the old one");
    let unpacked = folder.unpack();
    unpacked.place.exchange(WAYS[0].1).unwrap();
    unpacked.place.put_back().unwrap();
    assert_eq!(folder.text("Brmble update/texts/LICENSE"), None);
    drop(unpacked);
    assert!(tidy(&folder.program()));
    let text = folder.text("LICENSE");
    assert_eq!(text.as_deref(), Some("text of the old one"));
}

/// Makes a link to a folder. On Windows that is a junction, for which nobody needs a right.
fn link_to(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        // `cmd` reads a `/` as the start of an option.
        let plain = |path: &Path| path.to_str().unwrap().replace('/', "\\");
        let mut command = Command::new("cmd");
        command.args(["/c", "mklink", "/j", &plain(link), &plain(target)]);
        assert!(command.stdout(Stdio::null()).status().unwrap().success());
    }
}

#[test]
fn nothing_is_removed_behind_a_link() {
    let (folder, other) = (Folder::new("link"), Folder::new("link-target"));
    for name in ["new/mine", "texts/LICENSE", "old.exe", "failed.exe"] {
        other.write(name, "of somebody else");
    }
    link_to(&other.0, &folder.0.join(FOLDER));
    assert!(matches!(folder.claim(), Err(Obstacle::Folder(_))));
    // Nothing of this is ours, so there is nothing to tidy.
    assert!(tidy(&folder.program()));
    for name in ["new/mine", "texts/LICENSE", "old.exe", "failed.exe"] {
        assert_eq!(other.text(name).as_deref(), Some("of somebody else"));
    }
    assert_eq!(other.text(LOCK), None);
    assert_eq!(folder.text("LICENSE"), None);
}

/// One level deeper it is only the link that goes.
#[test]
fn nothing_is_taken_from_behind_a_link() {
    for name in ["texts", "texts/licences", "new"] {
        let (folder, other) = (Folder::new("inner"), Folder::new("inner-target"));
        for name in ["LICENSE", "a"] {
            other.write(name, "of somebody else");
        }
        let link = folder.0.join(FOLDER).join(name);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        link_to(&other.0, &link);
        tidy(&folder.program());
        for name in ["LICENSE", "a"] {
            let text = other.text(name);
            assert_eq!(text.as_deref(), Some("of somebody else"), "{link:?}");
        }
        assert_eq!(folder.text("LICENSE"), None);
        assert_eq!(folder.text("licences/a"), None);
    }
}

#[test]
fn nothing_is_put_behind_a_link() {
    let (folder, other) = (Folder::new("to-link"), Folder::new("to-link-target"));
    other.write("a", "of somebody else");
    link_to(&other.0, &folder.0.join("licences"));
    folder.write("Brmble update/texts/LICENSE", "text of the new one");
    folder.write("Brmble update/texts/licences/a", "new");
    folder.write("Brmble update/texts/licences/b", "new");
    assert!(tidy(&folder.program()));
    assert_eq!(other.text("a").as_deref(), Some("of somebody else"));
    assert_eq!(other.text("b"), None);
    let text = folder.text("LICENSE");
    assert_eq!(text.as_deref(), Some("text of the new one"));
}

#[test]
fn a_folder_in_the_place_of_a_file_is_not_removed() {
    for name in ["old.exe", "failed.exe"] {
        let folder = Folder::new(&format!("folder-{name}"));
        let mine = format!("{FOLDER}/{name}/mine");
        folder.write(&mine, "of the user");
        assert!(folder.claim().is_err());
        assert!(!tidy(&folder.program()));
        assert_eq!(folder.text(&mine).as_deref(), Some("of the user"));
    }
}

/// Three copies: the first is done, the second had opened the file before that, and the third makes a new one.
#[test]
fn a_lock_that_was_removed_is_no_lock() {
    let folder = Folder::new("lock");
    let first = folder.claim().unwrap();
    let path = folder.0.join(FOLDER).join(LOCK);
    let second = File::options().write(true).open(&path).unwrap();
    let is_other = |taken| matches!(taken, Err(Obstacle::OtherCopy));
    assert!(is_other(take_lock(&second, &path)));
    assert!(first.leave() || !path.exists());
    assert!(is_other(take_lock(&second, &path)), "nobody has one");
    let third = folder.claim().unwrap();
    second.unlock().unwrap();
    assert!(is_other(take_lock(&second, &path)), "the third has one");
    assert!(is_still_there(&third._lock, &path).unwrap());
}

/// At every moment at most one of many copies thinks that it is alone.
#[test]
fn copies_that_come_and_go_never_meet() {
    let folder = Folder::new("many");
    let inside = AtomicU32::new(0);
    let end = Instant::now() + Duration::from_secs(2);
    let copy = || {
        let mut count = 0;
        while Instant::now() < end {
            let Ok(place) = Place::claim_for(&folder.program(), Duration::ZERO) else {
                continue;
            };
            assert_eq!(inside.fetch_add(1, SeqCst), 0, "two at once");
            thread::yield_now();
            inside.fetch_sub(1, SeqCst);
            place.leave();
            count += 1;
        }
        count
    };
    let counts = thread::scope(|scope| {
        let copies = [(); 4].map(|()| scope.spawn(copy));
        copies.map(|copy| copy.join().unwrap())
    });
    assert!(counts.iter().sum::<u32>() > 20, "{counts:?}");
}

#[test]
fn nothing_is_made_where_nothing_is_to_do() {
    let folder = Folder::new("nothing");
    assert!(tidy(&folder.program()));
    assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1);
    // A look whether it is possible leaves nothing either.
    assert!(is_possible(&folder.program()));
    assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1);
}

#[test]
fn only_one_copy_updates() {
    let folder = Folder::new("one");
    let unpacked = folder.unpack();
    assert!(matches!(folder.claim(), Err(Obstacle::OtherCopy)));
    assert!(is_possible(&folder.program()));
    // A copy that starts now takes nothing away from the one that updates.
    assert!(!tidy(&folder.program()));
    assert!(unpacked.is_whole());
    assert_eq!(
        folder.text("Brmble update/new/LICENSE").as_deref(),
        Some("text")
    );
    drop(unpacked);
    assert!(folder.claim().is_ok());
}

#[test]
fn a_folder_that_is_not_ours_to_write_is_said() {
    let folder = Folder::new("not-ours");
    // A file with the name of the folder stands for every reason why it cannot be made.
    folder.write(FOLDER, "in the way");
    assert!(matches!(folder.claim(), Err(Obstacle::Folder(_))));
    // Without an update there is nothing to tidy, whatever we may do in this folder.
    assert!(tidy(&folder.program()));
    assert!(!is_possible(&folder.program()));
    assert_eq!(folder.text(FOLDER).as_deref(), Some("in the way"));
}

#[test]
fn new_files_that_were_changed_are_not_used() {
    let version = |text| Version::read(text).unwrap();
    for change in ["other bytes", ""] {
        let folder = Folder::new(&format!("changed-{}", change.len()));
        let unpacked = folder.unpack();
        assert!(unpacked.is_whole());
        let new = folder.0.join("Brmble update/new").join(PROGRAM);
        if change.is_empty() {
            fs::remove_file(new).unwrap();
        } else {
            fs::write(new, change).unwrap();
        }
        let (ours, new) = (version("0.1.0"), version("0.2.0"));
        // The old one is started again, and here that is no program.
        let found = unpacked.swap([], ours, new, Duration::ZERO);
        let Outcome::CameBack(old, Err(_)) = found else {
            panic!("{found:?}");
        };
        assert_eq!(old, folder.program());
        // It never was in the place of the program, not even for a moment.
        let new = folder.text("Brmble update/new/Brmble.exe");
        assert_eq!(
            new.as_deref(),
            Some(change).filter(|change| !change.is_empty())
        );
        assert_eq!(folder.text(PROGRAM).as_deref(), Some("old"));
    }
}

#[test]
fn a_program_keeps_the_name_that_the_user_gave_it() {
    let folder = Folder::new("name");
    let named = folder.0.join("Voice (2).exe");
    fs::rename(folder.program(), &named).unwrap();
    let place = Place::claim(&named).unwrap();
    let files = [unpack::File {
        name: PROGRAM.into(),
        contents: b"new".to_vec(),
    }];
    place
        .unpack(&files, &|| true)
        .unwrap()
        .place
        .exchange(WAYS[0].1)
        .unwrap();
    assert_eq!(folder.text("Voice (2).exe").as_deref(), Some("new"));
    assert_eq!(folder.text(PROGRAM), None);
}

#[test]
fn the_words_of_an_earlier_update_are_not_passed_on() {
    let without = |arguments: &[&str]| {
        let kept = without_ours(arguments.iter().map(OsString::from));
        kept.into_iter()
            .map(|argument| argument.into_string().unwrap())
            .collect::<Vec<_>>()
    };
    let given = [
        "--data",
        "x",
        "--updated-from",
        "0.1.0",
        "--size",
        "1x1",
        "--update-failed",
        "0.2.0",
    ];
    assert_eq!(without(&given), ["--data", "x", "--size", "1x1"]);
    assert_eq!(without(&["--updated-from"]), [""; 0]);
    assert_eq!(without(&[]), [""; 0]);
}
