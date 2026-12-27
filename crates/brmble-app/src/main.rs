//! Opens the window. For now it only shows made-up scenes:
//!
//! ```text
//! brmble-app [--demo SCENE] [--size 1280x800]
//! ```
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("the window of Brmble exists on Windows only");
    ExitCode::FAILURE
}

#[cfg(windows)]
fn main() -> ExitCode {
    let (scene, size) = match options(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let (front, changes) = match brmble_app::demo::start(scene) {
        Ok(worker) => worker,
        Err(error) => {
            eprintln!("the worker does not start: {error}");
            return ExitCode::FAILURE;
        }
    };
    brmble_app::view::run(front, changes, size);
    ExitCode::SUCCESS
}

#[cfg(windows)]
type Options = (brmble_app::demo::Scene, (f32, f32));

#[cfg(windows)]
fn options(mut arguments: impl Iterator<Item = String>) -> Result<Options, String> {
    use brmble_app::demo::Scene;

    let mut scene = Scene::Ready;
    let mut size = (1280., 800.);
    while let Some(argument) = arguments.next() {
        let value = arguments
            .next()
            .ok_or_else(|| format!("{argument} needs a value"))?;
        match argument.as_str() {
            "--demo" => {
                scene = Scene::named(&value).ok_or_else(|| {
                    let names = Scene::ALL.map(|(name, _)| name).join(", ");
                    format!("no scene {value}, only {names}")
                })?;
            }
            "--size" => {
                let sides = value.split_once('x');
                let sides = sides.and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
                size = sides.ok_or_else(|| format!("{value} is not a size such as 1280x800"))?;
            }
            _ => return Err(format!("unknown option {argument}")),
        }
    }
    Ok((scene, size))
}
