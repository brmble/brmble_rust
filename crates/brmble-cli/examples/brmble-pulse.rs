//! The same program as `brmble`, with the devices of PulseAudio. Only for the test rig, where it takes the
//! place of official Mumble. An example is never part of a release.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    let backend = brmble_device::Pulse::new(None);
    brmble_cli::run(std::env::args_os().skip(1), std::sync::Arc::new(backend))
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    eprintln!("brmble-pulse: only for Linux");
    ExitCode::FAILURE
}
