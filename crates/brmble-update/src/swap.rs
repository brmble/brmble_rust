//! Puts the new version in the place of the old one, and the old one back if the new one does not start.
//!
//! Everything is in the folder of the program, because a rename is one step only on one disk:
//!
//! ```text
//! Brmble.exe
//! Brmble update\lock        held by the copy that updates, until its end
//! Brmble update\new\...     what was unpacked
//! Brmble update\texts\...   the rest of it, once the program is in place
//! Brmble update\old.exe     the version from before, until the new one runs
//! Brmble update\failed.exe  a version that did not start, if somebody still held it
//! ```
//!
//! **There is a program at every moment**, or `old.exe` is there to rename by hand.
//!
//! The two versions have an agreement, so **neither the arguments nor the line may ever change**: the new
//! one starts with `--updated-from VERSION`, and writes `ready VERSION` to its standard output when its
//! window is there. The old one waits for that. After a way back it starts with `--update-failed VERSION`.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File, TryLockError};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use ring::digest::{Digest, SHA256, digest};

use crate::Version;
use crate::unpack::{self, PROGRAM, Wrong};

const FOLDER: &str = "Brmble update";
const LOCK: &str = "lock";
const NEW: &str = "new";
const TEXTS: &str = "texts";
const OLD: &str = "old.exe";
const FAILED: &str = "failed.exe";

/// The version that this one replaced.
pub const UPDATED_FROM: &str = "--updated-from";
/// The version that did not start.
pub const UPDATE_FAILED: &str = "--update-failed";

/// A virus scanner can hold a new file for some seconds.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long the new version has until its window is there. A scanner can look at a program that it does
/// not know for long.
pub const TO_START: Duration = Duration::from_secs(60);

/// Why there is no update here.
#[derive(Debug)]
pub enum Obstacle {
    /// We may not write in the folder of the program, or cannot.
    Folder(io::Error),
    /// Another copy of the program updates, or still runs from the old file.
    OtherCopy,
    /// What was signed cannot be used.
    Zip(Wrong),
    /// Whoever asked for this does not want it any more. Nothing is left of it.
    Stopped,
}

impl fmt::Display for Obstacle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Folder(error) => write!(f, "Brmble cannot write in its folder ({error})"),
            Self::OtherCopy => f.write_str("another copy of Brmble runs"),
            Self::Zip(wrong) => write!(f, "the new version is wrong: {wrong}"),
            Self::Stopped => f.write_str("it was stopped"),
        }
    }
}

impl std::error::Error for Obstacle {}

impl From<io::Error> for Obstacle {
    fn from(error: io::Error) -> Self {
        Self::Folder(error)
    }
}

/// The folder of the update, for as long as nobody else may use it.
pub struct Place {
    /// `Brmble.exe`, or whatever name the user gave it.
    program: PathBuf,
    folder: PathBuf,
    /// For a file that somebody holds.
    patience: Duration,
    _lock: File,
}

/// A new version on the disk, next to the present one.
pub struct Unpacked {
    place: Place,
    hash: Digest,
}

/// What is there after a swap.
#[derive(Debug)]
pub enum Outcome {
    /// The new version runs.
    Runs,
    /// The new version did not get into place, or did not start. The old one is in this file, and was started
    /// again if there is no error. The file is the program, or `old.exe` if that could not be put back.
    CameBack(PathBuf, io::Result<()>),
}

/// Whether this program runs from `old.exe`, because nobody could put it back. Then a person has to do that,
/// and there is no update before.
pub fn is_left_behind(program: &Path) -> bool {
    program.file_name() == Some(OLD.as_ref())
        && program.parent().and_then(Path::file_name) == Some(FOLDER.as_ref())
}

/// Puts the new version from its zip on the disk, next to the program. Asks `go_on` before each step that
/// takes its time, and each file is one.
pub fn prepare(program: &Path, zip: &[u8], go_on: &dyn Fn() -> bool) -> Result<Unpacked, Obstacle> {
    let ask = || go_on().then_some(()).ok_or(Obstacle::Stopped);
    ask()?;
    let files = unpack::unpack(zip).map_err(Obstacle::Zip)?;
    ask()?;
    Place::claim(program)?.unpack(&files, go_on)
}

/// Removes what an earlier update left, and takes the texts of a new version that is in place. Says
/// whether nothing is left. For the start of the program: does nothing while another copy updates.
///
/// **Only for a program that has shown its window.** This removes `old.exe`, and without that there is no
/// way back from a version that does not start.
pub fn tidy(program: &Path) -> bool {
    if !is_real_folder(&folder_of(program)) {
        return true;
    }
    Place::claim_for(program, Duration::ZERO).is_ok_and(|place| place.leave())
}

/// Whether we may write in the folder of the program. Another copy that updates right now says nothing about
/// that.
pub fn is_possible(program: &Path) -> bool {
    match Place::claim(program) {
        Ok(place) => {
            place.leave();
            true
        }
        Err(obstacle) => matches!(obstacle, Obstacle::OtherCopy),
    }
}

fn folder_of(program: &Path) -> PathBuf {
    program.with_file_name(FOLDER)
}

impl Place {
    /// Makes sure that we can write here, that nobody else updates, and that nobody runs from the file
    /// of an earlier version. `program` is the file that runs.
    pub fn claim(program: &Path) -> Result<Self, Obstacle> {
        Self::claim_for(program, PATIENCE)
    }

    fn claim_for(program: &Path, patience: Duration) -> Result<Self, Obstacle> {
        let folder = folder_of(program);
        fs::create_dir_all(&folder)?;
        // Behind a link are files of somebody else, and maybe another disk.
        if !is_real_folder(&folder) {
            return Err(io::Error::from(ErrorKind::NotADirectory).into());
        }
        let mut options = File::options();
        options.write(true).create(true).truncate(false);
        let lock = patiently(patience, || options.open(folder.join(LOCK)))?;
        take_lock(&lock, &folder.join(LOCK))?;
        let place = Self {
            program: program.into(),
            folder,
            patience,
            _lock: lock,
        };
        place.take_texts();
        let path = |name| place.folder.join(name);
        patiently(patience, || remove_folder(&path(NEW)))?;
        patiently(patience, || remove_folder(&path(TEXTS)))?;
        patiently(patience, || remove_file(&path(FAILED)))?;
        // The only reason for this that lasts is a program that runs from it.
        patiently(patience, || remove_file(&path(OLD))).map_err(|_| Obstacle::OtherCopy)?;
        Ok(place)
    }

    /// Writes the files of a new version next to the present one. Asks before each of them, and removes what
    /// is half there.
    pub fn unpack(
        self,
        files: &[unpack::File],
        go_on: &dyn Fn() -> bool,
    ) -> Result<Unpacked, Obstacle> {
        let program = files.iter().find(|file| file.name == PROGRAM);
        let program = program.ok_or(Obstacle::Zip(Wrong::NoProgram))?;
        if let Err(obstacle) = self.write(files, go_on) {
            // If this fails, the next start does it.
            let _ = remove_folder(&self.folder.join(NEW));
            self.leave();
            return Err(obstacle);
        }
        Ok(Unpacked {
            place: self,
            hash: digest(&SHA256, &program.contents),
        })
    }

    fn write(&self, files: &[unpack::File], go_on: &dyn Fn() -> bool) -> Result<(), Obstacle> {
        let new = self.folder.join(NEW);
        for file in files {
            if !go_on() {
                return Err(Obstacle::Stopped);
            }
            let path = new.join(&file.name);
            fs::create_dir_all(path.parent().unwrap_or(&new))?;
            patiently(self.patience, || {
                let mut out = File::create(&path)?;
                out.write_all(&file.contents)?;
                out.sync_all()
            })?;
        }
        Ok(())
    }

    /// The texts and licences in this folder belong to the program that is in place now, see `exchange`.
    /// A failure here is no reason for anything: they come again with the next version.
    fn take_texts(&self) {
        // Unix looks behind a link if the path ends in a separator, so none of these does.
        let texts = self.folder.join(TEXTS);
        if !is_real_folder(&texts) {
            return;
        }
        let to = self.program.with_file_name("");
        take_files(&texts, &to, "");
        let (texts, to) = (texts.join("licences"), to.join("licences"));
        if is_real_folder(&texts) {
            let _ = fs::create_dir(&to);
            if is_real_folder(&to) {
                take_files(&texts, &to, "licences/");
            }
        }
    }

    /// Whether nothing is left.
    fn leave(self) -> bool {
        let Self { folder, _lock, .. } = self;
        // While we hold it. After that the file can be the one that another copy holds.
        let removed = remove_file(&folder.join(LOCK));
        drop(_lock);
        removed.is_ok() && fs::remove_dir(&folder).is_ok()
    }
}

impl Unpacked {
    /// Whether the new program is still on the disk as it was signed.
    fn is_whole(&self) -> bool {
        let new = self.place.folder.join(NEW).join(PROGRAM);
        patiently(self.place.patience, || fs::read(&new))
            .is_ok_and(|bytes| digest(&SHA256, &bytes).as_ref() == self.hash.as_ref())
    }

    /// Puts the new version in place and starts it with the arguments of this start. It ends when the new
    /// one runs, or the old one was started again: whoever asked for this has no window any more.
    /// **Everything of this program has to be saved before.**
    pub fn swap(
        self,
        arguments: impl IntoIterator<Item = OsString>,
        ours: Version,
        new: Version,
        to_start: Duration,
    ) -> Outcome {
        let place = &self.place;
        let arguments = without_ours(arguments);
        let start = |program: &Path, why: &str, version: Version| {
            let mut command = Command::new(program);
            command.args(&arguments).arg(why).arg(version.to_string());
            command.stdin(Stdio::null()).stderr(Stdio::null());
            command
        };
        if self.is_whole() && place.exchange(|from, to| fs::hard_link(from, to)).is_ok() {
            let child = start(&place.program, UPDATED_FROM, ours)
                .stdout(Stdio::piped())
                .spawn();
            if child.is_ok_and(|child| is_ready(child, new, to_start)) {
                return Outcome::Runs;
            }
            // If this fails, `old.exe` is still there.
            let _ = place.put_back();
        }
        let old = place.old_version();
        let started = start(&old, UPDATE_FAILED, new)
            .stdout(Stdio::null())
            .spawn();
        Outcome::CameBack(old, started.map(drop))
    }
}

/// Gives a file a second name.
type Link = fn(&Path, &Path) -> io::Result<()>;

impl Place {
    /// `new\Brmble.exe` becomes the program, and the program becomes `old.exe`. After an error everything
    /// is as before. Then the rest of `new` becomes `texts`, which says that it belongs to the program: a
    /// scanner can take `new\Brmble.exe` away too.
    fn exchange(&self, link: Link) -> io::Result<()> {
        self.exchange_programs(link)?;
        // Without this they come with the next version.
        let _ = self.rename(&self.folder.join(NEW), &self.folder.join(TEXTS));
        Ok(())
    }

    fn exchange_programs(&self, link: Link) -> io::Result<()> {
        let (new, old) = (self.folder.join(NEW).join(PROGRAM), self.folder.join(OLD));
        // With a second name for the old file there is a program at every moment, and Windows lets us
        // replace it while it runs. Not every disk has such names.
        if link(&self.program, &old).is_ok() {
            if self.rename(&new, &self.program).is_ok() {
                return Ok(());
            }
            patiently(self.patience, || remove_file(&old))?;
        }
        self.rename(&self.program, &old)?;
        let moved = self.rename(&new, &self.program);
        if moved.is_err() {
            self.rename(&old, &self.program)?;
        }
        moved
    }

    /// `old.exe` becomes the program again.
    fn put_back(&self) -> io::Result<()> {
        let (old, texts) = (self.folder.join(OLD), self.folder.join(TEXTS));
        // These are of the version that failed. They go first, so that the old one never takes them.
        let _ = self.rename(&texts, &self.folder.join(NEW));
        self.rename(&old, &self.program).or_else(|_| {
            // Somebody started the new version by hand, for example.
            self.rename(&self.program, &self.folder.join(FAILED))?;
            self.rename(&old, &self.program)
        })
    }

    /// Where the old version is after something went wrong.
    fn old_version(&self) -> PathBuf {
        let old = self.folder.join(OLD);
        if old.exists() {
            old
        } else {
            self.program.clone()
        }
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        patiently(self.patience, || fs::rename(from, to))
    }
}

/// Waits for the line of the new version. Without it the program ends, and is gone when this returns.
fn is_ready(mut child: Child, version: Version, to_start: Duration) -> bool {
    let (say, hear) = mpsc::channel();
    if let Some(output) = child.stdout.take() {
        // It ends with the output, so at the latest with that program.
        thread::spawn(move || {
            let mut line = String::new();
            let read = BufReader::new(output.take(100)).read_line(&mut line);
            let _ = say.send(read.is_ok() && line.trim_end() == format!("ready {version}"));
        });
    }
    if hear.recv_timeout(to_start) == Ok(true) {
        return true;
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

/// What the new version says when its window is there. Nobody has to listen.
pub fn say_ready(version: Version) {
    let mut output = io::stdout();
    let _ = writeln!(output, "ready {version}").and_then(|()| output.flush());
}

/// An earlier update says nothing about this one.
fn without_ours(arguments: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut arguments = arguments.into_iter();
    let mut kept = Vec::new();
    while let Some(argument) = arguments.next() {
        if [UPDATED_FROM, UPDATE_FAILED]
            .map(OsStr::new)
            .contains(&&*argument)
        {
            arguments.next();
        } else {
            kept.push(argument);
        }
    }
    kept
}

/// A folder, and no link or junction to one.
fn is_real_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

/// Locks this file, which was opened with this name.
fn take_lock(lock: &File, path: &Path) -> Result<(), Obstacle> {
    match lock.try_lock() {
        Ok(()) if is_still_there(lock, path)? => Ok(()),
        Ok(()) | Err(TryLockError::WouldBlock) => Err(Obstacle::OtherCopy),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Moves what a new version may bring, except the program. `folder` is what a zip writes before the name.
fn take_files(from: &Path, to: &Path, folder: &str) {
    for entry in fs::read_dir(from).into_iter().flatten().flatten() {
        let name = format!("{folder}{}", entry.file_name().display());
        let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
        if is_file && name != PROGRAM && unpack::is_ours(&name) {
            let _ = fs::rename(entry.path(), to.join(entry.file_name()));
        }
    }
}

/// Whether the file that we locked is the one with this name. The copy that had it before can have removed
/// it while we waited, and then another one can hold a new file with this name.
///
/// Rust has no way to ask Windows whether two files are the same one. So it gets a time that no other file
/// has, and that is there under the name too.
fn is_still_there(lock: &File, path: &Path) -> io::Result<bool> {
    let random = RandomState::new().hash_one(());
    // Between 1980 and 2100, which every disk can write down, some only in steps of two seconds.
    let seconds = 315_600_000 + random % 3_780_000_000;
    lock.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))?;
    let ours = lock.metadata()?.modified()?;
    Ok(fs::metadata(path)
        .and_then(|found| found.modified())
        .is_ok_and(|named| named == ours))
}

/// It may be gone already.
fn remove_folder(path: &Path) -> io::Result<()> {
    or_gone(fs::remove_dir_all(path))
}

/// Never a folder, so that this cannot take more than one file with it. It may be gone already.
fn remove_file(path: &Path) -> io::Result<()> {
    or_gone(fs::remove_file(path))
}

fn or_gone(removed: io::Result<()>) -> io::Result<()> {
    removed.or_else(|error| match error.kind() {
        ErrorKind::NotFound => Ok(()),
        _ => Err(error),
    })
}

fn patiently<T>(patience: Duration, mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let end = Instant::now() + patience;
    loop {
        match action() {
            // Waiting does not bring it back.
            Err(error) if error.kind() == ErrorKind::NotFound => return Err(error),
            Err(_) if Instant::now() < end => thread::sleep(Duration::from_millis(50)),
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests;
