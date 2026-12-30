//! A voice client for the command line: connect, choose a channel and devices, talk, and see what
//! happens to the sound on its way.
//!
//! [`run`] gets the audio system as an argument, so that the test rig can use one of its own.

mod chat;
mod files;
mod options;
mod show;
mod talk;
mod watch;

use std::ffi::OsString;
use std::process::ExitCode;
use std::sync::Arc;

use brmble_device::{Backend, Direction, Role};
use options::{Command, Error};

/// Does what the arguments say, without the name of the program.
pub fn run(arguments: impl IntoIterator<Item = OsString>, backend: Arc<dyn Backend>) -> ExitCode {
    let result = options::parse(arguments).and_then(|command| match command {
        Command::Help => {
            print!("{}", options::HELP);
            Ok(())
        }
        Command::Devices => list_devices(&*backend),
        Command::Talk(options) => talk::talk(*options, backend),
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("brmble: {error}");
            ExitCode::FAILURE
        }
    }
}

fn list_devices(backend: &dyn Backend) -> Result<(), Error> {
    for (direction, title) in [
        (Direction::Capture, "Microphones"),
        (Direction::Playback, "Loudspeakers"),
    ] {
        println!("{title}");
        let usual = backend.default_device(direction, Role::Voice)?;
        let devices = backend.devices(direction)?;
        for device in &devices {
            let mark = match usual.as_ref() == Some(&device.id) {
                true => "default",
                false => "",
            };
            println!(
                "  {:8} {} ({:?}, {:?})\n           {}",
                mark,
                show::clean(&device.name),
                device.kind,
                device.connection,
                device.id
            );
        }
        if devices.is_empty() {
            println!("  none");
        }
    }
    Ok(())
}
