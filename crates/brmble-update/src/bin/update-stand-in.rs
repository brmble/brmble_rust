//! Takes the place of `Brmble.exe` in the tests of `swap`. It is in no release.
//!
//! What a copy of it does is written behind its last byte, see [`Role`], so that two versions are two
//! different files. Whatever happens is a line in `log.txt` next to it.
//!
//! With `--update-with FILE` it replaces itself by the program in that file.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};
use std::{env, process, thread};

use brmble_update::swap::{self, Outcome, Place, UPDATE_FAILED, UPDATED_FROM};
use brmble_update::{Version, unpack};

/// Before the version and what it does, such as `0.2.0 hangs`.
const MARK: &str = "\n#stand-in ";

struct Role {
    version: Version,
    does: String,
}

fn main() -> ExitCode {
    let program = env::current_exe().unwrap();
    let role = role(&program);
    let arguments: Vec<OsString> = env::args_os().skip(1).collect();
    let after = |name: &str| {
        let at = arguments.iter().position(|argument| argument == name)?;
        arguments.get(at + 1).cloned()
    };
    // The file has another name when this copy has been replaced.
    let folder = program.parent().unwrap().to_path_buf();
    let log = |line: String| {
        let mut file = File::options()
            .append(true)
            .create(true)
            .open(folder.join("log.txt"));
        // In one piece: the old version that comes back starts while the one before it writes its last lines.
        let line = format!("{} {line}\n", role.version);
        file.as_mut().unwrap().write_all(line.as_bytes()).unwrap();
    };
    log(format!(
        "starts {arguments:?} in {:?}",
        env::current_dir().unwrap().file_name()
    ));

    // The last two arguments say why it was started. The same words before that are of an earlier update.
    let why = arguments.iter().rev().nth(1);
    let code = if why.is_some_and(|why| why == UPDATED_FROM) {
        new_version(&role, &program, &log)
    } else if why.is_some_and(|why| why == UPDATE_FAILED) {
        log(format!("tidy {}", tidy(&program)));
        ExitCode::SUCCESS
    } else if let Some(file) = after("--update-with") {
        let outcome = update(&role, &program, file.into(), &arguments);
        log(outcome);
        ExitCode::SUCCESS
    } else {
        ExitCode::SUCCESS
    };
    log("ends".into());
    code
}

fn role(program: &Path) -> Role {
    let bytes = fs::read(program).unwrap();
    let end = String::from_utf8_lossy(&bytes[bytes.len() - 60..]).into_owned();
    let (version, does) = end.split_once(MARK).unwrap().1.split_once(' ').unwrap();
    Role {
        version: Version::read(version).unwrap(),
        does: does.into(),
    }
}

fn new_version(role: &Role, program: &Path, log: &dyn Fn(String)) -> ExitCode {
    match role.does.as_str() {
        "runs" => swap::say_ready(role.version),
        "runs-late" => {
            thread::sleep(Duration::from_millis(1500));
            swap::say_ready(role.version);
        }
        // Without a word in the log, as after a real crash.
        "crashes" => process::exit(101),
        "ends" => process::exit(0),
        "hangs" => thread::sleep(Duration::from_secs(60)),
        "says-another" => {
            swap::say_ready(Version::read("9.9.9").unwrap());
            thread::sleep(Duration::from_secs(60));
        }
        "talks" => loop {
            println!("a line that has nothing to do with it");
            thread::sleep(Duration::from_millis(100));
        },
        other => panic!("{other}"),
    }
    log(format!("tidy {}", tidy(program)));
    ExitCode::SUCCESS
}

/// The copy before this one has to end first.
fn tidy(program: &Path) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while !swap::tidy(program) {
        if Instant::now() > end {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
    true
}

fn update(role: &Role, program: &Path, file: PathBuf, arguments: &[OsString]) -> String {
    let contents = fs::read(&file).unwrap();
    let new = self::role(&file).version;
    let text = |name: &str| unpack::File {
        name: name.into(),
        contents: format!("of {new}").into(),
    };
    let files = [
        text("README.txt"),
        text("licences/a.txt"),
        unpack::File {
            name: unpack::PROGRAM.into(),
            contents,
        },
    ];
    let limit = Duration::from_secs(10);
    let swapped = Place::claim(program)
        .and_then(|place| place.unpack(&files, &|| true))
        .map(|unpacked| unpacked.swap(arguments.to_vec(), role.version, new, limit));
    match swapped {
        Ok(Outcome::Runs) => "outcome the new one runs".into(),
        Ok(Outcome::CameBack(old, started)) => {
            let again = started.is_ok() && old == program;
            format!("outcome the old one again: {again}")
        }
        Err(obstacle) => format!("outcome {obstacle:?}"),
    }
}
