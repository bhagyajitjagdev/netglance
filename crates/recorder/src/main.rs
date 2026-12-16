//! `netglance-recorder`: samples the network counters, records usage and
//! serves both over D-Bus. Phase 0 has only the version command.

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--version" => {
            println!("{}", netglance_core::version_line("netglance-recorder"));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("netglance-recorder: only --version works in this build");
            ExitCode::from(2)
        }
    }
}
