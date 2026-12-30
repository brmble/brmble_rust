//! Opens the window:
//!
//! ```text
//! brmble-app [--data DIR [--old-data DIR]] [--demo SCENE] [--size 1280x800]
//! ```
//!
//! `--data` is the folder for settings and secrets, `--old-data` that of the old client. Only one copy
//! of the program can use a folder: the next one says so and does nothing else. A build for
//! development needs `--data`, so that it never touches the data of somebody who uses the program. With
//! the feature `driver` it also has an imagined computer: it opens no microphone or loudspeaker, and
//! listens to no keyboard. Its keys come from the standard input, see `keyboard::Imagined`. `--demo`
//! shows a made-up scene, and then nothing is read, written or connected.
//!
//! `--updated-from VERSION` and `--update-failed VERSION` come from another version of the program, see
//! `brmble_update::swap`. `--check-update FILE ZIP` opens no window: it says whether this version is signed as
//! that file says. The workflow for releases asks that before it publishes anything.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("the window of Brmble exists on Windows only");
    ExitCode::FAILURE
}

#[cfg(windows)]
fn main() -> ExitCode {
    // Before a microphone or a keyboard is open.
    brmble_client::process::avoid_crash_reports();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn run() -> Result<(), String> {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use brmble_app::files::{Folders, HANDOVER};
    use brmble_app::model::{Model, Stage};
    use brmble_app::{demo, link, update, view, worker};
    use brmble_client::storage::Dpapi;

    let mut arguments = std::env::args_os().skip(1);
    if arguments
        .next()
        .is_some_and(|first| first == "--check-update")
    {
        let files = arguments.next().zip(arguments.next());
        let (file, zip) = files.ok_or("--check-update needs a file and a zip")?;
        return update::check(file.as_ref(), zip.as_ref());
    }
    let options = options(std::env::args().skip(1))?;
    let failed = |error| format!("the worker does not start: {error}");
    if let Some(scene) = options.demo {
        let (front, changes) = demo::start(scene).map_err(failed)?;
        view::run(front, changes, options.size, || {}, || {});
        return Ok(());
    }
    let told = options.told;
    let begin = Arc::new(AtomicBool::new(false));
    let shown = {
        let begin = begin.clone();
        move || {
            update::is_shown(told);
            begin.store(true, Ordering::Relaxed);
        }
    };
    let folders = Folders::choose(
        options.data,
        options.old_data,
        cfg!(debug_assertions),
        |name| std::env::var_os(name).map(Into::into),
    )?;
    let place = match folders.claim(HANDOVER) {
        Ok(place) => place,
        Err(refusal) => {
            let model = Model {
                stage: Stage::Refused(refusal),
                ..Model::default()
            };
            let (front, _, changes) = link::link(model, std::time::Instant::now());
            view::run(front, changes, options.size, shown, || {});
            return Ok(());
        }
    };
    #[cfg(feature = "driver")]
    let (backend, _clock) = demo::computer().map_err(failed)?;
    #[cfg(not(feature = "driver"))]
    let backend = brmble_client::call::system();
    #[cfg(feature = "driver")]
    let keyboard = {
        let keyboard = brmble_app::keyboard::Imagined::default();
        keyboard.clone().follow_input().map_err(failed)?;
        Some(Arc::new(keyboard) as _)
    };
    // Nobody listens to it, and no thread for it exists, before the user has chosen a key.
    #[cfg(not(feature = "driver"))]
    #[expect(clippy::disallowed_methods, reason = "see clippy.toml")]
    let keyboard = brmble_client::talk_key::keyboard();
    let (front, changes, worker) = worker::start(worker::Options {
        place,
        protector: Arc::new(Dpapi),
        backend,
        keyboard,
        only_here: cfg!(feature = "driver"),
        updates: update::options(told, begin),
    })
    .map_err(failed)?;
    let worker = Rc::new(Cell::new(Some(worker)));
    let session_ends = {
        let worker = worker.clone();
        move || {
            if let Some(worker) = worker.take() {
                worker.finish_with_session();
            }
        }
    };
    view::run(front, changes, options.size, shown, session_ends);
    // Only now nothing of this version is needed any more. After the end of a session there is no worker here, and so
    // no new version.
    if let Some(swap) = worker.take().and_then(worker::Worker::finish) {
        swap();
    }
    Ok(())
}

#[cfg(windows)]
struct Options {
    data: Option<std::path::PathBuf>,
    old_data: Option<std::path::PathBuf>,
    demo: Option<brmble_app::demo::Scene>,
    size: (f32, f32),
    told: brmble_app::update::Told,
}

#[cfg(windows)]
fn options(mut arguments: impl Iterator<Item = String>) -> Result<Options, String> {
    use brmble_app::demo::Scene;
    use brmble_app::update::Told;
    use brmble_update::Version;
    use brmble_update::swap::{UPDATE_FAILED, UPDATED_FROM};

    let mut options = Options {
        data: None,
        old_data: None,
        demo: None,
        size: (1280., 800.),
        told: Told::default(),
    };
    while let Some(argument) = arguments.next() {
        let value = arguments
            .next()
            .ok_or_else(|| format!("{argument} needs a value"))?;
        match argument.as_str() {
            "--data" => options.data = Some(value.into()),
            "--old-data" => options.old_data = Some(value.into()),
            "--demo" => {
                let scene = Scene::named(&value).ok_or_else(|| {
                    let names = Scene::ALL.map(|(name, _)| name).join(", ");
                    format!("no scene {value}, only {names}")
                })?;
                options.demo = Some(scene);
            }
            "--size" => {
                let sides = value.split_once('x');
                let sides = sides.and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
                options.size =
                    sides.ok_or_else(|| format!("{value} is not a size such as 1280x800"))?;
            }
            // Another version wrote these. Whatever it means, the program has to start.
            UPDATED_FROM => options.told.from = Version::read(&value),
            UPDATE_FAILED => options.told.failed = Version::read(&value),
            _ => return Err(format!("unknown option {argument}")),
        }
    }
    Ok(options)
}
