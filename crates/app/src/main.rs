//! `netglance`: the window for usage history and preferences. Phase 0 has
//! only the version command; the window arrives in Phase 4.

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--version" => {
            println!("{}", netglance_core::version_line("netglance"));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("netglance: only --version works in this build");
            ExitCode::from(2)
        }
    }
}
