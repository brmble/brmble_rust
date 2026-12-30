//! A new version of Brmble: when to look for it, what the user hears of it, and what may happen now.
//!
//! **It never gets in the way of a call.** During one it only looks, and says that there is something. A
//! download ends when somebody connects, and nothing is replaced before the window is closed.
//!
//! Every question to GitHub and every file is on a thread of its own, see [`Source`]. The worker asks
//! [`Updates`] in every round and never waits for it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use std::{env, fs};

use brmble_update::Version;
use brmble_update::signed::{self, Key, Zip};
use brmble_update::swap::{self, Obstacle, TO_START};
use brmble_update::unpack::check_release;
use brmble_update::web::Web;

use crate::notice::{Can, News};

/// Only the workflow for releases gives a name, such as `v0.1.0-test.15`. A build without one never looks
/// for another version and never replaces itself.
const RELEASE: Option<&str> = option_env!("BRMBLE_RELEASE");
/// Who may sign a release: the public half, as `.github/release/make-key.sh` showed it. This is the only place that has it.
/// The workflow has no copy: its job `verify` asks the program that was built, so another key here publishes nothing.
///
/// **Another key locks out everybody who has a version with this one.** They can only get the next one by hand.
const KEY: &str = "3e2ad5ff1a17cca2014495eebfa03ca2b210651a95620ee2ce53d0bab5c8c13c";

const EVERY: Duration = Duration::from_secs(3 * 60 * 60);
/// How long the program before this one gets to end, so that its file can go.
const FAREWELL: Duration = Duration::from_secs(30);

/// Replaces this program and starts the new one. For the very end of `main`.
pub type Swap = Box<dyn FnOnce() + Send>;

/// A new version that somebody with the key signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub version: Version,
    /// Of the download.
    pub bytes: u64,
    /// We may write in the folder of the program.
    pub possible: bool,
}

/// Why the new version is not on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    OtherCopy,
    /// For people.
    Other(String),
}

/// Where a new version comes from. A test has an imagined one. Everything here takes its time, so it is
/// never called on the thread of the worker.
pub trait Source: Send + Sync {
    /// `None` if there is nothing new for us, and an error if nobody knows. `failed` is the version that did
    /// not start here.
    fn look(&self, failed: Option<Version>) -> Result<Option<Found>, String>;

    /// Downloads and unpacks this version. Asks `go_on` with the bytes so far, and ends if that says no.
    fn fetch(&self, version: Version, go_on: &dyn Fn(u64) -> bool) -> Result<Swap, Problem>;
}

/// What the program was told about an update when it started. See [`swap`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Told {
    /// This version replaced that one, which now waits for a word.
    pub from: Option<Version>,
    /// That version did not start here.
    pub failed: Option<Version>,
}

/// What the worker needs to look for new versions.
pub struct Options {
    pub source: Arc<dyn Source>,
    pub ours: Version,
    pub failed: Option<Version>,
    /// The folder with the old version that nobody could put back in place.
    pub left_behind: Option<PathBuf>,
    /// Nothing happens before the window is there.
    pub begin: Arc<AtomicBool>,
}

/// Our own version, and who may sign the next one. `None` in a build that the workflow for releases did not make.
fn release() -> Option<(Version, Key)> {
    Some((Version::from_tag(RELEASE?)?, signed::key(KEY)?))
}

/// The real source, or `None` in a build that is no release.
pub fn options(told: Told, begin: Arc<AtomicBool>) -> Option<Options> {
    let (ours, key) = release()?;
    let program = env::current_exe().ok()?;
    let left_behind = swap::is_left_behind(&program)
        .then(|| program.ancestors().nth(2).unwrap_or(&program).to_path_buf());
    Some(Options {
        source: Arc::new(GitHub {
            key,
            ours,
            program,
            arguments: env::args_os().skip(1).collect(),
            zip: Mutex::default(),
        }),
        ours,
        failed: told.failed,
        left_behind,
        begin,
    })
}

/// The window is there. The program that this one replaced waits for that, and then its file can go.
pub fn is_shown(told: Told) {
    let Some((ours, _)) = release() else {
        return;
    };
    if told.from.is_some() {
        swap::say_ready(ours);
    }
    let tidy = thread::Builder::new().name("brmble-tidy".into());
    // Without this thread the next start does it.
    let _ = tidy.spawn(|| {
        let Ok(program) = env::current_exe() else {
            return;
        };
        let end = Instant::now() + FAREWELL;
        while !swap::is_left_behind(&program) && !swap::tidy(&program) && Instant::now() < end {
            thread::sleep(Duration::from_millis(500));
        }
    });
}

/// Whether this zip is the version that runs here, signed for us. For a release that is not published yet.
pub fn check(file: &Path, zip: &Path) -> Result<(), String> {
    let (ours, key) = release().ok_or("this build is no release")?;
    let read = |path: &Path| fs::read(path).map_err(|error| format!("{}: {error}", path.display()));
    check_release(&read(file)?, &read(zip)?, &key, ours)
}

struct GitHub {
    key: Key,
    ours: Version,
    program: PathBuf,
    arguments: Vec<OsString>,
    /// The one that was found last.
    zip: Mutex<Option<Zip>>,
}

impl Source for GitHub {
    fn look(&self, failed: Option<Version>) -> Result<Option<Found>, String> {
        let zip = Web::new().newest(&self.key, self.ours, failed);
        let zip = zip.map_err(|trouble| trouble.to_string())?;
        let found = zip.as_ref().map(|zip| Found {
            version: zip.version(),
            bytes: zip.size(),
            possible: swap::is_possible(&self.program),
        });
        *self.zip.lock().unwrap_or_else(PoisonError::into_inner) = zip;
        Ok(found)
    }

    fn fetch(&self, version: Version, go_on: &dyn Fn(u64) -> bool) -> Result<Swap, Problem> {
        let other = |error: &dyn std::fmt::Display| Problem::Other(error.to_string());
        let zip = self
            .zip
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let zip = zip.filter(|zip| zip.version() == version);
        let zip = zip.ok_or_else(|| other(&"it is not there any more"))?;
        let bytes = Web::new()
            .download(&zip, go_on)
            .map_err(|trouble| other(&trouble))?;
        // Somebody can connect after the last byte too, and then the disk has to be quiet.
        let go_on = || go_on(zip.size());
        let unpacked = swap::prepare(&self.program, &bytes, &go_on);
        let unpacked = unpacked.map_err(|obstacle| match obstacle {
            Obstacle::OtherCopy => Problem::OtherCopy,
            obstacle => other(&obstacle),
        })?;
        let (arguments, ours) = (self.arguments.clone(), self.ours);
        Ok(Box::new(move || {
            // Nobody is left to hear how it went. The version that runs after it says so.
            let _ = unpacked.swap(arguments, ours, version, TO_START);
        }))
    }
}

enum Answer {
    Looked(Result<Option<Found>, String>),
    /// With the number of the download that it is about.
    Fetched(u64, Result<Swap, Problem>),
}

/// How far the version is that was found.
enum Phase {
    /// Nobody asked for it yet, or a call broke it off.
    Waits,
    Loads(Arc<Download>),
    Ready(Swap),
    Failed(Problem),
}

#[derive(Default)]
struct Download {
    bytes: AtomicU64,
    stopped: AtomicBool,
}

/// What there is to know about a new version. Belongs to the worker.
pub struct Updates {
    options: Options,
    answers: Receiver<Answer>,
    answer: Sender<Answer>,
    /// The user wants to know about new versions.
    on: bool,
    looks: bool,
    /// When it looked last, with or without an answer.
    asked: Option<Instant>,
    /// When GitHub answered last.
    answered: Option<Instant>,
    found: Option<Found>,
    phase: Phase,
    /// How many downloads began. An answer to an earlier one is void.
    downloads: u64,
    /// The user does not want to hear about this version before the next start.
    later: Option<Version>,
    /// The user does not have to be told again that a version failed.
    seen: bool,
    restarts: bool,
}

impl Updates {
    pub fn new(options: Options) -> Self {
        let (answer, answers) = mpsc::channel();
        Self {
            options,
            answers,
            answer,
            on: true,
            looks: false,
            asked: None,
            answered: None,
            found: None,
            phase: Phase::Waits,
            downloads: 0,
            later: None,
            seen: false,
            restarts: false,
        }
    }

    /// One round. `failed` is the version from the settings that did not start here.
    pub fn pass(&mut self, now: Instant, on: bool, in_call: bool, failed: Option<Version>) {
        self.on = on;
        if !on {
            self.stop();
            (self.found, self.phase, self.restarts) = (None, Phase::Waits, false);
            // Whoever switches it on again wants to know now.
            self.asked = None;
        }
        if in_call {
            self.stop();
            self.restarts = false;
        }
        while let Ok(answer) = self.answers.try_recv() {
            match answer {
                Answer::Looked(looked) => {
                    self.looks = false;
                    self.on_looked(looked, now);
                }
                Answer::Fetched(number, fetched) if number == self.downloads => {
                    if matches!(self.phase, Phase::Loads(_)) {
                        self.phase = fetched.map_or_else(Phase::Failed, Phase::Ready);
                    }
                }
                Answer::Fetched(..) => {}
            }
        }
        let is_due = self
            .asked
            .is_none_or(|asked| now.saturating_duration_since(asked) >= EVERY);
        let is_free = matches!(self.phase, Phase::Waits | Phase::Failed(_));
        let may = on && self.options.left_behind.is_none() && self.options.begin.load(Relaxed);
        if may && is_due && is_free && !self.looks {
            self.asked = Some(now);
            self.look(failed);
        }
    }

    fn on_looked(&mut self, looked: Result<Option<Found>, String>, now: Instant) {
        // Nobody has to know that GitHub does not answer. The settings say when it did.
        let Ok(found) = looked else {
            return;
        };
        self.answered = Some(now);
        // The user can have switched it off, or started a download, while this was on its way.
        if self.on && matches!(self.phase, Phase::Waits | Phase::Failed(_)) && found != self.found {
            (self.found, self.phase) = (found, Phase::Waits);
        }
    }

    fn look(&mut self, failed: Option<Version>) {
        let (source, answer) = (self.options.source.clone(), self.answer.clone());
        let thread = thread::Builder::new().name("brmble-look".into());
        let started = thread.spawn(move || {
            let _ = answer.send(Answer::Looked(source.look(failed)));
        });
        self.looks = started.is_ok();
    }

    /// The user wants this version. During a call nothing happens: the window has no button then, and this
    /// is for a click that was on its way.
    pub fn fetch(&mut self, in_call: bool) {
        let Some(found) = self.found.filter(|found| found.possible) else {
            return;
        };
        if in_call || !matches!(self.phase, Phase::Waits | Phase::Failed(_)) {
            return;
        }
        self.downloads += 1;
        let number = self.downloads;
        let download = Arc::new(Download::default());
        self.phase = Phase::Loads(download.clone());
        let (source, answer) = (self.options.source.clone(), self.answer.clone());
        let thread = thread::Builder::new().name("brmble-update".into());
        let started = thread.spawn(move || {
            let fetched = source.fetch(found.version, &|bytes| {
                download.bytes.store(bytes, Relaxed);
                !download.stopped.load(Relaxed)
            });
            let _ = answer.send(Answer::Fetched(number, fetched));
        });
        if let Err(error) = started {
            self.phase = Phase::Failed(Problem::Other(error.to_string()));
        }
    }

    /// Ends a download, without waiting for it.
    fn stop(&mut self) {
        if let Phase::Loads(download) = &self.phase {
            download.stopped.store(true, Relaxed);
            self.phase = Phase::Waits;
        }
    }

    /// The window may close, and then the new version starts.
    pub fn restart(&mut self, in_call: bool) {
        self.restarts = !in_call && matches!(self.phase, Phase::Ready(_));
    }

    pub fn restarts(&self) -> bool {
        self.restarts
    }

    /// The user read this.
    pub fn close(&mut self, news: &News) {
        match news {
            News::CameBack { .. } => self.seen = true,
            _ => {
                self.later = self.found.map(|found| found.version);
                // Its files go with the next start. Until then there can be a newer one.
                if matches!(self.phase, Phase::Ready(_)) {
                    self.phase = Phase::Waits;
                }
            }
        }
    }

    /// The version that did not start a moment ago.
    pub fn failed(&self) -> Option<Version> {
        self.options.failed
    }

    /// How long ago GitHub answered.
    pub fn answered(&self, now: Instant) -> Option<Duration> {
        self.answered.map(|at| now.saturating_duration_since(at))
    }

    /// The user is asked for the last time. `None` if nobody pressed "Restart".
    pub fn into_swap(self) -> Option<Swap> {
        match self.phase {
            Phase::Ready(swap) if self.restarts => Some(swap),
            _ => None,
        }
    }

    pub fn news(&self, in_call: bool) -> Option<News> {
        let ours = self.options.ours.to_string();
        if let Some(folder) = &self.options.left_behind {
            return Some(News::LeftBehind(folder.display().to_string()));
        }
        if let Some(failed) = self.options.failed.filter(|_| !self.seen) {
            let new = failed.to_string();
            return Some(News::CameBack { new, ours });
        }
        let found = self.found?;
        if self.later == Some(found.version) {
            return None;
        }
        let new = found.version.to_string();
        Some(match &self.phase {
            _ if in_call => News::There {
                new,
                ours,
                can: Can::AfterTheCall,
            },
            _ if !found.possible => News::There {
                new,
                ours,
                can: Can::Never,
            },
            Phase::Waits => News::There {
                new,
                ours,
                can: Can::Now,
            },
            Phase::Loads(download) => {
                let megabytes = |bytes: u64| bytes.div_ceil(1_000_000);
                News::Loads {
                    new,
                    done: megabytes(download.bytes.load(Relaxed)),
                    all: megabytes(found.bytes),
                }
            }
            Phase::Ready(_) => News::Ready { new },
            Phase::Failed(Problem::OtherCopy) => News::OtherCopy,
            Phase::Failed(Problem::Other(reason)) => News::Failed {
                reason: reason.clone(),
                ours,
            },
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;
