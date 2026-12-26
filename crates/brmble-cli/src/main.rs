use std::process::ExitCode;

fn main() -> ExitCode {
    brmble_cli::run(std::env::args_os().skip(1), brmble_device::system())
}
