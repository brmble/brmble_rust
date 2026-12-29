//! With an imagined source. The clock is imagined too, only the threads are real.

use std::sync::MutexGuard;
use std::sync::atomic::AtomicU32;

use super::*;
use crate::notice::Notice;

const SOON: Duration = Duration::from_secs(20);

pub(crate) fn version(text: &str) -> Version {
    Version::read(text).unwrap()
}

/// What the imagined GitHub has, and what it was asked.
pub(crate) struct State {
    pub answer: Result<Option<Found>, String>,
    pub fetched: Result<(), Problem>,
    /// Every question and download takes as long as this is so.
    pub holds: bool,
    /// With the version that failed.
    pub looks: Vec<Option<Version>>,
    pub fetches: Vec<Version>,
    /// Downloads that ended because they were told to.
    pub stopped: usize,
}

pub(crate) struct Imagined {
    state: Mutex<State>,
    swaps: Arc<AtomicU32>,
}

impl Imagined {
    /// It has this version.
    pub(crate) fn with(new: &str) -> Arc<Self> {
        let state = State {
            answer: Ok(Some(found(new))),
            fetched: Ok(()),
            holds: false,
            looks: Vec::new(),
            fetches: Vec::new(),
            stopped: 0,
        };
        Arc::new(Self {
            state: Mutex::new(state),
            swaps: Arc::default(),
        })
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// How often the program was replaced.
    pub(crate) fn swaps(&self) -> u32 {
        self.swaps.load(Relaxed)
    }

    pub(crate) fn options(self: &Arc<Self>) -> Options {
        Options {
            source: self.clone(),
            ours: version("0.1.0"),
            failed: None,
            left_behind: None,
            begin: Arc::new(AtomicBool::new(true)),
        }
    }
}

impl Source for Imagined {
    fn look(&self, failed: Option<Version>) -> Result<Option<Found>, String> {
        self.state().looks.push(failed);
        while self.state().holds {
            thread::sleep(Duration::from_millis(1));
        }
        self.state().answer.clone()
    }

    fn fetch(&self, version: Version, go_on: &dyn Fn(u64) -> bool) -> Result<Swap, Problem> {
        self.state().fetches.push(version);
        loop {
            if !go_on(2_500_000) {
                self.state().stopped += 1;
                return Err(Problem::Other("it was stopped".into()));
            }
            if !self.state().holds {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        self.state().fetched.clone()?;
        let swaps = self.swaps.clone();
        Ok(Box::new(move || {
            swaps.fetch_add(1, Relaxed);
        }))
    }
}

pub(crate) fn found(new: &str) -> Found {
    Found {
        version: version(new),
        bytes: 11_200_000,
        possible: true,
    }
}

fn there(new: &str, can: Can) -> Option<News> {
    let (new, ours) = (new.into(), "0.1.0".into());
    Some(News::There { new, ours, can })
}

/// Plays the worker.
struct Bench {
    source: Arc<Imagined>,
    updates: Updates,
    now: Instant,
    on: bool,
    in_call: bool,
}

impl Bench {
    fn new(source: &Arc<Imagined>) -> Self {
        Self::with(source, source.options())
    }

    fn with(source: &Arc<Imagined>, options: Options) -> Self {
        Self {
            source: source.clone(),
            updates: Updates::new(options),
            now: Instant::now(),
            on: true,
            in_call: false,
        }
    }

    fn pass(&mut self) -> Option<News> {
        self.updates.pass(self.now, self.on, self.in_call, None);
        self.updates.news(self.in_call)
    }

    fn wait(&mut self, what: &str, wanted: impl Fn(&Self, &Option<News>) -> bool) {
        let start = Instant::now();
        loop {
            let news = self.pass();
            if wanted(self, &news) {
                return;
            }
            assert!(start.elapsed() < SOON, "no {what}: {news:?}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn wait_for(&mut self, wanted: Option<News>) {
        self.wait(&format!("{wanted:?}"), |_, news| *news == wanted);
    }

    /// Nothing is on its way any more, and nothing begins.
    fn settle(&mut self) {
        self.wait("end of a question", |bench, _| !bench.updates.looks);
        self.pass();
        assert!(!self.updates.looks, "another question");
    }

    fn looks(&self) -> usize {
        self.source.state().looks.len()
    }

    fn fetch(&mut self) {
        self.updates.fetch(self.in_call);
    }

    fn ready(source: &Arc<Imagined>) -> Self {
        let mut bench = Self::new(source);
        bench.wait_for(there("0.2.0", Can::Now));
        bench.fetch();
        let new = "0.2.0".into();
        bench.wait_for(Some(News::Ready { new }));
        bench
    }
}

#[test]
fn nothing_is_asked_before_the_window_is_there() {
    let source = Imagined::with("0.2.0");
    let mut options = source.options();
    options.begin = Arc::default();
    let begin = options.begin.clone();
    let mut bench = Bench::with(&source, options);
    for _ in 0..3 {
        assert_eq!(bench.pass(), None);
        assert!(!bench.updates.looks);
        bench.now += EVERY;
    }
    begin.store(true, Relaxed);
    bench.wait_for(there("0.2.0", Can::Now));
    assert_eq!(bench.looks(), 1);
}

#[test]
fn it_asks_every_three_hours_with_and_without_an_answer() {
    let source = Imagined::with("0.2.0");
    source.state().answer = Err("no network".into());
    let mut bench = Bench::new(&source);
    let start = bench.now;
    bench.settle();
    assert_eq!(bench.looks(), 1);
    // Nobody is told, only the settings know.
    assert_eq!(bench.pass(), None);
    assert_eq!(bench.updates.answered(bench.now), None);
    bench.now = start + EVERY - Duration::from_secs(1);
    bench.settle();
    assert_eq!(bench.looks(), 1);

    source.state().answer = Ok(None);
    bench.now = start + EVERY;
    bench.settle();
    assert_eq!(bench.looks(), 2);
    assert_eq!(bench.pass(), None);
    bench.now += Duration::from_secs(60);
    let minute = Some(Duration::from_secs(60));
    assert_eq!(bench.updates.answered(bench.now), minute);

    // Also in a call: a question is small.
    source.state().answer = Ok(Some(found("0.2.0")));
    bench.in_call = true;
    bench.now = start + EVERY * 2;
    bench.wait_for(there("0.2.0", Can::AfterTheCall));
    assert_eq!(bench.looks(), 3);
    // An answer that does not come later takes nothing away.
    source.state().answer = Err("no network".into());
    bench.now += EVERY;
    bench.settle();
    assert_eq!(bench.pass(), there("0.2.0", Can::AfterTheCall));
}

#[test]
fn later_is_until_there_is_another_one() {
    let source = Imagined::with("0.2.0");
    let mut bench = Bench::new(&source);
    bench.wait_for(there("0.2.0", Can::Now));
    let seen = bench.pass().unwrap();
    bench.updates.close(&seen);
    assert_eq!(bench.pass(), None);
    bench.now += EVERY;
    bench.settle();
    assert_eq!((bench.looks(), bench.pass()), (2, None));
    source.state().answer = Ok(Some(found("0.3.0")));
    bench.now += EVERY;
    bench.wait_for(there("0.3.0", Can::Now));
    // It was taken back.
    source.state().answer = Ok(None);
    bench.now += EVERY;
    bench.wait_for(None);
}

/// Also after the download. Otherwise nobody would hear of a newer one before the next start.
#[test]
fn later_lets_a_version_on_the_disk_go() {
    let source = Imagined::with("0.2.0");
    let mut bench = Bench::ready(&source);
    let seen = bench.pass().unwrap();
    bench.updates.close(&seen);
    assert!(matches!(bench.updates.phase, Phase::Waits));
    assert_eq!(bench.pass(), None);
    source.state().answer = Ok(Some(found("0.3.0")));
    bench.now += EVERY;
    bench.wait_for(there("0.3.0", Can::Now));
}

#[test]
fn a_download_says_how_far_it_is() {
    let source = Imagined::with("0.2.0");
    let mut bench = Bench::new(&source);
    bench.wait_for(there("0.2.0", Can::Now));
    source.state().holds = true;
    bench.fetch();
    bench.wait_for(Some(News::Loads {
        new: "0.2.0".into(),
        done: 3,
        all: 12,
    }));
    // A second click, and the time for another question.
    bench.fetch();
    bench.now += EVERY;
    bench.pass();
    assert!(!bench.updates.looks);
    source.state().holds = false;
    let new = "0.2.0".into();
    bench.wait_for(Some(News::Ready { new }));
    bench.fetch();
    bench.now += EVERY;
    bench.pass();
    assert!(!bench.updates.looks, "the one on the disk stays");
    assert_eq!(source.state().fetches, [version("0.2.0")]);
}

#[test]
fn a_call_ends_the_download_and_there_is_none_before_its_end() {
    let source = Imagined::with("0.2.0");
    let mut bench = Bench::new(&source);
    bench.wait_for(there("0.2.0", Can::Now));
    source.state().holds = true;
    bench.fetch();
    bench.wait("download", |bench, _| {
        !bench.source.state().fetches.is_empty()
    });
    bench.in_call = true;
    assert_eq!(bench.pass(), there("0.2.0", Can::AfterTheCall));
    // The download notices it by itself.
    bench.wait("end of it", |bench, _| bench.source.state().stopped == 1);
    // A click that was on its way.
    bench.fetch();
    assert_eq!(bench.pass(), there("0.2.0", Can::AfterTheCall));
    assert_eq!(source.state().fetches.len(), 1);

    // It did not fail, so nobody hears that.
    bench.in_call = false;
    assert_eq!(bench.pass(), there("0.2.0", Can::Now));
    source.state().holds = false;
    bench.fetch();
    let new = "0.2.0".into();
    bench.wait_for(Some(News::Ready { new }));
}

#[test]
fn the_answer_of_an_earlier_download_is_void() {
    let source = Imagined::with("0.2.0");
    let mut bench = Bench::new(&source);
    bench.wait_for(there("0.2.0", Can::Now));
    source.state().holds = true;
    bench.fetch();
    let earlier = bench.updates.downloads;
    bench.in_call = true;
    bench.pass();
    bench.in_call = false;
    bench.fetch();
    let problem = Problem::Other("it was stopped".into());
    let late = Answer::Fetched(earlier, Err(problem));
    bench.updates.answer.send(late).unwrap();
    assert!(matches!(bench.pass(), Some(News::Loads { .. })));
    source.state().holds = false;
}

#[test]
fn without_a_place_to_write_there_is_only_the_page() {
    let source = Imagined::with("0.2.0");
    source.state().answer = Ok(Some(Found {
        possible: false,
        ..found("0.2.0")
    }));
    let mut bench = Bench::new(&source);
    bench.wait_for(there("0.2.0", Can::Never));
    bench.fetch();
    assert!(matches!(bench.updates.phase, Phase::Waits));
    assert_eq!(bench.pass(), there("0.2.0", Can::Never));
}

#[test]
fn a_download_that_failed_can_be_tried_again() {
    let source = Imagined::with("0.2.0");
    source.state().fetched = Err(Problem::OtherCopy);
    let mut bench = Bench::new(&source);
    bench.wait_for(there("0.2.0", Can::Now));
    bench.fetch();
    bench.wait_for(Some(News::OtherCopy));
    source.state().fetched = Err(Problem::Other("the disk is full".into()));
    bench.fetch();
    let reason = "the disk is full".into();
    let ours = "0.1.0".into();
    let failed = Some(News::Failed { reason, ours });
    bench.wait_for(failed.clone());
    // The same answer from GitHub takes nothing away.
    bench.now += EVERY;
    bench.settle();
    assert_eq!((bench.looks(), bench.pass()), (2, failed));
    source.state().fetched = Ok(());
    bench.fetch();
    let new = "0.2.0".into();
    bench.wait_for(Some(News::Ready { new }));
}

#[test]
fn only_a_restart_replaces_the_program() {
    let source = Imagined::with("0.2.0");
    let mut bench = Bench::new(&source);
    bench.wait_for(there("0.2.0", Can::Now));
    bench.updates.restart(false);
    assert!(!bench.updates.restarts(), "there is nothing yet");

    let bench = Bench::ready(&source);
    assert!(bench.updates.into_swap().is_none(), "nobody asked for it");

    let mut bench = Bench::ready(&source);
    bench.updates.restart(true);
    assert!(!bench.updates.restarts(), "not in a call");
    bench.updates.restart(false);
    assert!(bench.updates.restarts());
    // Somebody was faster with "Connect".
    bench.in_call = true;
    bench.pass();
    assert!(!bench.updates.restarts());
    bench.in_call = false;
    bench.updates.restart(false);
    bench.pass();
    assert!(bench.updates.restarts());
    assert_eq!(source.swaps(), 0);
    bench.updates.into_swap().unwrap()();
    assert_eq!(source.swaps(), 1);
}

#[test]
fn switched_off_it_does_nothing_at_all() {
    let source = Imagined::with("0.2.0");
    let mut bench = Bench::new(&source);
    bench.on = false;
    for _ in 0..3 {
        assert_eq!(bench.pass(), None);
        assert!(!bench.updates.looks);
        bench.now += EVERY;
    }
    // Whoever switches it on does not wait for three hours.
    bench.on = true;
    bench.wait_for(there("0.2.0", Can::Now));
    source.state().holds = true;
    bench.fetch();
    bench.wait("download", |bench, _| {
        !bench.source.state().fetches.is_empty()
    });
    bench.on = false;
    assert_eq!(bench.pass(), None);
    bench.wait("end of it", |bench, _| bench.source.state().stopped == 1);
    // A question that was on its way.
    let looks = bench.looks();
    for on in [true, false, true, false] {
        bench.on = on;
        bench.pass();
        assert!(bench.updates.looks);
    }
    source.state().holds = false;
    bench.wait("end of a question", |bench, news| {
        assert_eq!(*news, None);
        !bench.updates.looks
    });
    assert_eq!(bench.looks(), looks + 1, "one at a time");
    // What is on the disk does not wait either.
    let mut bench = Bench::ready(&source);
    bench.updates.restart(false);
    bench.on = false;
    assert_eq!(bench.pass(), None);
    assert!(bench.updates.into_swap().is_none());
}

#[test]
fn a_version_that_did_not_start_is_said_once() {
    let source = Imagined::with("0.3.0");
    let mut options = source.options();
    options.failed = Some(version("0.2.0"));
    let mut bench = Bench::with(&source, options);
    let (new, ours) = ("0.2.0".into(), "0.1.0".into());
    let news = News::CameBack { new, ours };
    assert_eq!(bench.pass().as_ref(), Some(&news));
    bench.settle();
    assert_eq!(bench.pass().as_ref(), Some(&news));
    bench.updates.close(&news);
    assert_eq!(bench.pass(), there("0.3.0", Can::Now));
}

#[test]
fn an_old_version_in_the_wrong_place_asks_for_help_and_nothing_else() {
    let source = Imagined::with("0.2.0");
    let mut options = source.options();
    options.left_behind = Some("the folder".into());
    options.failed = Some(version("0.2.0"));
    let mut bench = Bench::with(&source, options);
    let news = News::LeftBehind("the folder".into());
    assert_eq!(bench.pass().as_ref(), Some(&news));
    assert!(!bench.updates.looks);
    let text = Notice::Update(news).text();
    assert!(text.contains("in the folder the folder move"), "{text}");
}

/// With a mistake in it no program could ever update itself, and nobody would hear of that.
#[test]
fn the_key_can_be_read() {
    assert!(KEY.is_none_or(|key| signed::key(key).is_some()));
    assert!(signed::key(&"0a".repeat(32)).is_some());
    assert!(signed::key(&"0A".repeat(32)).is_none());
}

/// Without a name from the workflow nothing of this is there: not here, and not on the PC of whoever builds it.
#[test]
fn a_build_that_is_no_release_never_asks() {
    assert!(release().is_none());
    assert!(options(Told::default(), Arc::default()).is_none());
}
