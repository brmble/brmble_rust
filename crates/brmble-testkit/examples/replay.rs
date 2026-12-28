//! Whether the rule and the simulator turn copies on and off at the same answers of the server as a real call did.
//!
//! `cargo run --release -p brmble-testkit --example replay -- LOG.txt`
//!
//! The log is what `brmble talk --show-copies` wrote. Only the lines that begin with `copies:` count, and only those have
//! no names in them.

use std::error::Error;
use std::process::ExitCode;

use brmble_testkit::sim::Replay;

fn main() -> Result<ExitCode, Box<dyn Error>> {
    let log = std::env::args().nth(1).ok_or("LOG.txt")?;
    let replay = Replay::of_log(&std::fs::read_to_string(log)?)?;
    println!("{replay}");
    // A log without answers proves nothing.
    let good = replay.agrees() && replay.answers > 0;
    Ok(if good {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
